//! D-Bus Session Service (`org.linudrop.Daemon`)
//!
//! Exposes linuDrop scanning, file sending, receiving, and network interface
//! configuration over the user session D-Bus for the GNOME Shell extension
//! and GTK4/Libadwaita UI.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use cattysend_core::ble::{DiscoveredDevice, ScanCallback};
use cattysend_core::wifi::{WifiInterfaceInfo, list_wifi_interfaces};
use cattysend_core::{
    AppSettings, BleScanner, BrandId, ReceiveEvent, ReceiveOptions, Receiver, SendEvent,
    SendOptions, Sender, SimpleReceiveCallback, SimpleSendCallback,
};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;
use zbus::{Connection, SignalContext, interface};

#[derive(Clone)]
pub struct DaemonSharedState {
    pub devices: Arc<Mutex<Vec<DiscoveredDevice>>>,
    pub active_task: Arc<Mutex<Option<tokio::task::JoinHandle<()>>>>,
    pub scan_task: Arc<Mutex<Option<tokio::task::JoinHandle<()>>>>,
    pub settings: Arc<Mutex<AppSettings>>,
    pub status: Arc<Mutex<(String, String, f64)>>,
    pub last_seen: Arc<Mutex<std::collections::HashMap<String, tokio::time::Instant>>>,
}

#[derive(Serialize)]
struct DbusDevice {
    id: String,
    name: String,
    brand: String,
    address: String,
    rssi: Option<i16>,
    supports_5ghz: bool,
}

impl From<&DiscoveredDevice> for DbusDevice {
    fn from(d: &DiscoveredDevice) -> Self {
        Self {
            id: if d.sender_id.is_empty() {
                d.address.clone()
            } else {
                d.sender_id.clone()
            },
            name: d.name.clone(),
            brand: d.brand.clone(),
            address: d.address.clone(),
            rssi: d.rssi,
            supports_5ghz: d.supports_5ghz,
        }
    }
}

#[derive(Serialize)]
struct SettingsPayload {
    device_name: String,
    brand_id: u8,
    supports_5ghz: bool,
    wifi_interface: String,
    download_dir: String,
    auto_accept: bool,
    available_interfaces: Vec<WifiInterfaceInfo>,
}

#[derive(Deserialize)]
struct SettingsUpdate {
    device_name: Option<String>,
    brand_id: Option<u8>,
    supports_5ghz: Option<bool>,
    wifi_interface: Option<String>,
    download_dir: Option<String>,
    auto_accept: Option<bool>,
}

pub struct LinuDropDbus {
    state: DaemonSharedState,
    conn: Connection,
}

impl LinuDropDbus {
    async fn emit_status(&self, state_str: &str, msg: &str, progress: f64) {
        *self.state.status.lock().await = (state_str.to_string(), msg.to_string(), progress);
        if let Ok(ctx) = SignalContext::new(&self.conn, "/org/linudrop/Daemon") {
            let _ = Self::status_changed(&ctx, state_str, msg, progress).await;
        }
    }
}

#[interface(name = "org.linudrop.Daemon")]
impl LinuDropDbus {
    /// Get current daemon state, human status message, and progress (0.0..=1.0)
    async fn get_status(&self) -> (String, String, f64) {
        self.state.status.lock().await.clone()
    }

    /// Get cached nearby devices as JSON
    async fn get_devices_json(&self) -> String {
        let devices = self.state.devices.lock().await;
        let list: Vec<DbusDevice> = devices.iter().map(DbusDevice::from).collect();
        serde_json::to_string(&list).unwrap_or_else(|_| "[]".to_string())
    }

    /// List available Wi-Fi interfaces as JSON
    async fn list_wifi_interfaces_json(&self) -> String {
        let ifaces = list_wifi_interfaces();
        serde_json::to_string(&ifaces).unwrap_or_else(|_| "[]".to_string())
    }

    /// Get current settings + available Wi-Fi interfaces as JSON
    async fn get_settings_json(&self) -> String {
        let s = self.state.settings.lock().await;
        let payload = SettingsPayload {
            device_name: s.device_name.clone(),
            brand_id: s.brand_id.id(),
            supports_5ghz: s.supports_5ghz,
            wifi_interface: s.wifi_interface.clone(),
            download_dir: s.download_dir.to_string_lossy().to_string(),
            auto_accept: s.auto_accept,
            available_interfaces: list_wifi_interfaces(),
        };
        serde_json::to_string(&payload).unwrap_or_else(|_| "{}".to_string())
    }

    /// Update and persist settings from JSON
    async fn update_settings_json(&self, json: String) -> bool {
        let Ok(update) = serde_json::from_str::<SettingsUpdate>(&json) else {
            return false;
        };
        let mut s = self.state.settings.lock().await;
        if let Some(name) = update.device_name {
            s.device_name = name;
        }
        if let Some(bid) = update.brand_id {
            let brand = BrandId::from_id(bid);
            if brand != BrandId::Unknown {
                s.brand_id = brand;
            }
        }
        if let Some(u5) = update.supports_5ghz {
            s.supports_5ghz = u5;
        }
        if let Some(iface) = update.wifi_interface {
            if !iface.trim().is_empty() {
                s.wifi_interface = iface.trim().to_string();
            }
        }
        if let Some(dir) = update.download_dir {
            if !dir.trim().is_empty() {
                s.download_dir = PathBuf::from(dir.trim());
            }
        }
        if let Some(aa) = update.auto_accept {
            s.auto_accept = aa;
        }
        s.save().is_ok()
    }

    /// Start scanning for nearby CatShare / Realme / OPPO / Xiaomi / iPhone oConnect devices
    async fn start_scan(&self, timeout_secs: u32) -> bool {
        if let Some(handle) = self.state.scan_task.lock().await.take() {
            handle.abort();
        }

        // Prune stale devices older than 15s before starting a fresh scan
        let stale_cutoff = Duration::from_secs(15);
        {
            let seen = self.state.last_seen.lock().await;
            let mut devs = self.state.devices.lock().await;
            devs.retain(|d| {
                seen.get(&d.address)
                    .map(|t| t.elapsed() < stale_cutoff)
                    .unwrap_or(false)
            });
            let mapped: Vec<DbusDevice> = devs.iter().map(DbusDevice::from).collect();
            let json = serde_json::to_string(&mapped).unwrap_or_else(|_| "[]".to_string());
            if let Ok(ctx) = SignalContext::new(&self.conn, "/org/linudrop/Daemon") {
                let _ = Self::devices_updated(&ctx, &json).await;
            }
        }

        self.emit_status("scanning", "Scanning for nearby devices...", 0.0)
            .await;

        let timeout = Duration::from_secs(if timeout_secs == 0 { 15 } else { timeout_secs as u64 });
        let devices = self.state.devices.clone();
        let last_seen = self.state.last_seen.clone();
        let status = self.state.status.clone();
        let conn = self.conn.clone();

        let handle = tokio::spawn(async move {
            let scan_started = tokio::time::Instant::now();
            match BleScanner::new().await {
                Ok(scanner) => {
                    struct DbusScanCallback {
                        devices: Arc<Mutex<Vec<DiscoveredDevice>>>,
                        last_seen: Arc<Mutex<std::collections::HashMap<String, tokio::time::Instant>>>,
                        conn: Connection,
                    }

                    #[async_trait]
                    impl ScanCallback for DbusScanCallback {
                        async fn on_device_found(&self, d: DiscoveredDevice) {
                            let now = tokio::time::Instant::now();
                            let json = {
                                let mut seen = self.last_seen.lock().await;
                                let mut list = self.devices.lock().await;
                                seen.insert(d.address.clone(), now);

                                fn same_logical_device(a: &DiscoveredDevice, b: &DiscoveredDevice) -> bool {
                                    a.address == b.address
                                        || (a.sender_id != "0000" && a.sender_id == b.sender_id)
                                        || (a.name != "<unknown>"
                                            && a.name == b.name
                                            && (a.brand == b.brand
                                                || a.brand == "Unknown"
                                                || b.brand == "Unknown"))
                                }

                                fn device_score(d: &DiscoveredDevice) -> u8 {
                                    (d.name != "<unknown>") as u8
                                        + (d.sender_id != "0000") as u8
                                        + (d.brand != "Unknown") as u8
                                }

                                // Replace or merge into an existing logical device without downgrading known brand/id
                                if let Some(existing) =
                                    list.iter_mut().find(|e| same_logical_device(e, &d))
                                {
                                    if device_score(&d) >= device_score(existing) {
                                        if existing.address != d.address {
                                            seen.remove(&existing.address);
                                        }
                                        *existing = d;
                                    } else {
                                        seen.insert(existing.address.clone(), now);
                                    }
                                } else {
                                    list.push(d);
                                }

                                // Strict deduplication pass across the whole list
                                let mut deduped: Vec<DiscoveredDevice> =
                                    Vec::with_capacity(list.len());
                                for item in list.drain(..) {
                                    if let Some(pos) =
                                        deduped.iter().position(|e| same_logical_device(e, &item))
                                    {
                                        if device_score(&item) >= device_score(&deduped[pos]) {
                                            if deduped[pos].address != item.address {
                                                seen.remove(&deduped[pos].address);
                                            }
                                            deduped[pos] = item;
                                        }
                                    } else {
                                        deduped.push(item);
                                    }
                                }
                                *list = deduped;

                                let mapped: Vec<DbusDevice> =
                                    list.iter().map(DbusDevice::from).collect();
                                serde_json::to_string(&mapped).unwrap_or_else(|_| "[]".to_string())
                            };
                            if let Ok(ctx) = SignalContext::new(&self.conn, "/org/linudrop/Daemon") {
                                let _ = LinuDropDbus::devices_updated(&ctx, &json).await;
                            }
                        }
                    }

                    let cb = Arc::new(DbusScanCallback {
                        devices: devices.clone(),
                        last_seen: last_seen.clone(),
                        conn: conn.clone(),
                    });
                    let _ = scanner.scan(timeout, Some(cb)).await;
                }
                Err(e) => {
                    tracing::error!("BLE scanner init failed: {}", e);
                }
            }

            // After scan ends, remove any device not seen during this scan
            {
                let seen = last_seen.lock().await;
                let mut list = devices.lock().await;
                let before = list.len();
                list.retain(|d| {
                    seen.get(&d.address)
                        .map(|t| *t >= scan_started)
                        .unwrap_or(false)
                });
                if list.len() != before {
                    let mapped: Vec<DbusDevice> = list.iter().map(DbusDevice::from).collect();
                    let json = serde_json::to_string(&mapped).unwrap_or_else(|_| "[]".to_string());
                    if let Ok(ctx) = SignalContext::new(&conn, "/org/linudrop/Daemon") {
                        let _ = LinuDropDbus::devices_updated(&ctx, &json).await;
                    }
                }
            }

            let cur_state = status.lock().await.0.clone();
            if cur_state == "scanning" {
                *status.lock().await = ("idle".to_string(), "Scan complete".to_string(), 0.0);
                if let Ok(ctx) = SignalContext::new(&conn, "/org/linudrop/Daemon") {
                    let _ = LinuDropDbus::status_changed(&ctx, "idle", "Scan complete", 0.0).await;
                }
            }
        });

        *self.state.scan_task.lock().await = Some(handle);
        true
    }

    async fn stop_scan(&self) -> bool {
        if let Some(handle) = self.state.scan_task.lock().await.take() {
            handle.abort();
        }
        self.emit_status("idle", "Idle", 0.0).await;
        true
    }

    /// Send local file paths to a discovered device by BLE address
    async fn send_files(&self, device_address: String, file_paths: Vec<String>) -> bool {
        if file_paths.is_empty() {
            return false;
        }

        if let Some(scan_handle) = self.state.scan_task.lock().await.take() {
            scan_handle.abort();
            tokio::time::sleep(Duration::from_millis(150)).await;
        }

        let devices = self.state.devices.lock().await;
        let device_opt = devices
            .iter()
            .find(|d| d.address.eq_ignore_ascii_case(&device_address))
            .cloned()
            .or_else(|| {
                if devices.len() == 1 {
                    devices.first().cloned()
                } else {
                    None
                }
            });
        drop(devices);

        let Some(device) = device_opt else {
            self.emit_status("error", "Device not found in recent scan", 0.0)
                .await;
            return false;
        };

        let files: Vec<PathBuf> = file_paths.into_iter().map(PathBuf::from).collect();
        let settings = self.state.settings.lock().await;
        let options = SendOptions {
            wifi_interface: settings.wifi_interface.clone(),
            use_5ghz: settings.supports_5ghz,
            sender_name: settings.device_name.clone(),
        };
        drop(settings);

        let conn = self.conn.clone();
        let status_arc = self.state.status.clone();
        self.emit_status("sending", &format!("Preparing transfer to {}...", device.name), 0.0)
            .await;

        let handle = tokio::spawn(async move {
            let (callback, mut event_rx) = SimpleSendCallback::new();
            let conn_ev = conn.clone();
            let status_ev = status_arc.clone();

            tokio::spawn(async move {
                while let Some(ev) = event_rx.recv().await {
                    let ctx = SignalContext::new(&conn_ev, "/org/linudrop/Daemon").ok();
                    match ev {
                        SendEvent::Status(msg) => {
                            *status_ev.lock().await = ("sending".to_string(), msg.clone(), 0.0);
                            if let Some(c) = ctx {
                                let _ = LinuDropDbus::status_changed(&c, "sending", &msg, 0.0).await;
                            }
                        }
                        SendEvent::Progress { sent, total } => {
                            let p = if total > 0 { sent as f64 / total as f64 } else { 0.0 };
                            *status_ev.lock().await = ("sending".to_string(), "Transferring...".to_string(), p);
                            if let Some(c) = ctx {
                                let _ = LinuDropDbus::status_changed(&c, "sending", "Transferring...", p).await;
                            }
                        }
                        SendEvent::Complete => {
                            *status_ev.lock().await = ("idle".to_string(), "Transfer complete".to_string(), 1.0);
                            if let Some(c) = ctx {
                                let _ = LinuDropDbus::status_changed(&c, "idle", "Transfer complete", 1.0).await;
                                let _ = LinuDropDbus::transfer_finished(&c, true, "Transfer complete").await;
                            }
                        }
                        SendEvent::Error(e) => {
                            *status_ev.lock().await = ("idle".to_string(), e.clone(), 0.0);
                            if let Some(c) = ctx {
                                let _ = LinuDropDbus::status_changed(&c, "idle", &e, 0.0).await;
                                let _ = LinuDropDbus::transfer_finished(&c, false, &e).await;
                            }
                        }
                    }
                }
            });

            match Sender::new(options) {
                Ok(sender) => {
                    if let Err(e) = sender.send_to_device(&device, files, &callback).await {
                        let msg = format!("Send failed: {}", e);
                        *status_arc.lock().await = ("idle".to_string(), msg.clone(), 0.0);
                        if let Ok(ctx) = SignalContext::new(&conn, "/org/linudrop/Daemon") {
                            let _ = LinuDropDbus::status_changed(&ctx, "idle", &msg, 0.0).await;
                            let _ = LinuDropDbus::transfer_finished(&ctx, false, &msg).await;
                        }
                    }
                }
                Err(e) => {
                    let msg = format!("Sender init failed: {}", e);
                    *status_arc.lock().await = ("idle".to_string(), msg.clone(), 0.0);
                    if let Ok(ctx) = SignalContext::new(&conn, "/org/linudrop/Daemon") {
                        let _ = LinuDropDbus::status_changed(&ctx, "idle", &msg, 0.0).await;
                        let _ = LinuDropDbus::transfer_finished(&ctx, false, &msg).await;
                    }
                }
            }
        });

        *self.state.active_task.lock().await = Some(handle);
        true
    }

    /// Start listening in receive mode
    async fn start_receive(&self) -> bool {
        if let Some(scan_handle) = self.state.scan_task.lock().await.take() {
            scan_handle.abort();
            tokio::time::sleep(Duration::from_millis(150)).await;
        }

        if let Some(handle) = self.state.active_task.lock().await.take() {
            handle.abort();
        }

        let settings = self.state.settings.lock().await;
        let options = ReceiveOptions {
            device_name: settings.device_name.clone(),
            brand_id: settings.brand_id,
            supports_5ghz: settings.supports_5ghz,
            wifi_interface: settings.wifi_interface.clone(),
            output_dir: settings.download_dir.clone(),
            auto_accept: settings.auto_accept,
        };
        drop(settings);

        let conn = self.conn.clone();
        let status_arc = self.state.status.clone();
        self.emit_status("receiving", "Ready to receive files...", 0.0)
            .await;

        let handle = tokio::spawn(async move {
            let (callback, mut event_rx) = SimpleReceiveCallback::new(true);
            let conn_ev = conn.clone();
            let status_ev = status_arc.clone();

            tokio::spawn(async move {
                while let Some(ev) = event_rx.recv().await {
                    let ctx = SignalContext::new(&conn_ev, "/org/linudrop/Daemon").ok();
                    match ev {
                        ReceiveEvent::Status(msg) => {
                            *status_ev.lock().await = ("receiving".to_string(), msg.clone(), 0.0);
                            if let Some(c) = ctx {
                                let _ = LinuDropDbus::status_changed(&c, "receiving", &msg, 0.0).await;
                            }
                        }
                        ReceiveEvent::Progress { received, total } => {
                            let p = if total > 0 { received as f64 / total as f64 } else { 0.0 };
                            *status_ev.lock().await = ("receiving".to_string(), "Receiving...".to_string(), p);
                            if let Some(c) = ctx {
                                let _ = LinuDropDbus::status_changed(&c, "receiving", "Receiving...", p).await;
                            }
                        }
                        ReceiveEvent::Complete(files) => {
                            let msg = format!("Received {} file(s)", files.len());
                            *status_ev.lock().await = ("idle".to_string(), msg.clone(), 1.0);
                            if let Some(c) = ctx {
                                let _ = LinuDropDbus::status_changed(&c, "idle", &msg, 1.0).await;
                                let _ = LinuDropDbus::transfer_finished(&c, true, &msg).await;
                            }
                        }
                        ReceiveEvent::Error(e) => {
                            *status_ev.lock().await = ("idle".to_string(), e.clone(), 0.0);
                            if let Some(c) = ctx {
                                let _ = LinuDropDbus::status_changed(&c, "idle", &e, 0.0).await;
                                let _ = LinuDropDbus::transfer_finished(&c, false, &e).await;
                            }
                        }
                        _ => {}
                    }
                }
            });

            match Receiver::new(options) {
                Ok(receiver) => {
                    if let Err(e) = receiver.start(&callback).await {
                        let msg = format!("Receive failed: {}", e);
                        *status_arc.lock().await = ("idle".to_string(), msg.clone(), 0.0);
                        if let Ok(ctx) = SignalContext::new(&conn, "/org/linudrop/Daemon") {
                            let _ = LinuDropDbus::status_changed(&ctx, "idle", &msg, 0.0).await;
                            let _ = LinuDropDbus::transfer_finished(&ctx, false, &msg).await;
                        }
                    }
                }
                Err(e) => {
                    let msg = format!("Receiver init failed: {}", e);
                    *status_arc.lock().await = ("idle".to_string(), msg.clone(), 0.0);
                    if let Ok(ctx) = SignalContext::new(&conn, "/org/linudrop/Daemon") {
                        let _ = LinuDropDbus::status_changed(&ctx, "idle", &msg, 0.0).await;
                        let _ = LinuDropDbus::transfer_finished(&ctx, false, &msg).await;
                    }
                }
            }
        });

        *self.state.active_task.lock().await = Some(handle);
        true
    }

    async fn stop_transfer(&self) -> bool {
        if let Some(handle) = self.state.active_task.lock().await.take() {
            handle.abort();
        }
        let go_active = std::path::Path::new("/run/linudrop-p2p-go").exists();
        let client_active = std::path::Path::new("/run/linudrop-p2p-client").exists();
        if go_active || client_active {
            let iface = self.state.settings.lock().await.wifi_interface.clone();
            let helper = if std::path::Path::new("/usr/local/bin/linudrop-p2p-go").exists() {
                PathBuf::from("/usr/local/bin/linudrop-p2p-go")
            } else if let Some(p) = std::env::var_os("HOME")
                .map(|h| PathBuf::from(h).join(".local/bin/linudrop-p2p-go"))
                .filter(|p| p.exists())
            {
                p
            } else {
                PathBuf::from("linudrop-p2p-go")
            };
            if go_active {
                let _ = tokio::process::Command::new("pkexec")
                    .arg(&helper)
                    .args(["stop", &iface])
                    .output()
                    .await;
            }
            if client_active {
                let _ = tokio::process::Command::new("pkexec")
                    .arg(&helper)
                    .args(["client-stop", &iface])
                    .output()
                    .await;
            }
        }
        self.emit_status("idle", "Idle", 0.0).await;
        true
    }

    #[zbus(signal)]
    async fn devices_updated(ctx: &SignalContext<'_>, devices_json: &str) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn status_changed(
        ctx: &SignalContext<'_>,
        state: &str,
        message: &str,
        progress: f64,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn transfer_finished(
        ctx: &SignalContext<'_>,
        success: bool,
        message: &str,
    ) -> zbus::Result<()>;
}

pub async fn start_dbus_service(shared: DaemonSharedState) -> anyhow::Result<Connection> {
    let conn = zbus::ConnectionBuilder::session()?
        .name("org.linudrop.Daemon")?
        .build()
        .await?;

    let iface = LinuDropDbus {
        state: shared,
        conn: conn.clone(),
    };
    conn.object_server().at("/org/linudrop/Daemon", iface).await?;
    tracing::info!("D-Bus session service registered: org.linudrop.Daemon");
    Ok(conn)
}
