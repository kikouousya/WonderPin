// File: src/fs_watcher.rs

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;
use std::collections::HashMap;

#[derive(Debug, Clone)]
pub enum FsEvent {
    Created(PathBuf),
    Modified(PathBuf),
    Deleted(PathBuf),
    Renamed { from: PathBuf, to: PathBuf },
}

pub struct FsWatcher {
    tx: mpsc::Sender<FsEvent>,
    watched: Vec<PathBuf>,
    watcher_handles: Vec<thread::JoinHandle<()>>,
    stop_flag: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl FsWatcher {
    pub fn new(tx: mpsc::Sender<FsEvent>) -> Self {
        Self {
            tx,
            watched: Vec::new(),
            watcher_handles: Vec::new(),
            stop_flag: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }
    }

    pub fn watch(&mut self, path: &Path) {
        if self.watched.contains(&path.to_path_buf()) {
            return;
        }
        self.watched.push(path.to_path_buf());

        let path = path.to_path_buf();
        let tx = self.tx.clone();
        let stop = self.stop_flag.clone();

        let handle = thread::spawn(move || {
            watch_directory_polling(path, tx, stop);
        });

        self.watcher_handles.push(handle);
    }

    pub fn unwatch(&mut self, path: &Path) {
        self.watched.retain(|p| p != path);
        // Note: actual thread would need signaling to stop watching specific path
    }

    /// Stop watching all paths and start watching a new one.
    /// Used when switching layout folders.
    pub fn switch_watch(&mut self, new_path: &Path) {
        println!("Switching watch to new path: {:?}", new_path);
        // Stop all existing watchers
        self.stop_flag
            .store(true, std::sync::atomic::Ordering::Relaxed);
        println!("Signaled all watcher threads to stop.");
        for handle in self.watcher_handles.drain(..) {
            let _ = handle.join();
        }
        println!("All watcher threads stopped.");
        self.watched.clear();
        println!("Cleared watched paths.");
        // Reset stop flag and start watching new path
        self.stop_flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.watch(new_path);
        println!("Started watching new path: {:?}", new_path);
    }

    /// Get the list of currently watched paths.
    pub fn watched_paths(&self) -> &[PathBuf] {
        &self.watched
    }
}

impl Drop for FsWatcher {
    fn drop(&mut self) {
        self.stop_flag
            .store(true, std::sync::atomic::Ordering::Relaxed);
        // Wait for threads to finish
        for handle in self.watcher_handles.drain(..) {
            let _ = handle.join();
        }
    }
}

/// Polling-based directory watcher. In production, use ReadDirectoryChangesW on Windows.
fn watch_directory_polling(
    path: PathBuf,
    tx: mpsc::Sender<FsEvent>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
) {
    #[cfg(target_os = "windows")]
    {
        // Use Win32 ReadDirectoryChangesW for efficient watching
        watch_directory_win32(path, tx, stop);
    }

    #[cfg(not(target_os = "windows"))]
    {
        // Fallback polling
        let mut snapshot: HashMap<PathBuf, std::time::SystemTime> = HashMap::new();

        // Initial scan
        if let Ok(entries) = std::fs::read_dir(&path) {
            for entry in entries.flatten() {
                let p = entry.path();
                if let Ok(meta) = p.metadata() {
                    if let Ok(modified) = meta.modified() {
                        snapshot.insert(p, modified);
                    }
                }
            }
        }

        while !stop.load(std::sync::atomic::Ordering::Relaxed) {
            thread::sleep(Duration::from_secs(2));

            let mut current: HashMap<PathBuf, std::time::SystemTime> = HashMap::new();
            if let Ok(entries) = std::fs::read_dir(&path) {
                for entry in entries.flatten() {
                    let p = entry.path();
                    if let Ok(meta) = p.metadata() {
                        if let Ok(modified) = meta.modified() {
                            current.insert(p, modified);
                        }
                    }
                }
            }

            // Detect changes
            for (p, time) in &current {
                match snapshot.get(p) {
                    None => {
                        let _ = tx.send(FsEvent::Created(p.clone()));
                    }
                    Some(old_time) if old_time != time => {
                        let _ = tx.send(FsEvent::Modified(p.clone()));
                    }
                    _ => {}
                }
            }

            for p in snapshot.keys() {
                if !current.contains_key(p) {
                    let _ = tx.send(FsEvent::Deleted(p.clone()));
                }
            }

            snapshot = current;
        }
    }
}

#[cfg(target_os = "windows")]
fn watch_directory_win32(
    path: PathBuf,
    tx: mpsc::Sender<FsEvent>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
) {
    use std::ffi::c_void;
    use std::mem::zeroed;
    use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OVERLAPPED, FILE_LIST_DIRECTORY,
        FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE,
        FILE_NOTIFY_CHANGE_SIZE, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
        OPEN_EXISTING, ReadDirectoryChangesW,
    };
    use windows::Win32::System::IO::{GetOverlappedResult, OVERLAPPED};
    use windows::Win32::System::Threading::{CreateEventW, ResetEvent, WaitForSingleObject};

    unsafe {
        let wide_path: Vec<u16> = path
            .to_string_lossy()
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();

        let handle = match CreateFileW(
            windows::core::PCWSTR(wide_path.as_ptr()),
            FILE_LIST_DIRECTORY.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED,
            None,
        ) {
            Ok(h) => h,
            Err(_) => return,
        };

        let event = match CreateEventW(None, true, false, None) {
            Ok(e) => e,
            Err(_) => {
                let _ = CloseHandle(handle);
                return;
            }
        };

        let mut buffer = vec![0u8; 8192];

        while !stop.load(std::sync::atomic::Ordering::Relaxed) {
            let mut overlapped: OVERLAPPED = zeroed();
            overlapped.hEvent = event;
            let _ = ResetEvent(event);

            let result = ReadDirectoryChangesW(
                handle,
                buffer.as_mut_ptr() as *mut c_void,
                buffer.len() as u32,
                true.into(), // Watch subtree
                FILE_NOTIFY_CHANGE_FILE_NAME
                    | FILE_NOTIFY_CHANGE_LAST_WRITE
                    | FILE_NOTIFY_CHANGE_SIZE,
                None,
                Some(&mut overlapped),
                None,
            );

            if result.is_err() {
                thread::sleep(Duration::from_millis(100));
                continue;
            }

            // Poll the event with a timeout so we can check the stop flag
            loop {
                let wait = WaitForSingleObject(event, 500);
                if wait == WAIT_OBJECT_0 {
                    break; // I/O completed
                }
                // Timeout — check if we should stop
                if stop.load(std::sync::atomic::Ordering::Relaxed) {
                    // Cancel pending I/O before exiting
                    let _ = windows::Win32::System::IO::CancelIoEx(handle, Some(&overlapped));
                    let _ = CloseHandle(event);
                    let _ = CloseHandle(handle);
                    return;
                }
            }

            let mut bytes_returned: u32 = 0;
            if GetOverlappedResult(handle, &overlapped, &mut bytes_returned, false).is_err()
                || bytes_returned == 0
            {
                continue;
            }

            // Parse FILE_NOTIFY_INFORMATION structures
            let mut offset: usize = 0;
            loop {
                if offset + 12 > bytes_returned as usize {
                    break;
                }

                let next_offset =
                    u32::from_le_bytes(buffer[offset..offset + 4].try_into().unwrap_or([0; 4]));
                let action =
                    u32::from_le_bytes(buffer[offset + 4..offset + 8].try_into().unwrap_or([0; 4]));
                let name_len = u32::from_le_bytes(
                    buffer[offset + 8..offset + 12].try_into().unwrap_or([0; 4]),
                ) as usize;

                let name_start = offset + 12;
                let name_end = name_start + name_len;
                if name_end > bytes_returned as usize {
                    break;
                }

                let name_bytes = &buffer[name_start..name_end];
                let name_u16: Vec<u16> = name_bytes
                    .chunks(2)
                    .map(|c| u16::from_le_bytes(c.try_into().unwrap_or([0; 2])))
                    .collect();
                let name = String::from_utf16_lossy(&name_u16);
                let full_path = path.join(&name);

                match action {
                    1 => {
                        // FILE_ACTION_ADDED
                        let _ = tx.send(FsEvent::Created(full_path));
                    }
                    2 => {
                        // FILE_ACTION_REMOVED
                        let _ = tx.send(FsEvent::Deleted(full_path));
                    }
                    3 => {
                        // FILE_ACTION_MODIFIED
                        let _ = tx.send(FsEvent::Modified(full_path));
                    }
                    4 => {
                        // FILE_ACTION_RENAMED_OLD_NAME
                        // Next entry should be RENAMED_NEW_NAME
                    }
                    5 => {
                        // FILE_ACTION_RENAMED_NEW_NAME
                        // Would need to pair with previous RENAMED_OLD_NAME
                        let _ = tx.send(FsEvent::Created(full_path));
                    }
                    _ => {}
                }

                if next_offset == 0 {
                    break;
                }
                offset += next_offset as usize;
            }
        }

        let _ = CloseHandle(event);
        let _ = CloseHandle(handle);
    }
}