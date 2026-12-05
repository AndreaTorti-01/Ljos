//! Film profile 3D LUT (filled in by the Kodak Gold 200 simulation).

use crate::gpu::Gpu;
use std::sync::{Arc, OnceLock};

use crate::settings::{Effects, FilmProfile};

#[derive(Debug)]
pub struct FilmLut {
    pub size: u32,
    /// RGBA f32, index = (b * size + g) * size + r
    pub data: Vec<[f32; 4]>,
    /// Input domain in EV relative to middle grey.
    pub ev_min: f32,
    pub ev_max: f32,
    gpu_view: OnceLock<wgpu::TextureView>,
}

impl FilmLut {
    pub fn new(size: u32, data: Vec<[f32; 4]>, ev_min: f32, ev_max: f32) -> Self {
        Self { size, data, ev_min, ev_max, gpu_view: OnceLock::new() }
    }

    pub fn view(&self, gpu: &Gpu) -> wgpu::TextureView {
        self.gpu_view
            .get_or_init(|| {
                use wgpu::util::DeviceExt;
                let halfs: Vec<half::f16> = self.data.iter().flatten().map(|v| half::f16::from_f32(*v)).collect();
                let tex = gpu.device.create_texture_with_data(
                    &gpu.queue,
                    &wgpu::TextureDescriptor {
                        label: Some("film lut"),
                        size: wgpu::Extent3d { width: self.size, height: self.size, depth_or_array_layers: self.size },
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension: wgpu::TextureDimension::D3,
                        format: wgpu::TextureFormat::Rgba16Float,
                        usage: wgpu::TextureUsages::TEXTURE_BINDING,
                        view_formats: &[],
                    },
                    wgpu::util::TextureDataOrder::LayerMajor,
                    bytemuck::cast_slice(&halfs),
                );
                tex.create_view(&Default::default())
            })
            .clone()
    }
}

/// The Kodak Gold 200 LUT (built once).
pub fn gold200() -> Arc<FilmLut> {
    static L: OnceLock<Arc<FilmLut>> = OnceLock::new();
    L.get_or_init(|| Arc::new(build_gold200())).clone()
}

/// Baked by `tools/gen_gold200_lut.py` from spektrafilm (Kodak Gold 200 negative,
/// Kodak Portra Endura print, scanned): scene-linear ProPhoto in (log2 grid relative
/// to middle grey), linear ProPhoto out.
static GOLD200: &[u8] = include_bytes!("../data/kodak_gold_200.lut.gz");

/// Camera metering puts middle grey at ≈0.095 linear (see auto.rs); spektrafilm's
/// film is exposed for 0.184. Shift so a correctly metered frame is correctly exposed.
const FILM_GAIN_EV: f32 = 0.953_7; // log2(0.184 / 0.095)
/// A print never reaches paper white; its maximum density step maps to this.
const PRINT_WHITE: f32 = 0.955;

fn build_gold200() -> FilmLut {
    parse_lut(GOLD200).expect("embedded Kodak Gold 200 LUT")
}

fn parse_lut(gz: &[u8]) -> anyhow::Result<FilmLut> {
    use std::io::Read;
    let mut raw = Vec::new();
    flate2::read::GzDecoder::new(gz).read_to_end(&mut raw)?;
    anyhow::ensure!(raw.len() >= 18 && &raw[..6] == b"LJLUT1", "bad LUT header");
    let n = u32::from_le_bytes(raw[6..10].try_into()?);
    let ev_min = f32::from_le_bytes(raw[10..14].try_into()?);
    let ev_max = f32::from_le_bytes(raw[14..18].try_into()?);
    let count = (n * n * n) as usize;
    let body = &raw[18..];
    anyhow::ensure!(body.len() == count * 6, "LUT size mismatch");
    let v = |i: usize| half::f16::from_le_bytes([body[2 * i], body[2 * i + 1]]).to_f32();
    let mut data: Vec<[f32; 4]> = (0..count).map(|i| [v(3 * i), v(3 * i + 1), v(3 * i + 2), 1.0]).collect();
    let w = data[count - 1];
    let y = 0.288_040 * w[0] + 0.711_874 * w[1] + 0.000_086 * w[2];
    anyhow::ensure!(y > 0.0, "LUT white is black");
    let k = PRINT_WHITE / y;
    for c in &mut data {
        for x in &mut c[..3] {
            *x = (*x * k).max(0.0);
        }
    }
    Ok(FilmLut::new(n, data, ev_min - FILM_GAIN_EV, ev_max - FILM_GAIN_EV))
}

/// Switching film profile sets the grain and glow sliders to the stock's character
/// (and back to neutral when leaving it).
/// Values measured against spektrafilm's Kodak Gold 200 (grain: log-exposure std 0.133
/// at grey with 6 µm pixels of a 36 mm frame = amount 53, correlated RGB = color 100;
/// halation: σ 65 µm, red 0.08).
/// Default grain amount of the Kodak Gold 200 look: a little under the measured 53
/// (the owner's choice), luminance grain only.
pub const KODAK_GOLD_200_GRAIN: f32 = 42.0;

pub fn apply_profile_effects(old: FilmProfile, new: FilmProfile, e: &mut Effects) {
    if old == new {
        return;
    }
    let d = Effects::default();
    match new {
        FilmProfile::KodakGold200 => {
            // 53 matches spektrafilm's measured strength at middle grey; the starting
            // point is a little below it (owner's preference), monochrome (the measured
            // colour structure is still available on the Color slider, 100 = measured).
            e.grain_amount = KODAK_GOLD_200_GRAIN;
            e.grain_size = 15.0;
            e.grain_roughness = 0.0;
            e.grain_color = 0.0;
            e.glow_amount = 32.0;
            e.glow_size = 31.0;
            e.glow_threshold = 0.0;
            e.glow_warmth = 100.0;
        }
        FilmProfile::None => {
            e.grain_amount = d.grain_amount;
            e.grain_size = d.grain_size;
            e.grain_roughness = d.grain_roughness;
            e.grain_color = d.grain_color;
            e.glow_amount = d.glow_amount;
            e.glow_size = d.glow_size;
            e.glow_threshold = d.glow_threshold;
            e.glow_warmth = d.glow_warmth;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gold200_lut_is_sane() {
        let l = gold200();
        let n = l.size as usize;
        assert!(n >= 16);
        // Neutral axis is monotone and ends at print white.
        let y = |i: usize| {
            let c = l.data[(i * n + i) * n + i];
            0.288 * c[0] + 0.712 * c[1]
        };
        for i in 1..n {
            assert!(y(i) >= y(i - 1) - 1e-3, "not monotone at {i}");
        }
        assert!((y(n - 1) - PRINT_WHITE).abs() < 0.01);
        // Middle grey (camera 0.095) lands in a plausible print mid-tone.
        let e = ((0.095f32 / 0.18).log2() - l.ev_min) / (l.ev_max - l.ev_min) * (n - 1) as f32;
        let i = e.round() as usize;
        assert!(y(i) > 0.08 && y(i) < 0.35, "grey -> {}", y(i));
    }
}
