//! wgpu device handling and compute-kernel dispatch.
//!
//! Every WGSL entry point becomes a compute pipeline with an automatically derived
//! bind-group layout. Which bindings an entry point actually uses is found by naga
//! reflection, so a dispatch can be given a superset of resources and only the
//! used ones are bound.

use anyhow::{Context, Result, anyhow};
use std::collections::HashMap;
use std::sync::Arc;

const COMMON: &str = include_str!("shaders/common.wgsl");
const PIPELINE: &str = include_str!("shaders/pipeline.wgsl");
const DEMOSAIC: &str = include_str!("shaders/demosaic.wgsl");

pub struct Kernel {
    pipeline: wgpu::ComputePipeline,
    used: Vec<u32>,
    workgroup: [u32; 3],
}

pub struct Kernels {
    map: HashMap<String, Kernel>,
    pub sampler: wgpu::Sampler,
    pub dummy_rgba16: wgpu::TextureView,
    pub dummy_rgba32: wgpu::TextureView,
    pub dummy_3d: wgpu::TextureView,
    pub dummy_buf: wgpu::Buffer,
}

#[derive(Clone)]
pub struct Gpu {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub k: Arc<Kernels>,
    pub max_tex: u32,
    /// Count of GPU errors so far (validation, out of memory). Renders compare it
    /// before and after instead of letting wgpu's default handler panic.
    pub errors: Arc<std::sync::atomic::AtomicU64>,
}

/// Limits/features Ljos asks for: the adapter's own maxima (large images).
pub fn device_descriptor(adapter: &wgpu::Adapter) -> wgpu::DeviceDescriptor<'static> {
    let al = adapter.limits();
    let mut features = wgpu::Features::empty();
    if adapter.features().contains(wgpu::Features::FLOAT32_FILTERABLE) {
        features |= wgpu::Features::FLOAT32_FILTERABLE;
    }
    wgpu::DeviceDescriptor {
        label: Some("ljos"),
        required_features: features,
        required_limits: wgpu::Limits {
            max_texture_dimension_2d: al.max_texture_dimension_2d,
            max_texture_dimension_3d: al.max_texture_dimension_3d,
            max_storage_buffer_binding_size: al.max_storage_buffer_binding_size,
            max_buffer_size: al.max_buffer_size,
            max_storage_textures_per_shader_stage: al.max_storage_textures_per_shader_stage.min(8),
            max_sampled_textures_per_shader_stage: al.max_sampled_textures_per_shader_stage.min(16),
            ..wgpu::Limits::default()
        },
        ..Default::default()
    }
}

impl Gpu {
    pub fn from_device(device: wgpu::Device, queue: wgpu::Queue) -> Result<Self> {
        let k = Arc::new(Kernels::new(&device)?);
        let max_tex = device.limits().max_texture_dimension_2d;
        let errors = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let e2 = errors.clone();
        device.on_uncaptured_error(Arc::new(move |e: wgpu::Error| {
            log::error!("GPU error: {e}");
            e2.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }));
        Ok(Self { device, queue, k, max_tex, errors })
    }

    /// Headless device (CLI, tests).
    pub fn headless() -> Result<Self> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            force_fallback_adapter: false,
            compatible_surface: None,
            apply_limit_buckets: false,
        }))
        .context("no GPU adapter")?;
        log::info!("adapter: {:?}", adapter.get_info());
        let (device, queue) = pollster::block_on(adapter.request_device(&device_descriptor(&adapter)))?;
        Self::from_device(device, queue)
    }

    pub fn tex(&self, label: &str, w: u32, h: u32, format: wgpu::TextureFormat) -> wgpu::Texture {
        self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d { width: w.max(1), height: h.max(1), depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::STORAGE_BINDING
                | wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        })
    }

    pub fn uniform<T: bytemuck::Pod>(&self, v: &T) -> wgpu::Buffer {
        use wgpu::util::DeviceExt;
        self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: None,
            contents: bytemuck::bytes_of(v),
            usage: wgpu::BufferUsages::UNIFORM,
        })
    }

    pub fn storage<T: bytemuck::Pod>(&self, v: &[T], extra: wgpu::BufferUsages) -> wgpu::Buffer {
        use wgpu::util::DeviceExt;
        let bytes: &[u8] = bytemuck::cast_slice(v);
        let mut data = bytes.to_vec();
        if data.len() < 16 {
            data.resize(16, 0);
        }
        self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: None,
            contents: &data,
            usage: wgpu::BufferUsages::STORAGE | extra,
        })
    }

    /// Dispatches `kernel` over `w`×`h` invocations (rounded up to workgroups).
    pub fn dispatch(&self, enc: &mut wgpu::CommandEncoder, kernel: &str, binds: &Binds, w: u32, h: u32) {
        let k = self.k.map.get(kernel).unwrap_or_else(|| panic!("unknown kernel {kernel}"));
        let entries: Vec<wgpu::BindGroupEntry> = k
            .used
            .iter()
            .map(|&b| wgpu::BindGroupEntry {
                binding: b,
                resource: binds.get(b, &self.k).unwrap_or_else(|| panic!("kernel {kernel}: binding {b} not provided")),
            })
            .collect();
        let bg = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(kernel),
            layout: &k.pipeline.get_bind_group_layout(0),
            entries: &entries,
        });
        let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some(kernel), timestamp_writes: None });
        pass.set_pipeline(&k.pipeline);
        pass.set_bind_group(0, &bg, &[]);
        pass.dispatch_workgroups(w.div_ceil(k.workgroup[0]).max(1), h.div_ceil(k.workgroup[1]).max(1), 1);
    }

    pub fn encoder(&self) -> wgpu::CommandEncoder {
        self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None })
    }

    pub fn submit_wait(&self, enc: wgpu::CommandEncoder) {
        let idx = self.queue.submit(Some(enc.finish()));
        let _ = self.device.poll(wgpu::PollType::Wait { submission_index: Some(idx), timeout: None });
    }

    /// Reads back a buffer synchronously.
    pub fn read_buffer(&self, buf: &wgpu::Buffer) -> Vec<u8> {
        let slice = buf.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        let _ = self.device.poll(wgpu::PollType::Wait { submission_index: None, timeout: None });
        rx.recv().expect("map callback").expect("map failed");
        let data = slice.get_mapped_range().expect("mapped range").to_vec();
        buf.unmap();
        data
    }

    /// Copies a texture to host memory (tightly packed rows).
    pub fn read_texture(&self, tex: &wgpu::Texture, bytes_per_pixel: u32) -> Vec<u8> {
        let w = tex.width();
        let h = tex.height();
        let row = w * bytes_per_pixel;
        let padded = row.div_ceil(256) * 256;
        let buf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("readback"),
            size: padded as u64 * h as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = self.encoder();
        enc.copy_texture_to_buffer(
            tex.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buf,
                layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(padded), rows_per_image: Some(h) },
            },
            tex.size(),
        );
        self.submit_wait(enc);
        let data = self.read_buffer(&buf);
        if padded == row {
            return data;
        }
        let mut out = Vec::with_capacity((row * h) as usize);
        for y in 0..h as usize {
            out.extend_from_slice(&data[y * padded as usize..y * padded as usize + row as usize]);
        }
        out
    }
}

/// Resources for one dispatch, by binding index.
#[derive(Default)]
pub struct Binds<'a> {
    slots: [Option<Res<'a>>; 24],
}

#[derive(Clone, Copy)]
pub enum Res<'a> {
    Buf(&'a wgpu::Buffer),
    View(&'a wgpu::TextureView),
}

impl<'a> Binds<'a> {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn set(&mut self, b: u32, r: Res<'a>) -> &mut Self {
        self.slots[b as usize] = Some(r);
        self
    }
    pub fn buf(mut self, b: u32, buf: &'a wgpu::Buffer) -> Self {
        self.slots[b as usize] = Some(Res::Buf(buf));
        self
    }
    pub fn view(mut self, b: u32, v: &'a wgpu::TextureView) -> Self {
        self.slots[b as usize] = Some(Res::View(v));
        self
    }
    fn get(&self, b: u32, k: &'a Kernels) -> Option<wgpu::BindingResource<'a>>
    where
        'a: 'a,
    {
        match self.slots.get(b as usize).copied().flatten() {
            Some(Res::Buf(buf)) => Some(buf.as_entire_binding()),
            Some(Res::View(v)) => Some(wgpu::BindingResource::TextureView(v)),
            None => match b {
                // pipeline.wgsl defaults
                7 => Some(wgpu::BindingResource::Sampler(&k.sampler)),
                16 => Some(wgpu::BindingResource::TextureView(&k.dummy_3d)),
                20 => Some(wgpu::BindingResource::TextureView(&k.dummy_rgba16)),
                _ => None,
            },
        }
    }
}

fn reflect(src: &str) -> Result<HashMap<String, (Vec<u32>, [u32; 3])>> {
    let module = naga::front::wgsl::parse_str(src).map_err(|e| anyhow!("WGSL parse error:\n{}", e.emit_to_string(src)))?;
    let info = naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::all())
        .validate(&module)
        .map_err(|e| anyhow!("WGSL validation error:\n{}", e.emit_to_string(src)))?;
    let mut out = HashMap::new();
    for (i, ep) in module.entry_points.iter().enumerate() {
        let fi = info.get_entry_point(i);
        let mut used = Vec::new();
        for (h, g) in module.global_variables.iter() {
            if let Some(b) = &g.binding
                && !fi[h].is_empty()
            {
                used.push(b.binding);
            }
        }
        used.sort();
        out.insert(ep.name.clone(), (used, ep.workgroup_size));
    }
    Ok(out)
}

impl Kernels {
    fn new(device: &wgpu::Device) -> Result<Self> {
        let mut map = HashMap::new();
        let pipeline_src = format!("{COMMON}\n{PIPELINE}");
        for (src, label) in [(pipeline_src.as_str(), "pipeline"), (DEMOSAIC, "demosaic")] {
            let refl = reflect(src)?;
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some(label),
                source: wgpu::ShaderSource::Wgsl(src.into()),
            });
            for (name, (used, wg)) in refl {
                let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some(&name),
                    layout: None,
                    module: &module,
                    entry_point: Some(&name),
                    compilation_options: Default::default(),
                    cache: None,
                });
                map.insert(name, Kernel { pipeline, used, workgroup: wg });
            }
        }
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("linear"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        let mk = |fmt, dim: wgpu::TextureDimension, d: u32| {
            device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some("dummy"),
                    size: wgpu::Extent3d { width: 2, height: 2, depth_or_array_layers: d },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: dim,
                    format: fmt,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                })
                .create_view(&Default::default())
        };
        let dummy_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("dummy"),
            size: 256,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::UNIFORM,
            mapped_at_creation: false,
        });
        Ok(Self {
            map,
            sampler,
            dummy_rgba16: mk(wgpu::TextureFormat::Rgba16Float, wgpu::TextureDimension::D2, 1),
            dummy_rgba32: mk(wgpu::TextureFormat::Rgba32Float, wgpu::TextureDimension::D2, 1),
            dummy_3d: mk(wgpu::TextureFormat::Rgba16Float, wgpu::TextureDimension::D3, 2),
            dummy_buf,
        })
    }
}
