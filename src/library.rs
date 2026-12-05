//! The set of photos being worked on: folder scanning, thumbnails from embedded
//! previews (background threads), and reject handling. Rejected photos are moved,
//! together with their sidecar, into a `Rejected` subfolder; nothing is ever deleted.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, mpsc};

use anyhow::{Context, Result};

use crate::raw;
use crate::xmp;

pub const REJECTED_DIR: &str = "Rejected";
pub const THUMB_SIZE: u32 = 320;

pub struct Photo {
    pub path: PathBuf,
    pub name: String,
    pub rejected: bool,
    pub thumb: Option<eframe::egui::TextureHandle>,
    pub thumb_failed: bool,
    /// The photo has edits in its sidecar.
    pub edited: bool,
}

pub struct Thumb {
    pub path: PathBuf,
    pub image: Option<eframe::egui::ColorImage>,
}

/// Background thumbnail decoding: a LIFO-ish queue served by a few threads.
pub struct ThumbWorkers {
    queue: Arc<(Mutex<VecDeque<PathBuf>>, Condvar)>,
    pub rx: mpsc::Receiver<Thumb>,
}

impl ThumbWorkers {
    pub fn new(threads: usize, ctx: eframe::egui::Context) -> Self {
        let queue: Arc<(Mutex<VecDeque<PathBuf>>, Condvar)> = Arc::default();
        let (tx, rx) = mpsc::channel();
        for _ in 0..threads {
            let q = queue.clone();
            let tx = tx.clone();
            let ctx = ctx.clone();
            std::thread::Builder::new()
                .name("thumbs".into())
                .spawn(move || {
                    loop {
                        let path = {
                            let mut g = q.0.lock().unwrap();
                            loop {
                                if let Some(p) = g.pop_front() {
                                    break p;
                                }
                                g = q.1.wait(g).unwrap();
                            }
                        };
                        let image = crate::catch(|| raw::embedded_preview(&path, THUMB_SIZE)).ok().map(|img| {
                            eframe::egui::ColorImage::from_rgb([img.width() as usize, img.height() as usize], img.as_raw())
                        });
                        if tx.send(Thumb { path, image }).is_err() {
                            return;
                        }
                        ctx.request_repaint();
                    }
                })
                .expect("spawn thumbnail thread");
        }
        Self { queue, rx }
    }

    pub fn request(&self, paths: impl IntoIterator<Item = PathBuf>) {
        let mut g = self.queue.0.lock().unwrap();
        g.extend(paths);
        self.queue.1.notify_all();
    }

    /// Moves a path to the front of the queue (visible thumbnails first).
    pub fn prioritize(&self, path: &Path) {
        let mut g = self.queue.0.lock().unwrap();
        if let Some(i) = g.iter().position(|p| p == path) {
            let p = g.remove(i).unwrap();
            g.push_front(p);
        }
    }
}

/// Raw files directly inside a folder (not recursive), sorted by name.
pub fn scan_folder(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|rd| rd.flatten().map(|e| e.path()).filter(|p| p.is_file() && raw::is_raw_path(p)).collect())
        .unwrap_or_default();
    v.sort();
    v
}

/// Expands command-line / dialog inputs (files and folders) into raw files.
pub fn expand(inputs: &[PathBuf]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for p in inputs {
        if p.is_dir() {
            out.extend(scan_folder(p));
        } else if raw::is_raw_path(p) {
            out.push(p.clone());
        }
    }
    out.dedup();
    out
}

pub fn photo_for(path: PathBuf) -> Photo {
    let sc = xmp::read_sidecar(&path).unwrap_or_default();
    Photo {
        name: path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
        rejected: sc.rating == Some(-1),
        edited: sc.settings.is_some(),
        thumb: None,
        thumb_failed: false,
        path,
    }
}

/// Free destination name inside `dir` for `name` (and for its sidecar).
fn free_name(dir: &Path, name: &str) -> PathBuf {
    let free = |p: &PathBuf| !p.exists() && !xmp::sidecar_path(p).exists() && !xmp::adobe_sidecar_path(p).exists();
    let p = dir.join(name);
    if free(&p) {
        return p;
    }
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) => (s.to_string(), format!(".{e}")),
        None => (name.to_string(), String::new()),
    };
    (1..).map(|i| dir.join(format!("{stem}-{i}{ext}"))).find(free).unwrap()
}

/// Moves a raw file and its sidecars (`.xmp2`, and an Adobe `.xmp` if any) into `<folder>/Rejected/`. Returns the new raw path.
/// A photo already inside a `Rejected` folder stays where it is. Nothing is deleted:
/// the sidecar moves first, and back again if the raw cannot follow.
pub fn move_to_rejected(path: &Path) -> Result<PathBuf> {
    let parent = path.parent().context("no parent folder")?;
    if parent.file_name().is_some_and(|n| n == REJECTED_DIR) {
        return Ok(path.to_path_buf());
    }
    let dir = parent.join(REJECTED_DIR);
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    let name = path.file_name().context("no file name")?.to_string_lossy().into_owned();
    let dest = free_name(&dir, &name);
    // Sidecars first (Ljós's .xmp2 and any Adobe .xmp), then the raw; undo on failure.
    let mut moved: Vec<(PathBuf, PathBuf)> = Vec::new();
    let undo = |moved: &[(PathBuf, PathBuf)]| {
        for (from, to) in moved.iter().rev() {
            let _ = std::fs::rename(to, from);
        }
    };
    for side in [xmp::sidecar_path, xmp::adobe_sidecar_path] {
        let (sc, dsc) = (side(path), side(&dest));
        if sc.exists() {
            if dsc.exists() {
                undo(&moved);
                anyhow::bail!("{} already exists", dsc.display());
            }
            if let Err(e) = std::fs::rename(&sc, &dsc) {
                undo(&moved);
                return Err(e).with_context(|| format!("moving {}", sc.display()));
            }
            moved.push((sc, dsc));
        }
    }
    if let Err(e) = std::fs::rename(path, &dest) {
        undo(&moved);
        return Err(e).with_context(|| format!("moving {}", path.display()));
    }
    Ok(dest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejected_files_move_with_sidecar() {
        let d = std::env::temp_dir().join(format!("ljos-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let raw = d.join("A.NEF");
        std::fs::write(&raw, b"x").unwrap();
        std::fs::write(d.join("A.xmp"), b"<adobe/>").unwrap();
        crate::xmp::write(&raw, &crate::settings::Settings::default(), Some(-1)).unwrap();
        assert!(photo_for(raw.clone()).rejected);
        std::fs::create_dir_all(d.join(REJECTED_DIR)).unwrap();
        std::fs::write(d.join(REJECTED_DIR).join("A.NEF"), b"old").unwrap();
        let dest = move_to_rejected(&raw).unwrap();
        assert_eq!(dest, d.join(REJECTED_DIR).join("A-1.NEF"));
        assert!(dest.exists() && !raw.exists());
        assert!(d.join(REJECTED_DIR).join("A-1.xmp2").exists());
        assert!(d.join(REJECTED_DIR).join("A-1.xmp").exists());
        assert_eq!(std::fs::read(d.join(REJECTED_DIR).join("A.NEF")).unwrap(), b"old");
        std::fs::remove_dir_all(&d).unwrap();
    }
}
