//! Shared Tokio runtime for background workers (blocking I/O and CPU-bound work).
//!
//! The eframe/egui GUI thread stays synchronous; dispatch work via `spawn_blocking_or_thread`.
//! Cargo enables only `rt-multi-thread`, `sync` and `time`, and the builder enables only `time`
//! (no IO/net driver): jobs run on the blocking pool, not as async IO tasks.
use std::sync::OnceLock;

static TOKIO_RUNTIME: OnceLock<Option<tokio::runtime::Runtime>> = OnceLock::new();

fn build_runtime() -> Option<tokio::runtime::Runtime> {
    let worker_threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .max(2)
        .min(16);

    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(worker_threads)
        .max_blocking_threads(worker_threads.saturating_mul(4).max(8))
        .thread_name("riv-tokio")
        .enable_time()
        .build()
        .ok()
}

fn runtime() -> Option<&'static tokio::runtime::Runtime> {
    TOKIO_RUNTIME.get_or_init(build_runtime).as_ref()
}

/// Builds the process-wide runtime once (`OnceLock`); returns whether Tokio is available.
/// `bootstrap::main` calls this eagerly but ignores the bool; `spawn_blocking_or_thread` falls
/// back to OS threads when it is `false`.
pub fn init_runtime() -> bool {
    runtime().is_some()
}

/// Spawns a background worker; falls back to an OS thread when Tokio is unavailable.
/// Tokio path ignores `thread_name` (runtime threads are named `riv-tokio`); it only names the
/// fallback OS thread. Spawn failures are swallowed (job dropped); there is no completion handle.
pub fn spawn_blocking_or_thread<F>(thread_name: &str, job: F)
where
    F: FnOnce() + Send + 'static,
{
    let mut job = Some(job);

    if let Some(runtime) = runtime() {
        if let Some(task) = job.take() {
            let _ = runtime.spawn_blocking(task);
            return;
        }
    }

    if let Some(task) = job.take() {
        let _ = std::thread::Builder::new()
            .name(thread_name.to_string())
            .spawn(task);
    }
}
