//! Edits applied to many photos at once (a preset, pasted settings), in the background:
//! one photo at a time, so a long batch never holds more than one decoded raw.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};

use crate::gpu::Gpu;
use crate::settings::{Preset, Settings};
use crate::xmp;

#[derive(Clone)]
pub enum Op {
    Preset(Preset),
    /// Settings copied from a photo; each target keeps its crop, rotation and lens.
    Paste(Box<Settings>),
}

impl Op {
    /// Whether every raw has to be read (Auto and the film profile measure the photo).
    pub fn decodes(&self) -> bool {
        matches!(self, Op::Preset(Preset::Auto | Preset::KodakGold200))
    }

    pub fn label(&self) -> &'static str {
        match self {
            Op::Preset(p) => p.name(),
            Op::Paste(_) => "the copied settings",
        }
    }
}

/// One photo done: its settings before and after (for its undo history).
pub struct Done {
    pub path: PathBuf,
    pub old: Settings,
    pub new: Settings,
}

pub struct Job {
    pub label: &'static str,
    pub total: usize,
    pub done: Arc<AtomicUsize>,
    cancel: Arc<AtomicBool>,
    pub rx: mpsc::Receiver<Result<Done, String>>,
}

impl Job {
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    pub fn progress(&self) -> (usize, usize) {
        (self.done.load(Ordering::Relaxed), self.total)
    }

    pub fn finished(&self) -> bool {
        self.done.load(Ordering::Relaxed) >= self.total
    }
}

/// Starts `op` on `paths`. Their sidecars must be saved first. A sidecar that cannot be
/// read is left alone (an error is reported for it).
pub fn start(gpu: Gpu, op: Op, paths: Vec<PathBuf>, ctx: eframe::egui::Context) -> Job {
    let total = paths.len();
    let done = Arc::new(AtomicUsize::new(0));
    let cancel = Arc::new(AtomicBool::new(false));
    let (tx, rx) = mpsc::channel();
    let label = op.label();
    {
        let (done, cancel) = (done.clone(), cancel.clone());
        std::thread::Builder::new()
            .name("batch".into())
            .spawn(move || crate::in_background(move || {
                for path in paths {
                    if cancel.load(Ordering::Relaxed) {
                        done.store(total, Ordering::Relaxed);
                        break;
                    }
                    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    let r = crate::catch(|| one(&gpu, &op, path)).map_err(|e| format!("{name}: {e:#}"));
                    done.fetch_add(1, Ordering::Relaxed);
                    if tx.send(r).is_err() {
                        return;
                    }
                    ctx.request_repaint();
                }
                ctx.request_repaint();
            }))
            .expect("spawn batch thread");
    }
    Job { label, total, done, cancel, rx }
}

fn one(gpu: &Gpu, op: &Op, path: PathBuf) -> anyhow::Result<Done> {
    let old = xmp::read(&path)?.unwrap_or_default();
    let new = match op {
        Op::Paste(s) => {
            let mut n = (**s).clone();
            n.geometry = old.geometry.clone();
            n.optics.lens_override = old.optics.lens_override.clone();
            n
        }
        Op::Preset(p) if op.decodes() => {
            let raw = crate::raw::decode(&path)?;
            let src = crate::render::load_source(gpu, &raw)?;
            crate::presets::apply(*p, Some(&src), &old)
        }
        Op::Preset(p) => crate::presets::apply(*p, None, &old),
    };
    if new != old {
        xmp::write(&path, &new, None)?;
    }
    Ok(Done { path, old, new })
}
