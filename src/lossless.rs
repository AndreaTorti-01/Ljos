//! 16-bit RGB TIFF and PNG files, compressed on all cores.
//!
//! TIFF: the image is cut into strips of about 1 MB, each compressed on its own (as the
//! format has it), with the horizontal predictor: each sample is stored as its
//! difference from the one on its left, which compresses photos much better.
//!
//! PNG: rows are filtered in parallel (each picks the filter that leaves the smallest
//! differences, as libpng does), then the filtered data is deflated in parallel chunks,
//! each primed with the 32 KB before it, and the chunks are joined into one zlib
//! stream. Decoders see an ordinary PNG.

use rayon::prelude::*;

/// TIFF compression. LZW isn't offered: on 16-bit photos it often makes files larger
/// than none.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum TiffCompression {
    /// For the few readers without Deflate.
    None,
    /// Deflate with the horizontal predictor ("ZIP" in Photoshop and Lightroom).
    Deflate,
}

impl TiffCompression {
    fn code(self) -> u16 {
        match self {
            TiffCompression::None => 1,
            TiffCompression::Deflate => 8,
        }
    }
}

/// What goes into the file besides the pixels.
#[derive(Default)]
pub struct FileMeta<'a> {
    pub icc: &'a [u8],
    /// EXIF block (TIFF structure); PNG only.
    pub exif: &'a [u8],
    pub software: &'a str,
    pub make: &'a str,
    pub model: &'a str,
    pub date_time: Option<&'a str>,
    /// Pixels per inch (0 = not written).
    pub ppi: u16,
}

/// Deflate level: zlib's default. Higher levels are several times slower for 1-2 %
/// smaller 16-bit photos.
const LEVEL: u32 = 6;
/// Uncompressed bytes per TIFF strip and per PNG deflate chunk, about.
const CHUNK: usize = 1 << 20;

/// Horizontal differencing of interleaved RGB samples (TIFF predictor 2).
fn predict(row: &mut [u16]) {
    for i in (3..row.len()).rev() {
        row[i] = row[i].wrapping_sub(row[i - 3]);
    }
}

fn zlib(data: &[u8], level: u32) -> Vec<u8> {
    use std::io::Write;
    let mut e = flate2::write::ZlibEncoder::new(Vec::with_capacity(data.len() / 2), flate2::Compression::new(level));
    e.write_all(data).expect("in memory");
    e.finish().expect("in memory")
}

/// A 16-bit RGB TIFF (little-endian, one strip per ~1 MB, chunky).
pub fn tiff16(px: &[u16], w: u32, h: u32, compression: TiffCompression, m: &FileMeta) -> anyhow::Result<Vec<u8>> {
    use tiff::encoder::{Rational, TiffEncoder};
    use tiff::tags::Tag;
    let row = w as usize * 3;
    let rows_per_strip = (CHUNK / (row * 2)).clamp(1, h.max(1) as usize) as u32;
    let strips: Vec<Vec<u8>> = px
        .par_chunks(row * rows_per_strip as usize)
        .map(|s| {
            let mut s = s.to_vec();
            if compression != TiffCompression::None {
                s.chunks_mut(row).for_each(predict);
            }
            let bytes: Vec<u8> = s.iter().flat_map(|v| v.to_le_bytes()).collect();
            match compression {
                TiffCompression::None => bytes,
                TiffCompression::Deflate => zlib(&bytes, LEVEL),
            }
        })
        .collect();
    let mut buf = std::io::Cursor::new(Vec::with_capacity(strips.iter().map(Vec::len).sum::<usize>() + m.icc.len() + 4096));
    {
        let mut enc = TiffEncoder::new(&mut buf)?;
        let mut dir = enc.image_directory()?;
        let mut offsets = Vec::with_capacity(strips.len());
        for s in &strips {
            offsets.push(u32::try_from(dir.write_data(&s[..])?)?);
        }
        let counts: Vec<u32> = strips.iter().map(|s| s.len() as u32).collect();
        dir.write_tag(Tag::ImageWidth, w)?;
        dir.write_tag(Tag::ImageLength, h)?;
        dir.write_tag(Tag::BitsPerSample, &[16u16, 16, 16][..])?;
        dir.write_tag(Tag::Compression, compression.code())?;
        dir.write_tag(Tag::PhotometricInterpretation, 2u16)?;
        if !m.make.is_empty() {
            dir.write_tag(Tag::Make, m.make)?;
        }
        if !m.model.is_empty() {
            dir.write_tag(Tag::Model, m.model)?;
        }
        dir.write_tag(Tag::StripOffsets, &offsets[..])?;
        dir.write_tag(Tag::SamplesPerPixel, 3u16)?;
        dir.write_tag(Tag::RowsPerStrip, rows_per_strip)?;
        dir.write_tag(Tag::StripByteCounts, &counts[..])?;
        if m.ppi > 0 {
            let r = Rational { n: m.ppi as u32, d: 1 };
            dir.write_tag(Tag::XResolution, r.clone())?;
            dir.write_tag(Tag::YResolution, r)?;
            dir.write_tag(Tag::ResolutionUnit, 2u16)?;
        }
        dir.write_tag(Tag::PlanarConfiguration, 1u16)?;
        if !m.software.is_empty() {
            dir.write_tag(Tag::Software, m.software)?;
        }
        if let Some(d) = m.date_time {
            dir.write_tag(Tag::DateTime, d)?;
        }
        if compression != TiffCompression::None {
            dir.write_tag(Tag::Predictor, 2u16)?;
        }
        if !m.icc.is_empty() {
            dir.write_tag(Tag::Unknown(34675), m.icc)?;
        }
        dir.finish()?;
    }
    Ok(buf.into_inner())
}

/// PNG filter of one row (`bpp` bytes per pixel): the one of the five whose output has
/// the smallest sum of absolute (signed) values. Writes the filter byte and the row.
fn filter_row(out: &mut [u8], cur: &[u8], prev: Option<&[u8]>, bpp: usize) {
    let n = cur.len();
    let up = |i: usize| prev.map_or(0, |p| p[i]);
    let left = |i: usize| if i >= bpp { cur[i - bpp] } else { 0 };
    let ul = |i: usize| if i >= bpp { prev.map_or(0, |p| p[i - bpp]) } else { 0 };
    let paeth = |a: u8, b: u8, c: u8| {
        let p = a as i16 + b as i16 - c as i16;
        let (pa, pb, pc) = ((p - a as i16).abs(), (p - b as i16).abs(), (p - c as i16).abs());
        if pa <= pb && pa <= pc {
            a
        } else if pb <= pc {
            b
        } else {
            c
        }
    };
    let f = |k: u8, i: usize| -> u8 {
        let x = cur[i];
        match k {
            0 => x,
            1 => x.wrapping_sub(left(i)),
            2 => x.wrapping_sub(up(i)),
            3 => x.wrapping_sub(((left(i) as u16 + up(i) as u16) / 2) as u8),
            _ => x.wrapping_sub(paeth(left(i), up(i), ul(i))),
        }
    };
    let mut best = (u64::MAX, 0u8);
    for k in 0..5u8 {
        let mut sum = 0u64;
        for i in 0..n {
            sum += (f(k, i) as i8).unsigned_abs() as u64;
            if sum >= best.0 {
                break;
            }
        }
        if sum < best.0 {
            best = (sum, k);
        }
    }
    out[0] = best.1;
    for i in 0..n {
        out[1 + i] = f(best.1, i);
    }
}

/// Adler-32 of `data`, and the Adler-32 of two pieces joined (zlib's adler32_combine).
fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for c in data.chunks(5552) {
        for &x in c {
            a += x as u32;
            b += a;
        }
        a %= 65521;
        b %= 65521;
    }
    (b << 16) | a
}

fn adler32_combine(a1: u32, a2: u32, len2: usize) -> u32 {
    const BASE: u64 = 65521;
    let rem = len2 as u64 % BASE;
    let (s1a, s1b) = ((a1 & 0xffff) as u64, (a1 >> 16) as u64);
    let (s2a, s2b) = ((a2 & 0xffff) as u64, (a2 >> 16) as u64);
    let sum1 = (s1a + s2a + BASE - 1) % BASE;
    let sum2 = (rem * s1a % BASE + s1b + s2b + BASE - rem) % BASE;
    ((sum2 << 16) | sum1) as u32
}

/// One zlib stream of `data`, deflated in parallel chunks: each chunk is primed with the
/// 32 KB before it (so matches reach back across the cut) and ends on a byte boundary
/// (sync flush), the last one closes the stream.
fn zlib_parallel(data: &[u8], level: u32) -> Vec<u8> {
    use flate2::{Compress, Compression, FlushCompress};
    let pieces: Vec<(usize, usize)> = (0..data.len()).step_by(CHUNK).map(|s| (s, (s + CHUNK).min(data.len()))).collect();
    let last = pieces.len().saturating_sub(1);
    let parts: Vec<(Vec<u8>, u32)> = pieces
        .par_iter()
        .enumerate()
        .map(|(k, &(s, e))| {
            let mut c = Compress::new(Compression::new(level), false);
            if s > 0 {
                c.set_dictionary(&data[s.saturating_sub(32 << 10)..s]).expect("dictionary");
            }
            let mut out = Vec::with_capacity((e - s) / 2 + 1024);
            let flush = if k == last { FlushCompress::Finish } else { FlushCompress::Sync };
            loop {
                let consumed = (c.total_in()) as usize;
                if out.capacity() - out.len() < 1024 {
                    out.reserve(out.capacity().max(1 << 16));
                }
                let st = c.compress_vec(&data[s + consumed..e], &mut out, flush).expect("deflate");
                let done = c.total_in() as usize == e - s;
                if done && (st == flate2::Status::StreamEnd || (k != last && out.capacity() > out.len())) {
                    break;
                }
            }
            (out, adler32(&data[s..e]))
        })
        .collect();
    let mut z = Vec::with_capacity(parts.iter().map(|p| p.0.len()).sum::<usize>() + 6);
    z.extend_from_slice(&[0x78, 0x9C]);
    let mut adler = 1u32;
    for ((p, a), &(s, e)) in parts.iter().zip(&pieces) {
        z.extend_from_slice(p);
        adler = if s == 0 { *a } else { adler32_combine(adler, *a, e - s) };
    }
    if data.is_empty() {
        // Nothing was compressed: an empty final block.
        z.extend_from_slice(&[0x03, 0x00]);
    }
    z.extend_from_slice(&adler.to_be_bytes());
    z
}

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let mut h = crc32fast::Hasher::new();
    h.update(kind);
    h.update(data);
    out.extend_from_slice(&h.finalize().to_be_bytes());
}

/// A 16-bit RGB PNG with the ICC profile (iCCP), EXIF (eXIf) and resolution (pHYs).
pub fn png16(px: &[u16], w: u32, h: u32, m: &FileMeta) -> Vec<u8> {
    let row = w as usize * 6;
    let be: Vec<u8> = px.par_iter().flat_map_iter(|v| v.to_be_bytes()).collect();
    let mut filtered = vec![0u8; (row + 1) * h as usize];
    filtered.par_chunks_mut(row + 1).enumerate().for_each(|(y, out)| {
        let cur = &be[y * row..(y + 1) * row];
        let prev = (y > 0).then(|| &be[(y - 1) * row..y * row]);
        filter_row(out, cur, prev, 6);
    });
    drop(be);
    let z = zlib_parallel(&filtered, LEVEL);
    drop(filtered);

    let mut out = Vec::with_capacity(z.len() + m.icc.len() + m.exif.len() + 1024);
    out.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&w.to_be_bytes());
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[16, 2, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);
    if !m.icc.is_empty() {
        let mut d = b"ICC profile\0\0".to_vec();
        d.extend_from_slice(&zlib(m.icc, 9));
        chunk(&mut out, b"iCCP", &d);
    }
    if m.ppi > 0 {
        let ppm = (m.ppi as f64 / 0.0254).round() as u32;
        let mut d = Vec::with_capacity(9);
        d.extend_from_slice(&ppm.to_be_bytes());
        d.extend_from_slice(&ppm.to_be_bytes());
        d.push(1);
        chunk(&mut out, b"pHYs", &d);
    }
    if !m.exif.is_empty() {
        chunk(&mut out, b"eXIf", m.exif);
    }
    for c in z.chunks(1 << 20) {
        chunk(&mut out, b"IDAT", c);
    }
    chunk(&mut out, b"IEND", &[]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(w: u32, h: u32) -> Vec<u16> {
        let mut st = 777u32;
        (0..w * h * 3)
            .map(|i| {
                st ^= st << 13;
                st ^= st >> 17;
                st ^= st << 5;
                let (x, y) = ((i / 3) % w, (i / 3) / w);
                ((x * 90 + y * 40 + (i % 3) * 5000) as u16).wrapping_add((st >> 24) as u16)
            })
            .collect()
    }

    #[test]
    fn adler_combines() {
        let d: Vec<u8> = (0..100_000u32).map(|i| (i * 7 % 251) as u8).collect();
        let (a, b) = d.split_at(37_123);
        assert_eq!(adler32_combine(adler32(a), adler32(b), b.len()), adler32(&d));
    }

    #[test]
    fn tiff_round_trips() {
        let (w, h) = (531u32, 707u32);
        let px = image(w, h);
        for c in [TiffCompression::None, TiffCompression::Deflate] {
            let icc = OutputIcc::get();
            let b = tiff16(&px, w, h, c, &FileMeta { icc: &icc, make: "Nikon", ppi: 300, ..Default::default() }).unwrap();
            let mut d = tiff::decoder::Decoder::new(std::io::Cursor::new(&b)).unwrap();
            assert_eq!(d.dimensions().unwrap(), (w, h));
            assert_eq!(d.get_tag_u32_vec(tiff::tags::Tag::Unknown(34675)).unwrap().len(), icc.len());
            match d.read_image().unwrap() {
                tiff::decoder::DecodingResult::U16(v) => assert_eq!(v, px, "{c:?}"),
                _ => panic!("not 16-bit"),
            }
        }
    }

    #[test]
    fn png_round_trips() {
        // Large enough for several parallel deflate chunks.
        let (w, h) = (1003u32, 811u32);
        let px = image(w, h);
        let icc = OutputIcc::get();
        let b = png16(&px, w, h, &FileMeta { icc: &icc, exif: b"MM\0*\0\0\0\x08\0\0", ppi: 300, ..Default::default() });
        let mut r = png::Decoder::new(std::io::Cursor::new(&b)).read_info().unwrap();
        assert_eq!(r.info().icc_profile.as_deref(), Some(&icc[..]));
        assert_eq!(r.info().pixel_dims.map(|p| p.xppu), Some(11811));
        assert!(r.info().exif_metadata.is_some());
        let mut buf = vec![0u8; r.output_buffer_size().unwrap()];
        r.next_frame(&mut buf).unwrap();
        let got: Vec<u16> = buf.chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
        assert_eq!(got, px);
        // An empty-ish image still makes a valid stream.
        let b = png16(&[1, 2, 3], 1, 1, &FileMeta::default());
        assert!(image::load_from_memory(&b).is_ok());
    }

    struct OutputIcc;
    impl OutputIcc {
        fn get() -> Vec<u8> {
            crate::color::OutputTransform::standard(crate::color::OutputSpace::DisplayP3).icc
        }
    }
}
