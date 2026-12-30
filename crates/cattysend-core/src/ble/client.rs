//! BLE Client - connects to receiver's GATT Server over BlueZ (`bluer`)
//!
//! 1. Connects to target BLE device via `bluer`
//! 2. Reads `STATUS_CHAR_UUID` to obtain `DeviceInfo` (and receiver's ECDH public key)
//! 3. Derives ECDH + HKDF session key
//! 4. Encrypts `P2pInfo` (SSID, PSK, MAC) and writes to `P2P_CHAR_UUID`

use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

use bluer::gatt::remote::{Characteristic, CharacteristicWriteRequest};
use bluer::{Adapter, Address, Session};
use log::{debug, info, warn};
use tokio::time;
use uuid::Uuid;

use crate::ble::{DeviceInfo, MAIN_SERVICE_UUID, P2P_CHAR_UUID, STATUS_CHAR_UUID};
use crate::crypto::{BleSecurity, BleSecurityPersistent};
use crate::wifi::P2pInfo;

#[derive(Debug, thiserror::Error)]
pub enum BleClientError {
    #[error("No Bluetooth adapters found")]
    NoAdapter,

    #[error("Device not found")]
    DeviceNotFound,

    #[error("Service not found: {0}")]
    ServiceNotFound(Uuid),

    #[error("Characteristic not found: {0}")]
    CharacteristicNotFound(Uuid),

    #[error("Connection failed: {0}")]
    ConnectionFailed(String),

    #[error("BlueZ error: {0}")]
    BluerError(#[from] bluer::Error),

    #[error("Protocol error: {0}")]
    ProtocolError(String),
}

pub struct BleClient {
    _session: Session,
    adapter: Adapter,
    security: Option<Arc<BleSecurityPersistent>>,
}

impl BleClient {
    pub async fn new() -> Result<Self, BleClientError> {
        let session = Session::new().await?;
        let adapter = session.default_adapter().await?;
        adapter.set_powered(true).await?;

        Ok(Self {
            _session: session,
            adapter,
            security: None,
        })
    }

    /// Set persistent security context so sender identity stays consistent
    pub fn with_security(mut self, security: Arc<BleSecurityPersistent>) -> Self {
        self.security = Some(security);
        self
    }

    /// Connect to receiver GATT server and perform P2P handshake.
    /// Returns `(DeviceInfo, bluer::Device)` so the caller can keep the BLE link alive during transfer.
    pub async fn connect_and_handshake(
        &self,
        device_address: &str,
        p2p_info: &P2pInfo,
        sender_id: &str,
    ) -> Result<(DeviceInfo, bluer::Device), BleClientError> {
        let addr = Address::from_str(device_address)
            .map_err(|e| BleClientError::ConnectionFailed(format!("Invalid address: {}", e)))?;
        let device = self.adapter.device(addr)?;

        info!("Connecting to BLE device via bluer with 6s timeout: {}", device_address);
        let connected = device.is_connected().await.unwrap_or(false);
        if !connected {
            let timeout_dur = Duration::from_secs(6);
            let first_attempt = match time::timeout(timeout_dur, device.connect()).await {
                Ok(Ok(())) => Ok(()),
                Ok(Err(e)) => Err(BleClientError::BluerError(e)),
                Err(_) => {
                    let _ = device.disconnect().await;
                    Err(BleClientError::ConnectionFailed(format!(
                        "BLE connect timed out after {}s",
                        timeout_dur.as_secs()
                    )))
                }
            };
            if let Err(first_err) = first_attempt {
                warn!(
                    "Initial BLE connect to {} failed ({}), cleaning stale unpaired BLE links and retrying...",
                    device_address, first_err
                );
                if let Ok(addrs) = self.adapter.device_addresses().await {
                    for other_addr in addrs {
                        if other_addr != addr
                            && let Ok(other_dev) = self.adapter.device(other_addr)
                        {
                            let is_conn = other_dev.is_connected().await.unwrap_or(false);
                            let is_paired = other_dev.is_paired().await.unwrap_or(true);
                            let is_trusted = other_dev.is_trusted().await.unwrap_or(true);
                            if is_conn && !is_paired && !is_trusted {
                                let _ = other_dev.disconnect().await;
                            }
                        }
                    }
                }
                time::sleep(Duration::from_millis(400)).await;
                match time::timeout(timeout_dur, device.connect()).await {
                    Ok(Ok(())) => {}
                    Ok(Err(e)) => return Err(BleClientError::BluerError(e)),
                    Err(_) => {
                        let _ = device.disconnect().await;
                        return Err(BleClientError::ConnectionFailed(format!(
                            "BLE connect timed out after {}s",
                            timeout_dur.as_secs()
                        )));
                    }
                }
            }
        }

        // Wait for BlueZ GATT service resolution with bounded timeout
        let resolve_res = time::timeout(Duration::from_secs(6), async {
            for _ in 0..30 {
                if device.is_services_resolved().await.unwrap_or(false) {
                    return Ok(());
                }
                time::sleep(Duration::from_millis(200)).await;
            }
            Err(BleClientError::ConnectionFailed("GATT services resolution timed out".into()))
        }).await;

        match resolve_res {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                let _ = device.disconnect().await;
                return Err(e);
            }
            Err(_) => {
                let _ = device.disconnect().await;
                return Err(BleClientError::ConnectionFailed("GATT services resolution timed out".into()));
            }
        }

        let status_char = self.find_characteristic(&device, STATUS_CHAR_UUID).await?;
        if let Ok(flags) = status_char.flags().await {
            info!("STATUS_CHAR flags: {:?}", flags);
            if flags.notify || flags.indicate {
                match status_char.notify().await {
                    Ok(_stream) => info!("Subscribed to STATUS_CHAR notifications"),
                    Err(e) => debug!("STATUS_CHAR notify subscribe skipped: {}", e),
                }
            }
        }

        let status_read_fut = status_char.read();
        let status_data = match time::timeout(Duration::from_secs(6), status_read_fut).await {
            Ok(Ok(data)) => data,
            Ok(Err(e)) => {
                let _ = device.disconnect().await;
                return Err(BleClientError::BluerError(e));
            }
            Err(_) => {
                let _ = device.disconnect().await;
                return Err(BleClientError::ConnectionFailed("GATT read STATUS_CHAR timed out".into()));
            }
        };

        let raw_status = String::from_utf8_lossy(&status_data);
        info!("Raw Remote DeviceInfo JSON: {}", raw_status);

        let device_info: DeviceInfo = serde_json::from_slice(&status_data)
            .map_err(|e| BleClientError::ProtocolError(format!("Invalid DeviceInfo: {}", e)))?;

        debug!(
            "Remote DeviceInfo: state={}, mac={}, cat_share={:?}",
            device_info.state, device_info.mac, device_info.cat_share
        );

        let p2p_data = if let Some(peer_key) = &device_info.key {
            let (sender_public_key, cipher) = if let Some(sec) = &self.security {
                let pub_key = sec.get_public_key().to_string();
                let cip = sec.derive_session_key(peer_key).map_err(|e| {
                    BleClientError::ProtocolError(format!("Key exchange failed: {}", e))
                })?;
                (pub_key, cip)
            } else {
                let security = BleSecurity::new().map_err(|e| {
                    BleClientError::ProtocolError(format!("Failed to init security: {}", e))
                })?;
                let pub_key = security.get_public_key().to_string();
                let cip = security.derive_session_key(peer_key).map_err(|e| {
                    BleClientError::ProtocolError(format!("Key exchange failed: {}", e))
                })?;
                (pub_key, cip)
            };

            let mut encrypted_p2p = P2pInfo::with_encryption(
                sender_id.to_string(),
                cipher
                    .encrypt(&p2p_info.ssid)
                    .map_err(|e| BleClientError::ProtocolError(e.to_string()))?,
                cipher
                    .encrypt(&p2p_info.psk)
                    .map_err(|e| BleClientError::ProtocolError(e.to_string()))?,
                cipher
                    .encrypt(&p2p_info.mac)
                    .map_err(|e| BleClientError::ProtocolError(e.to_string()))?,
                p2p_info.port,
                sender_public_key,
            );
            encrypted_p2p.freq = p2p_info.freq;
            let json_bytes = serde_json::to_vec(&encrypted_p2p)
                .map_err(|e| BleClientError::ProtocolError(e.to_string()))?;
            info!(
                "Prepared encrypted P2pInfo JSON ({} bytes, freq={:?})",
                json_bytes.len(),
                encrypted_p2p.freq
            );
            json_bytes
        } else {
            serde_json::to_vec(p2p_info)
                .map_err(|e| BleClientError::ProtocolError(e.to_string()))?
        };

        let p2p_char = self.find_characteristic(&device, P2P_CHAR_UUID).await?;
        let mtu = p2p_char.mtu().await.unwrap_or(23);
        info!(
            "Writing encrypted P2P info ({} bytes, negotiated MTU={}) to receiver",
            p2p_data.len(),
            mtu
        );

        let write_req = CharacteristicWriteRequest {
            offset: 0,
            op_type: bluer::gatt::WriteOp::Request,
            prepare_authorize: false,
            ..Default::default()
        };

        let write_fut = async {
            if let Err(e) = p2p_char.write_ext(&p2p_data, &write_req).await {
                warn!("write_ext(Request) failed ({}), trying default write...", e);
                p2p_char.write(&p2p_data).await?;
            }
            Ok::<(), bluer::Error>(())
        };

        match time::timeout(Duration::from_secs(6), write_fut).await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                let _ = device.disconnect().await;
                return Err(BleClientError::BluerError(e));
            }
            Err(_) => {
                let _ = device.disconnect().await;
                return Err(BleClientError::ConnectionFailed("GATT write P2P_CHAR timed out".into()));
            }
        }

        // Keep BLE device connected while Wi-Fi P2P & HTTPS transfer proceed
        Ok((device_info, device))
    }

    async fn find_characteristic(
        &self,
        device: &bluer::Device,
        target_uuid: Uuid,
    ) -> Result<Characteristic, BleClientError> {
        for service in device.services().await? {
            if service.uuid().await? == MAIN_SERVICE_UUID {
                for ch in service.characteristics().await? {
                    if ch.uuid().await? == target_uuid {
                        return Ok(ch);
                    }
                }
            }
        }
        Err(BleClientError::CharacteristicNotFound(target_uuid))
    }
}
