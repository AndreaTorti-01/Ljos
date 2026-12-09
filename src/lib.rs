pub mod app;
pub mod auto;
pub mod color;
pub mod crop;
pub mod display_icc;
pub mod export;
pub mod film;
pub mod geometry;
pub mod gpu;
pub mod jpeg;
pub mod library;
pub mod presets;
pub mod lens;
pub mod lossless;
pub mod perspective;
pub mod raw;
pub mod render;
pub mod settings;
pub mod tone;
pub mod xmp;

/// Runs `f` on a thread pool that leaves one core free, for background work (export,
/// its preview, batch presets) that would otherwise take every core: the UI thread
/// keeps a core to draw on, so it doesn't stutter on machines with few cores.
pub fn in_background<T: Send>(f: impl FnOnce() -> T + Send) -> T {
    static POOL: std::sync::OnceLock<Option<rayon::ThreadPool>> = std::sync::OnceLock::new();
    let pool = POOL.get_or_init(|| {
        let n = std::thread::available_parallelism().map_or(2, |n| n.get());
        rayon::ThreadPoolBuilder::new().num_threads(n.saturating_sub(1).max(1)).thread_name(|i| format!("background {i}")).build().ok()
    });
    match pool {
        Some(p) => p.install(f),
        None => f(),
    }
}

/// Runs `f`, turning a panic (e.g. from a decoder on a malformed file) into an error so
/// that worker threads keep running.
pub fn catch<T>(f: impl FnOnce() -> anyhow::Result<T>) -> anyhow::Result<T> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
        Ok(r) => r,
        Err(p) => {
            let msg = p.downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| p.downcast_ref::<String>().cloned());
            Err(anyhow::anyhow!("internal error: {}", msg.unwrap_or_else(|| "panic".into())))
        }
    }
}
