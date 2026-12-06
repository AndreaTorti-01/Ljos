//! JPEG encoding with mozjpeg through its C API (`mozjpeg-sys`): the crate's wrapper
//! can't make a baseline file, since mozjpeg's defaults are progressive.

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

/// Encodes interleaved 8-bit RGB (`w`×`h`) with mozjpeg's defaults (trellis
/// quantization, optimized Huffman tables). `markers` are written after the JFIF header
/// as (APPn number, payload); the ICC profile goes into APP2 chunks.
pub fn encode_rgb8(px: &[u8], w: u32, h: u32, o: &JpegSettings, markers: &[(u8, &[u8])], icc: &[u8]) -> Result<Vec<u8>, String> {
    assert_eq!(px.len(), (w * h * 3) as usize);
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
        if o.progressive {
            ffi::jpeg_simple_progression(&mut cinfo);
            ffi::jpeg_c_set_bool_param(&mut cinfo, ffi::J_BOOLEAN_PARAM::JBOOLEAN_OPTIMIZE_SCANS, 1);
        } else {
            // A single sequential scan.
            ffi::jpeg_c_set_bool_param(&mut cinfo, ffi::J_BOOLEAN_PARAM::JBOOLEAN_OPTIMIZE_SCANS, 0);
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
        ffi::jpeg_start_compress(&mut cinfo, 1);
        for &(m, data) in markers {
            ffi::jpeg_write_marker(&mut cinfo, 0xE0 + m as c_int, data.as_ptr(), data.len() as c_uint);
        }
        // ICC profile: "ICC_PROFILE\0", sequence number, count, then up to 65519 bytes.
        let chunks: Vec<&[u8]> = icc.chunks(65519).collect();
        for (i, c) in chunks.iter().enumerate() {
            let mut d = b"ICC_PROFILE\0".to_vec();
            d.push(i as u8 + 1);
            d.push(chunks.len() as u8);
            d.extend_from_slice(c);
            ffi::jpeg_write_marker(&mut cinfo, 0xE2, d.as_ptr(), d.len() as c_uint);
        }
        let stride = w as usize * 3;
        while cinfo.next_scanline < h {
            let row = px[cinfo.next_scanline as usize * stride..].as_ptr();
            let rows = [row];
            ffi::jpeg_write_scanlines(&mut cinfo, rows.as_ptr(), 1);
        }
        ffi::jpeg_finish_compress(&mut cinfo);
    }));
    let data = if out.is_null() { Vec::new() } else { unsafe { std::slice::from_raw_parts(out, out_len as usize).to_vec() } };
    unsafe {
        ffi::jpeg_destroy_compress(&mut cinfo);
        if !out.is_null() {
            free(out as *mut std::ffi::c_void);
        }
    }
    match r {
        Ok(()) => Ok(data),
        Err(e) => Err(e.downcast_ref::<String>().cloned().unwrap_or_else(|| "mozjpeg failed".into())),
    }
}
