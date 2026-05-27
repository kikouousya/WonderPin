// File: src/wanderer_api.rs

use std::io;
use std::path::PathBuf;
use std::sync::mpsc;
use std::thread;

use serde::{Deserialize, Serialize};

use crate::config::WandererConfig;

// ─── Shared metadata ─────────────────────────────────────────────────

/// Metadata for a single file transferred between Wanderer ↔ WonderPin.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WandererFileMeta {
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub hash: String,
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub handler_type: String,
    #[serde(default)]
    pub remote_url: String,
    #[serde(default)]
    pub remote_page_url: String,
    #[serde(default)]
    pub filename: String,
    #[serde(default)]
    pub mime_type: String,
    #[serde(default)]
    pub thumbnail_path: String,
    #[serde(default)]
    pub width: u32,
    #[serde(default)]
    pub height: u32,
}

/// Sidecar JSON written by Wanderer alongside clipboard/drag operations.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WandererMetaSidecar {
    pub timestamp: u64,
    pub source: String,
    #[serde(default)]
    pub context_key: String,
    pub items: Vec<WandererFileMeta>,
}

// ─── Protocol messages ───────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum WandererMessage {
    AddImages { paths: Vec<PathBuf> },
    AddBuffers { buffers: Vec<Vec<u8>> },
    AddFolder { path: PathBuf },
    AddImagesWithMeta { items: Vec<WandererFileMeta> },
    SyncUpdate { path: PathBuf },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum OutgoingMessage {
    FileUpdated { path: PathBuf },
    StickerAdded { path: PathBuf, sticker_id: u64 },
    StickerRemoved { sticker_id: u64 },
    OpenInWanderer { items: Vec<WandererFileMeta> },
    OpenLayoutFolderInWanderer { folder_path: PathBuf, items: Vec<WandererFileMeta> },
    Shutdown,
}

// ─── Bridge ──────────────────────────────────────────────────────────

pub struct WandererBridge {
    config: WandererConfig,
    incoming_rx: Option<mpsc::Receiver<WandererMessage>>,
    outgoing_tx: Option<mpsc::Sender<OutgoingMessage>>,
    listener_handle: Option<thread::JoinHandle<()>>,
    sender_handle: Option<thread::JoinHandle<()>>,
}

impl WandererBridge {
    pub fn new(config: &WandererConfig) -> Self {
        // if !config.enabled {
        //     eprintln!("[wanderer-bridge] disabled by config");
        //     return Self {
        //         config: config.clone(),
        //         incoming_rx: None,
        //         outgoing_tx: None,
        //         listener_handle: None,
        //         sender_handle: None,
        //     };
        // }

        let (in_tx, in_rx) = mpsc::channel();
        let (out_tx, out_rx) = mpsc::channel();

        let pipe_name = config.api_pipe_name.clone();
        eprintln!("[wanderer-bridge] enabled, starting pipe threads on {}", pipe_name);

        // Listener thread: reads from named pipe
        let listener = thread::spawn(move || {
            start_pipe_listener(&pipe_name, in_tx);
        });

        let pipe_name2 = config.api_pipe_name.clone();
        // Sender thread: writes to named pipe
        let sender = thread::spawn(move || {
            start_pipe_sender(&pipe_name2, out_rx);
        });

        Self {
            config: config.clone(),
            incoming_rx: Some(in_rx),
            outgoing_tx: Some(out_tx),
            listener_handle: Some(listener),
            sender_handle: Some(sender),
        }
    }

    pub fn poll_incoming(&self) -> Vec<WandererMessage> {
        let Some(rx) = &self.incoming_rx else {
            return Vec::new();
        };

        let mut messages = Vec::new();
        while let Ok(msg) = rx.try_recv() {
            messages.push(msg);
        }
        messages
    }

    pub fn notify_file_updated(&self, path: &PathBuf) {
        if let Some(tx) = &self.outgoing_tx {
            let _ = tx.send(OutgoingMessage::FileUpdated { path: path.clone() });
        }
    }

    pub fn notify_sticker_added(&self, path: &PathBuf, sticker_id: u64) {
        if let Some(tx) = &self.outgoing_tx {
            let _ = tx.send(OutgoingMessage::StickerAdded {
                path: path.clone(),
                sticker_id,
            });
        }
    }

    pub fn notify_sticker_removed(&self, sticker_id: u64) {
        if let Some(tx) = &self.outgoing_tx {
            let _ = tx.send(OutgoingMessage::StickerRemoved { sticker_id });
        }
    }

    /// Send selected stickers to Wanderer for browsing in MaterialExplorer.
    pub fn open_in_wanderer(&self, items: Vec<WandererFileMeta>) {
        if let Some(tx) = &self.outgoing_tx {
            eprintln!("[wanderer-bridge] open_in_wanderer: sending {} items", items.len());
            let _ = tx.send(OutgoingMessage::OpenInWanderer { items });
        } else {
            eprintln!("[wanderer-bridge] open_in_wanderer: bridge not enabled, outgoing_tx is None");
        }
    }

    /// Send layout folder and sticker list to Wanderer.
    pub fn open_layout_folder_in_wanderer(&self, folder_path: PathBuf, items: Vec<WandererFileMeta>) {
        if let Some(tx) = &self.outgoing_tx {
            let _ = tx.send(OutgoingMessage::OpenLayoutFolderInWanderer { folder_path, items });
        }
    }

    pub fn notify_shutdown(&self) {
        if let Some(tx) = &self.outgoing_tx {
            let _ = tx.send(OutgoingMessage::Shutdown);
        }
    }
}

impl Drop for WandererBridge {
    fn drop(&mut self) {
        self.notify_shutdown();
    }
}

// ─── Named pipe implementation ───────────────────────────────────────

#[cfg(target_os = "windows")]
fn start_pipe_listener(pipe_name: &str, tx: mpsc::Sender<WandererMessage>) {
    use std::ffi::c_void;
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL,
    };
    use windows::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW,
        PIPE_READMODE_MESSAGE, PIPE_TYPE_MESSAGE, PIPE_WAIT,
    };
    use windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES;

    // PIPE_ACCESS_DUPLEX = 0x3
    let pipe_access_duplex = FILE_FLAGS_AND_ATTRIBUTES(0x00000003);

    let wide_name: Vec<u16> = pipe_name.encode_utf16().chain(std::iter::once(0)).collect();

    loop {
        unsafe {
            let pipe = CreateNamedPipeW(
                windows::core::PCWSTR(wide_name.as_ptr()),
                pipe_access_duplex,
                PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_WAIT,
                1,
                4096,
                4096,
                0,
                None,
            );

            if pipe.is_invalid() {
                thread::sleep(std::time::Duration::from_secs(5));
                continue;
            }

            if ConnectNamedPipe(pipe, None).is_err() {
                let _ = CloseHandle(pipe);
                continue;
            }

            // Read message
            let mut buffer = vec![0u8; 65536];
            let mut bytes_read: u32 = 0;
            let result = windows::Win32::Storage::FileSystem::ReadFile(
                pipe,
                Some(&mut buffer),
                Some(&mut bytes_read),
                None,
            );

            if result.is_ok() && bytes_read > 0 {
                let data = &buffer[..bytes_read as usize];
                if let Ok(msg) = serde_json::from_slice::<WandererMessage>(data) {
                    let _ = tx.send(msg);
                }
            }

            let _ = CloseHandle(pipe);
        }
    }
}

#[cfg(target_os = "windows")]
fn start_pipe_sender(pipe_name: &str, rx: mpsc::Receiver<OutgoingMessage>) {
    let send_pipe_name = format!("{}_out", pipe_name);

    while let Ok(msg) = rx.recv() {
        if matches!(msg, OutgoingMessage::Shutdown) {
            break;
        }

        // Try to connect to wanderer's listening pipe
        let wide_name: Vec<u16> = send_pipe_name
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();

        unsafe {
            let pipe = windows::Win32::Storage::FileSystem::CreateFileW(
                windows::core::PCWSTR(wide_name.as_ptr()),
                windows::Win32::Storage::FileSystem::FILE_GENERIC_WRITE.0,
                windows::Win32::Storage::FileSystem::FILE_SHARE_NONE,
                None,
                windows::Win32::Storage::FileSystem::OPEN_EXISTING,
                windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_NORMAL,
                None,
            );

            let pipe = match pipe {
                Ok(p) => {
                    eprintln!("[wanderer-bridge] connected to send pipe");
                    p
                },
                Err(e) => {
                    eprintln!("[wanderer-bridge] cannot connect to Wanderer pipe: {e}");
                    continue; // Wanderer not available
                }
            };

            if let Ok(data) = serde_json::to_vec(&msg) {
                let mut written: u32 = 0;
                let _ = windows::Win32::Storage::FileSystem::WriteFile(
                    pipe,
                    Some(&data),
                    Some(&mut written),
                    None,
                );
                eprintln!("[wanderer-bridge] sent {} bytes", written);
            }

            let _ = windows::Win32::Foundation::CloseHandle(pipe);
        }
    }
}

#[cfg(not(target_os = "windows"))]
fn start_pipe_listener(_pipe_name: &str, _tx: mpsc::Sender<WandererMessage>) {
    // Unix socket implementation would go here
    loop {
        thread::sleep(std::time::Duration::from_secs(60));
    }
}

#[cfg(not(target_os = "windows"))]
fn start_pipe_sender(_pipe_name: &str, rx: mpsc::Receiver<OutgoingMessage>) {
    while let Ok(msg) = rx.recv() {
        if matches!(msg, OutgoingMessage::Shutdown) {
            break;
        }
    }
}

// ─── Metadata sidecar helpers ────────────────────────────────────────

/// Read Wanderer metadata sidecar from the temp directory.
/// Returns None if the file doesn't exist, is too old (>30s), or invalid.
pub fn read_wanderer_meta_sidecar(filename: &str) -> Option<WandererMetaSidecar> {
    let temp_dir = std::env::temp_dir();
    let meta_path = temp_dir.join(filename);
    if !meta_path.exists() {
        return None;
    }
    let content = std::fs::read_to_string(&meta_path).ok()?;
    let sidecar: WandererMetaSidecar = serde_json::from_str(&content).ok()?;
    // Only accept sidecars written within the last 30 seconds
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    if now_ms.saturating_sub(sidecar.timestamp) > 30_000 {
        return None;
    }
    Some(sidecar)
}

/// Try to read clipboard metadata sidecar written by Wanderer's copy operation.
pub fn read_clipboard_meta() -> Option<WandererMetaSidecar> {
    read_wanderer_meta_sidecar("wanderer-clipboard-meta.json")
}

/// Try to read drag metadata sidecar written by Wanderer's drag operation.
pub fn read_drag_meta() -> Option<WandererMetaSidecar> {
    read_wanderer_meta_sidecar("wanderer-drag-meta.json")
}

/// Try to read sticker metadata sidecar written by Wanderer's addWithMeta operation.
pub fn read_sticker_meta() -> Option<WandererMetaSidecar> {
    read_wanderer_meta_sidecar("wanderer-sticker-meta.json")
}

/// Build WandererFileMeta from a sticker's source path.
pub fn meta_from_sticker_path(path: &std::path::Path) -> WandererFileMeta {
    WandererFileMeta {
        path: path.to_string_lossy().to_string(),
        hash: String::new(),
        id: String::new(),
        handler_type: "local".to_string(),
        remote_url: String::new(),
        remote_page_url: String::new(),
        filename: path.file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default(),
        mime_type: String::new(),
        thumbnail_path: String::new(),
        width: 0,
        height: 0,
    }
}