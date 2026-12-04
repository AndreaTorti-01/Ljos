fn main() {
    for p in std::env::args().skip(1) {
        let t = std::time::Instant::now();
        match ljos::raw::decode(std::path::Path::new(&p)) {
            Ok(r) => println!("{p}: {}x{} {:?} black {:?} white {:?} wb {:?} mats {:?} turns {} meta {:?} in {:?}",
                r.width, r.height, r.layout, r.black, r.white, r.wb_as_shot, r.color_matrices.iter().map(|m| m.0).collect::<Vec<_>>(), r.orientation_turns, r.meta, t.elapsed()),
            Err(e) => println!("{p}: ERR {e:#}"),
        }
        let t = std::time::Instant::now();
        match ljos::raw::embedded_preview(std::path::Path::new(&p), 256) { Ok(i) => println!("  preview {}x{} in {:?}", i.width(), i.height(), t.elapsed()), Err(e) => println!("  preview err {e}") }
    }
}
