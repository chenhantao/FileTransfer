pub mod transfer_core;

use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs,
    io::{BufRead, BufReader, Write},
    net::{TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::mpsc,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tauri::{Emitter, Manager};
use uuid::Uuid;

const SERVICE_TYPE: &str = "_filetransfer._tcp.local.";
const APP_VERSION: &str = "0.1.0";
const TRANSFER_PORT: u16 = 38456;
const HEALTH_CHECK_INTERVAL: Duration = Duration::from_secs(5);
const HEALTH_CHECK_TIMEOUT: Duration = Duration::from_secs(2);
const HEALTH_CHECK_MAX_FAILURES: u8 = 3;
const TRANSFER_CONTROL_TIMEOUT: Duration = Duration::from_secs(15);
const TRANSFER_PROGRESS_INTERVAL: Duration = Duration::from_millis(200);
const APP_CONFIG_DIR_NAME: &str = "FileTransfer";
const SETTINGS_FILE_NAME: &str = "settings.json";
const RECEIVE_DIR_ENV: &str = "FILETRANSFER_RECEIVE_DIR";

#[derive(Clone, Deserialize, Serialize)]
struct LocalDevice {
    device_id: String,
    device_name: String,
    os: String,
    version: String,
    port: u16,
}

#[derive(Clone, Serialize)]
struct PeerDevice {
    device_id: String,
    device_name: String,
    os: String,
    version: String,
    address: String,
    port: u16,
    last_seen_ms: u64,
    service_name: String,
    health_failures: u8,
}

#[derive(Clone, Deserialize, Serialize)]
struct FileMeta {
    name: String,
    size: u64,
}

#[derive(Clone, Serialize)]
struct IncomingTransferRequest {
    request_id: String,
    from: LocalDevice,
    files: Vec<FileMeta>,
    total_size: u64,
}

#[derive(Clone, Deserialize, Serialize)]
struct TransferDecision {
    accepted: bool,
    reason: Option<String>,
}

#[derive(Clone, Serialize)]
struct FileTransferOutcome {
    accepted: bool,
    reason: Option<String>,
    file_name: String,
    size: u64,
    sha256: Option<String>,
}

#[derive(Clone, Serialize)]
struct ReceivedTransferEvent {
    request_id: String,
    file_name: String,
    saved_path: String,
    size: u64,
    sha256: String,
}

#[derive(Clone, Serialize)]
struct TransferProgressEvent {
    request_id: String,
    direction: String,
    file_name: String,
    transferred: u64,
    total: u64,
    progress: u8,
    speed_bps: u64,
    status: String,
}

#[derive(Clone, Deserialize, Serialize)]
struct AppSettings {
    receive_dir: PathBuf,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "type")]
enum ControlMessage {
    #[serde(rename = "ping")]
    Ping,
    #[serde(rename = "pong")]
    Pong,
    #[serde(rename = "transfer_request")]
    TransferRequest {
        request_id: String,
        from: LocalDevice,
        files: Vec<FileMeta>,
        total_size: u64,
    },
    #[serde(rename = "transfer_response")]
    TransferResponse {
        request_id: String,
        accepted: bool,
        reason: Option<String>,
    },
    #[serde(rename = "transfer_complete")]
    TransferComplete {
        request_id: String,
        saved_path: String,
        sha256: String,
    },
    #[serde(rename = "transfer_failed")]
    TransferFailed { request_id: String, reason: String },
}

#[derive(Default)]
struct DiscoveryState {
    peers: HashMap<String, PeerDevice>,
}

#[derive(Default)]
struct TransferState {
    pending_decisions: HashMap<String, mpsc::Sender<TransferDecision>>,
    cancel_tokens: HashMap<String, Arc<AtomicBool>>,
}

#[derive(Clone)]
struct AppState {
    local_device: LocalDevice,
    discovery: Arc<Mutex<DiscoveryState>>,
    transfers: Arc<Mutex<TransferState>>,
    settings: Arc<Mutex<AppSettings>>,
    daemon: Arc<Mutex<Option<ServiceDaemon>>>,
}

impl AppState {
    fn new() -> Self {
        Self {
            local_device: LocalDevice {
                device_id: Uuid::new_v4().to_string(),
                device_name: configured_device_name(),
                os: std::env::consts::OS.to_string(),
                version: APP_VERSION.to_string(),
                port: configured_transfer_port(),
            },
            discovery: Arc::new(Mutex::new(DiscoveryState::default())),
            transfers: Arc::new(Mutex::new(TransferState::default())),
            settings: Arc::new(Mutex::new(load_settings())),
            daemon: Arc::new(Mutex::new(None)),
        }
    }
}

#[tauri::command]
fn get_local_device(state: tauri::State<'_, AppState>) -> LocalDevice {
    state.local_device.clone()
}

#[tauri::command]
fn list_peers(state: tauri::State<'_, AppState>) -> Vec<PeerDevice> {
    let discovery = state.discovery.lock().expect("discovery state poisoned");

    let mut peers = discovery.peers.values().cloned().collect::<Vec<_>>();
    peers.sort_by(|a, b| {
        a.device_name
            .to_lowercase()
            .cmp(&b.device_name.to_lowercase())
    });
    peers
}

#[tauri::command]
fn get_receive_dir(state: tauri::State<'_, AppState>) -> String {
    receive_dir(&state).to_string_lossy().to_string()
}

#[tauri::command]
fn set_receive_dir(state: tauri::State<'_, AppState>, path: String) -> Result<String, String> {
    let receive_dir = PathBuf::from(path);
    if receive_dir.as_os_str().is_empty() {
        return Err("receive directory cannot be empty".to_string());
    }

    fs::create_dir_all(&receive_dir)
        .map_err(|err| format!("failed to create receive directory: {err}"))?;
    if !receive_dir.is_dir() {
        return Err("receive directory is not a directory".to_string());
    }

    {
        let mut settings = state.settings.lock().expect("settings state poisoned");
        settings.receive_dir = receive_dir.clone();
        save_settings(&settings)?;
    }

    Ok(receive_dir.to_string_lossy().to_string())
}

#[tauri::command]
fn send_transfer_request(
    state: tauri::State<'_, AppState>,
    peer_service_name: String,
    files: Vec<FileMeta>,
) -> Result<TransferDecision, String> {
    let peer = {
        let discovery = state.discovery.lock().expect("discovery state poisoned");
        discovery.peers.get(&peer_service_name).cloned()
    }
    .ok_or_else(|| "peer is no longer available".to_string())?;

    let request_id = Uuid::new_v4().to_string();
    let total_size = files.iter().map(|file| file.size).sum();
    let message = ControlMessage::TransferRequest {
        request_id,
        from: state.local_device.clone(),
        files,
        total_size,
    };

    send_control_message(&peer, &message)
}

#[tauri::command]
fn respond_transfer_request(
    state: tauri::State<'_, AppState>,
    request_id: String,
    accepted: bool,
) -> Result<(), String> {
    let sender = {
        let mut transfers = state.transfers.lock().expect("transfer state poisoned");
        transfers.pending_decisions.remove(&request_id)
    }
    .ok_or_else(|| "request is no longer pending".to_string())?;

    sender
        .send(TransferDecision {
            accepted,
            reason: if accepted {
                None
            } else {
                Some("user_rejected".to_string())
            },
        })
        .map_err(|_| "request channel is closed".to_string())
}

#[tauri::command]
fn send_file_transfer(
    state: tauri::State<'_, AppState>,
    app_handle: tauri::AppHandle,
    peer_service_name: String,
    file_path: String,
    request_id: String,
) -> Result<FileTransferOutcome, String> {
    let source_path = PathBuf::from(file_path);
    let metadata = fs::metadata(&source_path)
        .map_err(|err| format!("failed to read source file metadata: {err}"))?;
    if !metadata.is_file() {
        return Err("selected path is not a file".to_string());
    }

    let file_name = source_path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| "selected file has an invalid filename".to_string())?
        .to_string();

    let peer = {
        let discovery = state.discovery.lock().expect("discovery state poisoned");
        discovery.peers.get(&peer_service_name).cloned()
    }
    .ok_or_else(|| "peer is no longer available".to_string())?;

    let file = FileMeta {
        name: file_name.clone(),
        size: metadata.len(),
    };
    let message = ControlMessage::TransferRequest {
        request_id: request_id.clone(),
        from: state.local_device.clone(),
        files: vec![file],
        total_size: metadata.len(),
    };

    let cancel_token = register_cancel_token(state.inner(), &request_id);
    let result = send_file_message(
        &peer,
        &message,
        &source_path,
        &request_id,
        cancel_token,
        &app_handle,
    );
    remove_cancel_token(state.inner(), &request_id);
    result
}

#[tauri::command]
fn cancel_transfer(state: tauri::State<'_, AppState>, request_id: String) -> Result<(), String> {
    let (pending_decision, cancel_token) = {
        let mut transfers = state.transfers.lock().expect("transfer state poisoned");
        (
            transfers.pending_decisions.remove(&request_id),
            transfers.cancel_tokens.get(&request_id).cloned(),
        )
    };

    if let Some(token) = cancel_token {
        token.store(true, Ordering::SeqCst);
    }

    if let Some(sender) = pending_decision {
        let _ = sender.send(TransferDecision {
            accepted: false,
            reason: Some("cancelled".to_string()),
        });
    }

    Ok(())
}

fn send_control_message(
    peer: &PeerDevice,
    message: &ControlMessage,
) -> Result<TransferDecision, String> {
    let mut stream = connect_to_peer(peer, TRANSFER_CONTROL_TIMEOUT)?;

    let payload = serde_json::to_string(message).map_err(|err| err.to_string())?;
    stream
        .write_all(format!("{payload}\n").as_bytes())
        .map_err(|err| format!("failed to send request: {err}"))?;
    stream
        .flush()
        .map_err(|err| format!("failed to flush request: {err}"))?;

    let mut reader = BufReader::new(stream);
    let mut response = String::new();
    reader
        .read_line(&mut response)
        .map_err(|err| format!("failed to read response: {err}"))?;

    match serde_json::from_str::<ControlMessage>(&response).map_err(|err| err.to_string())? {
        ControlMessage::TransferResponse {
            accepted, reason, ..
        } => Ok(TransferDecision { accepted, reason }),
        ControlMessage::TransferRequest { .. } => {
            Err("unexpected transfer request response".to_string())
        }
        ControlMessage::Ping | ControlMessage::Pong => {
            Err("unexpected ping response while waiting for transfer response".to_string())
        }
        ControlMessage::TransferComplete { .. } | ControlMessage::TransferFailed { .. } => {
            Err("unexpected final transfer status while waiting for response".to_string())
        }
    }
}

fn send_file_message(
    peer: &PeerDevice,
    message: &ControlMessage,
    source_path: &Path,
    request_id: &str,
    cancel_token: Arc<AtomicBool>,
    app_handle: &tauri::AppHandle,
) -> Result<FileTransferOutcome, String> {
    let mut stream = connect_to_peer(peer, TRANSFER_CONTROL_TIMEOUT)?;

    let payload = serde_json::to_string(message).map_err(|err| err.to_string())?;
    stream
        .write_all(format!("{payload}\n").as_bytes())
        .map_err(|err| format!("failed to send request: {err}"))?;
    stream
        .flush()
        .map_err(|err| format!("failed to flush request: {err}"))?;

    let mut reader = BufReader::new(stream);
    let mut response = String::new();
    reader
        .read_line(&mut response)
        .map_err(|err| format!("failed to read response: {err}"))?;

    let decision = match serde_json::from_str::<ControlMessage>(&response)
        .map_err(|err| err.to_string())?
    {
        ControlMessage::TransferResponse {
            accepted, reason, ..
        } => TransferDecision { accepted, reason },
        ControlMessage::TransferRequest { .. } => {
            return Err("unexpected transfer request response".to_string())
        }
        ControlMessage::Ping | ControlMessage::Pong => {
            return Err("unexpected ping response while waiting for transfer response".to_string())
        }
        ControlMessage::TransferComplete { .. } | ControlMessage::TransferFailed { .. } => {
            return Err("unexpected final transfer status before file bytes were sent".to_string())
        }
    };

    let file_name = source_path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("unknown")
        .to_string();
    let size = fs::metadata(source_path)
        .map_err(|err| format!("failed to read source file metadata: {err}"))?
        .len();

    if !decision.accepted {
        return Ok(FileTransferOutcome {
            accepted: false,
            reason: decision.reason,
            file_name,
            size,
            sha256: None,
        });
    }

    if cancel_token.load(Ordering::SeqCst) {
        return Err("transfer cancelled".to_string());
    }

    let mut stream = reader.into_inner();
    let mut progress = ProgressEmitter::new(
        app_handle.clone(),
        request_id.to_string(),
        "send",
        file_name.clone(),
    );
    let header =
        transfer_core::send_file_with_progress(&mut stream, source_path, |transferred, total| {
            if cancel_token.load(Ordering::SeqCst) {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::Interrupted,
                    "transfer cancelled",
                ));
            }
            progress.emit(transferred, total, "sending")
        })
        .map_err(|err| format!("failed to send file: {err}"))?;
    progress
        .emit(header.size, header.size, "waiting_for_receiver")
        .map_err(|err| format!("failed to emit transfer progress: {err}"))?;

    let mut final_reader = BufReader::new(stream);
    let mut final_response = String::new();
    final_reader
        .read_line(&mut final_response)
        .map_err(|err| format!("failed to read final transfer status: {err}"))?;

    match serde_json::from_str::<ControlMessage>(&final_response).map_err(|err| err.to_string())? {
        ControlMessage::TransferComplete { .. } => {}
        ControlMessage::TransferFailed { reason, .. } => {
            return Err(format!("receiver failed to save file: {reason}"));
        }
        _ => return Err("unexpected final transfer status".to_string()),
    }

    Ok(FileTransferOutcome {
        accepted: true,
        reason: None,
        file_name,
        size,
        sha256: Some(header.sha256),
    })
}

struct ProgressEmitter {
    app_handle: tauri::AppHandle,
    request_id: String,
    direction: String,
    file_name: String,
    started_at: Instant,
    last_emit_at: Option<Instant>,
}

impl ProgressEmitter {
    fn new(
        app_handle: tauri::AppHandle,
        request_id: String,
        direction: impl Into<String>,
        file_name: String,
    ) -> Self {
        Self {
            app_handle,
            request_id,
            direction: direction.into(),
            file_name,
            started_at: Instant::now(),
            last_emit_at: None,
        }
    }

    fn emit(&mut self, transferred: u64, total: u64, status: &str) -> std::io::Result<()> {
        let now = Instant::now();
        let should_emit = transferred == 0
            || transferred >= total
            || self
                .last_emit_at
                .is_none_or(|last| now.duration_since(last) >= TRANSFER_PROGRESS_INTERVAL);

        if !should_emit {
            return Ok(());
        }

        self.last_emit_at = Some(now);
        let elapsed = now.duration_since(self.started_at).as_secs_f64();
        let speed_bps = if elapsed > 0.0 {
            (transferred as f64 / elapsed) as u64
        } else {
            0
        };
        let progress = if total == 0 {
            100
        } else {
            ((transferred.saturating_mul(100) / total).min(100)) as u8
        };
        let event = TransferProgressEvent {
            request_id: self.request_id.clone(),
            direction: self.direction.clone(),
            file_name: self.file_name.clone(),
            transferred,
            total,
            progress,
            speed_bps,
            status: status.to_string(),
        };

        self.app_handle
            .emit("transfer_progress", event)
            .map_err(std::io::Error::other)
    }
}

fn register_cancel_token(state: &AppState, request_id: &str) -> Arc<AtomicBool> {
    let token = Arc::new(AtomicBool::new(false));
    let mut transfers = state.transfers.lock().expect("transfer state poisoned");
    transfers
        .cancel_tokens
        .insert(request_id.to_string(), token.clone());
    token
}

fn remove_cancel_token(state: &AppState, request_id: &str) {
    let mut transfers = state.transfers.lock().expect("transfer state poisoned");
    transfers.cancel_tokens.remove(request_id);
}

fn start_control_server(app_handle: tauri::AppHandle, state: AppState) -> Result<(), String> {
    let listener = TcpListener::bind(("0.0.0.0", state.local_device.port))
        .map_err(|err| format!("failed to bind transfer control port: {err}"))?;

    thread::spawn(move || {
        for stream in listener.incoming() {
            match stream {
                Ok(stream) => {
                    let app_handle = app_handle.clone();
                    let state = state.clone();
                    thread::spawn(move || {
                        if let Err(err) = handle_control_connection(stream, app_handle, state) {
                            log::warn!("control connection failed: {err}");
                        }
                    });
                }
                Err(err) => log::warn!("incoming control connection failed: {err}"),
            }
        }
    });

    Ok(())
}

fn handle_control_connection(
    stream: TcpStream,
    app_handle: tauri::AppHandle,
    state: AppState,
) -> Result<(), String> {
    let mut reader = BufReader::new(
        stream
            .try_clone()
            .map_err(|err| format!("failed to clone stream: {err}"))?,
    );
    let mut line = String::new();
    reader
        .read_line(&mut line)
        .map_err(|err| format!("failed to read control message: {err}"))?;

    let message = serde_json::from_str::<ControlMessage>(&line).map_err(|err| err.to_string())?;
    match message {
        ControlMessage::Ping => {
            let response =
                serde_json::to_string(&ControlMessage::Pong).map_err(|err| err.to_string())?;
            let mut writer = stream;
            writer
                .write_all(format!("{response}\n").as_bytes())
                .map_err(|err| format!("failed to write pong: {err}"))?;
            writer
                .flush()
                .map_err(|err| format!("failed to flush pong: {err}"))?;
        }
        ControlMessage::Pong => {
            return Err("unexpected standalone pong".to_string());
        }
        ControlMessage::TransferRequest {
            request_id,
            from,
            files,
            total_size,
        } => {
            let (sender, receiver) = mpsc::channel();
            {
                let mut transfers = state.transfers.lock().expect("transfer state poisoned");
                transfers
                    .pending_decisions
                    .insert(request_id.clone(), sender);
            }

            let request = IncomingTransferRequest {
                request_id: request_id.clone(),
                from,
                files: files.clone(),
                total_size,
            };

            app_handle
                .emit("incoming_transfer_request", request)
                .map_err(|err| format!("failed to emit incoming request: {err}"))?;

            let decision =
                receiver
                    .recv_timeout(Duration::from_secs(120))
                    .unwrap_or(TransferDecision {
                        accepted: false,
                        reason: Some("timeout".to_string()),
                    });

            {
                let mut transfers = state.transfers.lock().expect("transfer state poisoned");
                transfers.pending_decisions.remove(&request_id);
            }

            let response = ControlMessage::TransferResponse {
                request_id: request_id.clone(),
                accepted: decision.accepted,
                reason: decision.reason,
            };
            let payload = serde_json::to_string(&response).map_err(|err| err.to_string())?;
            let mut writer = stream;
            writer
                .write_all(format!("{payload}\n").as_bytes())
                .map_err(|err| format!("failed to write response: {err}"))?;
            writer
                .flush()
                .map_err(|err| format!("failed to flush response: {err}"))?;

            if decision.accepted {
                let cancel_token = register_cancel_token(&state, &request_id);
                let first_file_name = files
                    .first()
                    .map(|file| file.name.clone())
                    .unwrap_or_else(|| "unknown".to_string());
                let mut progress = ProgressEmitter::new(
                    app_handle.clone(),
                    request_id.clone(),
                    "receive",
                    first_file_name,
                );
                let receive_result = transfer_core::receive_file_with_progress(
                    &mut writer,
                    &receive_dir(&state),
                    |transferred, total| {
                        if cancel_token.load(Ordering::SeqCst) {
                            return Err(std::io::Error::new(
                                std::io::ErrorKind::Interrupted,
                                "transfer cancelled",
                            ));
                        }
                        progress.emit(transferred, total, "receiving")
                    },
                );
                remove_cancel_token(&state, &request_id);

                match receive_result {
                    Ok(received) => {
                        let file_name = received
                            .path
                            .file_name()
                            .and_then(|name| name.to_str())
                            .unwrap_or("unknown")
                            .to_string();
                        let saved_path = received.path.to_string_lossy().to_string();
                        let sha256 = received.sha256.clone();
                        let complete = ControlMessage::TransferComplete {
                            request_id: request_id.clone(),
                            saved_path: saved_path.clone(),
                            sha256: sha256.clone(),
                        };
                        let payload =
                            serde_json::to_string(&complete).map_err(|err| err.to_string())?;
                        writer
                            .write_all(format!("{payload}\n").as_bytes())
                            .map_err(|err| format!("failed to write final status: {err}"))?;
                        writer
                            .flush()
                            .map_err(|err| format!("failed to flush final status: {err}"))?;

                        let event = ReceivedTransferEvent {
                            request_id,
                            file_name,
                            saved_path,
                            size: received.size,
                            sha256,
                        };
                        app_handle
                            .emit("file_received", event)
                            .map_err(|err| format!("failed to emit received file event: {err}"))?;
                    }
                    Err(err) => {
                        let failed = ControlMessage::TransferFailed {
                            request_id,
                            reason: err.to_string(),
                        };
                        let payload =
                            serde_json::to_string(&failed).map_err(|err| err.to_string())?;
                        writer
                            .write_all(format!("{payload}\n").as_bytes())
                            .map_err(|err| format!("failed to write failure status: {err}"))?;
                        writer
                            .flush()
                            .map_err(|err| format!("failed to flush failure status: {err}"))?;
                    }
                }
            }
        }
        ControlMessage::TransferResponse { .. } => {
            return Err("unexpected standalone transfer response".to_string());
        }
        ControlMessage::TransferComplete { .. } | ControlMessage::TransferFailed { .. } => {
            return Err("unexpected standalone final transfer status".to_string());
        }
    }

    Ok(())
}

fn start_discovery(state: AppState) -> Result<(), String> {
    let daemon = ServiceDaemon::new().map_err(|err| format!("failed to start mDNS: {err}"))?;
    let receiver = daemon
        .browse(SERVICE_TYPE)
        .map_err(|err| format!("failed to browse mDNS service: {err}"))?;

    let local = state.local_device.clone();
    let service_hostname = format!("{}.local.", sanitize_dns_label(&local.device_name));
    let instance_name = format!(
        "{}-{}",
        sanitize_instance_name(&local.device_name),
        &local.device_id[..8]
    );
    let properties = [
        ("device_id", local.device_id.as_str()),
        ("device_name", local.device_name.as_str()),
        ("os", local.os.as_str()),
        ("version", local.version.as_str()),
    ];

    let service_info = ServiceInfo::new(
        SERVICE_TYPE,
        &instance_name,
        &service_hostname,
        "",
        local.port,
        &properties[..],
    )
    .map_err(|err| format!("failed to create service info: {err}"))?
    .enable_addr_auto();

    daemon
        .register(service_info)
        .map_err(|err| format!("failed to register mDNS service: {err}"))?;

    *state.daemon.lock().expect("daemon state poisoned") = Some(daemon);

    let discovery = state.discovery.clone();
    let local_device_id = local.device_id.clone();

    thread::spawn(move || {
        while let Ok(event) = receiver.recv() {
            match event {
                ServiceEvent::ServiceResolved(info) => {
                    let Some(device_id) = info.get_property_val_str("device_id") else {
                        continue;
                    };

                    if device_id == local_device_id {
                        continue;
                    }

                    let address = info
                        .get_addresses_v4()
                        .iter()
                        .next()
                        .map(|addr| addr.to_string())
                        .or_else(|| {
                            info.get_addresses()
                                .iter()
                                .next()
                                .map(|addr| addr.to_string())
                        })
                        .unwrap_or_else(|| "unknown".to_string());

                    let peer = PeerDevice {
                        device_id: device_id.to_string(),
                        device_name: info
                            .get_property_val_str("device_name")
                            .unwrap_or("Unknown Device")
                            .to_string(),
                        os: info
                            .get_property_val_str("os")
                            .unwrap_or("unknown")
                            .to_string(),
                        version: info
                            .get_property_val_str("version")
                            .unwrap_or("unknown")
                            .to_string(),
                        address,
                        port: info.get_port(),
                        last_seen_ms: now_ms(),
                        service_name: info.get_fullname().to_string(),
                        health_failures: 0,
                    };

                    if let Ok(mut state) = discovery.lock() {
                        state.peers.insert(peer.service_name.clone(), peer);
                    }
                }
                ServiceEvent::ServiceRemoved(_, fullname) => {
                    if let Ok(mut state) = discovery.lock() {
                        state.peers.remove(&fullname);
                    }
                }
                ServiceEvent::SearchStopped(_) => break,
                ServiceEvent::SearchStarted(_) | ServiceEvent::ServiceFound(_, _) => {}
                _ => {}
            }
        }
    });

    Ok(())
}

fn start_health_checker(state: AppState) {
    thread::spawn(move || loop {
        thread::sleep(HEALTH_CHECK_INTERVAL);

        let peers = {
            let discovery = state.discovery.lock().expect("discovery state poisoned");
            discovery
                .peers
                .iter()
                .map(|(service_name, peer)| (service_name.clone(), peer.clone()))
                .collect::<Vec<_>>()
        };

        for (service_name, peer) in peers {
            let is_online = ping_peer(&peer);
            let mut discovery = state.discovery.lock().expect("discovery state poisoned");
            let Some(current) = discovery.peers.get_mut(&service_name) else {
                continue;
            };

            if is_online {
                current.health_failures = 0;
                current.last_seen_ms = now_ms();
            } else {
                current.health_failures = current.health_failures.saturating_add(1);
                if current.health_failures >= HEALTH_CHECK_MAX_FAILURES {
                    discovery.peers.remove(&service_name);
                }
            }
        }
    });
}

fn ping_peer(peer: &PeerDevice) -> bool {
    let Some(socket_address) = peer_socket_address(peer) else {
        return false;
    };

    let Ok(mut stream) = TcpStream::connect_timeout(&socket_address, HEALTH_CHECK_TIMEOUT) else {
        return false;
    };

    let _ = stream.set_read_timeout(Some(HEALTH_CHECK_TIMEOUT));
    let _ = stream.set_write_timeout(Some(HEALTH_CHECK_TIMEOUT));

    let Ok(payload) = serde_json::to_string(&ControlMessage::Ping) else {
        return false;
    };

    if stream
        .write_all(format!("{payload}\n").as_bytes())
        .and_then(|_| stream.flush())
        .is_err()
    {
        return false;
    }

    let mut reader = BufReader::new(stream);
    let mut response = String::new();
    if reader.read_line(&mut response).is_err() {
        return false;
    }

    matches!(
        serde_json::from_str::<ControlMessage>(&response),
        Ok(ControlMessage::Pong)
    )
}

fn connect_to_peer(peer: &PeerDevice, timeout: Duration) -> Result<TcpStream, String> {
    let socket_address = peer_socket_address(peer)
        .ok_or_else(|| format!("invalid peer address: {}:{}", peer.address, peer.port))?;
    let stream = TcpStream::connect_timeout(&socket_address, timeout)
        .map_err(|err| format!("failed to connect to {}: {}", peer.device_name, err))?;
    stream
        .set_read_timeout(Some(timeout))
        .map_err(|err| format!("failed to set read timeout: {err}"))?;
    stream
        .set_write_timeout(Some(timeout))
        .map_err(|err| format!("failed to set write timeout: {err}"))?;
    Ok(stream)
}

fn peer_socket_address(peer: &PeerDevice) -> Option<std::net::SocketAddr> {
    let address = peer.address.split('%').next().unwrap_or(&peer.address);
    let socket_address = if address.contains(':') {
        format!("[{}]:{}", address, peer.port)
    } else {
        format!("{}:{}", address, peer.port)
    };
    socket_address.parse().ok()
}

fn default_device_name() -> String {
    hostname::get()
        .ok()
        .and_then(|name| name.into_string().ok())
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| "FileTransfer Device".to_string())
}

fn configured_device_name() -> String {
    std::env::var("FILETRANSFER_NAME")
        .ok()
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(default_device_name)
}

fn configured_transfer_port() -> u16 {
    std::env::var("FILETRANSFER_PORT")
        .ok()
        .and_then(|port| port.parse::<u16>().ok())
        .filter(|port| *port > 0)
        .unwrap_or(TRANSFER_PORT)
}

fn receive_dir(state: &AppState) -> PathBuf {
    state
        .settings
        .lock()
        .expect("settings state poisoned")
        .receive_dir
        .clone()
}

fn load_settings() -> AppSettings {
    if let Some(settings_path) = settings_file_path() {
        if let Ok(contents) = fs::read_to_string(settings_path) {
            if let Ok(settings) = serde_json::from_str::<AppSettings>(&contents) {
                if !settings.receive_dir.as_os_str().is_empty() {
                    return settings;
                }
            }
        }
    }

    AppSettings {
        receive_dir: initial_receive_dir(),
    }
}

fn save_settings(settings: &AppSettings) -> Result<(), String> {
    let settings_path = settings_file_path()
        .ok_or_else(|| "failed to locate system config directory".to_string())?;
    let parent = settings_path
        .parent()
        .ok_or_else(|| "invalid settings path".to_string())?;
    fs::create_dir_all(parent)
        .map_err(|err| format!("failed to create config directory: {err}"))?;
    let contents = serde_json::to_string_pretty(settings)
        .map_err(|err| format!("failed to encode settings: {err}"))?;
    fs::write(settings_path, contents).map_err(|err| format!("failed to write settings: {err}"))
}

fn settings_file_path() -> Option<PathBuf> {
    dirs::config_dir().map(|dir| dir.join(APP_CONFIG_DIR_NAME).join(SETTINGS_FILE_NAME))
}

fn initial_receive_dir() -> PathBuf {
    if let Some(path) = std::env::var_os(RECEIVE_DIR_ENV) {
        return PathBuf::from(path);
    }

    default_receive_dir()
}

fn default_receive_dir() -> PathBuf {
    if let Some(download_dir) = dirs::download_dir() {
        return download_dir.join("FileTransfer");
    }

    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));

    home.join("Downloads").join("FileTransfer")
}

fn sanitize_dns_label(value: &str) -> String {
    let mut label = value
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' {
                ch
            } else {
                '-'
            }
        })
        .collect::<String>();

    while label.contains("--") {
        label = label.replace("--", "-");
    }

    label = label.trim_matches('-').to_string();

    if label.is_empty() {
        "filetransfer-device".to_string()
    } else {
        label
    }
}

fn sanitize_instance_name(value: &str) -> String {
    let name = value.trim();
    if name.is_empty() {
        "FileTransfer Device".to_string()
    } else {
        name.to_string()
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_else(|_| Duration::from_secs(0))
        .as_millis() as u64
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .manage(AppState::new())
        .plugin(tauri_plugin_dialog::init())
        .invoke_handler(tauri::generate_handler![
            get_local_device,
            get_receive_dir,
            set_receive_dir,
            list_peers,
            send_transfer_request,
            respond_transfer_request,
            send_file_transfer,
            cancel_transfer
        ])
        .setup(|app| {
            if cfg!(debug_assertions) {
                app.handle().plugin(
                    tauri_plugin_log::Builder::default()
                        .level(log::LevelFilter::Info)
                        .build(),
                )?;
            }
            let app_state = app.state::<AppState>().inner().clone();
            if let Err(err) = start_control_server(app.handle().clone(), app_state.clone()) {
                log::error!("control server startup failed: {err}");
            }
            if let Err(err) = start_discovery(app_state) {
                log::error!("discovery startup failed: {err}");
            }
            start_health_checker(app.state::<AppState>().inner().clone());
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
