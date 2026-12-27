//! The GPU side: uploads a camera frame, smooths a half-size copy, then draws the finished picture.

use crate::camera::Frame;
use crate::face::Sighting;
use eframe::wgpu;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    pub on: bool,
    pub smoothing: f32,
    pub texture: f32,
    pub light: f32,
    pub glow: f32,
    pub warmth: f32,
    pub contrast: f32,
    pub mirror: bool,
    pub split: bool,
    pub split_at: f32,
    pub show_mask: bool,
}

impl Look {
    pub const NATURAL: Self = Self {
        on: true,
        smoothing: 0.6,
        texture: 0.7,
        light: 0.3,
        glow: 0.1,
        warmth: 0.1,
        contrast: 0.1,
        mirror: true,
        split: false,
        split_at: 0.5,
        show_mask: false,
    };
    pub const SOFT: Self = Self {
        smoothing: 0.85,
        texture: 0.5,
        light: 0.5,
        glow: 0.35,
        warmth: 0.25,
        contrast: 0.0,
        ..Self::NATURAL
    };
    pub const STUDIO: Self = Self {
        smoothing: 0.7,
        texture: 0.8,
        light: 0.6,
        glow: 0.05,
        warmth: 0.0,
        contrast: 0.35,
        ..Self::NATURAL
    };

    /// Must match `Settings` in filter.wgsl.
    fn uniform(&self, face: Option<Sighting>, presence: f32, w: u32, h: u32) -> [f32; 20] {
        let k = if self.on { 1.0 } else { 0.0 };
        let flag = |b: bool| if b { 1.0 } else { 0.0 };
        let (f, skin) = face.map_or(([0.5, 0.5, 0.2, 0.3], [0.5, 0.5]), |s| {
            // Windows' box covers eyebrows to chin; the oval also takes in forehead and jaw.
            let b = s.face;
            ([b.x + b.w * 0.5, b.y + b.h * 0.45, b.w * 0.68, b.h * 0.82], s.skin)
        });
        let presence = if face.is_some() { presence } else { 0.0 };
        [
            f[0], f[1], f[2], f[3],
            skin[0], skin[1], presence, self.texture,
            self.smoothing * k, self.light * k, self.warmth * k, self.contrast * k,
            self.glow * k, if self.split { self.split_at.max(0.001) } else { 0.0 },
            flag(self.mirror), flag(self.show_mask),
            1.0 / w as f32, 1.0 / h as f32, 0.0, 0.0,
        ]
    }
}

struct Pictures {
    size: (u32, u32),
    source: wgpu::Texture,
    half_a: wgpu::TextureView,
    half_b: wgpu::TextureView,
    #[cfg_attr(not(test), allow(dead_code))]
    result: wgpu::Texture,
    result_view: wgpu::TextureView,
    groups: [wgpu::BindGroup; 3],
}

pub struct Filter {
    layout: wgpu::BindGroupLayout,
    pipelines: [wgpu::RenderPipeline; 3],
    uniform: wgpu::Buffer,
    sampler: wgpu::Sampler,
    pictures: Option<Pictures>,
}

impl Filter {
    pub fn new(device: &wgpu::Device) -> Self {
        let shader = device.create_shader_module(wgpu::include_wgsl!("filter.wgsl"));
        let picture = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("filter"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                picture(2),
                picture(3),
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("filter"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipelines = ["blur_h", "blur_v", "finish"].map(|entry| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(entry),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::TextureFormat::Rgba8Unorm.into())],
                }),
                multiview_mask: None,
                cache: None,
            })
        });
        Self {
            layout,
            pipelines,
            uniform: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("filter settings"),
                size: 80,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            sampler: device.create_sampler(&wgpu::SamplerDescriptor {
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                ..Default::default()
            }),
            pictures: None,
        }
    }

    /// Uploads a new frame. Returns true when the result texture had to be remade.
    pub fn upload(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, frame: &Frame) -> bool {
        let size = (frame.width, frame.height);
        let remade = self.pictures.as_ref().is_none_or(|p| p.size != size);
        if remade {
            self.pictures = Some(self.make_pictures(device, size));
        }
        let source = &self.pictures.as_ref().unwrap().source;
        queue.write_texture(
            source.as_image_copy(),
            &frame.data,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(size.0 * 4),
                rows_per_image: None,
            },
            source.size(),
        );
        remade
    }

    pub fn render(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        look: &Look,
        face: Option<Sighting>,
        presence: f32,
    ) {
        let Some(p) = &self.pictures else { return };
        let settings = look.uniform(face, presence, p.size.0, p.size.1);
        let bytes: Vec<u8> = settings.iter().flat_map(|v| v.to_ne_bytes()).collect();
        queue.write_buffer(&self.uniform, 0, &bytes);

        let mut encoder = device.create_command_encoder(&Default::default());
        let targets = [&p.half_a, &p.half_b, &p.result_view];
        for ((pipeline, group), view) in self.pipelines.iter().zip(&p.groups).zip(targets) {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, group, &[]);
            pass.draw(0..3, 0..1);
        }
        queue.submit([encoder.finish()]);
    }

    pub fn result(&self) -> Option<(&wgpu::TextureView, (u32, u32))> {
        self.pictures.as_ref().map(|p| (&p.result_view, p.size))
    }

    fn make_pictures(&self, device: &wgpu::Device, (w, h): (u32, u32)) -> Pictures {
        let make = |w, h, format, usage| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: usage | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
        };
        let target = wgpu::TextureUsages::RENDER_ATTACHMENT;
        let out = wgpu::TextureFormat::Rgba8Unorm;
        let source = make(w, h, wgpu::TextureFormat::Bgra8Unorm, wgpu::TextureUsages::COPY_DST);
        let source_view = source.create_view(&Default::default());
        let half = || make(w.div_ceil(2), h.div_ceil(2), out, target).create_view(&Default::default());
        let (half_a, half_b) = (half(), half());
        let result = make(w, h, out, target | wgpu::TextureUsages::COPY_SRC);
        let result_view = result.create_view(&Default::default());
        let group = |src, soft| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &self.layout,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: self.uniform.as_entire_binding() },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(&self.sampler),
                    },
                    wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(src) },
                    wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(soft) },
                ],
            })
        };
        let groups =
            [group(&source_view, &source_view), group(&half_a, &source_view), group(&source_view, &half_b)];
        Pictures { size: (w, h), source, half_a, half_b, result, result_view, groups }
    }
}

/// A graphics device with no window, for tests and `--selftest`.
pub fn headless() -> Option<(wgpu::Device, wgpu::Queue, String)> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = ready(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .ok()?;
    let (device, queue) = ready(adapter.request_device(&Default::default())).ok()?;
    Some((device, queue, adapter.get_info().name))
}

fn ready<F: Future>(future: F) -> F::Output {
    let mut future = std::pin::pin!(future);
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    loop {
        if let std::task::Poll::Ready(v) = future.as_mut().poll(&mut cx) {
            return v;
        }
        std::thread::yield_now();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo;

    fn draw(look: &Look, face: Option<Sighting>) -> (Frame, Vec<u8>) {
        let (device, queue, _) = headless().expect("a graphics device");
        let frame = demo::frame(1);
        let mut filter = Filter::new(&device);
        filter.upload(&device, &queue, &frame);
        filter.render(&device, &queue, look, face, 1.0);

        let (w, h) = (frame.width, frame.height);
        let row = (w * 4).next_multiple_of(256);
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: u64::from(row * h),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        let result = &filter.pictures.as_ref().unwrap().result;
        encoder.copy_texture_to_buffer(
            result.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: None,
                },
            },
            result.size(),
        );
        queue.submit([encoder.finish()]);
        buffer.map_async(wgpu::MapMode::Read, .., |r| r.unwrap());
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let mapped = buffer.get_mapped_range(..).unwrap();
        // Back to tightly packed BGRA, so it compares directly with the input.
        let mut out = Vec::new();
        for y in 0..h as usize {
            for px in mapped[y * row as usize..][..w as usize * 4].chunks(4) {
                out.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
            }
        }
        (frame, out)
    }

    fn only_smoothing() -> Look {
        Look {
            smoothing: 1.0,
            texture: 0.0,
            light: 0.0,
            glow: 0.0,
            warmth: 0.0,
            contrast: 0.0,
            mirror: false,
            ..Look::NATURAL
        }
    }

    /// How rough a patch is: the average green step between neighbours.
    fn roughness(data: &[u8], w: u32, [x0, y0, x1, y1]: [u32; 4]) -> f32 {
        let at = |x: u32, y: u32| f32::from(data[((y * w + x) * 4 + 1) as usize]);
        let mut sum = 0.0;
        for y in y0..y1 {
            for x in x0..x1 {
                sum += (at(x, y) - at(x + 1, y)).abs();
            }
        }
        sum / ((x1 - x0) * (y1 - y0)) as f32
    }

    #[test]
    fn switched_off_changes_nothing() {
        let look = Look { on: false, mirror: false, ..Look::NATURAL };
        let (frame, out) = draw(&look, Some(demo::sighting()));
        let worst = frame.data.iter().zip(&out).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
        assert!(worst <= 1, "off by {worst}");
    }

    #[test]
    fn smooths_skin_but_not_background_or_edges() {
        let (frame, out) = draw(&only_smoothing(), Some(demo::sighting()));
        let w = frame.width;
        let (before, after) =
            (roughness(&frame.data, w, demo::CHEEK), roughness(&out, w, demo::CHEEK));
        assert!(after < before * 0.5, "cheek {before} -> {after}");

        let (before, after) = (roughness(&frame.data, w, demo::WALL), roughness(&out, w, demo::WALL));
        assert!((after - before).abs() < 0.05, "wall {before} -> {after}");

        let [x0, y0, x1, y1] = demo::EYE;
        let (mut sum, mut count) = (0.0, 0.0);
        for y in y0..y1 {
            for x in x0..x1 {
                let i = ((y * w + x) * 4 + 1) as usize;
                sum += f32::from(frame.data[i].abs_diff(out[i]));
                count += 1.0;
            }
        }
        assert!(sum / count < 3.0, "the eye changed by {} on average", sum / count);
    }

    #[test]
    fn no_face_means_no_smoothing() {
        let (frame, out) = draw(&only_smoothing(), None);
        let worst = frame.data.iter().zip(&out).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
        assert!(worst <= 1, "off by {worst}");
    }

    #[test]
    fn mirror_flips_left_and_right() {
        let look = Look { on: false, mirror: true, ..Look::NATURAL };
        let (frame, out) = draw(&look, None);
        let w = frame.width as usize;
        let row = 100 * w * 4;
        for x in 0..w {
            let (a, b) = (frame.data[row + x * 4 + 1], out[row + (w - 1 - x) * 4 + 1]);
            assert!(a.abs_diff(b) <= 1, "column {x}: {a} vs {b}");
        }
    }
}
