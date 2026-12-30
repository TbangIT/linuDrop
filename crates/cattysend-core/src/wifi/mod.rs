//! WiFi P2P 模块
//!
//! 提供与 CatShare 兼容的 WiFi Direct 功能。
//!
//! # 模块
//!
//! - `nm_dbus`: NetworkManager D-Bus 客户端 (推荐)
//! - `p2p_sender`: P2P 热点创建（发送端）
//! - `p2p_receiver`: P2P 连接（接收端）
//!
//! # P2pInfo
//!
//! 核心数据结构，用于在 BLE 握手时交换 WiFi 连接信息。
//! 敏感字段（SSID、PSK、MAC）可以使用 AES-CTR 加密。

pub mod nm_dbus;
pub mod p2p_receiver;
pub mod p2p_sender;

#[cfg(test)]
mod tests;

pub use nm_dbus::NmClient;
pub use p2p_receiver::{P2pReceiverConfig, WiFiP2pReceiver};
pub use p2p_sender::{P2pConfig, WiFiP2pSender};

/// Information about a local Wi-Fi network interface
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct WifiInterfaceInfo {
    /// Kernel interface name (e.g. "wlp1s0", "wlan0")
    pub name: String,
    /// Hardware MAC address
    pub mac: String,
    /// Operational state ("up", "down", etc.)
    pub state: String,
}

/// List available physical Wi-Fi interfaces from `/sys/class/net`
pub fn list_wifi_interfaces() -> Vec<WifiInterfaceInfo> {
    let mut interfaces = Vec::new();
    let Ok(entries) = std::fs::read_dir("/sys/class/net") else {
        return interfaces;
    };

    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with("p2p-") || name.starts_with("linudrop") {
            continue;
        }
        let path = entry.path();
        if !path.join("wireless").exists() {
            continue;
        }
        let mac = std::fs::read_to_string(path.join("address"))
            .map(|s| s.trim().to_uppercase())
            .unwrap_or_default();
        let state = std::fs::read_to_string(path.join("operstate"))
            .map(|s| s.trim().to_string())
            .unwrap_or_else(|_| "unknown".to_string());

        interfaces.push(WifiInterfaceInfo { name, mac, state });
    }

    interfaces.sort_by(|a, b| {
        let a_up = a.state == "up";
        let b_up = b.state == "up";
        b_up.cmp(&a_up).then_with(|| a.name.cmp(&b.name))
    });
    interfaces
}

/// Detect the best default Wi-Fi interface on this machine
pub fn detect_default_wifi_interface() -> String {
    list_wifi_interfaces()
        .into_iter()
        .next()
        .map(|i| i.name)
        .unwrap_or_else(|| "wlan0".to_string())
}

/// Locate the privileged `linudrop-p2p-go` helper binary
pub(crate) fn find_p2p_helper() -> Option<std::path::PathBuf> {
    let sys = std::path::PathBuf::from("/usr/local/bin/linudrop-p2p-go");
    if sys.exists() {
        return Some(sys);
    }
    if let Some(home) = dirs::home_dir() {
        let p = home.join(".local/bin/linudrop-p2p-go");
        if p.exists() {
            return Some(p);
        }
    }
    None
}

/// 检查进程是否具有必要的权限
///
/// 返回 (has_nmcli, has_net_raw)
/// - has_nmcli: 系统中是否安装了 NetworkManager (nmcli)
/// - has_net_raw: 是否有 CAP_NET_RAW (用于 BLE 扫描)
pub fn check_capabilities() -> (bool, bool) {
    let mut has_nmcli = false;
    let mut has_net_raw = false;

    // 检查是否是 root
    unsafe {
        if libc::geteuid() == 0 {
            return (true, true);
        }
    }

    // 检查 CAP_NET_RAW (用于 BLE 扫描)
    if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
        for line in status.lines() {
            if line.starts_with("CapEff:")
                && let Some(hex) = line.split_whitespace().nth(1)
                && let Ok(caps) = u64::from_str_radix(hex, 16)
            {
                // CAP_NET_RAW = 13
                has_net_raw = (caps & (1 << 13)) != 0;
            }
        }
    }

    // 检查 nmcli 是否可用
    if let Ok(output) = std::process::Command::new("nmcli")
        .arg("--version")
        .output()
    {
        has_nmcli = output.status.success();
    }

    (has_nmcli, has_net_raw)
}

/// P2pInfo - 与 CatShare 的 P2pInfo 完全兼容
///
/// CatShare Kotlin 定义:
/// ```kotlin
/// data class P2pInfo(
///     val id: String?,
///     val ssid: String,
///     val psk: String,
///     val mac: String,
///     val port: Int,
///     val key: String? = null,
///     val catShare: Int? = null,
/// )
/// ```
///
/// # 字段
///
/// - `id`: 发送端 ID（可选）
/// - `ssid`: WiFi SSID（可加密）
/// - `psk`: WiFi 密码（可加密）
/// - `mac`: 发送端 MAC 地址（可加密）
/// - `port`: HTTPS 服务端口
/// - `key`: 发送端 ECDH 公钥（用于解密上述字段）
/// - `cat_share`: 协议版本号
#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct P2pInfo {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub ssid: String,
    pub psk: String,
    pub mac: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub freq: Option<i32>,
    pub port: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cat_share: Option<i32>,
}

impl P2pInfo {
    /// Create unencrypted P2pInfo
    pub fn new(ssid: String, psk: String, mac: String, port: i32) -> Self {
        Self {
            id: None,
            ssid,
            psk,
            mac,
            freq: None,
            port,
            key: None,
            cat_share: None,
        }
    }

    /// Create unencrypted P2pInfo with explicit Wi-Fi frequency (MHz)
    pub fn with_freq(mut self, freq: i32) -> Self {
        self.freq = Some(freq);
        self
    }

    /// Create encrypted P2pInfo for CatShare/Realme Share
    pub fn with_encryption(
        id: String,
        ssid_encrypted: String,
        psk_encrypted: String,
        mac_encrypted: String,
        port: i32,
        sender_public_key: String,
    ) -> Self {
        Self {
            id: Some(id),
            ssid: ssid_encrypted,
            psk: psk_encrypted,
            mac: mac_encrypted,
            freq: None,
            port,
            key: Some(sender_public_key),
            cat_share: None,
        }
    }

    /// 获取发送端的 HTTPS 地址
    pub fn get_server_url(&self, host_ip: &str) -> String {
        format!("https://{}:{}", host_ip, self.port)
    }
}
