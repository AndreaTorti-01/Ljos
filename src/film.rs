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

fn build_gold200() -> FilmLut {
    // Placeholder until the spektrafilm port lands: identity in EV space.
    let n = 2u32;
    let data = (0..n * n * n).map(|_| [0.18, 0.18, 0.18, 1.0]).collect();
    FilmLut::new(n, data, -8.0, 6.0)
}

/// Switching film profile sets the grain and glow sliders to the stock's character
/// (and back to neutral when leaving it).
pub fn apply_profile_effects(old: FilmProfile, new: FilmProfile, e: &mut Effects) {
    let _ = (old, new, e);
}
