//! JPEG encoding with mozjpeg through its C API (`mozjpeg-sys`): the crate's wrapper
//! can't make a baseline file, since mozjpeg's defaults are progressive.
//!
//! mozjpeg runs on one core, and its trellis quantization is most of the time of an
//! export. A large image is cut into strips of whole MCU rows, which are encoded on
//! all cores; their quantized coefficients are then joined losslessly into one file,
//! whose Huffman tables (and progressive scans) are optimized over the whole image.
//! The quantization tables are the same in every strip and a block depends only on
//! its own pixels (chroma is averaged within the MCU); only the trellis decides with
//! each strip's own rate estimates, so some blocks are quantized a little differently.
//! On a 24 MP photo the joined file is as close to the image and as small as a single
//! encode (within 0.05 dB PSNR and 0.1 %), in a third of the time on 12 threads.

use std::os::raw::{c_int, c_uint, c_ulong};

use mozjpeg_sys as ffi;

/// Encoder settings.
#[derive(Clone, Copy, Debug)]
pub struct JpegSettings {
    /// libjpeg quality, 1..100.
    pub quality: u8,
    /// 4:4:4 instead of 4:2:0.
    pub full_chroma: bool,
    pub progressive: bool,
    /// Pixel density written in the JFIF header, pixels per inch (0 = none).
    pub ppi: u16,
}

unsafe extern "C-unwind" fn error_exit(cinfo: &mut ffi::jpeg_common_struct) {
    let code = unsafe { (*cinfo.err).msg_code };
    std::panic::resume_unwind(Box::new(format!("libjpeg error {code}")));
}

unsafe extern "C-unwind" fn silent(_cinfo: &mut ffi::jpeg_common_struct, _level: c_int) {}

unsafe extern "C" {
    fn free(p: *mut std::ffi::c_void);
}

/// Rows of a strip, at least: below this a strip isn't worth its own encode.
const MIN_STRIP_ROWS: u32 = 256;

/// Encodes interleaved 8-bit RGB (`w`×`h`) with mozjpeg's defaults (trellis
/// quantization, optimized Huffman tables), in parallel strips when the image is large
/// enough. `markers` are written after the JFIF header as (APPn number, payload); the
/// ICC profile goes into APP2 chunks.
pub fn encode_rgb8(px: &[u8], w: u32, h: u32, o: &JpegSettings, markers: &[(u8, &[u8])], icc: &[u8]) -> Result<Vec<u8>, String> {
    use rayon::prelude::*;
    assert_eq!(px.len(), (w * h * 3) as usize);
    let mcu = if o.full_chroma { 8 } else { 16 };
    let n = (rayon::current_num_threads() as u32).min(h / MIN_STRIP_ROWS).max(1);
    if n == 1 {
        return encode_strip(px, w, h, o, markers, icc);
    }
    let rows = h.div_ceil(n).div_ceil(mcu) * mcu;
    let stride = w as usize * 3;
    let base = JpegSettings { progressive: false, ppi: 0, ..*o };
    let strips: Vec<Vec<u8>> = (0..h)
        .step_by(rows as usize)
        .collect::<Vec<u32>>()
        .par_iter()
        .map(|&y0| {
            let hh = rows.min(h - y0);
            encode_strip(&px[y0 as usize * stride..(y0 + hh) as usize * stride], w, hh, &base, &[], &[])
        })
        .collect::<Result<_, _>>()?;
    join(&strips, h, o, markers, icc)
}

/// Sets what both a direct encode and a join set: chroma sampling is the caller's.
unsafe fn scans_and_density(cinfo: &mut ffi::jpeg_compress_struct, o: &JpegSettings) {
    unsafe {
        if o.progressive {
            ffi::jpeg_simple_progression(cinfo);
            ffi::jpeg_c_set_bool_param(cinfo, ffi::J_BOOLEAN_PARAM::JBOOLEAN_OPTIMIZE_SCANS, 1);
        } else {
            // A single sequential scan.
            ffi::jpeg_c_set_bool_param(cinfo, ffi::J_BOOLEAN_PARAM::JBOOLEAN_OPTIMIZE_SCANS, 0);
            cinfo.num_scans = 0;
            cinfo.scan_info = std::ptr::null();
        }
        cinfo.optimize_coding = 1;
        if o.ppi > 0 {
            cinfo.write_JFIF_header = 1;
            cinfo.density_unit = 1;
            cinfo.X_density = o.ppi;
            cinfo.Y_density = o.ppi;
        }
    }
}

/// Writes the APPn markers and the ICC profile ("ICC_PROFILE\0", sequence number,
/// count, then up to 65519 bytes per APP2 chunk).
unsafe fn write_markers(cinfo: &mut ffi::jpeg_compress_struct, markers: &[(u8, &[u8])], icc: &[u8]) {
    unsafe {
        for &(m, data) in markers {
            ffi::jpeg_write_marker(cinfo, 0xE0 + m as c_int, data.as_ptr(), data.len() as c_uint);
        }
        let chunks: Vec<&[u8]> = icc.chunks(65519).collect();
        for (i, c) in chunks.iter().enumerate() {
            let mut d = b"ICC_PROFILE\0".to_vec();
            d.push(i as u8 + 1);
            d.push(chunks.len() as u8);
            d.extend_from_slice(c);
            ffi::jpeg_write_marker(cinfo, 0xE2, d.as_ptr(), d.len() as c_uint);
        }
    }
}

/// Takes the bytes mozjpeg wrote into its memory destination and frees them.
unsafe fn take_output(out: *mut u8, len: c_ulong) -> Vec<u8> {
    if out.is_null() {
        return Vec::new();
    }
    let data = unsafe { std::slice::from_raw_parts(out, len as usize).to_vec() };
    unsafe { free(out as *mut std::ffi::c_void) };
    data
}

fn panic_text(e: Box<dyn std::any::Any + Send>) -> String {
    e.downcast_ref::<String>().cloned().unwrap_or_else(|| "mozjpeg failed".into())
}

/// One encode of the whole of `px`.
fn encode_strip(px: &[u8], w: u32, h: u32, o: &JpegSettings, markers: &[(u8, &[u8])], icc: &[u8]) -> Result<Vec<u8>, String> {
    let mut cinfo: Box<ffi::jpeg_compress_struct> = Box::new(unsafe { std::mem::zeroed() });
    let mut err: Box<ffi::jpeg_error_mgr> = Box::new(unsafe { std::mem::zeroed() });
    let mut out: *mut u8 = std::ptr::null_mut();
    let mut out_len: c_ulong = 0;
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
        ffi::jpeg_std_error(&mut err);
        err.error_exit = Some(error_exit);
        err.emit_message = Some(silent);
        cinfo.common.err = &mut *err;
        ffi::jpeg_CreateCompress(&mut *cinfo, ffi::JPEG_LIB_VERSION, std::mem::size_of::<ffi::jpeg_compress_struct>());
        ffi::jpeg_mem_dest(&mut cinfo, &mut out, &mut out_len);
        cinfo.image_width = w;
        cinfo.image_height = h;
        cinfo.input_components = 3;
        cinfo.in_color_space = ffi::J_COLOR_SPACE::JCS_RGB;
        ffi::jpeg_set_defaults(&mut cinfo);
        ffi::jpeg_set_quality(&mut cinfo, o.quality.clamp(1, 100) as c_int, 1);
        let comps = std::slice::from_raw_parts_mut(cinfo.comp_info, cinfo.num_components as usize);
        let s = if o.full_chroma { 1 } else { 2 };
        comps[0].h_samp_factor = s;
        comps[0].v_samp_factor = s;
        for c in &mut comps[1..] {
            c.h_samp_factor = 1;
            c.v_samp_factor = 1;
        }
        scans_and_density(&mut cinfo, o);
        ffi::jpeg_start_compress(&mut cinfo, 1);
        write_markers(&mut cinfo, markers, icc);
        let stride = w as usize * 3;
        while cinfo.next_scanline < h {
            let row = px[cinfo.next_scanline as usize * stride..].as_ptr();
            let rows = [row];
            ffi::jpeg_write_scanlines(&mut cinfo, rows.as_ptr(), 1);
        }
        ffi::jpeg_finish_compress(&mut cinfo);
    }));
    let data = unsafe {
        ffi::jpeg_destroy_compress(&mut cinfo);
        take_output(out, out_len)
    };
    r.map(|()| data).map_err(panic_text)
}

/// Joins strips (JPEG files of the same width, sampling and quantization tables, each
/// but the last a whole number of MCU rows high) into one file `h` rows high, without
/// decoding them: their coefficients are copied, then entropy coded again with
/// optimized tables, as baseline or progressive.
fn join(strips: &[Vec<u8>], h: u32, o: &JpegSettings, markers: &[(u8, &[u8])], icc: &[u8]) -> Result<Vec<u8>, String> {
    type Arr = *mut ffi::jvirt_barray_control;
    let n = strips.len();
    let mut derr: Vec<Box<ffi::jpeg_error_mgr>> = (0..n).map(|_| Box::new(unsafe { std::mem::zeroed() })).collect();
    let mut dinfo: Vec<Box<ffi::jpeg_decompress_struct>> = (0..n).map(|_| Box::new(unsafe { std::mem::zeroed() })).collect();
    let mut created = 0;
    let mut cinfo: Box<ffi::jpeg_compress_struct> = Box::new(unsafe { std::mem::zeroed() });
    let mut cerr: Box<ffi::jpeg_error_mgr> = Box::new(unsafe { std::mem::zeroed() });
    let mut c_created = false;
    let mut out: *mut u8 = std::ptr::null_mut();
    let mut out_len: c_ulong = 0;
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
        // Read every strip's coefficients.
        let mut coefs: Vec<*mut Arr> = Vec::with_capacity(n);
        for i in 0..n {
            ffi::jpeg_std_error(&mut derr[i]);
            derr[i].error_exit = Some(error_exit);
            derr[i].emit_message = Some(silent);
            dinfo[i].common.err = &mut *derr[i];
            ffi::jpeg_CreateDecompress(&mut *dinfo[i], ffi::JPEG_LIB_VERSION, std::mem::size_of::<ffi::jpeg_decompress_struct>());
            created += 1;
            ffi::jpeg_mem_src(&mut dinfo[i], strips[i].as_ptr(), strips[i].len() as c_ulong);
            ffi::jpeg_read_header(&mut dinfo[i], 1);
            coefs.push(ffi::jpeg_read_coefficients(&mut dinfo[i]));
        }
        // The joined image: the first strip's parameters, all the strips' rows.
        ffi::jpeg_std_error(&mut cerr);
        cerr.error_exit = Some(error_exit);
        cerr.emit_message = Some(silent);
        cinfo.common.err = &mut *cerr;
        ffi::jpeg_CreateCompress(&mut *cinfo, ffi::JPEG_LIB_VERSION, std::mem::size_of::<ffi::jpeg_compress_struct>());
        c_created = true;
        ffi::jpeg_mem_dest(&mut cinfo, &mut out, &mut out_len);
        ffi::jpeg_copy_critical_parameters(&dinfo[0], &mut cinfo);
        cinfo.image_height = h;
        scans_and_density(&mut cinfo, o);
        let nc = cinfo.num_components as usize;
        let comps = std::slice::from_raw_parts(cinfo.comp_info, nc);
        let (mh, mv) = (comps.iter().map(|c| c.h_samp_factor).max().unwrap() as u32, comps.iter().map(|c| c.v_samp_factor).max().unwrap() as u32);
        let mem = &*cinfo.common.mem;
        let mut arrays: Vec<Arr> = Vec::with_capacity(nc);
        for c in comps {
            let (hs, vs) = (c.h_samp_factor as u32, c.v_samp_factor as u32);
            let wb = (cinfo.image_width * hs).div_ceil(mh * 8);
            let hb = (h * vs).div_ceil(mv * 8);
            let a = (mem.request_virt_barray.unwrap())(&mut cinfo.common, ffi::JPOOL_IMAGE, 1, wb.div_ceil(hs) * hs, hb.div_ceil(vs) * vs, vs);
            arrays.push(a);
        }
        (mem.realize_virt_arrays.unwrap())(&mut cinfo.common);
        // Copy the blocks, strip after strip.
        for c in 0..nc {
            let mut row = 0u32;
            for i in 0..n {
                let dc = &*dinfo[i].comp_info.add(c);
                let dmem = &*dinfo[i].common.mem;
                for r in 0..dc.height_in_blocks {
                    let s = (dmem.access_virt_barray.unwrap())(&mut dinfo[i].common, *coefs[i].add(c), r, 1, 0);
                    let d = (mem.access_virt_barray.unwrap())(&mut cinfo.common, arrays[c], row + r, 1, 1);
                    std::ptr::copy_nonoverlapping(*s, *d, dc.width_in_blocks as usize);
                }
                row += dc.height_in_blocks;
            }
        }
        ffi::jpeg_write_coefficients(&mut cinfo, arrays.as_mut_ptr());
        write_markers(&mut cinfo, markers, icc);
        ffi::jpeg_finish_compress(&mut cinfo);
    }));
    let data = unsafe {
        if c_created {
            ffi::jpeg_destroy_compress(&mut cinfo);
        }
        for d in dinfo.iter_mut().take(created) {
            ffi::jpeg_destroy_decompress(d);
        }
        take_output(out, out_len)
    };
    r.map(|()| data).map_err(panic_text)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A photo-like test image: smooth gradients, edges and noise.
    fn image(w: u32, h: u32) -> Vec<u8> {
        let mut st = 12345u32;
        let mut out = Vec::with_capacity((w * h * 3) as usize);
        for y in 0..h {
            for x in 0..w {
                st ^= st << 13;
                st ^= st >> 17;
                st ^= st << 5;
                let n = (st >> 28) as f32;
                let edge = if (x / 37 + y / 53) % 2 == 0 { 60.0 } else { 0.0 };
                for c in 0..3 {
                    let v = (x as f32 * (0.2 + 0.1 * c as f32) + y as f32 * 0.15 + edge + n) % 256.0;
                    out.push(v as u8);
                }
            }
        }
        out
    }

    fn decode(b: &[u8]) -> (u32, u32, Vec<u8>) {
        let i = image::load_from_memory_with_format(b, image::ImageFormat::Jpeg).unwrap().into_rgb8();
        (i.width(), i.height(), i.into_raw())
    }

    #[test]
    fn strips_join_into_the_single_encode() {
        let (w, h) = (701u32, 1203u32);
        let px = image(w, h);
        let one = rayon::ThreadPoolBuilder::new().num_threads(1).build().unwrap();
        let many = rayon::ThreadPoolBuilder::new().num_threads(4).build().unwrap();
        for (full_chroma, progressive) in [(false, false), (true, false), (false, true), (true, true)] {
            let o = JpegSettings { quality: 88, full_chroma, progressive, ppi: 300 };
            let a = one.install(|| encode_rgb8(&px, w, h, &o, &[(1, b"Exif\0\0test")], b"icc")).unwrap();
            let b = many.install(|| encode_rgb8(&px, w, h, &o, &[(1, b"Exif\0\0test")], b"icc")).unwrap();
            let (da, db) = (decode(&a), decode(&b));
            assert_eq!((db.0, db.1), (w, h));
            // As close to the original and as small as the single encode.
            let psnr = |d: &[u8]| {
                let mse = d.iter().zip(&px).map(|(&x, &y)| (x as f64 - y as f64).powi(2)).sum::<f64>() / px.len() as f64;
                10.0 * (255.0f64 * 255.0 / mse).log10()
            };
            let (pa, pb) = (psnr(&da.2), psnr(&db.2));
            let ratio = b.len() as f64 / a.len() as f64;
            eprintln!("{full_chroma} {progressive}: psnr {pa:.3} {pb:.3} size {ratio:.4}");
            assert!((pa - pb).abs() < 0.1, "{full_chroma} {progressive}: {pa} {pb}");
            assert!((ratio - 1.0).abs() < 0.01, "{full_chroma} {progressive}: {ratio}");
            // Progressive or not, and the markers, as asked.
            assert_eq!(b.windows(2).any(|m| m == [0xFF, 0xC2]), progressive);
            assert!(b.windows(10).any(|m| m == b"Exif\0\0test"));
            assert!(b.windows(12).any(|m| m == b"ICC_PROFILE\0"));
        }
    }
}
