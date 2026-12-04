fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let img = ljos::raw::embedded_preview(std::path::Path::new(&a[0]), 1600).unwrap();
    img.save(&a[1]).unwrap();
}
