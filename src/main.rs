// Windows: a GUI program, so no console window opens with it. The CLI subcommands
// attach to the console of the terminal they were started from.
#![cfg_attr(windows, windows_subsystem = "windows")]

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use ljos::{color, export, gpu::Gpu, lens::LensCorrection, raw, render, settings::Settings};

fn usage() -> ! {
    eprintln!("usage: ljos [files or folders...]\n       ljos settings   (prints default settings JSON)\n       ljos render <raw> <out.jpg|tif|png> [--long N] [--quality Q] [--space srgb|p3|adobe|prophoto] [--estimate]\n         [--progressive] [--full-color] [--uncompressed (TIFF)]\n         [--preset reset|auto|gold200] [--settings file.json] [--set basic.exposure=0.5 ...]\n         [--variants list.txt]  (lines: \"name.jpg path=value ...\", written next to <out>)");
    std::process::exit(2)
}

fn cli_render(args: &[String]) -> Result<()> {
    if args.len() < 2 {
        usage();
    }
    let input = PathBuf::from(&args[0]);
    let out = PathBuf::from(&args[1]);
    let mut o = export::ExportOptions::default();
    let mut s = ljos::xmp::read(&input)?.unwrap_or_default();
    let mut sets: Vec<String> = Vec::new();
    let mut variants: Option<String> = None;
    let mut estimate = false;
    let mut preset = None;
    let mut i = 2;
    while i < args.len() {
        match args[i].as_str() {
            "--estimate" | "--progressive" | "--full-color" | "--uncompressed" => {
                match args[i].as_str() {
                    "--estimate" => estimate = true,
                    "--progressive" => o.progressive = true,
                    "--uncompressed" => o.tiff_compression = export::TiffCompression::None,
                    _ => o.full_chroma = true,
                }
                i += 1;
                continue;
            }
            _ => {}
        }
        let v = args.get(i + 1).context("missing value")?;
        match args[i].as_str() {
            "--long" => o.long_edge = v.parse()?,
            "--quality" => o.quality = v.parse()?,
            "--set" => sets.push(v.clone()),
            "--preset" => {
                preset = Some(match v.as_str() {
                    "reset" => ljos::settings::Preset::Reset,
                    "auto" => ljos::settings::Preset::Auto,
                    "gold200" => ljos::settings::Preset::KodakGold200,
                    _ => bail!("unknown preset {v}"),
                })
            }
            "--variants" => variants = Some(std::fs::read_to_string(v)?),
            "--settings" => s = serde_json::from_str(&std::fs::read_to_string(v)?)?,
            "--space" => {
                o.space = match v.as_str() {
                    "srgb" => color::OutputSpace::Srgb,
                    "p3" => color::OutputSpace::DisplayP3,
                    "adobe" => color::OutputSpace::AdobeRgb,
                    "prophoto" => color::OutputSpace::ProPhoto,
                    _ => bail!("unknown space {v}"),
                }
            }
            _ => bail!("unknown option {}", args[i]),
        }
        i += 2;
    }
    o.format = match out.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).as_deref() {
        Some("jpg" | "jpeg") => export::Format::Jpeg,
        Some("tif" | "tiff") => export::Format::Tiff16,
        Some("png") => export::Format::Png16,
        _ => bail!("unknown output format"),
    };
    let t0 = std::time::Instant::now();
    let gpu = Gpu::headless()?;
    let rd = raw::decode(&input)?;
    let t1 = t0.elapsed();
    let src = render::load_source(&gpu, &rd)?;
    drop(rd);
    let t2 = t0.elapsed();
    if let Some(p) = preset {
        s = ljos::presets::apply(p, Some(&src), &s);
        eprintln!(
            "{p:?}: exposure {:+.2} contrast {} highlights {} shadows {} whites {} blacks {}",
            s.basic.exposure, s.basic.contrast, s.basic.highlights, s.basic.shadows, s.basic.whites, s.basic.blacks
        );
    }
    if !sets.is_empty() {
        s = apply_sets(&s, &sets)?;
    }
    let lens = LensCorrection::for_photo(&src.meta, &s.optics.lens_override);
    let output = Arc::new(color::OutputTransform::standard(o.space));
    let mut r = render::Renderer::new();
    if let Some(list) = variants {
        // One output per line: "<out file> path=value path=value ..." relative to the base settings.
        let dir = out.parent().map(|p| p.to_path_buf()).unwrap_or_default();
        for line in list.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
            let mut parts = line.split_whitespace();
            let name = parts.next().unwrap();
            let extra: Vec<String> = parts.map(String::from).collect();
            let vs = apply_sets(&s, &extra)?;
            let vl = LensCorrection::for_photo(&src.meta, &vs.optics.lens_override);
            let img = export::render_image(&gpu, &mut r, &src, &vs, output.clone(), film_for(&vs), vl.as_ref(), o.long_edge, None)?;
            export::save(&dir.join(name), &img, &o, &output, &src.meta)?;
            eprintln!("{name}: {}x{}", img.w, img.h);
        }
        return Ok(());
    }
    if estimate {
        let e = export::estimate_size(&gpu, &mut r, &src, &s, &o, output.clone(), film_for(&s), lens.as_ref())?;
        eprintln!("estimated size: {e} bytes");
    }
    let img = export::render_image(&gpu, &mut r, &src, &s, output.clone(), film_for(&s), lens.as_ref(), o.long_edge, None)?;
    let t3 = t0.elapsed();
    export::save(&out, &img, &o, &output, &src.meta)?;
    if estimate {
        eprintln!("actual size: {} bytes", std::fs::metadata(&out)?.len());
    }
    eprintln!(
        "{}x{} decode {:.2?} load {:.2?} render {:.2?} total {:.2?} lens {:?}",
        img.w,
        img.h,
        t1,
        t2 - t1,
        t3 - t2,
        t0.elapsed(),
        lens.as_ref().map(|l| &l.lens)
    );
    Ok(())
}

/// Applies `path.to.field=value` overrides (value parsed as JSON, else as a string).
fn apply_sets(s: &Settings, sets: &[String]) -> Result<Settings> {
    let mut v = serde_json::to_value(s)?;
    for kv in sets {
        let (path, val) = kv.split_once('=').context("--set expects path=value")?;
        let val: serde_json::Value =
            serde_json::from_str(val).unwrap_or_else(|_| serde_json::Value::String(val.to_string()));
        let ptr = format!("/{}", path.replace('.', "/"));
        match v.pointer_mut(&ptr) {
            Some(slot) => *slot = val,
            None => {
                // Allow appending to arrays (e.g. hsl.0 or masks.0) and new keys.
                let (parent, key) = ptr.rsplit_once('/').unwrap();
                let p = v.pointer_mut(parent).with_context(|| format!("no setting {path}"))?;
                match p {
                    serde_json::Value::Array(a) if key.parse::<usize>().ok() == Some(a.len()) => a.push(val),
                    serde_json::Value::Object(m) => {
                        m.insert(key.to_string(), val);
                    }
                    _ => bail!("no setting {path}"),
                }
            }
        }
    }
    Ok(serde_json::from_value(v)?)
}

/// Windows: output of the CLI goes to the terminal that started it (if any).
#[cfg(windows)]
fn attach_console() {
    // SAFETY: plain Win32 call; failure (no parent console) is harmless.
    unsafe {
        windows_sys::Win32::System::Console::AttachConsole(windows_sys::Win32::System::Console::ATTACH_PARENT_PROCESS);
    }
}

#[cfg(not(windows))]
fn attach_console() {}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cli = matches!(args.first().map(String::as_str), Some("settings" | "render" | "-h" | "--help"));
    if cli {
        attach_console();
    }
    env_logger::init();
    if args.first().map(String::as_str) == Some("settings") {
        // Default settings as JSON: the field names accepted by --set.
        println!("{}", serde_json::to_string_pretty(&Settings::default())?);
        return Ok(());
    }
    if args.first().map(String::as_str) == Some("render") {
        return cli_render(&args[1..]);
    }
    if args.iter().any(|a| a == "-h" || a == "--help") {
        usage();
    }
    ljos::app::run(args.into_iter().map(PathBuf::from).collect())
}

fn film_for(s: &ljos::settings::Settings) -> Option<Arc<ljos::film::FilmLut>> {
    match s.film {
        ljos::settings::FilmProfile::None => None,
        ljos::settings::FilmProfile::KodakGold200 => Some(ljos::film::gold200()),
    }
}
