//! Draws GPUI's vector glyphs with the sluggrs shader. See
//! `docs/vector-glyphs.md` and sluggrs's `reference/core-api.md`, whose GPU
//! ABI this implements.

use gpui::{DevicePixels, Rgba, Scene, Size, VectorGlyph, VectorGlyphAtlas};
use sluggrs::{GlyphInstance, Params, SealedFrame};
use std::{num::NonZeroU64, ops::Range, sync::Arc};

/// The smallest atlas buffer worth allocating, so the first frames of text
/// don't reallocate it for every few glyphs.
const MIN_ATLAS_CAPACITY: u64 = 64 * 1024;
const MIN_INSTANCE_CAPACITY: u64 = 256 * INSTANCE_SIZE;
const INSTANCE_SIZE: u64 = size_of::<GlyphInstance>() as u64;

/// The vector glyph pipeline of one renderer, and the GPU copy of its
/// window's [`VectorGlyphAtlas`].
pub(crate) struct VectorGlyphRenderer {
    atlas: Arc<VectorGlyphAtlas>,
    max_atlas_bytes: u64,
    shader: wgpu::ShaderModule,
    params_layout: wgpu::BindGroupLayout,
    atlas_layout: wgpu::BindGroupLayout,
    pipeline: wgpu::RenderPipeline,
    params_buffer: wgpu::Buffer,
    params_bind_group: wgpu::BindGroup,
    gpu_atlas: Option<GpuAtlas>,
    instances: Option<InstanceBuffer>,
    instance_scratch: Vec<GlyphInstance>,
}

/// One allocation of the atlas on the GPU. The sluggrs allocation rules apply:
/// a draw may use it only while the atlas id and layout revision match, uploads
/// within it only append past `uploaded_bytes`, and a new layout revision or a
/// larger atlas needs a new allocation.
struct GpuAtlas {
    atlas_id: u64,
    layout_revision: u64,
    uploaded_bytes: u64,
    capacity: u64,
    buffer: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
}

struct InstanceBuffer {
    buffer: wgpu::Buffer,
    capacity: u64,
}

/// The parts of GPUI's text rendering settings the shader applies to
/// monochrome coverage, so vector and sprite text get the same treatment.
pub(crate) struct CoverageCorrection {
    pub(crate) gamma_ratios: [f32; 4],
    pub(crate) enhanced_contrast: f32,
}

/// Whether a frame's vector glyphs can be drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum VectorGlyphFrame {
    Ready,
    /// The atlas has no GPU copy, which happens after the device is recovered
    /// while a scene is presented again. The next redraw uploads it.
    NeedsRedraw,
}

impl VectorGlyphRenderer {
    pub(crate) fn new(
        device: &wgpu::Device,
        atlas: Arc<VectorGlyphAtlas>,
        max_atlas_bytes: u64,
        target_format: wgpu::TextureFormat,
        depth_format: wgpu::TextureFormat,
    ) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("vector_glyphs_shader"),
            source: wgpu::ShaderSource::Wgsl(sluggrs::SIMPLE_SHADER_WGSL.into()),
        });
        let params_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("vector_glyph_params_layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: NonZeroU64::new(size_of::<Params>() as u64),
                },
                count: None,
            }],
        });
        let atlas_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("vector_glyph_atlas_layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let pipeline = create_pipeline(
            device,
            &shader,
            &params_layout,
            &atlas_layout,
            target_format,
            depth_format,
        );
        let params_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("vector_glyph_params"),
            size: size_of::<Params>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let params_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("vector_glyph_params_bind_group"),
            layout: &params_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: params_buffer.as_entire_binding(),
            }],
        });
        Self {
            atlas,
            max_atlas_bytes,
            shader,
            params_layout,
            atlas_layout,
            pipeline,
            params_buffer,
            params_bind_group,
            gpu_atlas: None,
            instances: None,
            instance_scratch: Vec::new(),
        }
    }

    /// For the headless renderer, which hands it to its test window.
    #[cfg(all(
        not(target_family = "wasm"),
        any(test, feature = "bench-support", feature = "test-support")
    ))]
    pub(crate) fn atlas(&self) -> &Arc<VectorGlyphAtlas> {
        &self.atlas
    }

    pub(crate) fn rebuild_pipeline(
        &mut self,
        device: &wgpu::Device,
        target_format: wgpu::TextureFormat,
        depth_format: wgpu::TextureFormat,
    ) {
        self.pipeline = create_pipeline(
            device,
            &self.shader,
            &self.params_layout,
            &self.atlas_layout,
            target_format,
            depth_format,
        );
    }

    /// Uploads what the frame needs before its render pass: whatever the
    /// window added to the atlas, the scene's glyph instances and the shader
    /// parameters.
    ///
    /// Seals the window's atlas whether or not the scene has vector glyphs,
    /// which closes the frame the window drew.
    pub(crate) fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        scene: &Scene,
        viewport_size: Size<DevicePixels>,
        coverage: CoverageCorrection,
    ) -> VectorGlyphFrame {
        let atlas = Arc::clone(&self.atlas);
        atlas.seal_for_upload(|frame| self.upload_atlas(device, queue, frame));

        if scene.vector_glyphs.is_empty() {
            return VectorGlyphFrame::Ready;
        }
        if self.gpu_atlas.is_none() {
            return VectorGlyphFrame::NeedsRedraw;
        }

        self.instance_scratch.clear();
        self.instance_scratch
            .extend(scene.vector_glyphs.iter().map(glyph_instance));
        self.upload_instances(device, queue);

        let params = Params {
            screen_size: [viewport_size.width.0 as f32, viewport_size.height.0 as f32],
            scroll_offset: [0., 0.],
            flags: sluggrs::SMALL_SIZE_AA | sluggrs::COVERAGE_CONTRAST_GAMMA,
            enhanced_contrast: coverage.enhanced_contrast,
            gamma_ratios: coverage.gamma_ratios,
            ..Params::default()
        };
        queue.write_buffer(&self.params_buffer, 0, bytemuck::bytes_of(&params));
        VectorGlyphFrame::Ready
    }

    /// Draws the scene's vector glyphs in `range`, which [`Self::prepare`]
    /// uploaded. Leaves bind group 0 set to this pipeline's parameters, which
    /// the caller restores for its own pipelines.
    pub(crate) fn draw(&self, range: Range<usize>, pass: &mut wgpu::RenderPass<'_>) {
        let (Some(atlas), Some(instances)) = (&self.gpu_atlas, &self.instances) else {
            return;
        };
        if range.is_empty() {
            return;
        }
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.params_bind_group, &[]);
        pass.set_bind_group(1, &atlas.bind_group, &[]);
        pass.set_vertex_buffer(0, instances.buffer.slice(..));
        pass.draw(0..4, range.start as u32..range.end as u32);
    }

    fn upload_atlas(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, frame: SealedFrame<'_>) {
        let used_bytes = frame.used_bytes;
        if used_bytes == 0 {
            return;
        }
        let reusable = self.gpu_atlas.as_ref().is_some_and(|gpu_atlas| {
            gpu_atlas.atlas_id == frame.atlas_id
                && gpu_atlas.layout_revision == frame.layout_revision
                && used_bytes <= gpu_atlas.capacity
        });
        if !reusable {
            // The atlas never grows past `max_atlas_bytes`, so neither does
            // `used_bytes`. The old allocation stays alive for as long as
            // submitted work uses it.
            let capacity = used_bytes
                .max(MIN_ATLAS_CAPACITY)
                .next_power_of_two()
                .min(self.max_atlas_bytes)
                .max(used_bytes);
            let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("vector_glyph_atlas"),
                size: capacity,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("vector_glyph_atlas_bind_group"),
                layout: &self.atlas_layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: buffer.as_entire_binding(),
                }],
            });
            self.gpu_atlas = Some(GpuAtlas {
                atlas_id: frame.atlas_id,
                layout_revision: frame.layout_revision,
                uploaded_bytes: 0,
                capacity,
                buffer,
                bind_group,
            });
        }
        let Some(gpu_atlas) = &mut self.gpu_atlas else {
            return;
        };
        if used_bytes > gpu_atlas.uploaded_bytes {
            // Both ends are whole eight-byte texels, as buffer copies require.
            let new_bytes = &frame.image[gpu_atlas.uploaded_bytes as usize..used_bytes as usize];
            queue.write_buffer(&gpu_atlas.buffer, gpu_atlas.uploaded_bytes, new_bytes);
            gpu_atlas.uploaded_bytes = used_bytes;
        }
    }

    fn upload_instances(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
        let bytes: &[u8] = bytemuck::cast_slice(&self.instance_scratch);
        let needed = bytes.len() as u64;
        if self
            .instances
            .as_ref()
            .is_none_or(|instances| instances.capacity < needed)
        {
            let capacity = needed.max(MIN_INSTANCE_CAPACITY).next_power_of_two();
            self.instances = Some(InstanceBuffer {
                buffer: device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("vector_glyph_instances"),
                    size: capacity,
                    usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }),
                capacity,
            });
        }
        if let Some(instances) = &self.instances {
            queue.write_buffer(&instances.buffer, 0, bytes);
        }
    }
}

/// The sluggrs instance of a glyph, positioned by the window when it painted it.
fn glyph_instance(glyph: &VectorGlyph) -> GlyphInstance {
    let VectorGlyph {
        order: _,
        bounds: _,
        outline_bounds,
        content_mask,
        color,
        ppem,
        location,
        ..
    } = glyph;
    // Straight RGB as GPUI's sprite shader computes it: the pipeline blends in
    // sRGB space, so the color isn't decoded.
    let Rgba { r, g, b, a } = Rgba::from(*color);
    let clip = content_mask.bounds;
    GlyphInstance {
        screen_rect: [
            outline_bounds.origin.x.0,
            outline_bounds.origin.y.0,
            outline_bounds.size.width.0,
            outline_bounds.size.height.0,
        ],
        color: [r, g, b, a],
        glyph_offset: location.glyph_offset,
        cmd_texels: location.cmd_texels,
        // The batch's viewport depth range places the glyph.
        depth: 0.,
        ppem: *ppem,
        clip: [
            clip.origin.x.0,
            clip.origin.y.0,
            clip.origin.x.0 + clip.size.width.0,
            clip.origin.y.0 + clip.size.height.0,
        ],
    }
}

fn create_pipeline(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    params_layout: &wgpu::BindGroupLayout,
    atlas_layout: &wgpu::BindGroupLayout,
    target_format: wgpu::TextureFormat,
    depth_format: wgpu::TextureFormat,
) -> wgpu::RenderPipeline {
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("vector_glyphs_layout"),
        bind_group_layouts: &[Some(params_layout), Some(atlas_layout)],
        immediate_size: 0,
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("vector_glyphs"),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vs_main"),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: INSTANCE_SIZE,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: &wgpu::vertex_attr_array![
                    0 => Float32x4, 1 => Float32x4, 2 => Uint32x2,
                    3 => Float32x2, 4 => Float32x4
                ],
            })],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some("fs_main"),
            // sluggrs outputs premultiplied color whatever the surface's
            // alpha mode, unlike GPUI's own pipelines.
            targets: &[Some(wgpu::ColorTargetState {
                format: target_format,
                blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        }),
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleStrip,
            strip_index_format: None,
            front_face: wgpu::FrontFace::Ccw,
            cull_mode: None,
            polygon_mode: wgpu::PolygonMode::Fill,
            unclipped_depth: false,
            conservative: false,
        },
        // As the sprite pipelines: tested against opaque quads, not written.
        depth_stencil: Some(wgpu::DepthStencilState {
            format: depth_format,
            depth_write_enabled: Some(false),
            depth_compare: Some(wgpu::CompareFunction::Greater),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        }),
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}
