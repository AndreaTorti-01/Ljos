//! Film profile 3D LUT (filled in by the Kodak Gold 200 simulation).

use crate::gpu::Gpu;
use std::sync::OnceLock;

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
