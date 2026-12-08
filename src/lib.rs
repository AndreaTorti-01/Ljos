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
