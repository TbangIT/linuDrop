//! WiFi P2P 接收端 (Client)
//!
//! 连接到发送端创建的 P2P 热点。
//!
//! # 连接策略（优先级从高到低）
//!
//! 1. **NmClient D-Bus**: 使用 NetworkManager 原生 D-Bus 接口
//! 2. **普通 WiFi 连接**: 退回到简单命令行（仅作为备用）
//!
//! # 注意事项
//!
//! - 连接后自动获取 DHCP 分配的 IP 地址
//! - 断开时会清理相关网络配置

use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use log::{debug, info, warn};
use tokio::sync::Mutex;

use crate::wifi::P2pInfo;
use crate::wifi::nm_dbus::NmClient;

/// WiFi P2P 接收端配置
#[derive(Debug, Clone)]
pub struct P2pReceiverConfig {
    /// 主 WiFi 接口名（如 wlan0）
    pub main_interface: String,
    /// P2P 设备接口名（如 p2p-dev-wlan0）
    pub p2p_device: Option<String>,
    /// 是否优先保持原有 WiFi 连接
    pub preserve_wifi: bool,
}

impl Default for P2pReceiverConfig {
    fn default() -> Self {
        Self {
            main_interface: "wlp1s0".to_string(),
            p2p_device: None,
            preserve_wifi: true,
        }
    }
}

/// 活动连接状态
struct ActiveConnection {
    connection_name: String,
    _connection_path: Option<String>,
    used_p2p_mode: bool,
    used_helper_client: bool,
    active_iface: String,
    peer_ip: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ParsedP2pClientState {
    pub iface: String,
    pub ssid: String,
    pub local_ip: String,
    pub peer_ip: Option<String>,
    pub freq: Option<i32>,
    pub concurrent: bool,
}

/// WiFi P2P 接收端
pub struct WiFiP2pReceiver {
    config: P2pReceiverConfig,
    nm_client: Arc<Mutex<Option<NmClient>>>,
    active_connection: Arc<Mutex<Option<ActiveConnection>>>,
    current_interface: String,
}

impl WiFiP2pReceiver {
    pub fn new(interface: &str) -> Self {
        Self {
            config: P2pReceiverConfig {
                main_interface: interface.to_string(),
                ..Default::default()
            },
            nm_client: Arc::new(Mutex::new(None)),
            active_connection: Arc::new(Mutex::new(None)),
            current_interface: interface.to_string(),
        }
    }

    pub fn with_config(config: P2pReceiverConfig) -> Self {
        let current_interface = config.main_interface.clone();
        Self {
            config,
            nm_client: Arc::new(Mutex::new(None)),
            active_connection: Arc::new(Mutex::new(None)),
            current_interface,
        }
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

    /// 连接到 P2P 热点
    ///
    /// 返回分配的 IP 地址
    pub async fn connect(&mut self, info: &P2pInfo) -> anyhow::Result<String> {
        info!(
            "Connecting to WiFi Direct: ssid='{}', preserve_wifi={}",
            info.ssid, self.config.preserve_wifi
        );

        // 1. 优先尝试 linudrop-p2p-go client-start 并发虚拟接口 (保持原有 Wi-Fi 连接)
        if self.config.preserve_wifi
            && let Some(helper_path) = crate::wifi::find_p2p_helper()
        {
            match self.connect_concurrent_helper(info, &helper_path).await {
                Ok(ip) => {
                    info!(
                        "Connected via concurrent virtual station ({}), IP: {}",
                        self.current_interface, ip
                    );
                    return Ok(ip);
                }
                Err(e) => {
                    warn!(
                        "Concurrent virtual Wi-Fi client failed ({}), falling back to NetworkManager",
                        e
                    );
                }
            }
        }

        self.current_interface.clone_from(&self.config.main_interface);

        // 2. 尝试使用 NmClient D-Bus
        match self.connect_nm_dbus(info).await {
            Ok(ip) => {
                info!("Connected via NetworkManager D-Bus, IP: {}", ip);
                return Ok(ip);
            }
            Err(e) => {
                warn!("NM D-Bus connection failed: {}, trying fallback", e);
            }
        }

        // 3. 退回到简单的 nmcli 命令
        self.connect_nmcli_fallback(info).await
    }

    /// 使用特权助手创建并发虚拟 STA 接口 (linudrop0) 连接发送端热点
    async fn connect_concurrent_helper(
        &mut self,
        info: &P2pInfo,
        helper_path: &std::path::Path,
    ) -> anyhow::Result<String> {
        let ready_path = std::path::Path::new("/run/linudrop-p2p-client/ready");
        let pre_existing_mtime = std::fs::metadata(ready_path)
            .and_then(|m| m.modified())
            .ok();

        let freq_arg = info.freq.unwrap_or(0).to_string();
        info!(
            "Starting concurrent P2P client via pkexec ({:?}, iface={}, ssid={}, freq={})...",
            helper_path, self.config.main_interface, info.ssid, freq_arg
        );

        let mut child = tokio::process::Command::new("pkexec")
            .arg(helper_path)
            .arg("client-start")
            .arg(&self.config.main_interface)
            .arg(&info.ssid)
            .arg(&info.psk)
            .arg(&freq_arg)
            .spawn()?;

        let deadline = tokio::time::Instant::now() + Duration::from_secs(25);
        while tokio::time::Instant::now() < deadline {
            let is_fresh_ready = if let Ok(meta) = std::fs::metadata(ready_path) {
                match (pre_existing_mtime, meta.modified().ok()) {
                    (Some(old), Some(cur)) => cur != old,
                    (Some(_), None) => false,
                    (None, _) => true,
                }
            } else {
                false
            };

            if is_fresh_ready
                && let Ok(raw) = std::fs::read_to_string("/run/linudrop-p2p-client/state.json")
                && let Some(parsed) = parse_p2p_client_state_json(&raw, &info.ssid)
            {
                tokio::spawn(async move {
                    let _ = child.wait().await;
                });

                self.current_interface.clone_from(&parsed.iface);
                let mut active = self.active_connection.lock().await;
                *active = Some(ActiveConnection {
                    connection_name: info.ssid.clone(),
                    _connection_path: None,
                    used_p2p_mode: parsed.concurrent,
                    used_helper_client: true,
                    active_iface: parsed.iface,
                    peer_ip: parsed.peer_ip,
                });
                return Ok(parsed.local_ip);
            }

            if let Ok(Some(status)) = child.try_wait() {
                let err_detail = std::fs::read_to_string("/run/linudrop-p2p-client/error.log")
                    .ok()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty());
                if let Some(detail) = err_detail {
                    return Err(anyhow::anyhow!(
                        "linudrop-p2p-go client-start exited with {}: {}",
                        status,
                        detail
                    ));
                }
                return Err(anyhow::anyhow!(
                    "linudrop-p2p-go client-start exited with {}",
                    status
                ));
            }

            tokio::time::sleep(Duration::from_millis(200)).await;
        }

        let _ = child.start_kill();
        let _ = tokio::process::Command::new("pkexec")
            .arg(helper_path)
            .arg("client-stop")
            .arg(&self.config.main_interface)
            .output()
            .await;

        Err(anyhow::anyhow!(
            "Timed out waiting for concurrent P2P client readiness"
        ))
    }

    /// 使用 NmClient D-Bus 连接
    async fn connect_nm_dbus(&self, info: &P2pInfo) -> anyhow::Result<String> {
        self.ensure_nm_client().await?;

        let client_guard = self.nm_client.lock().await;
        let client = client_guard
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("NM client not initialized"))?;

        let conn_name = format!(
            "cattysend-wifi-{}",
            &info.ssid[..std::cmp::min(8, info.ssid.len())]
        );

        // 删除可能存在的旧连接
        let _ = client.delete_connection_by_name(&conn_name).await;

        // 触发 WiFi 扫描
        if let Some(device) = client
            .find_wifi_device(Some(&self.config.main_interface))
            .await?
        {
            let _ = client.request_wifi_scan(&device).await;
            tokio::time::sleep(Duration::from_secs(2)).await;
        }

        // 创建连接
        let conn_path = client
            .create_wifi_connection(&info.ssid, &info.psk, Some(&self.config.main_interface))
            .await?;

        // 查找设备
        let device = client
            .find_wifi_device(Some(&self.config.main_interface))
            .await?
            .ok_or_else(|| {
                anyhow::anyhow!("WiFi device {} not found", self.config.main_interface)
            })?;

        let active_conn = client
            .activate_connection(&conn_path.as_ref(), &device)
            .await?;

        // 等待 IP 分配
        let ip = client
            .wait_for_ip(&active_conn.as_ref(), Duration::from_secs(20))
            .await?;

        // 记录活动连接
        let mut active = self.active_connection.lock().await;
        *active = Some(ActiveConnection {
            connection_name: conn_name,
            _connection_path: Some(conn_path.to_string()),
            used_p2p_mode: false,
            used_helper_client: false,
            active_iface: self.config.main_interface.clone(),
            peer_ip: None,
        });

        Ok(ip)
    }

    /// 使用 nmcli 命令行连接（备用）
    async fn connect_nmcli_fallback(&self, info: &P2pInfo) -> anyhow::Result<String> {
        debug!("Connecting via nmcli fallback");

        // 触发扫描
        let _ = Command::new("nmcli")
            .args([
                "device",
                "wifi",
                "rescan",
                "ifname",
                &self.config.main_interface,
            ])
            .output();

        tokio::time::sleep(Duration::from_secs(2)).await;

        // 尝试连接
        let output = Command::new("nmcli")
            .args([
                "device",
                "wifi",
                "connect",
                &info.ssid,
                "password",
                &info.psk,
                "ifname",
                &self.config.main_interface,
            ])
            .output()?;

        if !output.status.success() {
            let err = String::from_utf8_lossy(&output.stderr);
            return Err(anyhow::anyhow!("nmcli connection failed: {}", err));
        }

        // 记录活动连接
        let mut active = self.active_connection.lock().await;
        *active = Some(ActiveConnection {
            connection_name: info.ssid.clone(),
            _connection_path: None,
            used_p2p_mode: false,
            used_helper_client: false,
            active_iface: self.config.main_interface.clone(),
            peer_ip: None,
        });

        // 等待并获取 IP
        tokio::time::sleep(Duration::from_secs(2)).await;
        self.get_interface_ip(&self.config.main_interface)
    }

    /// 断开连接并清理
    pub async fn disconnect(&mut self) -> anyhow::Result<()> {
        info!("Disconnecting WiFi P2P connection");

        let active = self.active_connection.lock().await.take();
        self.current_interface.clone_from(&self.config.main_interface);

        let used_helper = active
            .as_ref()
            .is_some_and(|c| c.used_helper_client);

        if (used_helper || std::path::Path::new("/run/linudrop-p2p-client").exists())
            && let Some(helper_path) = crate::wifi::find_p2p_helper()
        {
            let _ = tokio::process::Command::new("pkexec")
                .arg(&helper_path)
                .arg("client-stop")
                .arg(&self.config.main_interface)
                .output()
                .await;
        }

        if let Some(conn) = active
            && !conn.used_helper_client
        {
            // 尝试使用 NM D-Bus 删除
            if let Ok(()) = self.ensure_nm_client().await {
                let client_guard = self.nm_client.lock().await;
                if let Some(client) = client_guard.as_ref() {
                    let _ = client
                        .delete_connection_by_name(&conn.connection_name)
                        .await;
                }
            }

            // 也尝试 nmcli 删除（备用）
            let _ = Command::new("nmcli")
                .args(["connection", "delete", &conn.connection_name])
                .output();
        }

        Ok(())
    }

    /// 获取接口 IP 地址
    fn get_interface_ip(&self, interface: &str) -> anyhow::Result<String> {
        let output = Command::new("ip")
            .args(["-o", "addr", "show", interface])
            .output()?;

        let stdout = String::from_utf8(output.stdout)?;
        for line in stdout.lines() {
            if line.contains("inet ") {
                let parts: Vec<&str> = line.split_whitespace().collect();
                if let Some(pos) = parts.iter().position(|&s| s == "inet")
                    && let Some(ip) = parts
                        .get(pos + 1)
                        .and_then(|ip_range| ip_range.split('/').next())
                {
                    return Ok(ip.to_string());
                }
            }
        }
        Err(anyhow::anyhow!(
            "Could not find IP address for {}",
            interface
        ))
    }

    /// 检查是否已连接
    pub async fn is_connected(&self) -> bool {
        let active = self.active_connection.lock().await;
        active.is_some()
    }

    /// 获取当前使用的接口名
    pub fn active_interface(&self) -> &str {
        &self.current_interface
    }

    /// 获取当前活动接口名称（异步安全）
    pub async fn active_interface_name(&self) -> String {
        let active = self.active_connection.lock().await;
        active
            .as_ref()
            .map_or_else(|| self.current_interface.clone(), |a| a.active_iface.clone())
    }

    /// 获取对端（发送端 / P2P-GO）IP 地址（若由并发客户端状态上报）
    pub async fn peer_ip(&self) -> Option<String> {
        let active = self.active_connection.lock().await;
        active.as_ref().and_then(|a| a.peer_ip.clone())
    }

    /// 原有 WiFi 是否保持连接
    pub async fn is_dual_connected(&self) -> bool {
        let active = self.active_connection.lock().await;
        active.as_ref().is_some_and(|a| a.used_p2p_mode)
    }
}

pub(crate) fn parse_p2p_client_state_json(
    raw: &str,
    expected_ssid: &str,
) -> Option<ParsedP2pClientState> {
    let val = serde_json::from_str::<serde_json::Value>(raw).ok()?;
    let ssid = val.get("ssid")?.as_str()?;
    if ssid != expected_ssid {
        return None;
    }
    let local_ip = val
        .get("local_ip")
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.is_empty())?
        .to_string();
    let iface = val
        .get("iface")
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("linudrop0")
        .to_string();
    let peer_ip = val
        .get("peer_ip")
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let freq = val
        .get("freq")
        .and_then(serde_json::Value::as_i64)
        .and_then(|f| i32::try_from(f).ok());
    let concurrent = val
        .get("concurrent")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(true);

    Some(ParsedP2pClientState {
        iface,
        ssid: ssid.to_string(),
        local_ip,
        peer_ip,
        freq,
        concurrent,
    })
}

impl Drop for WiFiP2pReceiver {
    fn drop(&mut self) {
        if let Ok(active) = self.active_connection.try_lock()
            && let Some(conn) = active.as_ref()
        {
            if conn.used_helper_client {
                if let Some(helper_path) = crate::wifi::find_p2p_helper() {
                    let _ = Command::new("pkexec")
                        .arg(&helper_path)
                        .arg("client-stop")
                        .arg(&self.config.main_interface)
                        .output();
                }
            } else {
                let _ = Command::new("nmcli")
                    .args(["connection", "delete", &conn.connection_name])
                    .output();
            }
        }
    }
}
