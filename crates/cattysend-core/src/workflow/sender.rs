//! 发送端工作流
//!
//! 高层 API 封装完整的发送流程:
//! 1. 创建 WiFi P2P 热点
//! 2. 启动 HTTP 传输服务器
//! 3. 通过 BLE 连接接收端并发送 P2P 信息
//! 4. 等待接收端连接和下载文件

use crate::ble::{BleClient, BleScanner, DiscoveredDevice, GattServer};
use crate::config::BrandId;
use crate::crypto::BleSecurityPersistent;
use crate::transfer::{FileEntry, TransferServer, TransferTask};
use crate::wifi::{P2pConfig, WiFiP2pSender};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use log::{info, warn};
use tokio::sync::mpsc;

/// 发送进度回调
pub trait SendProgressCallback: Send + Sync {
    /// 状态更新
    fn on_status(&self, status: &str);
    /// 进度更新
    fn on_progress(&self, sent: u64, total: u64);
    /// 发送完成
    fn on_complete(&self);
    /// 发送失败
    fn on_error(&self, error: &str);
}

/// 发送选项
pub struct SendOptions {
    /// WiFi 接口名称
    pub wifi_interface: String,
    /// 是否使用 5GHz
    pub use_5ghz: bool,
    /// 发送者名称
    pub sender_name: String,
}

impl Default for SendOptions {
    fn default() -> Self {
        Self {
            wifi_interface: crate::wifi::detect_default_wifi_interface(),
            use_5ghz: true,
            sender_name: hostname::get()
                .map(|h| h.to_string_lossy().to_string())
                .unwrap_or_else(|_| "linuDrop".to_string()),
        }
    }
}

/// 发送端工作流
pub struct Sender {
    options: SendOptions,
    wifi_sender: WiFiP2pSender,
    security: Arc<BleSecurityPersistent>,
}

impl Sender {
    pub fn new(options: SendOptions) -> anyhow::Result<Self> {
        let wifi_sender = WiFiP2pSender::with_config(P2pConfig {
            interface: options.wifi_interface.clone(),
            use_5ghz: options.use_5ghz,
            ..Default::default()
        });

        let security = Arc::new(BleSecurityPersistent::new()?);

        Ok(Self {
            options,
            wifi_sender,
            security,
        })
    }

    /// 发送文件到指定设备
    pub async fn send_to_device<C: SendProgressCallback>(
        &self,
        device: &DiscoveredDevice,
        files: Vec<PathBuf>,
        callback: &C,
    ) -> anyhow::Result<()> {
        callback.on_status("Preparing transfer...");

        // Prepare file entries
        let mut file_entries = Vec::new();
        let mut _total_size: u64 = 0;

        for path in &files {
            let metadata = tokio::fs::metadata(path).await?;
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| "unknown".to_string());
            let size = metadata.len();
            _total_size += size;

            let mime_type = mime_guess::from_path(path)
                .first()
                .map(|m| m.to_string())
                .unwrap_or_else(|| "application/octet-stream".to_string());

            file_entries.push(FileEntry {
                path: path.clone(),
                name,
                size,
                mime_type,
            });
        }

        callback.on_status("Preparing wireless environment...");

        let task_id = uuid::Uuid::new_v4().to_string();

        async fn refresh_target_device(target: &DiscoveredDevice, max_wait: Duration) -> DiscoveredDevice {
            match BleScanner::new().await {
                Ok(scanner) => {
                    match scanner.resolve_live_target(target, max_wait).await {
                        Ok(Some(fresh)) => {
                            info!("Refreshed live BLE target '{}' -> {}", fresh.name, fresh.address);
                            fresh
                        }
                        Ok(None) => {
                            warn!("Live BLE target refresh timed out/not found, keeping initial address {}", target.address);
                            target.clone()
                        }
                        Err(e) => {
                            warn!("Live BLE target refresh error ({:?}), keeping initial address {}", e, target.address);
                            target.clone()
                        }
                    }
                }
                Err(e) => {
                    warn!("Failed to create scanner for target refresh ({:?}), keeping initial address {}", e, target.address);
                    target.clone()
                }
            }
        }

        let mut target_device = refresh_target_device(device, Duration::from_millis(2500)).await;

        // Start BLE GattServer advertisement so receiver sees sender name/brand/id
        let mac_for_ble = self
            .wifi_sender
            .get_mac_address()
            .unwrap_or_else(|_| "02:00:00:00:00:00".to_string());
        let gatt_server = GattServer::new(
            mac_for_ble,
            self.options.sender_name.clone(),
            self.security.get_public_key().to_string(),
        )?
        .with_security(self.security.clone())
        .with_brand(BrandId::Xiaomi)
        .with_5ghz_support(self.options.use_5ghz);
        let sender_id = gatt_server.sender_id().to_string();
        let _gatt_handle = gatt_server.start().await?;

        let task = TransferTask {
            task_id: task_id.clone(),
            files: file_entries,
            sender_id: sender_id.clone(),
            sender_name: self.options.sender_name.clone(),
        };

        let mut server = TransferServer::new(task);
        let port = server.start_tls().await?;

        callback.on_status(&format!("Server listening on port {}", port));

        let p2p_info = self.wifi_sender.create_group(i32::from(port)).await?;

        if self.wifi_sender.is_concurrent().await {
            callback.on_status(&format!("Hotspot active (seamless): {}", p2p_info.ssid));
        } else {
            callback.on_status(&format!("Hotspot active: {}", p2p_info.ssid));
        }
        callback.on_status("Connecting to receiver via BLE...");

        let ble_client = match BleClient::new().await {
            Ok(c) => c.with_security(self.security.clone()),
            Err(e) => {
                let _ = self.wifi_sender.stop_group().await;
                return Err(e.into());
            }
        };

        let res = ble_client
            .connect_and_handshake(&target_device.address, &p2p_info, &sender_id)
            .await;

        let (_device_info, ble_device) = match res {
            Ok(r) => r,
            Err(first_err) => {
                log::warn!("First BLE handshake to {} failed ({}), running live BLE target re-scan...", target_device.address, first_err);
                callback.on_status("Re-scanning receiver via BLE...");
                target_device = refresh_target_device(&target_device, Duration::from_secs(3)).await;
                match ble_client
                    .connect_and_handshake(&target_device.address, &p2p_info, &sender_id)
                    .await
                {
                    Ok(r) => r,
                    Err(e) => {
                        let _ = self.wifi_sender.stop_group().await;
                        return Err(e.into());
                    }
                }
            }
        };

        callback.on_status("Waiting for receiver to connect...");

        let mut status_rx = server.subscribe_status_async().await;

        let timeout = std::time::Duration::from_secs(300);
        let result = tokio::time::timeout(timeout, async {
            loop {
                match status_rx.recv().await {
                    Ok(crate::transfer::TransferStatus::Completed) => {
                        callback.on_status("Transfer complete!");
                        return Ok(());
                    }
                    Ok(crate::transfer::TransferStatus::Rejected(reason)) => {
                        return Err(anyhow::anyhow!("Rejected by receiver: {}", reason));
                    }
                    Ok(crate::transfer::TransferStatus::Transferring { progress }) => {
                        let percent = (progress * 100.0) as u64;
                        callback.on_progress(percent, 100);
                    }
                    Ok(crate::transfer::TransferStatus::Failed(e)) => {
                        return Err(anyhow::anyhow!("Transfer failed: {}", e));
                    }
                    Err(e) => {
                        return Err(anyhow::anyhow!("Status channel error: {}", e));
                    }
                    _ => {}
                }
            }
        })
        .await;

        let _ = ble_device.disconnect().await;
        let _ = self.wifi_sender.stop_group().await;

        match result {
            Ok(Ok(())) => {
                callback.on_complete();
                Ok(())
            }
            Ok(Err(e)) => Err(e),
            Err(_) => Err(anyhow::anyhow!("Transfer timed out")),
        }
    }
}

/// 简化的发送回调实现
pub struct SimpleSendCallback {
    tx: mpsc::Sender<SendEvent>,
}

#[derive(Debug, Clone)]
pub enum SendEvent {
    Status(String),
    Progress { sent: u64, total: u64 },
    Complete,
    Error(String),
}

impl SimpleSendCallback {
    pub fn new() -> (Self, mpsc::Receiver<SendEvent>) {
        let (tx, rx) = mpsc::channel(32);
        (Self { tx }, rx)
    }
}

impl SendProgressCallback for SimpleSendCallback {
    fn on_status(&self, status: &str) {
        let _ = self.tx.try_send(SendEvent::Status(status.to_string()));
    }

    fn on_progress(&self, sent: u64, total: u64) {
        let _ = self.tx.try_send(SendEvent::Progress { sent, total });
    }

    fn on_complete(&self) {
        let _ = self.tx.try_send(SendEvent::Complete);
    }

    fn on_error(&self, error: &str) {
        let _ = self.tx.try_send(SendEvent::Error(error.to_string()));
    }
}
