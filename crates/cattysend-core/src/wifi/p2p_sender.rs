//! WiFi P2P 发送端 (Group Owner / Hotspot)
//!
//! 使用 NetworkManager D-Bus API 创建 WiFi 热点。
//!
//! # 实现方式
//!
//! 1. 优先使用 `NmClient` (D-Bus) 创建热点
//! 2. 如果 NM 不可用，退回到 `wpa_cli` 创建 P2P 组
//!
//! # 注意事项
//!
//! - 使用 NM 时不需要额外权限（依赖 PolicyKit）
//! - 5GHz 频段优先（更快速度）

use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use log::{debug, info, warn};
use tokio::sync::Mutex;

use crate::wifi::P2pInfo;
use crate::wifi::nm_dbus::NmClient;

/// WiFi P2P 配置
pub struct P2pConfig {
    /// 网络接口名称 (通常是 wlan0)
    pub interface: String,
    /// SSID 前缀
    pub ssid_prefix: String,
    /// 是否使用 5GHz
    pub use_5ghz: bool,
}

impl Default for P2pConfig {
    fn default() -> Self {
        Self {
            interface: crate::wifi::detect_default_wifi_interface(),
            ssid_prefix: "DIRECT-".to_string(),
            use_5ghz: true,
        }
    }
}

/// 活动连接信息（用于清理）
struct ActiveHotspot {
    connection_name: String,
    _connection_path: Option<String>,
}

pub struct WiFiP2pSender {
    config: P2pConfig,
    nm_client: Arc<Mutex<Option<NmClient>>>,
    active_hotspot: Arc<Mutex<Option<ActiveHotspot>>>,
    is_concurrent: Arc<Mutex<bool>>,
    hotspot_ip: Arc<std::sync::Mutex<Option<String>>>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ParsedP2pGoState {
    pub info: P2pInfo,
    pub ip: String,
    pub concurrent: bool,
}

impl WiFiP2pSender {
    pub fn new(interface: &str) -> Self {
        Self {
            config: P2pConfig {
                interface: interface.to_string(),
                ..Default::default()
            },
            nm_client: Arc::new(Mutex::new(None)),
            active_hotspot: Arc::new(Mutex::new(None)),
            is_concurrent: Arc::new(Mutex::new(false)),
            hotspot_ip: Arc::new(std::sync::Mutex::new(None)),
        }
    }

    pub fn with_config(config: P2pConfig) -> Self {
        Self {
            config,
            nm_client: Arc::new(Mutex::new(None)),
            active_hotspot: Arc::new(Mutex::new(None)),
            is_concurrent: Arc::new(Mutex::new(false)),
            hotspot_ip: Arc::new(std::sync::Mutex::new(None)),
        }
    }

    /// 当前热点是否以并发 P2P-GO 模式运行（不断开原有 Wi-Fi）
    pub async fn is_concurrent(&self) -> bool {
        *self.is_concurrent.lock().await
    }

    /// 初始化 NM 客户端
    async fn ensure_nm_client(&self) -> anyhow::Result<()> {
        let mut client = self.nm_client.lock().await;
        if client.is_none() {
            match NmClient::new().await {
                Ok(c) => {
                    info!("NetworkManager D-Bus client initialized");
                    *client = Some(c);
                }
                Err(e) => {
                    warn!("Failed to initialize NM client: {}", e);
                    return Err(e);
                }
            }
        }
        Ok(())
    }

    /// 生成随机 SSID 和 PSK
    fn generate_credentials(&self) -> (String, String) {
        let random_chars: String = (0..8)
            .map(|_| {
                let idx = rand::random::<usize>() % 36;
                if idx < 10 {
                    (b'0' + idx as u8) as char
                } else {
                    (b'a' + (idx - 10) as u8) as char
                }
            })
            .collect();

        let ssid = format!("{}{}", self.config.ssid_prefix, random_chars);
        let psk: String = (0..8)
            .map(|_| {
                let idx = rand::random::<usize>() % 36;
                if idx < 10 {
                    (b'0' + idx as u8) as char
                } else {
                    (b'a' + (idx - 10) as u8) as char
                }
            })
            .collect();

        (ssid, psk)
    }

    /// 创建 WiFi P2P 组（热点模式）
    ///
    /// 返回 P2P 信息，包含 SSID、密码和端口
    pub async fn create_group(&self, port: i32) -> anyhow::Result<P2pInfo> {
        // 1. Check if an external P2P-GO is already active and ready
        if std::path::Path::new("/run/linudrop-p2p-go/ready").exists()
            && let Some(parsed) = Self::read_p2p_go_state(port, &self.config.interface)
        {
            *self.is_concurrent.lock().await = parsed.concurrent;
            if let Ok(mut ip_guard) = self.hotspot_ip.lock() {
                *ip_guard = Some(parsed.ip);
            }
            return Ok(parsed.info);
        }

        // 2. Try starting true Wi-Fi Direct P2P-GO via linudrop-p2p-go (pkexec)
        if let Some(helper_path) = crate::wifi::find_p2p_helper() {
            let band = if self.config.use_5ghz { "5g" } else { "2g" };
            info!(
                "Starting Wi-Fi Direct P2P-GO via pkexec ({:?}, band={})...",
                helper_path, band
            );

            let child = tokio::process::Command::new("pkexec")
                .arg(&helper_path)
                .arg("start")
                .arg(&self.config.interface)
                .arg(band)
                .spawn();

            if let Ok(mut child) = child {
                let deadline = tokio::time::Instant::now() + Duration::from_secs(45);
                while tokio::time::Instant::now() < deadline {
                    if std::path::Path::new("/run/linudrop-p2p-go/ready").exists()
                        && let Some(parsed) = Self::read_p2p_go_state(port, &self.config.interface)
                    {
                        *self.is_concurrent.lock().await = parsed.concurrent;
                        if let Ok(mut ip_guard) = self.hotspot_ip.lock() {
                            *ip_guard = Some(parsed.ip);
                        }
                        tokio::spawn(async move {
                            let _ = child.wait().await;
                        });
                        return Ok(parsed.info);
                    }
                    if let Ok(Some(status)) = child.try_wait() {
                        let err_detail = std::fs::read_to_string("/run/linudrop-p2p-go/error.log")
                            .ok()
                            .map(|s| s.trim().to_string())
                            .filter(|s| !s.is_empty());
                        if let Some(detail) = err_detail {
                            warn!(
                                "linudrop-p2p-go exited early with status {}: {}",
                                status, detail
                            );
                        } else {
                            warn!("linudrop-p2p-go exited early with status: {}", status);
                        }
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(250)).await;
                }
            }
        }

        *self.is_concurrent.lock().await = false;
        if let Ok(mut ip_guard) = self.hotspot_ip.lock() {
            *ip_guard = None;
        }

        let (ssid, psk) = self.generate_credentials();

        // Get lowercase MAC address
        let mac = self.get_mac_address()?.to_lowercase();

        // Try NmClient (D-Bus) hotspot first; if 5GHz fails (e.g. regdom/driver), fall back to 2.4GHz
        let primary_band = if self.config.use_5ghz { "a" } else { "bg" };
        let mut active_freq = if self.config.use_5ghz { 5220 } else { 2462 };
        match self.create_hotspot_nm(&ssid, &psk, primary_band).await {
            Ok(_) => {
                info!("Hotspot created via NetworkManager D-Bus (band={})", primary_band);
            }
            Err(e) if self.config.use_5ghz => {
                warn!("NM D-Bus 5GHz hotspot failed ({}), retrying on 2.4GHz (bg)", e);
                match self.create_hotspot_nm(&ssid, &psk, "bg").await {
                    Ok(_) => {
                        active_freq = 2462;
                        info!("Hotspot created via NetworkManager D-Bus (band=bg fallback)");
                    }
                    Err(e2) => {
                        warn!("NM D-Bus 2.4GHz fallback also failed: {}, trying wpa_cli", e2);
                        if let Err(wpa_err) = self.create_p2p_group_wpa(&ssid, &psk).await {
                            warn!("wpa_cli also failed: {}", wpa_err);
                            return Err(anyhow::anyhow!(
                                "Failed to create hotspot: NM={}, wpa_cli={}",
                                e2,
                                wpa_err
                            ));
                        }
                    }
                }
            }
            Err(e) => {
                warn!("NM D-Bus hotspot failed: {}, trying wpa_cli", e);
                if let Err(wpa_err) = self.create_p2p_group_wpa(&ssid, &psk).await {
                    warn!("wpa_cli also failed: {}", wpa_err);
                    return Err(anyhow::anyhow!(
                        "Failed to create hotspot: NM={}, wpa_cli={}",
                        e,
                        wpa_err
                    ));
                }
            }
        }

        let freq = detect_interface_freq(&self.config.interface).unwrap_or(active_freq);
        Ok(P2pInfo::new(ssid, psk, mac, port).with_freq(freq))
    }

    /// Create Wi-Fi hotspot via NetworkManager D-Bus
    async fn create_hotspot_nm(&self, ssid: &str, psk: &str, band: &str) -> anyhow::Result<()> {
        self.ensure_nm_client().await?;

        let client_guard = self.nm_client.lock().await;
        let client = client_guard
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("NM client not initialized"))?;

        // Remove any previous connection with the same name
        let conn_name = format!(
            "cattysend-hotspot-{}",
            &ssid[..std::cmp::min(8, ssid.len())]
        );
        let _ = client.delete_connection_by_name(&conn_name).await;

        // Create hotspot connection profile
        let conn_path = client
            .create_hotspot(ssid, psk, band, &self.config.interface)
            .await?;

        // 查找设备
        let device = client
            .find_wifi_device(Some(&self.config.interface))
            .await?
            .ok_or_else(|| anyhow::anyhow!("WiFi device {} not found", self.config.interface))?;

        // 激活连接
        let active_conn = client
            .activate_connection(&conn_path.as_ref(), &device)
            .await?;

        // 等待连接状态变为ACTIVATED（无需等待IP配置，shared模式自动使用10.42.0.1）
        client
            .wait_for_activation(&active_conn.as_ref(), Duration::from_secs(15))
            .await?;
        info!("Hotspot activated successfully");

        // 记录活动热点信息（用于清理）
        let mut hotspot = self.active_hotspot.lock().await;
        *hotspot = Some(ActiveHotspot {
            connection_name: conn_name,
            _connection_path: Some(conn_path.to_string()),
        });

        Ok(())
    }

    /// 使用 wpa_cli 创建 P2P 组 (备用方案)
    async fn create_p2p_group_wpa(&self, ssid: &str, psk: &str) -> anyhow::Result<()> {
        let output = Command::new("wpa_cli")
            .args([
                "-i",
                &self.config.interface,
                "p2p_group_add",
                &format!("persistent ssid={} passphrase={}", ssid, psk),
            ])
            .output()?;

        if !output.status.success() {
            let err = String::from_utf8_lossy(&output.stderr);
            return Err(anyhow::anyhow!("wpa_cli p2p_group_add failed: {}", err));
        }

        // 等待组创建完成
        tokio::time::sleep(Duration::from_secs(2)).await;

        // 记录活动热点
        let mut hotspot = self.active_hotspot.lock().await;
        *hotspot = Some(ActiveHotspot {
            connection_name: ssid.to_string(),
            _connection_path: None,
        });

        Ok(())
    }

    /// 停止 P2P 组
    pub async fn stop_group(&self) -> anyhow::Result<()> {
        debug!("Stopping P2P group/hotspot");

        *self.is_concurrent.lock().await = false;
        if let Ok(mut ip_guard) = self.hotspot_ip.lock() {
            *ip_guard = None;
        }

        // Ask linudrop-p2p-go supervisor to tear down P2P-GO and restore NetworkManager
        if std::path::Path::new("/run/linudrop-p2p-go").exists()
            && let Some(helper_path) = crate::wifi::find_p2p_helper()
        {
            let _ = tokio::process::Command::new("pkexec")
                .arg(&helper_path)
                .arg("stop")
                .arg(&self.config.interface)
                .output()
                .await;
            return Ok(());
        }

        let hotspot = self.active_hotspot.lock().await.take();

        if let Some(info) = hotspot {
            // 使用 NM D-Bus 删除连接
            if let Ok(()) = self.ensure_nm_client().await {
                let client_guard = self.nm_client.lock().await;
                if let Some(client) = client_guard.as_ref() {
                    let _ = client
                        .delete_connection_by_name(&info.connection_name)
                        .await;
                }
            }
        }

        // 也尝试 wpa_cli 停止（兼容性）
        let _ = Command::new("wpa_cli")
            .args(["-i", &self.config.interface, "p2p_group_remove", "*"])
            .output();

        Ok(())
    }

    /// 获取接口 MAC 地址
    pub fn get_mac_address(&self) -> anyhow::Result<String> {
        // 尝试从 sysfs 读取
        let path = format!("/sys/class/net/{}/address", self.config.interface);
        if let Ok(mac) = std::fs::read_to_string(&path) {
            return Ok(mac.trim().to_uppercase());
        }

        // 尝试读取 p2p 接口
        let p2p_path = format!("/sys/class/net/p2p-dev-{}/address", self.config.interface);
        if let Ok(mac) = std::fs::read_to_string(&p2p_path) {
            return Ok(mac.trim().to_uppercase());
        }

        // 返回默认 MAC
        Ok("02:00:00:00:00:00".to_string())
    }

    /// 获取热点的 IP 地址
    pub fn get_hotspot_ip(&self) -> anyhow::Result<String> {
        if let Ok(guard) = self.hotspot_ip.lock()
            && let Some(ref ip) = *guard
        {
            return Ok(ip.clone());
        }

        // 通常热点的 IP 是 10.42.0.1 (nmcli) 或 192.168.49.1 (wpa_supplicant)
        let output = Command::new("ip").args(["-o", "addr", "show"]).output()?;

        let stdout = String::from_utf8_lossy(&output.stdout);
        for line in stdout.lines() {
            if line.contains(&self.config.interface) && line.contains("inet ") {
                let parts: Vec<&str> = line.split_whitespace().collect();
                if let Some(pos) = parts.iter().position(|&s| s == "inet")
                    && let Some(ip) = parts
                        .get(pos + 1)
                        .and_then(|ip_cidr| ip_cidr.split('/').next())
                {
                    return Ok(ip.to_string());
                }
            }
        }

        // 返回默认 IP
        Ok("10.42.0.1".to_string())
    }

    fn read_p2p_go_state(port: i32, default_iface: &str) -> Option<ParsedP2pGoState> {
        let raw = std::fs::read_to_string("/run/linudrop-p2p-go/state.json").ok()?;
        let parsed = parse_p2p_go_state_json(&raw, port, default_iface)?;
        info!(
            "Using active P2P-GO: ssid={}, mac={}, freq={}, ip={}, concurrent={}",
            parsed.info.ssid,
            parsed.info.mac,
            parsed.info.freq.unwrap_or(2437),
            parsed.ip,
            parsed.concurrent
        );
        Some(parsed)
    }
}

pub(crate) fn parse_p2p_go_state_json(
    raw: &str,
    port: i32,
    default_iface: &str,
) -> Option<ParsedP2pGoState> {
    let val = serde_json::from_str::<serde_json::Value>(raw).ok()?;
    let ssid = val.get("ssid")?.as_str()?;
    let psk = val.get("psk")?.as_str()?;
    let mac = val.get("mac")?.as_str()?;
    let iface_name = val
        .get("iface")
        .and_then(serde_json::Value::as_str)
        .unwrap_or(default_iface);
    let freq = val
        .get("freq")
        .and_then(serde_json::Value::as_i64)
        .and_then(|f| i32::try_from(f).ok())
        .or_else(|| detect_interface_freq(iface_name))
        .unwrap_or(2437);
    let ip = val
        .get("ip")
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("192.168.49.1")
        .to_string();
    let concurrent = val
        .get("concurrent")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(true);

    Some(ParsedP2pGoState {
        info: P2pInfo::new(
            ssid.to_string(),
            psk.to_string(),
            mac.to_lowercase(),
            port,
        )
        .with_freq(freq),
        ip,
        concurrent,
    })
}

/// Detect the operating frequency (MHz) of a wireless interface via `iw dev <iface> info`
fn detect_interface_freq(iface: &str) -> Option<i32> {
    let output = Command::new("iw").args(["dev", iface, "info"]).output().ok()?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    for line in stdout.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("channel ") {
            if let Some(open) = trimmed.find('(')
                && let Some(mhz) = trimmed[open + 1..].split_whitespace().next()
                && let Ok(freq) = mhz.parse::<i32>()
            {
                return Some(freq);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_generate_credentials() {
        let sender = WiFiP2pSender::new("wlp1s0");
        let (ssid, psk) = sender.generate_credentials();

        assert!(ssid.starts_with("DIRECT-"));
        assert_eq!(ssid.len(), 15); // "DIRECT-" (7) + 8 chars
        assert_eq!(psk.len(), 8);
    }
}
