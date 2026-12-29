//! Single-instance support for Windows.
//!
//! A named global mutex picks the primary instance; a later process with a startup file path
//! forwards a newline-terminated `OPEN:<path>` (or `WAKE` on shutdown) over an interprocess local
//! socket (named pipe on Windows) and returns `Secondary`. `app::bootstrap` calls `try_acquire_lock`
//! only when a startup media path is given; setting `single_instance` (default true).

use std::ffi::OsStr;
use std::io::{BufRead, BufReader, Write};
use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use interprocess::local_socket::{prelude::*, GenericNamespaced, ListenerOptions, Stream};

use winapi::shared::minwindef::FALSE;
use winapi::shared::winerror::ERROR_ALREADY_EXISTS;
use winapi::um::errhandlingapi::GetLastError;
use winapi::um::handleapi::CloseHandle;
use winapi::um::synchapi::CreateMutexW;
use winapi::um::winnt::HANDLE;

/// Named global mutex that serializes primary/secondary launches.
const MUTEX_NAME: &str = "Global\\RustImageViewer_SingleInstance_A7F3B2C1";

/// Interprocess local socket name for open-file forwarding and the shutdown wake; on Windows
/// this maps to a namespaced transport backed by named pipes.
const IPC_SOCKET_NAME: &str = "RustImageViewer_SingleInstance_A7F3B2C1.sock";
/// Message `Drop` sends to unblock the listener's accept loop; the loop breaks only once
/// `shutdown_flag` is set.
const IPC_WAKE_MESSAGE: &str = "WAKE";

/// Result of attempting to acquire the single-instance lock.
pub enum SingleInstanceResult {
    /// First holder of the mutex; owns the lock guard and the listener thread.
    Primary(SingleInstanceLock),
    /// Another instance holds the mutex; any `file_path` was forwarded best-effort (failures are
    /// silent) and this process should exit.
    Secondary,
    /// Single-instance mode is disabled, or `CreateMutexW` failed (null handle).
    Disabled,
}

/// RAII guard holding the single-instance mutex. `Drop` sets `shutdown_flag`, wakes and joins the
/// listener thread, then closes the mutex handle so a later instance can become primary.
pub struct SingleInstanceLock {
    mutex_handle: HANDLE,
    shutdown_flag: Arc<AtomicBool>,
    listener_thread: Option<thread::JoinHandle<()>>,
}

// SAFETY: the raw HANDLE is privately owned (never shared, never dereferenced) and only passed to
// CloseHandle in Drop, which is thread-agnostic on Windows; the other fields (Arc<AtomicBool>,
// JoinHandle) are Send. Moving the guard across threads cannot alias the handle or double-close.
unsafe impl Send for SingleInstanceLock {}

impl Drop for SingleInstanceLock {
    fn drop(&mut self) {
        // Order matters: set the flag before waking the blocked accept, then join the listener
        // before closing the mutex so shutdown never races a wake message handler.
        self.shutdown_flag.store(true, Ordering::SeqCst);
        wake_pipe_listener();

        if let Some(handle) = self.listener_thread.take() {
            let _ = handle.join();
        }

        if !self.mutex_handle.is_null() {
            // SAFETY: non-null handle returned by CreateMutexW and owned solely by this guard,
            // closed exactly once here (Drop runs once, listener thread already joined).
            unsafe {
                CloseHandle(self.mutex_handle);
            }
        }
    }
}

/// Encode `s` as a NUL-terminated UTF-16 buffer for Win32 wide-string APIs.
fn to_wide_null(s: &str) -> Vec<u16> {
    OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn send_message_to_primary(message: &str) -> bool {
    let name = match IPC_SOCKET_NAME.to_ns_name::<GenericNamespaced>() {
        Ok(name) => name,
        Err(_) => return false,
    };

    let mut stream = match Stream::connect(name) {
        Ok(stream) => stream,
        Err(_) => return false,
    };

    let mut payload = String::with_capacity(message.len() + 1);
    payload.push_str(message);
    payload.push('\n');

    if stream.write_all(payload.as_bytes()).is_err() {
        return false;
    }

    stream.flush().is_ok()
}

fn send_file_path_to_primary(path: &PathBuf) -> bool {
    let payload = format!("OPEN:{}", path.to_string_lossy());
    let sent = send_message_to_primary(&payload);
    if sent {
        tracing::debug!(target: "single_instance", path = %path.display(), "forwarded file path to primary");
    }
    sent
}

fn wake_pipe_listener() {
    let _ = send_message_to_primary(IPC_WAKE_MESSAGE);
}

/// Attempt to acquire the single-instance lock.
///
/// `Disabled` when `enabled` is false or `CreateMutexW` fails (null handle). The first holder
/// returns `Primary` with the guard and a running listener thread; an existing mutex holder
/// closes its own handle, forwards `file_path` (best-effort) when present, and returns `Secondary`.
pub fn try_acquire_lock(
    enabled: bool,
    file_path: Option<&PathBuf>,
    on_file_received: impl Fn(PathBuf) + Send + 'static,
) -> SingleInstanceResult {
    if !enabled {
        return SingleInstanceResult::Disabled;
    }

    let mutex_name_wide = to_wide_null(MUTEX_NAME);
    let mutex_handle =
        // SAFETY: null LPSECURITY_ATTRIBUTES and bInheritHandle=FALSE are valid; mutex_name_wide
        // is a live NUL-terminated UTF-16 buffer for the call. Returns NULL on failure (checked
        // below) or an owned handle; GetLastError is read immediately after, with no intervening
        // Win32 call.
        unsafe { CreateMutexW(std::ptr::null_mut(), FALSE, mutex_name_wide.as_ptr()) };

    if mutex_handle.is_null() {
        return SingleInstanceResult::Disabled;
    }

    // SAFETY: no arguments; per Win32 contract GetLastError must be read immediately after
    // CreateMutexW (only a null check in between) to observe ERROR_ALREADY_EXISTS.
    let last_error = unsafe { GetLastError() };

    if last_error == ERROR_ALREADY_EXISTS {
        // SAFETY: handle came from CreateMutexW, is non-null (checked above), and is owned solely
        // by this branch; closed exactly once before returning Secondary.
        unsafe {
            CloseHandle(mutex_handle);
        }

        if let Some(path) = file_path {
            let _ = send_file_path_to_primary(path);
        }

        return SingleInstanceResult::Secondary;
    }

    tracing::debug!(target: "single_instance", "primary instance listener starting");
    let shutdown_flag = Arc::new(AtomicBool::new(false));
    let shutdown_flag_clone = Arc::clone(&shutdown_flag);

    let listener_thread = thread::spawn(move || {
        run_socket_listener(shutdown_flag_clone, on_file_received);
    });

    SingleInstanceResult::Primary(SingleInstanceLock {
        mutex_handle,
        shutdown_flag,
        listener_thread: Some(listener_thread),
    })
}

/// Listen on the local socket; deliver `OPEN:<path>` messages whose path exists to
/// `on_file_received`, and stop after a `WAKE` message once `shutdown_flag` is set.
fn run_socket_listener(
    shutdown_flag: Arc<AtomicBool>,
    on_file_received: impl Fn(PathBuf) + Send + 'static,
) {
    let name = match IPC_SOCKET_NAME.to_ns_name::<GenericNamespaced>() {
        Ok(name) => name,
        Err(_) => return,
    };

    let listener = match ListenerOptions::new().name(name).create_sync() {
        Ok(listener) => listener,
        Err(_) => return,
    };

    for conn_result in listener.incoming() {
        if shutdown_flag.load(Ordering::SeqCst) {
            break;
        }

        let conn = match conn_result {
            Ok(conn) => conn,
            Err(_) => continue,
        };

        let mut reader = BufReader::new(conn);
        let mut message = String::new();
        if reader.read_line(&mut message).is_err() {
            continue;
        }

        let message = message.trim_end_matches(&['\r', '\n'][..]);
        if message == IPC_WAKE_MESSAGE {
            if shutdown_flag.load(Ordering::SeqCst) {
                break;
            }
        } else if let Some(path_str) = message.strip_prefix("OPEN:") {
            let path = PathBuf::from(path_str.trim());
            if path.exists() {
                tracing::debug!(target: "single_instance", path = %path.display(), "received open request from secondary instance");
                on_file_received(path);
            }
        }
    }
}

/// Channel-based file receiver for use with egui's event loop.
type WakeCallback = Arc<dyn Fn() + Send + Sync>;

pub struct FileReceiver {
    receiver: crossbeam_channel::Receiver<PathBuf>,
    wake_callback: Arc<Mutex<Option<WakeCallback>>>,
}

impl FileReceiver {
    /// Create a channel pair: the returned receiver plus the sender callback handed to
    /// `try_acquire_lock` (called on the listener thread; wakes the UI after queueing a path).
    pub fn new() -> (Self, impl Fn(PathBuf) + Send + 'static) {
        let (sender, receiver) = crossbeam_channel::unbounded();
        let wake_callback: Arc<Mutex<Option<WakeCallback>>> = Arc::new(Mutex::new(None));
        let wake_for_callback = Arc::clone(&wake_callback);

        let callback = move |path: PathBuf| {
            if sender.send(path).is_ok() {
                let wake = wake_for_callback
                    .lock()
                    .ok()
                    .and_then(|slot| slot.as_ref().cloned());
                if let Some(wake) = wake {
                    wake();
                }
            }
        };
        (
            FileReceiver {
                receiver,
                wake_callback,
            },
            callback,
        )
    }

    /// Try to receive a file path without blocking.
    pub fn try_recv(&self) -> Option<PathBuf> {
        self.receiver.try_recv().ok()
    }

    /// Register a wake callback used to notify the UI thread about new files.
    pub fn set_wake_callback(&self, wake: impl Fn() + Send + Sync + 'static) {
        if let Ok(mut slot) = self.wake_callback.lock() {
            *slot = Some(Arc::new(wake));
        }
    }
}
