use std::time::Instant;
fn main() {
    let p = std::env::args().nth(1).unwrap();
    let im = image::open(&p).unwrap().to_rgb8();
    let (w, h) = im.dimensions();
    let rgb = im.into_raw();
    let one = rayon::ThreadPoolBuilder::new().num_threads(1).build().unwrap();
    let psnr = |b: &[u8]| {
        let d = image::load_from_memory(b).unwrap().to_rgb8().into_raw();
        let mse = d.iter().zip(&rgb).map(|(&x, &y)| (x as f64 - y as f64).powi(2)).sum::<f64>() / d.len() as f64;
        10.0 * (255.0f64 * 255.0 / mse).log10()
    };
    for (prog, fc) in [(false, false), (true, false), (false, true)] {
        let js = ljos::jpeg::JpegSettings { quality: 90, full_chroma: fc, progressive: prog, ppi: 300 };
        let t = Instant::now();
        let a = one.install(|| ljos::jpeg::encode_rgb8(&rgb, w, h, &js, &[], &[]).unwrap());
        let ta = t.elapsed();
        let t = Instant::now();
        let b = ljos::jpeg::encode_rgb8(&rgb, w, h, &js, &[], &[]).unwrap();
        let tb = t.elapsed();
        eprintln!("prog={prog} 444={fc}: single {ta:?} {} B {:.3} dB | parallel {tb:?} {} B {:.3} dB", a.len(), psnr(&a), b.len(), psnr(&b));
    }
}
