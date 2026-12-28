//! The GPU side: uploads a camera frame, smooths a half-size copy, then draws the finished picture.

use crate::camera::Frame;
use crate::face::Sighting;
use eframe::wgpu;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Back {
    Real,
    Blur,
    Colour,
    Picture,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Look {
    pub on: bool,
    pub smoothing: f32,
    pub texture: f32,
    pub spots: f32,
    pub eyes: f32,
    pub teeth: f32,
    pub light: f32,
    pub glow: f32,
    pub warmth: f32,
    pub contrast: f32,
    pub mirror: bool,
    pub split: bool,
    pub split_at: f32,
    pub show_mask: bool,
    pub back: Back,
    pub back_blur: f32,
    pub back_colour: [f32; 3],
}

impl Default for Look {
    fn default() -> Self {
        Self::NATURAL
    }
}

impl Look {
    pub const NATURAL: Self = Self {
        on: true,
        smoothing: 0.6,
        texture: 0.7,
        spots: 0.5,
        eyes: 0.25,
        teeth: 0.25,
        light: 0.3,
        glow: 0.1,
        warmth: 0.1,
        contrast: 0.1,
        mirror: true,
        split: false,
        split_at: 0.5,
        show_mask: false,
        back: Back::Real,
        back_blur: 0.5,
        back_colour: [0.0, 0.69, 0.25],
    };
    pub const SOFT: Self = Self {
        smoothing: 0.85,
        texture: 0.5,
        spots: 0.8,
        eyes: 0.45,
        teeth: 0.4,
        light: 0.5,
        glow: 0.35,
        warmth: 0.25,
        contrast: 0.0,
        ..Self::NATURAL
    };
    pub const STUDIO: Self = Self {
        smoothing: 0.7,
        texture: 0.8,
        spots: 0.7,
        eyes: 0.5,
        teeth: 0.5,
        light: 0.6,
        glow: 0.05,
        warmth: 0.0,
        contrast: 0.35,
        ..Self::NATURAL
    };

    /// Another preset's look, keeping how the picture is shown and the background.
    pub fn restyled(self, preset: Self) -> Self {
        Self {
            on: self.on,
            mirror: self.mirror,
            split: self.split,
            split_at: self.split_at,
            show_mask: self.show_mask,
            back: self.back,
            back_blur: self.back_blur,
            back_colour: self.back_colour,
            ..preset
        }
    }

    /// One of the person's own looks: this one brings its background along.
    pub fn switched(self, preset: Self) -> Self {
        Self { on: true, mirror: self.mirror, split: self.split, split_at: self.split_at, show_mask: self.show_mask, ..preset }
    }

    /// Must match `Settings` in filter.wgsl.
    fn uniform(&self, face: Option<Sighting>, presence: f32, w: u32, h: u32) -> [f32; SETTINGS] {
        let k = if self.on { 1.0 } else { 0.0 };
        let flag = |b: bool| if b { 1.0 } else { 0.0 };
        let (f, skin) = face.map_or(([0.5, 0.5, 0.2, 0.3], [0.5; 3]), |s| {
            // The box runs from forehead to chin; the oval reaches a little past it.
            let b = s.face;
            ([b.x + b.w * 0.5, b.y + b.h * 0.48, b.w * 0.62, b.h * 0.64], s.skin)
        });
        let p = face.map_or([[0.0; 2]; 5], |s| s.points);
        let [r, g, b] = self.back_colour;
        let presence = if face.is_some() { presence } else { 0.0 };
        [
            f[0], f[1], f[2], f[3],
            skin[0], skin[1], presence, self.texture,
            self.smoothing * k, self.light * k, self.warmth * k, self.contrast * k,
            self.glow * k, if self.split { self.split_at.max(0.001) } else { 0.0 },
            flag(self.mirror), flag(self.show_mask),
            1.0 / w as f32, 1.0 / h as f32, 0.0, 0.0,
            p[0][0], p[0][1], p[1][0], p[1][1],
            p[3][0], p[3][1], p[4][0], p[4][1],
            self.eyes * k, self.teeth * k, self.spots * k, 0.0,
            p[2][0], p[2][1], skin[2], 0.0,
            // Not tied to `on`: switching the filters off must not show the room.
            self.back as u8 as f32, self.back_blur, 0.0, 0.0,
            r, g, b, 0.0,
        ]
    }
}

const SETTINGS: usize = 44;
const PASSES: [&str; 8] = ["blur_h", "blur_v", "wide_h", "wide_v", "back_h", "back_v", "finish", "nv12"];
/// The size of the nv12 pass: a full picture of brightness with its colours underneath.
const SENT: (u32, u32) = (glowcam_link::WIDTH, glowcam_link::HEIGHT * 3 / 2);

struct Pictures {
    size: (u32, u32),
    source: wgpu::Texture,
    source_view: wgpu::TextureView,
    half: [wgpu::TextureView; 2],
    wide: [wgpu::TextureView; 2],
    blurred: [wgpu::TextureView; 2],
    #[cfg_attr(not(test), allow(dead_code))]
    result: wgpu::Texture,
    result_view: wgpu::TextureView,
    /// The same picture as other apps get it: never mirrored, no divider, no mask.
    sent_view: wgpu::TextureView,
    nv12: wgpu::Texture,
    nv12_view: wgpu::TextureView,
}

pub struct Filter {
    layout: wgpu::BindGroupLayout,
    pipelines: [wgpu::RenderPipeline; 8],
    uniform: wgpu::Buffer,
    sent_uniform: wgpu::Buffer,
    staging: wgpu::Buffer,
    sampler: wgpu::Sampler,
    pictures: Option<Pictures>,
    /// The person outline and the backdrop picture. One pixel each until they are set.
    person: wgpu::Texture,
    backdrop: wgpu::Texture,
    groups: Option<[wgpu::BindGroup; 9]>,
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
                picture(4),
                picture(5),
                picture(6),
                picture(7),
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("filter"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipelines = PASSES.map(|entry| {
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
                    targets: &[Some(format_of(entry).into())],
                }),
                multiview_mask: None,
                cache: None,
            })
        });
        let buffer = |size, usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size,
                usage: usage | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        Self {
            layout,
            pipelines,
            uniform: buffer(SETTINGS as u64 * 4, wgpu::BufferUsages::UNIFORM),
            sent_uniform: buffer(SETTINGS as u64 * 4, wgpu::BufferUsages::UNIFORM),
            staging: buffer(u64::from(SENT.0 * SENT.1), wgpu::BufferUsages::MAP_READ),
            sampler: device.create_sampler(&wgpu::SamplerDescriptor {
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                ..Default::default()
            }),
            pictures: None,
            person: texture(device, 1, 1, wgpu::TextureFormat::R8Unorm, wgpu::TextureUsages::COPY_DST),
            backdrop: texture(device, 1, 1, wgpu::TextureFormat::Rgba8Unorm, wgpu::TextureUsages::COPY_DST),
            groups: None,
        }
    }

    /// Uploads a new frame. Returns true when the result texture had to be remade.
    pub fn upload(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, frame: &Frame) -> bool {
        let size = (frame.width, frame.height);
        let remade = self.pictures.as_ref().is_none_or(|p| p.size != size);
        if remade {
            self.pictures = Some(make_pictures(device, size));
            self.groups = None;
        }
        write(queue, &self.pictures.as_ref().unwrap().source, &frame.data);
        remade
    }

    /// Where the person is: one byte per pixel, 255 for person. Any size will do.
    pub fn set_person(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, (w, h, mask): &(u32, u32, Vec<u8>)) {
        if (self.person.width(), self.person.height()) != (*w, *h) {
            self.person = texture(device, *w, *h, wgpu::TextureFormat::R8Unorm, wgpu::TextureUsages::COPY_DST);
            self.groups = None;
        }
        write(queue, &self.person, mask);
    }

    /// Until there is an outline, everything counts as background, so the room stays hidden.
    pub fn forget_person(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
        self.set_person(device, queue, &(1, 1, vec![0]));
    }

    /// The picture shown behind the person: RGBA, already cropped to the camera's shape.
    pub fn set_backdrop(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, w: u32, h: u32, rgba: &[u8]) {
        self.backdrop = texture(device, w, h, wgpu::TextureFormat::Rgba8Unorm, wgpu::TextureUsages::COPY_DST);
        write(queue, &self.backdrop, rgba);
        self.groups = None;
    }

    pub fn render(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        look: &Look,
        face: Option<Sighting>,
        presence: f32,
        send: bool,
    ) {
        let Some(p) = &self.pictures else { return };
        let self_parts = (&self.layout, [&self.uniform, &self.sent_uniform], &self.sampler);
        let groups = self.groups.get_or_insert_with(|| {
            make_groups(device, self_parts.0, self_parts.1, self_parts.2, p, &self.person, &self.backdrop)
        });
        let sent = Look { mirror: false, split: false, show_mask: false, ..*look };
        for (look, uniform) in [(look, &self.uniform), (&sent, &self.sent_uniform)] {
            let settings = look.uniform(face, presence, p.size.0, p.size.1);
            let bytes: Vec<u8> = settings.iter().flat_map(|v| v.to_ne_bytes()).collect();
            queue.write_buffer(uniform, 0, &bytes);
        }

        let mut encoder = device.create_command_encoder(&Default::default());
        let targets =
            [&p.half[0], &p.half[1], &p.wide[0], &p.wide[1], &p.blurred[0], &p.blurred[1], &p.result_view];
        let mut jobs: Vec<_> = (0..7).map(|i| (i, &groups[i], targets[i])).collect();
        if send {
            jobs.extend([(6, &groups[7], &p.sent_view), (7, &groups[8], &p.nv12_view)]);
        }
        let skip = |name: &str| {
            (name.starts_with("wide") && (!look.on || look.spots <= 0.0))
                || (name.starts_with("back") && look.back != Back::Blur)
        };
        for (pass, group, view) in jobs {
            if skip(PASSES[pass]) {
                continue;
            }
            let mut drawing = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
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
            drawing.set_pipeline(&self.pipelines[pass]);
            drawing.set_bind_group(0, group, &[]);
            drawing.draw(0..3, 0..1);
        }
        if send {
            let layout = wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(SENT.0),
                rows_per_image: None,
            };
            let to = wgpu::TexelCopyBufferInfo { buffer: &self.staging, layout };
            encoder.copy_texture_to_buffer(p.nv12.as_image_copy(), to, p.nv12.size());
        }
        queue.submit([encoder.finish()]);
    }

    /// Waits for the picture asked for with `send`, then hands it over.
    pub fn sent(&self, device: &wgpu::Device, with: impl FnOnce(&[u8])) {
        self.staging.map_async(wgpu::MapMode::Read, .., |_| {});
        if device.poll(wgpu::PollType::wait_indefinitely()).is_ok() {
            if let Ok(bytes) = self.staging.get_mapped_range(..) {
                with(&bytes);
            }
        }
        self.staging.unmap();
    }

    pub fn result(&self) -> Option<(&wgpu::TextureView, (u32, u32))> {
        self.pictures.as_ref().map(|p| (&p.result_view, p.size))
    }
}

/// The weighted blurs keep a share in alpha and divide by it later, which needs the extra precision.
fn format_of(pass: &str) -> wgpu::TextureFormat {
    if pass == "nv12" {
        wgpu::TextureFormat::R8Unorm
    } else if pass.starts_with("wide") || pass.starts_with("back") {
        wgpu::TextureFormat::Rgba16Float
    } else {
        wgpu::TextureFormat::Rgba8Unorm
    }
}

fn texture(
    device: &wgpu::Device,
    width: u32,
    height: u32,
    format: wgpu::TextureFormat,
    usage: wgpu::TextureUsages,
) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: usage | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    })
}

fn write(queue: &wgpu::Queue, to: &wgpu::Texture, bytes: &[u8]) {
    let pixel = to.format().block_copy_size(None).expect("a plain colour format");
    let layout = wgpu::TexelCopyBufferLayout {
        offset: 0,
        bytes_per_row: Some(to.width() * pixel),
        rows_per_image: None,
    };
    queue.write_texture(to.as_image_copy(), bytes, layout, to.size());
}

fn make_pictures(device: &wgpu::Device, (w, h): (u32, u32)) -> Pictures {
    let target = wgpu::TextureUsages::RENDER_ATTACHMENT;
    let pair = |pass, shrink: u32| {
        [(); 2].map(|()| {
            texture(device, w.div_ceil(shrink), h.div_ceil(shrink), format_of(pass), target)
                .create_view(&Default::default())
        })
    };
    let source = texture(device, w, h, wgpu::TextureFormat::Bgra8Unorm, wgpu::TextureUsages::COPY_DST);
    let result = texture(device, w, h, format_of("finish"), target | wgpu::TextureUsages::COPY_SRC);
    let nv12 = texture(device, SENT.0, SENT.1, format_of("nv12"), target | wgpu::TextureUsages::COPY_SRC);
    Pictures {
        size: (w, h),
        sent_view: texture(device, w, h, format_of("finish"), target).create_view(&Default::default()),
        nv12_view: nv12.create_view(&Default::default()),
        nv12,
        source_view: source.create_view(&Default::default()),
        source,
        half: pair("blur", 2),
        wide: pair("wide", 4),
        blurred: pair("back", 4),
        result_view: result.create_view(&Default::default()),
        result,
    }
}

fn make_groups(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    [uniform, sent_uniform]: [&wgpu::Buffer; 2],
    sampler: &wgpu::Sampler,
    p: &Pictures,
    person: &wgpu::Texture,
    backdrop: &wgpu::Texture,
) -> [wgpu::BindGroup; 9] {
    let source = &p.source_view;
    let (person, backdrop) =
        (person.create_view(&Default::default()), backdrop.create_view(&Default::default()));
    // A pass may not read what it draws into, so each one gets the source where it needs nothing.
    let group_with = |uniform: &wgpu::Buffer, src, soft, wide, blurred| {
        let views = [src, soft, wide, &person, blurred, &backdrop];
        let mut entries = vec![
            wgpu::BindGroupEntry { binding: 0, resource: uniform.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(sampler) },
        ];
        entries.extend(views.into_iter().zip(2..).map(|(view, binding)| wgpu::BindGroupEntry {
            binding,
            resource: wgpu::BindingResource::TextureView(view),
        }));
        device.create_bind_group(&wgpu::BindGroupDescriptor { label: None, layout, entries: &entries })
    };
    let group = |src, soft, wide, blurred| group_with(uniform, src, soft, wide, blurred);
    [
        group(source, source, source, source),
        group(&p.half[0], source, source, source),
        group(&p.half[1], source, source, source),
        group(&p.wide[0], source, source, source),
        group(source, source, source, source),
        group(&p.blurred[0], source, source, source),
        group(source, &p.half[1], &p.wide[1], &p.blurred[1]),
        group_with(sent_uniform, source, &p.half[1], &p.wide[1], &p.blurred[1]),
        group(&p.sent_view, source, source, source),
    ]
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
        draw_on(demo::frame(1), &demo::person(), look, face)
    }

    fn draw_on(frame: Frame, person: &(u32, u32, Vec<u8>), look: &Look, face: Option<Sighting>) -> (Frame, Vec<u8>) {
        let (device, queue, _) = headless().expect("a graphics device");
        let mut filter = Filter::new(&device);
        filter.upload(&device, &queue, &frame);
        filter.set_person(&device, &queue, person);
        filter.set_backdrop(&device, &queue, 2, 1, &[200, 40, 40, 255, 40, 40, 200, 255]);
        filter.render(&device, &queue, look, face, 1.0, false);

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
            spots: 0.0,
            eyes: 0.0,
            teeth: 0.0,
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

    /// Average red, green and blue of a patch.
    fn colour(data: &[u8], w: u32, [x0, y0, x1, y1]: [u32; 4]) -> [f32; 3] {
        let mut sum = [0.0; 3];
        for y in y0..y1 {
            for x in x0..x1 {
                let i = ((y * w + x) * 4) as usize;
                for (k, total) in sum.iter_mut().enumerate() {
                    *total += f32::from(data[i + 2 - k]);
                }
            }
        }
        sum.map(|v| v / ((x1 - x0) * (y1 - y0)) as f32)
    }

    fn spread(c: [f32; 3]) -> f32 {
        c[0].max(c[1]).max(c[2]) - c[0].min(c[1]).min(c[2])
    }

    fn apart(a: [f32; 3], b: [f32; 3]) -> f32 {
        a.iter().zip(b).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max)
    }

    fn plain() -> Look {
        Look { smoothing: 0.0, ..only_smoothing() }
    }

    #[test]
    fn teeth_get_whiter_and_lips_stay() {
        let (frame, out) = draw(&Look { teeth: 1.0, ..plain() }, Some(demo::sighting()));
        let w = frame.width;
        let (a, b) = (colour(&frame.data, w, demo::TEETH), colour(&out, w, demo::TEETH));
        assert!(spread(b) < spread(a) * 0.5 && b[1] > a[1] + 5.0, "{a:?} -> {b:?}");
        for patch in [demo::LIP, demo::CHEEK, demo::WALL] {
            let off = apart(colour(&frame.data, w, patch), colour(&out, w, patch));
            assert!(off < 1.5, "{patch:?} moved by {off}");
        }
    }

    #[test]
    fn eyes_get_brighter_and_skin_stays() {
        let (frame, out) = draw(&Look { eyes: 1.0, ..plain() }, Some(demo::sighting()));
        let w = frame.width;
        let (a, b) = (colour(&frame.data, w, demo::EYE_WHITE), colour(&out, w, demo::EYE_WHITE));
        assert!(b[1] > a[1] + 5.0, "{a:?} -> {b:?}");
        let off = apart(colour(&frame.data, w, demo::CHEEK), colour(&out, w, demo::CHEEK));
        assert!(off < 1.0, "the cheek moved by {off}");
    }

    #[test]
    fn spots_fade_into_the_skin_and_brows_stay() {
        let (frame, out) = draw(&Look { spots: 1.0, ..plain() }, Some(demo::sighting()));
        let w = frame.width;
        let beside = colour(&frame.data, w, [540, 387, 548, 393]);
        let before = apart(colour(&frame.data, w, demo::SPOT), beside);
        let after = apart(colour(&out, w, demo::SPOT), beside);
        assert!(after < before * 0.35, "spot {before} -> {after}");
        for patch in [[560, 263, 590, 269], demo::EYE, demo::LIP] {
            let off = apart(colour(&frame.data, w, patch), colour(&out, w, patch));
            assert!(off < 1.0, "{patch:?} moved by {off}");
        }
    }

    #[test]
    fn face_light_stays_off_the_wall() {
        let (frame, out) = draw(&Look { light: 1.0, ..plain() }, Some(demo::sighting()));
        let w = frame.width;
        let jaw = [480, 540, 540, 560];
        let off = apart(colour(&frame.data, w, jaw), colour(&out, w, jaw));
        assert!(off < 1.5, "the wall by the jaw moved by {off}");
        let (a, b) = (colour(&frame.data, w, demo::CHEEK), colour(&out, w, demo::CHEEK));
        assert!(b[1] > a[1] + 10.0, "{a:?} -> {b:?}");
    }

    #[test]
    fn background_changes_and_the_person_stays() {
        let w = demo::WIDTH;
        for back in [Back::Blur, Back::Colour, Back::Picture] {
            let (frame, out) = draw(&Look { back, back_blur: 1.0, ..plain() }, None);
            for patch in [demo::CHEEK, demo::SHIRT, demo::EYE] {
                let off = apart(colour(&frame.data, w, patch), colour(&out, w, patch));
                assert!(off < 1.5, "{back:?}: {patch:?} moved by {off}");
            }
            let wall = colour(&out, w, demo::WALL);
            match back {
                Back::Blur => {
                    let (a, b) = (roughness(&frame.data, w, demo::WALL), roughness(&out, w, demo::WALL));
                    assert!(b < a * 0.3, "wall {a} -> {b}");
                    // Right beside the head the wall must keep its own colour: no dark hair halo.
                    let beside = [425, 300, 435, 340];
                    let off = apart(colour(&frame.data, w, beside), colour(&out, w, beside));
                    assert!(off < 12.0, "beside the head moved by {off}");
                }
                Back::Colour => assert!(apart(wall, [0.0, 176.0, 64.0]) < 2.0, "{wall:?}"),
                _ => assert!(wall[0] > 180.0 && wall[2] < 60.0, "{wall:?}"),
            }
        }
    }

    #[test]
    fn no_face_means_no_smoothing() {
        let (frame, out) = draw(&only_smoothing(), None);
        let worst = frame.data.iter().zip(&out).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
        assert!(worst <= 1, "off by {worst}");
    }

    /// What other apps get, as brightness and the two colour differences at one point.
    fn sent_at(look: &Look, person: Option<&(u32, u32, Vec<u8>)>, points: &[(usize, usize)]) -> Vec<[u8; 3]> {
        let (device, queue, _) = headless().expect("a graphics device");
        let mut filter = Filter::new(&device);
        filter.upload(&device, &queue, &demo::frame(1));
        match person {
            Some(person) => filter.set_person(&device, &queue, person),
            None => filter.forget_person(&device, &queue),
        }
        filter.render(&device, &queue, look, Some(demo::sighting()), 1.0, true);
        let mut out = Vec::new();
        filter.sent(&device, |b| {
            assert_eq!(b.len(), glowcam_link::SIZE);
            let pair = |x: usize, y: usize| 1280 * 720 + y / 2 * 1280 + x / 2 * 2;
            out = points.iter().map(|&(x, y)| [b[y * 1280 + x], b[pair(x, y)], b[pair(x, y) + 1]]).collect();
        });
        out
    }

    #[test]
    fn others_get_the_picture_unmirrored_in_camera_colours() {
        // Only the left half counts as person, so mirroring would swap the two points.
        let look = Look { on: false, mirror: true, split: true, show_mask: true, back: Back::Colour, ..Look::NATURAL };
        let look = Look { back_colour: [1.0, 0.0, 0.0], ..look };
        let left_only = (256, 144, (0..256 * 144).map(|i| if i % 256 < 128 { 255 } else { 0 }).collect());
        let got = sent_at(&look, Some(&left_only), &[(100, 100), (1180, 100)]);
        let [person, red] = [got[0], got[1]];
        assert!(person[0].abs_diff(140) < 20 && person[1].abs_diff(128) < 8, "wall on the left: {person:?}");
        // Pure red in BT.709 with camera levels.
        for (value, right) in red.into_iter().zip([63, 102, 240]) {
            assert!(value.abs_diff(right) <= 2, "red came out as {red:?}");
        }
    }

    #[test]
    fn the_room_stays_hidden_until_the_person_is_found() {
        for on in [true, false] {
            let look = Look { on, back: Back::Colour, back_colour: [1.0, 0.0, 0.0], glow: 0.0, warmth: 0.0, contrast: 0.0, ..Look::NATURAL };
            for got in sent_at(&look, None, &[(100, 100), (640, 400), (1180, 700)]) {
                assert!(got[0].abs_diff(63) <= 2 && got[2].abs_diff(240) <= 2, "something shows: {got:?}");
            }
        }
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

    /// `cargo test --release -- --ignored --nocapture`: saves pictures to look at, and times the
    /// heaviest settings.
    #[test]
    #[ignore = "for looking at, not for checking"]
    fn draw_looks() {
        let all = Look { spots: 1.0, eyes: 1.0, teeth: 1.0, mirror: false, ..Look::STUDIO };
        let looks = [
            ("before", Look { on: false, mirror: false, ..Look::NATURAL }),
            ("natural", Look { mirror: false, ..Look::NATURAL }),
            ("strongest", all),
            ("blur", Look { back: Back::Blur, mirror: false, ..Look::NATURAL }),
            ("colour", Look { back: Back::Colour, mirror: false, ..Look::NATURAL }),
        ];
        std::fs::create_dir_all("target/looks").unwrap();
        for (name, look) in looks {
            let (frame, mut out) = draw(&look, Some(demo::sighting()));
            out.chunks_exact_mut(4).for_each(|px| px.swap(0, 2));
            image::save_buffer(
                format!("target/looks/{name}.png"),
                &out,
                frame.width,
                frame.height,
                image::ExtendedColorType::Rgba8,
            )
            .unwrap();
        }

        let (device, queue, gpu) = headless().unwrap();
        let (frame, face) = (demo::frame(1), Some(demo::sighting()));
        let mut filter = Filter::new(&device);
        filter.set_person(&device, &queue, &demo::person());
        for (name, back, send) in [
            ("filters", Back::Real, false),
            ("filters and blur", Back::Blur, false),
            ("filters, blur and sending", Back::Blur, true),
        ] {
            let mut times: Vec<f64> = (0..200)
                .map(|_| {
                    let t = std::time::Instant::now();
                    filter.upload(&device, &queue, &frame);
                    filter.render(&device, &queue, &Look { back, ..all }, face, 1.0, send);
                    if send {
                        filter.sent(&device, |bytes| drop(bytes.to_vec()));
                    } else {
                        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
                    }
                    t.elapsed().as_secs_f64() * 1000.0
                })
                .collect();
            times.sort_by(f64::total_cmp);
            println!("{gpu}, {name}: {:.2} ms typical, {:.2} ms slowest 5%", times[100], times[190]);
        }
    }

    /// The whole chain on a photo of your own: set GLOWCAM_PHOTO to its path, then run the ignored
    /// tests. The pictures go to target/looks.
    #[test]
    #[ignore = "needs a photo"]
    fn draw_photo() {
        let Ok(path) = std::env::var("GLOWCAM_PHOTO") else { return };
        let photo = image::open(path).unwrap();
        let photo = photo.resize_to_fill(1280, 720, image::imageops::FilterType::CatmullRom).into_rgba8();
        let frame = || {
            let mut data = photo.as_raw().clone();
            data.chunks_exact_mut(4).for_each(|px| px.swap(0, 2));
            Frame { width: 1280, height: 720, data, seq: 1 }
        };
        let face = crate::detect::Detector::new().unwrap().track(&frame()).unwrap();
        println!("face: {face:?}");
        let face = face.map(|f| Sighting::new(&frame(), f));
        let mut segmenter = crate::segment::Segmenter::new().unwrap();
        let mut mask = Vec::new();
        for _ in 0..10 {
            let t = std::time::Instant::now();
            mask = segmenter.person(&frame()).unwrap();
            println!("outline: {:.1} ms", t.elapsed().as_secs_f64() * 1000.0);
        }
        let person = (crate::segment::WIDTH as u32, crate::segment::HEIGHT as u32, mask);
        std::fs::create_dir_all("target/looks").unwrap();
        let base = Look { mirror: false, ..Look::NATURAL };
        for (name, look) in [
            ("before", Look { on: false, ..base }),
            ("natural", base),
            ("studio", Look { mirror: false, ..Look::STUDIO }),
            ("skin", Look { show_mask: true, ..base }),
            ("blur", Look { back: Back::Blur, back_blur: 1.0, ..base }),
            ("colour", Look { back: Back::Colour, ..base }),
        ] {
            let (_, mut out) = draw_on(frame(), &person, &look, face);
            out.chunks_exact_mut(4).for_each(|px| px.swap(0, 2));
            let to = format!("target/looks/photo-{name}.png");
            image::save_buffer(to, &out, 1280, 720, image::ExtendedColorType::Rgba8).unwrap();
        }
    }
}
