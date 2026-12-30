//! HTTPS + WSS Transfer Server
//!
//! CatShare-compatible file transfer server serving both `/websocket` (WSS)
//! and `/download` (HTTPS) on the same TLS-encrypted port.

use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;

use axum::{
    Router,
    extract::{
        Query, State,
        ws::{Message as AxumWsMessage, WebSocket, WebSocketUpgrade},
    },
    http::StatusCode,
    response::IntoResponse,
    routing::get,
};
use futures_util::{SinkExt, StreamExt};
use hyper::body::Incoming;
use hyper_util::rt::{TokioExecutor, TokioIo};
use hyper_util::server::conn::auto::Builder as HyperAutoBuilder;
use log::{debug, error, info, warn};
use openssl::asn1::Asn1Time;
use openssl::bn::BigNum;
use openssl::hash::MessageDigest;
use openssl::nid::Nid;
use openssl::pkcs12::Pkcs12;
use openssl::pkey::PKey;
use openssl::rsa::Rsa;
use openssl::x509::{X509, X509NameBuilder};
use serde::Deserialize;
use tokio::fs::File;
use tokio::io::AsyncReadExt;
use tokio::net::TcpListener;
use tokio::sync::{Mutex, broadcast};
use tower_service::Service;

use crate::transfer::protocol::WsMessage;

#[derive(Deserialize)]
pub struct DownloadQuery {
    #[serde(rename = "taskId", alias = "task_id")]
    pub task_id: String,
}

/// File transfer task metadata
#[derive(Debug, Clone)]
pub struct TransferTask {
    pub task_id: String,
    pub files: Vec<FileEntry>,
    pub sender_id: String,
    pub sender_name: String,
}

#[derive(Debug, Clone)]
pub struct FileEntry {
    pub path: PathBuf,
    pub name: String,
    pub size: u64,
    pub mime_type: String,
}

/// Transfer lifecycle status
#[derive(Debug, Clone)]
pub enum TransferStatus {
    Pending,
    Accepted,
    Rejected(String),
    Transferring { progress: f64 },
    Completed,
    Failed(String),
}

/// Shared server state
pub struct TransferServerState {
    pub task: TransferTask,
    pub status_tx: broadcast::Sender<TransferStatus>,
}

/// Unified HTTPS + WSS transfer server
pub struct TransferServer {
    port: u16,
    state: Arc<Mutex<TransferServerState>>,
}

impl TransferServer {
    pub fn new(task: TransferTask) -> Self {
        let (status_tx, _) = broadcast::channel(16);

        Self {
            port: 0,
            state: Arc::new(Mutex::new(TransferServerState { task, status_tx })),
        }
    }

    /// Assigned listening port
    pub fn port(&self) -> u16 {
        self.port
    }

    /// Blocking status subscription
    pub fn subscribe_status(&self) -> broadcast::Receiver<TransferStatus> {
        let state = self.state.blocking_lock();
        state.status_tx.subscribe()
    }

    /// Async status subscription
    pub async fn subscribe_status_async(&self) -> broadcast::Receiver<TransferStatus> {
        let state = self.state.lock().await;
        state.status_tx.subscribe()
    }

    /// Start the unified HTTPS + WSS server on a random available port.
    pub async fn start(&mut self) -> anyhow::Result<u16> {
        self.start_tls().await
    }

    /// Start the unified HTTPS + WSS server with an ephemeral self-signed TLS certificate.
    pub async fn start_tls(&mut self) -> anyhow::Result<u16> {
        let tls_acceptor = create_self_signed_tls_acceptor()?;
        let state = self.state.clone();

        let app = Router::new()
            .route("/websocket", get(ws_upgrade_handler))
            .route("/download", get(download_handler))
            .with_state(state);

        let listener = TcpListener::bind("0.0.0.0:0").await?;
        let port = listener.local_addr()?.port();
        self.port = port;

        info!("HTTPS/WSS transfer server listening on port {}", port);

        tokio::spawn(async move {
            loop {
                let (tcp_stream, peer_addr) = match listener.accept().await {
                    Ok(conn) => conn,
                    Err(e) => {
                        error!("TCP accept error: {}", e);
                        break;
                    }
                };

                let acceptor = tls_acceptor.clone();
                let router = app.clone();

                tokio::spawn(async move {
                    let tls_stream = match acceptor.accept(tcp_stream).await {
                        Ok(s) => s,
                        Err(e) => {
                            debug!("TLS handshake failed from {}: {}", peer_addr, e);
                            return;
                        }
                    };

                    let io = TokioIo::new(tls_stream);
                    let hyper_service =
                        hyper::service::service_fn(move |request: hyper::Request<Incoming>| {
                            let mut router = router.clone();
                            async move { router.call(request).await }
                        });

                    if let Err(e) = HyperAutoBuilder::new(TokioExecutor::new())
                        .serve_connection_with_upgrades(io, hyper_service)
                        .await
                    {
                        debug!("HTTPS connection closed ({}): {}", peer_addr, e);
                    }
                });
            }
        });

        Ok(port)
    }

    /// Backward-compatible alias for `start_tls`
    pub async fn start_with_websocket(&mut self) -> anyhow::Result<u16> {
        self.start_tls().await
    }
}

/// Build a `tokio_native_tls::TlsAcceptor` with an ephemeral self-signed certificate.
fn create_self_signed_tls_acceptor() -> anyhow::Result<tokio_native_tls::TlsAcceptor> {
    let rsa = Rsa::generate(2048)?;
    let pkey = PKey::from_rsa(rsa)?;

    let mut name_builder = X509NameBuilder::new()?;
    name_builder.append_entry_by_nid(Nid::COMMONNAME, "linuDrop")?;
    let name = name_builder.build();

    let mut cert_builder = X509::builder()?;
    cert_builder.set_version(2)?;
    let serial = BigNum::from_u32(rand::random::<u32>().max(1))?;
    let serial_asn1 = serial.to_asn1_integer()?;
    cert_builder.set_serial_number(&serial_asn1)?;
    cert_builder.set_subject_name(&name)?;
    cert_builder.set_issuer_name(&name)?;
    cert_builder.set_pubkey(&pkey)?;

    let not_before = Asn1Time::days_from_now(0)?;
    let not_after = Asn1Time::days_from_now(365)?;
    cert_builder.set_not_before(&not_before)?;
    cert_builder.set_not_after(&not_after)?;
    cert_builder.sign(&pkey, MessageDigest::sha256())?;
    let cert = cert_builder.build();

    let pkcs12 = Pkcs12::builder()
        .name("linuDrop")
        .pkey(&pkey)
        .cert(&cert)
        .build2("")?;
    let der = pkcs12.to_der()?;

    let identity = native_tls::Identity::from_pkcs12(&der, "")?;
    let acceptor = native_tls::TlsAcceptor::new(identity)?;
    Ok(tokio_native_tls::TlsAcceptor::from(acceptor))
}

/// Axum WebSocket upgrade handler for `/websocket`
async fn ws_upgrade_handler(
    ws: WebSocketUpgrade,
    State(state): State<Arc<Mutex<TransferServerState>>>,
) -> impl IntoResponse {
    ws.on_upgrade(move |socket| handle_websocket_connection(socket, state))
}

/// Handle CatShare WebSocket negotiation and status messages
async fn handle_websocket_connection(
    socket: WebSocket,
    state: Arc<Mutex<TransferServerState>>,
) {
    let (mut write, mut read) = socket.split();
    let mut msg_id: u32 = 0;

    let ver_msg = WsMessage::version_negotiation(msg_id);
    if let Err(e) = write.send(AxumWsMessage::Text(ver_msg.to_string())).await {
        error!("Failed to send versionNegotiation: {}", e);
        return;
    }

    while let Some(msg) = read.next().await {
        let text = match msg {
            Ok(AxumWsMessage::Text(text)) => text,
            Ok(AxumWsMessage::Close(_)) => break,
            Err(e) => {
                error!("WebSocket read error: {}", e);
                break;
            }
            _ => continue,
        };

        let Some(ws_msg) = WsMessage::parse(&text) else {
            warn!("Invalid WebSocket message: {}", text);
            continue;
        };

        debug!(
            "WS received: type={}, name={}",
            ws_msg.msg_type, ws_msg.name
        );

        match ws_msg.msg_type.as_str() {
            "ack" if ws_msg.name == "versionNegotiation" => {
                msg_id += 1;
                let task = {
                    let s = state.lock().await;
                    s.task.clone()
                };

                let total_size: u64 = task.files.iter().map(|f| f.size).sum();
                let file_name = task
                    .files
                    .first()
                    .map(|f| f.name.clone())
                    .unwrap_or_default();
                let mime_type = task
                    .files
                    .first()
                    .map(|f| f.mime_type.clone())
                    .unwrap_or_else(|| "application/octet-stream".to_string());

                let send_req = WsMessage::action(
                    msg_id,
                    "sendRequest",
                    Some(serde_json::json!({
                        "taskId": task.task_id,
                        "id": task.task_id,
                        "senderId": task.sender_id,
                        "senderName": task.sender_name,
                        "fileName": file_name,
                        "mimeType": mime_type,
                        "fileCount": task.files.len(),
                        "totalSize": total_size
                    })),
                );
                if let Err(e) = write.send(AxumWsMessage::Text(send_req.to_string())).await {
                    error!("Failed to send sendRequest: {}", e);
                    break;
                }
            }
            "ack" if ws_msg.name == "sendRequest" => {
                info!("Receiver accepted transfer request");
                let _ = state.lock().await.status_tx.send(TransferStatus::Accepted);
            }
            "action" => {
                let ack = WsMessage::ack(ws_msg.id, &ws_msg.name, None);
                if let Err(e) = write.send(AxumWsMessage::Text(ack.to_string())).await {
                    error!("Failed to send ack: {}", e);
                    break;
                }

                if ws_msg.name == "status"
                    && let Some(payload) = &ws_msg.payload
                {
                    let status_type = payload.get("type").and_then(|v| v.as_i64()).unwrap_or(0);
                    if status_type == 1 {
                        info!("Transfer completed successfully");
                        let _ = state.lock().await.status_tx.send(TransferStatus::Completed);
                        break;
                    } else if status_type == 3 {
                        info!("Transfer rejected by receiver");
                        let reason = payload
                            .get("reason")
                            .and_then(|v| v.as_str())
                            .unwrap_or("rejected");
                        let _ = state
                            .lock()
                            .await
                            .status_tx
                            .send(TransferStatus::Rejected(reason.to_string()));
                        break;
                    }
                }
            }
            _ => {}
        }
    }
}

/// HTTPS file download handler (`/download?taskId=...`)
async fn download_handler(
    Query(query): Query<DownloadQuery>,
    State(state): State<Arc<Mutex<TransferServerState>>>,
) -> impl IntoResponse {
    let task = {
        let s = state.lock().await;
        if s.task.task_id != query.task_id {
            return (StatusCode::NOT_FOUND, "Task not found").into_response();
        }
        s.task.clone()
    };

    info!("Download request for task_id={}", task.task_id);
    let _ = state
        .lock()
        .await
        .status_tx
        .send(TransferStatus::Transferring { progress: 0.1 });

    match create_zip_response(&task.files).await {
        Ok(data) => {
            let _ = state
                .lock()
                .await
                .status_tx
                .send(TransferStatus::Transferring { progress: 1.0 });
            let headers = [
                ("Content-Type", "application/zip"),
                ("Content-Disposition", "attachment; filename=\"files.zip\""),
            ];
            (headers, data).into_response()
        }
        Err(e) => {
            error!("Failed to create ZIP: {}", e);
            let _ = state
                .lock()
                .await
                .status_tx
                .send(TransferStatus::Failed(e.to_string()));
            (StatusCode::INTERNAL_SERVER_ERROR, "Failed to create ZIP").into_response()
        }
    }
}

async fn create_zip_response(files: &[FileEntry]) -> anyhow::Result<Vec<u8>> {
    let mut buffer = Vec::new();

    {
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(&mut buffer));
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);

        for (i, file) in files.iter().enumerate() {
            let entry_name = format!("{}/{}", i, file.name);
            zip.start_file(&entry_name, options)?;

            let mut f = File::open(&file.path).await?;
            let mut contents = Vec::new();
            f.read_to_end(&mut contents).await?;
            zip.write_all(&contents)?;
        }

        zip.finish()?;
    }

    Ok(buffer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transfer::protocol::SendRequest;
    use crate::transfer::receiver_client::{ReceiverCallback, ReceiverClient};

    struct AutoAcceptCallback;

    impl ReceiverCallback for AutoAcceptCallback {
        fn on_send_request(&self, _request: &SendRequest) -> bool {
            true
        }
        fn on_progress(&self, _received: u64, _total: u64) {}
        fn on_complete(&self, _files: Vec<PathBuf>) {}
        fn on_error(&self, _error: String) {}
    }

    #[tokio::test]
    async fn test_tls_sender_and_receiver_roundtrip() {
        let temp_dir = std::env::temp_dir().join(format!("linudrop-test-{}", uuid::Uuid::new_v4()));
        let src_dir = temp_dir.join("src");
        let dst_dir = temp_dir.join("dst");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::create_dir_all(&dst_dir).unwrap();

        let test_file = src_dir.join("hello.txt");
        std::fs::write(&test_file, b"Hello from linuDrop TLS server!").unwrap();

        let task = TransferTask {
            task_id: "task-123".to_string(),
            files: vec![FileEntry {
                path: test_file,
                name: "hello.txt".to_string(),
                size: 32,
                mime_type: "text/plain".to_string(),
            }],
            sender_id: "abcd".to_string(),
            sender_name: "linuDrop-Test".to_string(),
        };

        let mut server = TransferServer::new(task);
        let port = server.start_tls().await.unwrap();
        let mut status_rx = server.subscribe_status_async().await;

        let client = ReceiverClient::new("127.0.0.1", port, dst_dir.clone());
        let received = client.start(&AutoAcceptCallback).await.unwrap();

        assert_eq!(received.len(), 1);
        let content = std::fs::read(&received[0]).unwrap();
        assert_eq!(content, b"Hello from linuDrop TLS server!");

        // Verify server saw completion (wait briefly for async WS frame processing)
        let mut saw_completed = false;
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
        while tokio::time::Instant::now() < deadline {
            match tokio::time::timeout(std::time::Duration::from_millis(200), status_rx.recv()).await {
                Ok(Ok(TransferStatus::Completed)) => {
                    saw_completed = true;
                    break;
                }
                Ok(Ok(_)) => continue,
                _ => break,
            }
        }
        assert!(saw_completed, "Expected TransferStatus::Completed");

        let _ = std::fs::remove_dir_all(&temp_dir);
    }
}
