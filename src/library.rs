//! The set of photos being worked on: folder scanning, thumbnails from embedded
//! previews (background threads), and the photo states. A photo is to do, done or
//! rejected; the state is where the file is: in the folder, in its `ljos-done`
//! subfolder, or in its `ljos-rejected` subfolder. Marking a photo moves it there,
//! together with its sidecars, so the state survives restarts and other programs see
//! it. Nothing is ever deleted.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, mpsc};

use anyhow::{Context, Result};

use crate::raw;
use crate::xmp;

pub const DONE_DIR: &str = "ljos-done";
pub const REJECTED_DIR: &str = "ljos-rejected";
pub const THUMB_SIZE: u32 = 320;

/// The state of a photo, given by the folder it is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Mark {
    Todo,
    Done,
    Rejected,
}

impl Mark {
    /// The subfolder of the library folder that holds photos in this state.
    pub fn dir(self) -> Option<&'static str> {
        match self {
            Mark::Todo => None,
            Mark::Done => Some(DONE_DIR),
            Mark::Rejected => Some(REJECTED_DIR),
        }
    }

    /// The state of the photo at `path`.
    pub fn of(path: &Path) -> Mark {
        match path.parent().and_then(|d| d.file_name()).and_then(|n| n.to_str()) {
            Some(DONE_DIR) => Mark::Done,
            Some(REJECTED_DIR) => Mark::Rejected,
            _ => Mark::Todo,
        }
    }
}

/// The library folder a photo belongs to: its folder, or the folder above a state
/// subfolder.
pub fn root_of(path: &Path) -> PathBuf {
    let parent = path.parent().map(Path::to_path_buf).unwrap_or_default();
    if Mark::of(path) == Mark::Todo { parent } else { parent.parent().map(Path::to_path_buf).unwrap_or(parent) }
}

/// What identifies a photo whatever its state: library folder and file name.
pub fn identity(path: &Path) -> (PathBuf, std::ffi::OsString) {
    (root_of(path), path.file_name().map(|n| n.to_os_string()).unwrap_or_default())
}

pub struct Photo {
    pub path: PathBuf,
    pub name: String,
    pub mark: Mark,
    pub thumb: Option<eframe::egui::TextureHandle>,
    pub thumb_failed: bool,
    /// Crop, straighten or perspective is used (from the sidecar; the open photo's is
    /// kept current by the app).
    pub reframed: bool,
}

impl Photo {
    pub fn new(path: PathBuf) -> Self {
        Photo {
            name: path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            mark: Mark::of(&path),
            thumb: None,
            thumb_failed: false,
            reframed: false,
            path,
        }
    }
}

pub struct Thumb {
    pub path: PathBuf,
    pub image: Option<eframe::egui::ColorImage>,
    pub reframed: bool,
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
                        let reframed = crate::xmp::read(&path).ok().flatten().is_some_and(|s| s.geometry.reframed());
                        if tx.send(Thumb { path, image, reframed }).is_err() {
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

    /// Forgets the queued requests (another library was opened).
    pub fn clear(&self) {
        self.queue.0.lock().unwrap().clear();
    }

    /// Moves the queued `paths` to the front, in their order (the thumbnails on
    /// screen before the others).
    pub fn prioritize_all(&self, paths: &[PathBuf]) {
        let mut g = self.queue.0.lock().unwrap();
        let mut front: Vec<PathBuf> = Vec::new();
        for p in paths {
            if let Some(i) = g.iter().position(|q| q == p) {
                front.push(g.remove(i).unwrap());
            }
        }
        for p in front.into_iter().rev() {
            g.push_front(p);
        }
    }

    /// Moves a path to the front of the queue.
    pub fn prioritize(&self, path: &Path) {
        let mut g = self.queue.0.lock().unwrap();
        if let Some(i) = g.iter().position(|p| p == path) {
            let p = g.remove(i).unwrap();
            g.push_front(p);
        }
    }
}

/// Raw files directly inside a folder (not recursive).
fn scan_folder(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .map(|rd| rd.flatten().map(|e| e.path()).filter(|p| p.is_file() && raw::is_raw_path(p)).collect())
        .unwrap_or_default()
}

/// What the library holds: whole folders (with their state subfolders), and single
/// files, kept by identity (library folder joined with the file name).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Scope {
    pub folders: Vec<PathBuf>,
    pub files: Vec<PathBuf>,
}

impl Scope {
    /// The scope of command-line or dialog inputs. A state subfolder opens its library
    /// folder.
    pub fn of(inputs: &[PathBuf]) -> Scope {
        let mut s = Scope::default();
        for p in inputs {
            if p.is_dir() {
                let is_state = p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n == DONE_DIR || n == REJECTED_DIR);
                let root = if is_state { p.parent().map(Path::to_path_buf).unwrap_or_else(|| p.clone()) } else { p.clone() };
                if !s.folders.contains(&root) {
                    s.folders.push(root);
                }
            } else if raw::is_raw_path(p) {
                let (root, name) = identity(p);
                let id = root.join(name);
                if !s.files.contains(&id) {
                    s.files.push(id);
                }
            }
        }
        s
    }

    pub fn is_empty(&self) -> bool {
        self.folders.is_empty() && self.files.is_empty()
    }
}

/// The raw files of a scope as they are on disk now, sorted by file name (a photo keeps
/// its place in the filmstrip when its state changes).
pub fn scan(scope: &Scope) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for root in &scope.folders {
        out.extend(scan_folder(root));
        out.extend(scan_folder(&root.join(DONE_DIR)));
        out.extend(scan_folder(&root.join(REJECTED_DIR)));
    }
    for id in &scope.files {
        let (Some(root), Some(name)) = (id.parent(), id.file_name()) else { continue };
        let found = [root.to_path_buf(), root.join(DONE_DIR), root.join(REJECTED_DIR)].into_iter().map(|d| d.join(name)).find(|p| p.is_file());
        out.extend(found);
    }
    sort(&mut out);
    out
}

/// Sorts photos by file name, then by path.
pub fn sort(paths: &mut Vec<PathBuf>) {
    paths.sort_by(|a, b| a.file_name().cmp(&b.file_name()).then_with(|| a.cmp(b)));
    paths.dedup();
}

/// Folder scans on a background thread (a slow or network disk never blocks the
/// window). Each request carries a generation number, returned with its result.
pub struct Scanner {
    tx: mpsc::Sender<(u64, Scope)>,
    pub rx: mpsc::Receiver<(u64, Vec<PathBuf>)>,
}

impl Scanner {
    pub fn new(ctx: eframe::egui::Context) -> Self {
        let (tx, jobs) = mpsc::channel::<(u64, Scope)>();
        let (done, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("scanner".into())
            .spawn(move || {
                while let Ok(mut job) = jobs.recv() {
                    // Only the latest request matters.
                    while let Ok(j) = jobs.try_recv() {
                        job = j;
                    }
                    let paths = crate::catch(|| Ok(scan(&job.1))).unwrap_or_default();
                    if done.send((job.0, paths)).is_err() {
                        return;
                    }
                    ctx.request_repaint();
                }
            })
            .expect("spawn scanner thread");
        Self { tx, rx }
    }

    pub fn request(&self, generation: u64, scope: Scope) {
        let _ = self.tx.send((generation, scope));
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

/// Moves a raw file and its sidecars (`.xmp2`, and an Adobe `.xmp` if any) into the
/// folder of state `mark` (see [`Mark`]). Returns the new raw path; a photo already in
/// that state stays where it is. Nothing is deleted: a name taken in the destination
/// gets a free one (`name-1`), and the sidecars move first, and back again if the raw
/// cannot follow.
pub fn move_to(path: &Path, mark: Mark) -> Result<PathBuf> {
    if Mark::of(path) == mark {
        return Ok(path.to_path_buf());
    }
    let root = root_of(path);
    let dir = match mark.dir() {
        Some(d) => root.join(d),
        None => root,
    };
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
    fn marks_move_files_with_sidecars() {
        let d = std::env::temp_dir().join(format!("ljos-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let raw = d.join("A.NEF");
        std::fs::write(&raw, b"x").unwrap();
        std::fs::write(d.join("B.NEF"), b"y").unwrap();
        std::fs::write(d.join("A.xmp"), b"<adobe/>").unwrap();
        crate::xmp::write(&raw, &crate::settings::Settings::default(), None).unwrap();
        std::fs::create_dir_all(d.join(REJECTED_DIR)).unwrap();
        std::fs::write(d.join(REJECTED_DIR).join("A.NEF"), b"old").unwrap();
        let rej = move_to(&raw, Mark::Rejected).unwrap();
        assert_eq!(rej, d.join(REJECTED_DIR).join("A-1.NEF"));
        assert_eq!(Mark::of(&rej), Mark::Rejected);
        assert_eq!(root_of(&rej), d);
        assert!(rej.exists() && !raw.exists());
        assert!(d.join(REJECTED_DIR).join("A-1.xmp2").exists());
        assert!(d.join(REJECTED_DIR).join("A-1.xmp").exists());
        assert_eq!(std::fs::read(d.join(REJECTED_DIR).join("A.NEF")).unwrap(), b"old");
        // Rejected to done, then back to to-do, sidecars along.
        let done = move_to(&rej, Mark::Done).unwrap();
        assert_eq!(done, d.join(DONE_DIR).join("A-1.NEF"));
        let back = move_to(&done, Mark::Todo).unwrap();
        assert_eq!(back, d.join("A-1.NEF"));
        assert!(d.join("A-1.xmp2").exists() && d.join("A-1.xmp").exists());
        assert_eq!(move_to(&back, Mark::Todo).unwrap(), back);
        // A folder scan sees the folder and both state subfolders, by name.
        let scope = Scope::of(&[d.join(DONE_DIR).clone(), d.clone()]);
        assert_eq!(scope.folders, vec![d.clone()]);
        let names: Vec<PathBuf> = scan(&scope).iter().map(|p| p.strip_prefix(&d).unwrap().to_path_buf()).collect();
        assert_eq!(names, vec![PathBuf::from("A-1.NEF"), PathBuf::from(REJECTED_DIR).join("A.NEF"), PathBuf::from("B.NEF")]);
        // A single file is found again after it moved to another state.
        let one = Scope::of(&[d.join("B.NEF")]);
        let b = move_to(&d.join("B.NEF"), Mark::Done).unwrap();
        assert_eq!(scan(&one), vec![b]);
        std::fs::remove_dir_all(&d).unwrap();
    }
}
