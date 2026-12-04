use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use ljos::{color, export, gpu::Gpu, lens::LensCorrection, raw, render, settings::Settings};

fn usage() -> ! {
    eprintln!("usage: ljos [files or folders...]\n       ljos render <raw> <out.jpg|tif|png> [--long N] [--quality Q]");
    std::process::exit(2)
}

fn cli_render(args: &[String]) -> Result<()> {
    if args.len() < 2 {
        usage();
    }
    let input = PathBuf::from(&args[0]);
    let out = PathBuf::from(&args[1]);
    let mut o = export::ExportOptions::default();
    let mut i = 2;
    while i < args.len() {
        let v = args.get(i + 1).context("missing value")?;
        match args[i].as_str() {
            "--long" => o.long_edge = v.parse()?,
            "--quality" => o.quality = v.parse()?,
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
    let s = Settings::default();
    let lens = LensCorrection::for_photo(&src.meta, &s.optics.lens_override);
    let output = Arc::new(color::OutputTransform::standard(o.space));
    let mut r = render::Renderer::new();
    let img = export::render_image(&gpu, &mut r, &src, &s, output.clone(), None, lens.as_ref(), o.long_edge);
    let t3 = t0.elapsed();
    export::save(&out, &img, &o, &output, &src.meta)?;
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

fn main() -> Result<()> {
    env_logger::init();
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("render") {
        return cli_render(&args[1..]);
    }
    usage()
}
