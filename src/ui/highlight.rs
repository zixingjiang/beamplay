use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};

use egui::Rect;
use egui_wgpu::{Callback, CallbackResources, CallbackTrait, ScreenDescriptor};

const VERTEX_FLOATS: usize = 12;
const VERTEX_STRIDE: u64 = (VERTEX_FLOATS * std::mem::size_of::<f32>()) as u64;

#[derive(Debug, Clone, Copy)]
pub struct HighlightRect {
    /// Highlight rectangle in logical egui points, already clamped to `slide_rect`.
    pub screen_rect: Rect,
    /// Exact texture UV bounds `[u0, v0, u1, v1]` matching `painter.image(...)`.
    pub uv_rect: [f32; 4],
}

/// Persistent GPU resources stored per window in `egui_wgpu::Renderer::callback_resources`.
pub struct TextHighlightResources {
    pipeline: wgpu::RenderPipeline,
    bind_group_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    page_bind_groups: HashMap<usize, wgpu::BindGroup>,
    vertex_buffer: Option<wgpu::Buffer>,
    vertex_capacity_bytes: usize,
    pending_bytes: Vec<u8>,
    pending_vertices: u32,
    uploaded: bool,
}

impl TextHighlightResources {
    pub fn new(
        device: &wgpu::Device,
        target_format: wgpu::TextureFormat,
        sampler_desc: wgpu::SamplerDescriptor<'_>,
    ) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("beamplay-text-highlight-shader"),
            source: wgpu::ShaderSource::Wgsl(HIGHLIGHT_SHADER.into()),
        });

        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("beamplay-text-highlight-bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("beamplay-text-highlight-layout"),
            bind_group_layouts: &[&bind_group_layout],
            push_constant_ranges: &[],
        });

        let fs_entry = if target_format.is_srgb() {
            "fs_main_linear_framebuffer"
        } else {
            "fs_main_gamma_framebuffer"
        };

        let vertex_attrs = [
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Float32x2,
                offset: 0,
                shader_location: 0,
            },
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Float32x2,
                offset: 8,
                shader_location: 1,
            },
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Float32x4,
                offset: 16,
                shader_location: 2,
            },
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Float32x4,
                offset: 32,
                shader_location: 3,
            },
        ];

        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("beamplay-text-highlight-pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                buffers: &[wgpu::VertexBufferLayout {
                    array_stride: VERTEX_STRIDE,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &vertex_attrs,
                }],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some(fs_entry),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target_format,
                    // Sample the original slide texture and replace directly so overlapping
                    // selection rects (e.g. Shift+drag or touching lines) never double-darken.
                    blend: Some(wgpu::BlendState::REPLACE),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                strip_index_format: None,
                front_face: wgpu::FrontFace::Ccw,
                cull_mode: None,
                unclipped_depth: false,
                polygon_mode: wgpu::PolygonMode::Fill,
                conservative: false,
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview: None,
            cache: None,
        });

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            compare: None,
            ..sampler_desc
        });

        Self {
            pipeline,
            bind_group_layout,
            sampler,
            page_bind_groups: HashMap::new(),
            vertex_buffer: None,
            vertex_capacity_bytes: 0,
            pending_bytes: Vec::new(),
            pending_vertices: 0,
            uploaded: true,
        }
    }

    pub fn register_page(
        &mut self,
        device: &wgpu::Device,
        page: usize,
        view: &wgpu::TextureView,
    ) {
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(&format!("beamplay-highlight-page-{page}")),
            layout: &self.bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        });
        self.page_bind_groups.insert(page, bind_group);
    }

    pub fn free_page(&mut self, page: usize) {
        self.page_bind_groups.remove(&page);
    }

    fn begin_frame_if_needed(&mut self) {
        if self.uploaded {
            self.pending_bytes.clear();
            self.pending_vertices = 0;
            self.uploaded = false;
        }
    }

    fn push_vertex(&mut self, pos: [f32; 2], uv: [f32; 2], rect_uv: [f32; 4], content_uv: [f32; 4]) {
        for f in [
            pos[0],
            pos[1],
            uv[0],
            uv[1],
            rect_uv[0],
            rect_uv[1],
            rect_uv[2],
            rect_uv[3],
            content_uv[0],
            content_uv[1],
            content_uv[2],
            content_uv[3],
        ] {
            self.pending_bytes.extend_from_slice(&f.to_ne_bytes());
        }
        self.pending_vertices += 1;
    }

    fn upload_if_needed(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
        if self.uploaded {
            return;
        }
        self.uploaded = true;
        if self.pending_bytes.is_empty() {
            return;
        }
        if self.pending_bytes.len() > self.vertex_capacity_bytes {
            let new_cap = self.pending_bytes.len().next_power_of_two().max(64 * VERTEX_STRIDE as usize);
            self.vertex_buffer = Some(device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("beamplay-text-highlight-vbo"),
                size: new_cap as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
            self.vertex_capacity_bytes = new_cap;
        }
        if let Some(buf) = self.vertex_buffer.as_ref() {
            queue.write_buffer(buf, 0, &self.pending_bytes);
        }
    }
}

struct TextHighlightCallback {
    page: usize,
    content_uv: [f32; 4],
    rects: Vec<HighlightRect>,
    vertex_start: AtomicU32,
    vertex_count: AtomicU32,
}

pub fn make_paint_callback(
    slide_rect: Rect,
    page: usize,
    content_uv: [f32; 4],
    rects: Vec<HighlightRect>,
) -> egui::PaintCallback {
    Callback::new_paint_callback(
        slide_rect,
        TextHighlightCallback {
            page,
            content_uv,
            rects,
            vertex_start: AtomicU32::new(0),
            vertex_count: AtomicU32::new(0),
        },
    )
}

impl CallbackTrait for TextHighlightCallback {
    fn prepare(
        &self,
        _device: &wgpu::Device,
        _queue: &wgpu::Queue,
        screen_descriptor: &ScreenDescriptor,
        _egui_encoder: &mut wgpu::CommandEncoder,
        callback_resources: &mut CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        let Some(res) = callback_resources.get_mut::<TextHighlightResources>() else {
            return Vec::new();
        };
        res.begin_frame_if_needed();

        let screen_w =
            (screen_descriptor.size_in_pixels[0] as f32 / screen_descriptor.pixels_per_point).max(1.0);
        let screen_h =
            (screen_descriptor.size_in_pixels[1] as f32 / screen_descriptor.pixels_per_point).max(1.0);

        let start = res.pending_vertices;
        for r in &self.rects {
            let sr = r.screen_rect;
            let [u0, v0, u1, v1] = r.uv_rect;
            let x0 = 2.0 * sr.left() / screen_w - 1.0;
            let x1 = 2.0 * sr.right() / screen_w - 1.0;
            let y0 = 1.0 - 2.0 * sr.top() / screen_h;
            let y1 = 1.0 - 2.0 * sr.bottom() / screen_h;

            // Two triangles covering [x0..x1] x [y0..y1]
            res.push_vertex([x0, y0], [u0, v0], r.uv_rect, self.content_uv);
            res.push_vertex([x0, y1], [u0, v1], r.uv_rect, self.content_uv);
            res.push_vertex([x1, y0], [u1, v0], r.uv_rect, self.content_uv);

            res.push_vertex([x1, y0], [u1, v0], r.uv_rect, self.content_uv);
            res.push_vertex([x0, y1], [u0, v1], r.uv_rect, self.content_uv);
            res.push_vertex([x1, y1], [u1, v1], r.uv_rect, self.content_uv);
        }
        let count = res.pending_vertices - start;
        self.vertex_start.store(start, Ordering::Relaxed);
        self.vertex_count.store(count, Ordering::Relaxed);
        Vec::new()
    }

    fn finish_prepare(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        _egui_encoder: &mut wgpu::CommandEncoder,
        callback_resources: &mut CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        if let Some(res) = callback_resources.get_mut::<TextHighlightResources>() {
            res.upload_if_needed(device, queue);
        }
        Vec::new()
    }

    fn paint(
        &self,
        info: egui::PaintCallbackInfo,
        render_pass: &mut wgpu::RenderPass<'static>,
        callback_resources: &CallbackResources,
    ) {
        let count = self.vertex_count.load(Ordering::Relaxed);
        if count == 0 {
            return;
        }
        let Some(res) = callback_resources.get::<TextHighlightResources>() else {
            return;
        };
        let Some(bind_group) = res.page_bind_groups.get(&self.page) else {
            return;
        };
        let Some(vbo) = res.vertex_buffer.as_ref() else {
            return;
        };

        // Match egui's full-screen viewport so our NDC coordinates align to exact sub-pixels
        // with `painter.image(...)`, while preserving the scissor rect egui already bound.
        render_pass.set_viewport(
            0.0,
            0.0,
            info.screen_size_px[0] as f32,
            info.screen_size_px[1] as f32,
            0.0,
            1.0,
        );
        render_pass.set_pipeline(&res.pipeline);
        render_pass.set_bind_group(0, bind_group, &[]);
        render_pass.set_vertex_buffer(0, vbo.slice(..));

        let start = self.vertex_start.load(Ordering::Relaxed);
        render_pass.draw(start..start + count, 0..1);
    }
}

/// CPU mirror of the shader's sRGB highlight formula for unit testing.
#[cfg(test)]
const TINT_LIGHT_SRGB: [f32; 3] = [179.0 / 255.0, 215.0 / 255.0, 1.0];
#[cfg(test)]
const TINT_DARK_SRGB: [f32; 3] = [51.0 / 255.0, 112.0 / 255.0, 194.0 / 255.0];

#[cfg(test)]
fn apply_highlight_srgb(p_srgb: [f32; 3], is_dark_bg: bool) -> [f32; 3] {
    if !is_dark_bg {
        [
            p_srgb[0] * TINT_LIGHT_SRGB[0],
            p_srgb[1] * TINT_LIGHT_SRGB[1],
            p_srgb[2] * TINT_LIGHT_SRGB[2],
        ]
    } else {
        [
            1.0 - (1.0 - p_srgb[0]) * (1.0 - TINT_DARK_SRGB[0]),
            1.0 - (1.0 - p_srgb[1]) * (1.0 - TINT_DARK_SRGB[1]),
            1.0 - (1.0 - p_srgb[2]) * (1.0 - TINT_DARK_SRGB[2]),
        ]
    }
}

const HIGHLIGHT_SHADER: &str = r#"
@group(0) @binding(0) var slide_tex: texture_2d<f32>;
@group(0) @binding(1) var slide_sampler: sampler;

const TINT_LIGHT: vec3<f32> = vec3<f32>(0.7019608, 0.84313726, 1.0);
const TINT_DARK: vec3<f32>  = vec3<f32>(0.2, 0.4392157, 0.7607843);

struct VertexInput {
    @location(0) pos: vec2<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) rect_uv: vec4<f32>,
    @location(3) content_uv: vec4<f32>,
};

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) @interpolate(flat) is_dark: u32,
};

fn linear_from_gamma_rgb(srgb: vec3<f32>) -> vec3<f32> {
    let c = clamp(srgb, vec3<f32>(0.0), vec3<f32>(1.0));
    let cutoff = c < vec3<f32>(0.04045);
    let lower = c / vec3<f32>(12.92);
    let higher = pow((c + vec3<f32>(0.055)) / vec3<f32>(1.055), vec3<f32>(2.4));
    return select(higher, lower, cutoff);
}

fn gamma_from_linear_rgb(rgb: vec3<f32>) -> vec3<f32> {
    let c = clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0));
    let cutoff = c < vec3<f32>(0.0031308);
    let lower = c * vec3<f32>(12.92);
    let higher = vec3<f32>(1.055) * pow(max(c, vec3<f32>(0.0031308)), vec3<f32>(1.0 / 2.4)) - vec3<f32>(0.055);
    return select(higher, lower, cutoff);
}

fn sample_is_dark(pt: vec2<f32>) -> u32 {
    let lin = textureSampleLevel(slide_tex, slide_sampler, pt, 0.0).rgb;
    let srgb = gamma_from_linear_rgb(lin);
    let luma = dot(srgb, vec3<f32>(0.2126, 0.7152, 0.0722));
    return select(0u, 1u, luma < 0.45);
}

@vertex
fn vs_main(in: VertexInput) -> VertexOutput {
    let cu0 = in.content_uv.x;
    let cv0 = in.content_uv.y;
    let cu1 = in.content_uv.z;
    let cv1 = in.content_uv.w;

    // Probe 9 perimeter points just around this highlight rect (clamped to slide content)
    // to determine whether the local background is light (Multiply) or dark (Screen).
    let pad_u = min(0.0025, (cu1 - cu0) * 0.01);
    let pad_v = min(0.0025, (cv1 - cv0) * 0.01);
    let su0 = clamp(in.rect_uv.x - pad_u, cu0, cu1);
    let sv0 = clamp(in.rect_uv.y - pad_v, cv0, cv1);
    let su1 = clamp(in.rect_uv.z + pad_u, cu0, cu1);
    let sv1 = clamp(in.rect_uv.w + pad_v, cv0, cv1);
    let sum = 0.5 * (in.rect_uv.x + in.rect_uv.z);
    let svm = 0.5 * (in.rect_uv.y + in.rect_uv.w);
    let suq = mix(in.rect_uv.x, in.rect_uv.z, 0.25);

    var dark_count: u32 = 0u;
    dark_count += sample_is_dark(vec2<f32>(su0, sv0));
    dark_count += sample_is_dark(vec2<f32>(suq, sv0));
    dark_count += sample_is_dark(vec2<f32>(sum, sv0));
    dark_count += sample_is_dark(vec2<f32>(su1, sv0));
    dark_count += sample_is_dark(vec2<f32>(su0, svm));
    dark_count += sample_is_dark(vec2<f32>(su1, svm));
    dark_count += sample_is_dark(vec2<f32>(su0, sv1));
    dark_count += sample_is_dark(vec2<f32>(sum, sv1));
    dark_count += sample_is_dark(vec2<f32>(su1, sv1));

    var out: VertexOutput;
    out.position = vec4<f32>(in.pos, 0.0, 1.0);
    out.uv = in.uv;
    out.is_dark = select(0u, 1u, dark_count >= 5u);
    return out;
}

fn highlight_srgb(uv: vec2<f32>, is_dark: u32) -> vec3<f32> {
    let tex_lin = textureSample(slide_tex, slide_sampler, uv).rgb;
    let p_srgb = gamma_from_linear_rgb(tex_lin);
    if is_dark == 0u {
        // Light background: Multiply preserves black glyphs & anti-aliased edges cleanly.
        return p_srgb * TINT_LIGHT;
    } else {
        // Dark background: Screen preserves white glyphs & anti-aliased edges cleanly.
        return vec3<f32>(1.0) - (vec3<f32>(1.0) - p_srgb) * (vec3<f32>(1.0) - TINT_DARK);
    }
}

@fragment
fn fs_main_linear_framebuffer(in: VertexOutput) -> @location(0) vec4<f32> {
    let out_srgb = highlight_srgb(in.uv, in.is_dark);
    return vec4<f32>(linear_from_gamma_rgb(out_srgb), 1.0);
}

@fragment
fn fs_main_gamma_framebuffer(in: VertexOutput) -> @location(0) vec4<f32> {
    let out_srgb = highlight_srgb(in.uv, in.is_dark);
    return vec4<f32>(out_srgb, 1.0);
}
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn light_bg_preserves_black_text_and_tints_white_bg() {
        let black = apply_highlight_srgb([0.0, 0.0, 0.0], false);
        assert_eq!(black, [0.0, 0.0, 0.0]);

        let white = apply_highlight_srgb([1.0, 1.0, 1.0], false);
        assert_eq!(white, TINT_LIGHT_SRGB);

        // 50% anti-aliased black edge on white should equal 50% black on TINT_LIGHT_SRGB
        let aa = apply_highlight_srgb([0.5, 0.5, 0.5], false);
        for c in 0..3 {
            assert!((aa[c] - 0.5 * TINT_LIGHT_SRGB[c]).abs() < 1e-6);
        }
    }

    #[test]
    fn dark_bg_preserves_white_text_and_tints_black_bg() {
        let white = apply_highlight_srgb([1.0, 1.0, 1.0], true);
        assert_eq!(white, [1.0, 1.0, 1.0]);

        let black = apply_highlight_srgb([0.0, 0.0, 0.0], true);
        for c in 0..3 {
            assert!((black[c] - TINT_DARK_SRGB[c]).abs() < 1e-6);
        }

        // 50% anti-aliased white edge on black should equal 50% white + 50% TINT_DARK_SRGB
        let aa = apply_highlight_srgb([0.5, 0.5, 0.5], true);
        for c in 0..3 {
            assert!((aa[c] - (0.5 + 0.5 * TINT_DARK_SRGB[c])).abs() < 1e-6);
        }
    }

    #[test]
    fn gpu_pipeline_compiles_and_preserves_foreground_text() {
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor::default());
        let Some(adapter) =
            pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
        else {
            return;
        };
        let Ok((device, queue)) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default(), None))
        else {
            return;
        };

        let sampler_desc = wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        };

        // Validate both sRGB and non-sRGB pipeline creation (compiles WGSL on real backend)
        let _non_srgb = TextHighlightResources::new(
            &device,
            wgpu::TextureFormat::Rgba8Unorm,
            sampler_desc.clone(),
        );
        let mut hl = TextHighlightResources::new(
            &device,
            wgpu::TextureFormat::Rgba8UnormSrgb,
            sampler_desc,
        );

        // Build a 64x64 test slide:
        // - Top half (y in 0..32): white background (255,255,255) with a black glyph block at x in 28..36, y in 12..20
        // - Bottom half (y in 32..64): black background (0,0,0) with a white glyph block at x in 28..36, y in 44..52
        let (w, h) = (64u32, 64u32);
        let mut rgba = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let idx = ((y * w + x) * 4) as usize;
                let px = if y < 32 {
                    if (28..36).contains(&x) && (12..20).contains(&y) {
                        [0, 0, 0, 255]
                    } else {
                        [255, 255, 255, 255]
                    }
                } else if (28..36).contains(&x) && (44..52).contains(&y) {
                    [255, 255, 255, 255]
                } else {
                    [0, 0, 0, 255]
                };
                rgba[idx..idx + 4].copy_from_slice(&px);
            }
        }

        let slide_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("test-slide"),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &slide_tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4 * w),
                rows_per_image: Some(h),
            },
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
        let slide_view = slide_tex.create_view(&wgpu::TextureViewDescriptor::default());
        hl.register_page(&device, 0, &slide_view);

        let target_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("test-target"),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let target_view = target_tex.create_view(&wgpu::TextureViewDescriptor::default());

        let mut resources = CallbackResources::new();
        resources.insert(hl);

        let cb = TextHighlightCallback {
            page: 0,
            content_uv: [0.0, 0.0, 1.0, 1.0],
            rects: vec![
                // Light-bg rect covering top glyph + surrounding white bg
                HighlightRect {
                    screen_rect: Rect::from_min_max(egui::pos2(8.0, 4.0), egui::pos2(56.0, 28.0)),
                    uv_rect: [8.0 / 64.0, 4.0 / 64.0, 56.0 / 64.0, 28.0 / 64.0],
                },
                // Overlapping duplicate light-bg rect to prove zero double-darkening
                HighlightRect {
                    screen_rect: Rect::from_min_max(egui::pos2(8.0, 4.0), egui::pos2(56.0, 28.0)),
                    uv_rect: [8.0 / 64.0, 4.0 / 64.0, 56.0 / 64.0, 28.0 / 64.0],
                },
                // Dark-bg rect covering bottom glyph + surrounding black bg
                HighlightRect {
                    screen_rect: Rect::from_min_max(egui::pos2(8.0, 36.0), egui::pos2(56.0, 60.0)),
                    uv_rect: [8.0 / 64.0, 36.0 / 64.0, 56.0 / 64.0, 60.0 / 64.0],
                },
            ],
            vertex_start: AtomicU32::new(0),
            vertex_count: AtomicU32::new(0),
        };

        let screen = ScreenDescriptor {
            size_in_pixels: [w, h],
            pixels_per_point: 1.0,
        };
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        cb.prepare(&device, &queue, &screen, &mut encoder, &mut resources);
        cb.finish_prepare(&device, &queue, &mut encoder, &mut resources);

        {
            let rpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("test-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &target_view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                occlusion_query_set: None,
                timestamp_writes: None,
            });
            let mut rpass = rpass.forget_lifetime();
            let info = egui::PaintCallbackInfo {
                viewport: Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(64.0, 64.0)),
                clip_rect: Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(64.0, 64.0)),
                pixels_per_point: 1.0,
                screen_size_px: [w, h],
            };
            cb.paint(info, &mut rpass, &resources);
        }

        // bytes_per_row = 64 * 4 = 256 (already aligned to COPY_BYTES_PER_ROW_ALIGNMENT)
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("test-readback"),
            size: (256 * h) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &target_tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(256),
                    rows_per_image: Some(h),
                },
            },
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
        queue.submit(Some(encoder.finish()));

        let slice = readback.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        device.poll(wgpu::Maintain::Wait);
        rx.recv().unwrap().unwrap();
        let data = slice.get_mapped_range();
        let pixel = |x: u32, y: u32| -> [u8; 4] {
            let i = ((y * w + x) * 4) as usize;
            [data[i], data[i + 1], data[i + 2], data[i + 3]]
        };

        // Light background at (16, 16) -> sky blue #B3D7FF (179, 215, 255), NOT double-darkened
        let light_bg = pixel(16, 16);
        assert!((light_bg[0] as i32 - 179).abs() <= 1, "light_bg={light_bg:?}");
        assert!((light_bg[1] as i32 - 215).abs() <= 1, "light_bg={light_bg:?}");
        assert!((light_bg[2] as i32 - 255).abs() <= 1, "light_bg={light_bg:?}");

        // Black foreground text at (32, 16) -> stays pure black (0, 0, 0)!
        let black_fg = pixel(32, 16);
        assert_eq!(black_fg, [0, 0, 0, 255], "black foreground text must not change");

        // Dark background at (16, 48) -> dark-mode blue #3370C2 (51, 112, 194)
        let dark_bg = pixel(16, 48);
        assert!((dark_bg[0] as i32 - 51).abs() <= 1, "dark_bg={dark_bg:?}");
        assert!((dark_bg[1] as i32 - 112).abs() <= 1, "dark_bg={dark_bg:?}");
        assert!((dark_bg[2] as i32 - 194).abs() <= 1, "dark_bg={dark_bg:?}");

        // White foreground text at (32, 48) -> stays pure white (255, 255, 255)!
        let white_fg = pixel(32, 48);
        assert_eq!(
            white_fg,
            [255, 255, 255, 255],
            "white foreground text must not change"
        );
    }
}
