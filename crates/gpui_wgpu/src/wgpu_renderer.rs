use crate::{CompositorGpuHint, WgpuAtlas, WgpuContext, WgpuDeviceRequirements};
use bytemuck::{Pod, Zeroable};
use hgpui::{
    AtlasTextureId, BackdropFilter, Bounds, ContentMask, DevicePixels, FilterBoundary,
    GpuBackground, GpuSpecs, LinearColorStop, MonochromeSprite, PaintSurface, Path, Point,
    PolychromeSprite, PrimitiveBatch, Quad, ScaledFilter, ScaledPixels, Scene, Shadow, Size,
    SubpixelSprite, TransformationMatrix, Underline, get_gamma_correction_ratios,
};
use hgpui_render::blur_region::{blur_pass_plan, filter_copy_region};
use hgpui_render::shaders::interface;
use hgpui_render::filter_matrix::{
    ColorFilterMatrix, color_filter_matrix, combined_blur_radius,
};
use log::warn;
use raw_window_handle::{HasDisplayHandle, HasWindowHandle};
use hgpui_render::{PATH_TARGET_SLOTS, PathTarget, abi::PathSprite};
use std::cell::{OnceCell, RefCell};
use std::num::NonZeroU64;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GlobalParams {
    viewport_size: [f32; 2],
    premultiplied_alpha: u32,
    pad: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default, Pod, Zeroable)]
struct PodBounds {
    origin: [f32; 2],
    size: [f32; 2],
}

impl From<Bounds<ScaledPixels>> for PodBounds {
    fn from(bounds: Bounds<ScaledPixels>) -> Self {
        Self {
            origin: [bounds.origin.x.0, bounds.origin.y.0],
            size: [bounds.size.width.0, bounds.size.height.0],
        }
    }
}

// Diagnostics are compile-time opt-in: disabled renderers neither store counters nor
// evaluate the update expressions (including in unoptimized builds).
macro_rules! collect_frame_stats {
    ($($update:tt)*) => {
        #[cfg(feature = "frame-stats")]
        { $($update)* }
    };
}

/// Per-frame draw statistics for profiling overdraw. Enable `frame-stats` to collect them.
#[cfg(feature = "frame-stats")]
#[derive(Debug, Default, Clone, Copy)]
pub struct FrameDrawStats {
    pub total_batches: usize,
    /// Draw calls issued while painting the scene: primitive batches, path rasterization and
    /// surfaces. Internal filter/blit helper passes are not included.
    pub total_draw_calls: usize,
    pub quads: usize,
    pub shadows: usize,
    pub paths: usize,
    pub underlines: usize,
    pub monochrome_sprites: usize,
    pub subpixel_sprites: usize,
    pub polychrome_sprites: usize,
    pub surfaces: usize,
    pub backdrop_filters: usize,
    pub filter_boundaries: usize,
}

#[cfg(test)]
mod frame_stats_tests {
    use std::cell::Cell;

    #[test]
    fn frame_stats_operands_are_evaluated_only_with_the_feature() {
        let visits = Cell::new(0);
        collect_frame_stats! { visits.set(visits.get() + 1); }
        assert_eq!(visits.get(), usize::from(cfg!(feature = "frame-stats")));
    }

    #[test]
    #[ignore = "deterministic per-batch counter-write benchmark"]
    fn frame_stats_counter_write_budget() {
        const DRAWN_BATCHES: usize = 10_000;
        let writes = Cell::new(0);
        let increment = || writes.set(writes.get() + 1);
        for _ in 0..DRAWN_BATCHES {
            // A visible ordinary quad batch updates batch, quad and draw-call counts.
            collect_frame_stats! { increment(); increment(); increment(); }
        }
        std::hint::black_box(&increment);
        let always_on = 3 * DRAWN_BATCHES;
        assert_eq!(writes.get(), if cfg!(feature = "frame-stats") { always_on } else { 0 });
        eprintln!("WGPU stats writes per {DRAWN_BATCHES} drawn batches: {always_on} -> {}", writes.get());
    }
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct PodContentMask {
    bounds: PodBounds,
    corner_radii: [f32; 4],
    fade_out: [f32; 4],
}

impl From<ContentMask<ScaledPixels>> for PodContentMask {
    fn from(mask: ContentMask<ScaledPixels>) -> Self {
        Self {
            bounds: mask.bounds.into(),
            corner_radii: [
                mask.corner_radii.top_left.0,
                mask.corner_radii.top_right.0,
                mask.corner_radii.bottom_right.0,
                mask.corner_radii.bottom_left.0,
            ],
            fade_out: [
                mask.fade_out.top.0,
                mask.fade_out.right.0,
                mask.fade_out.bottom.0,
                mask.fade_out.left.0,
            ],
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct SurfaceParams {
    bounds: PodBounds,
    content_mask: PodContentMask,
    color_format: u32,
    opacity: f32,
    padding0: u32,
    padding1: u32,
    padding2: u32,
    padding3: u32,
    padding4: u32,
    padding5: u32,
}

/// Uniform passed to the blur pipelines. The same struct drives the downsample, separable
/// gaussian, and composite passes; fields not relevant to a given pass are left zero.
#[repr(C)]
#[derive(Clone, Copy, Default, Pod, Zeroable)]
struct BlurParams {
    /// The composite quad (composite pass), or the element's box the source taps are mirrored
    /// back into (downsample pass), in device pixels.
    bounds: PodBounds,
    /// Clip rectangle, in device pixels (composite pass only).
    content_mask: PodBounds,
    /// The content mask's corner radii (tl, tr, br, bl), in device pixels. The clip an element is
    /// painted under may itself be rounded (`overflow_hidden` + a corner radius), and a filter's
    /// output is clipped by it like any other painting — corners included.
    content_mask_radii: [f32; 4],
    /// Packed reference into the frame's content-mask chain arena; the chain carries the mask's
    /// corner radii and fades.
    mask_chain: u32,
    padding: [u32; 3],
    /// Rounded-corner radii (tl, tr, br, bl), in device pixels (composite pass only).
    corner_radii: [f32; 4],
    /// Per-tap sampling step in UV space (gaussian passes only): (1/width, 0) or (0, 1/height).
    direction: [f32; 2],
    /// Gaussian sigma, in the (half-resolution) blur texture's pixels.
    sigma: f32,
    /// Element opacity, multiplied into the composited result.
    opacity: f32,
    /// Number of taps to each side of center (gaussian passes only).
    tap_count: f32,
    /// Spacing between taps in pixels; >1 lets `tap_count` taps span very large radii without
    /// truncating the gaussian (see #6 in review).
    tap_step: f32,
    /// 1.0 to clip the composite to the rounded rect (backdrop — the panel has a defined shape),
    /// 0.0 to let the blurred result spread past the element bounds (content `filter`) instead of
    /// being clipped to the box. The edge does not fade: the downsample mirrors the element's own
    /// edge content back inside the box (`mirror_into_rect`), so the spill is its continuation.
    clip_rounded: f32,
    /// 1.0 = snapped 2:1 box downsample (anchor the half-res grid to a fixed 2px grid at the
    /// origin, so a stationary element blurs identically at every window size); 0.0 = 1:1 copy
    /// (the scene blit, which must not downsample). Downsample pass only.
    downsample: f32,
    /// Folded CSS color-filter matrix, applied to straight-alpha sRGB in the composite pass.
    color_matrix_row0: [f32; 4],
    color_matrix_row1: [f32; 4],
    color_matrix_row2: [f32; 4],
    color_matrix_row3: [f32; 4],
    color_offset: [f32; 4],
    /// 1.0 = apply `color_matrix_*`/`color_offset`; 0.0 = leave the blur or copy untouched.
    color_filter: f32,
    padding3: f32,
    padding4: f32,
    padding5: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GammaParams {
    gamma_ratios: [f32; 4],
    grayscale_enhanced_contrast: f32,
    subpixel_enhanced_contrast: f32,
    is_bgr: u32,
    _pad: u32,
}

/// Clamp a requested surface size to the device's maximum 2D texture dimension and to at least
/// one pixel.
///
/// Negative `DevicePixels` occur transiently during resize; cast them to zero first, otherwise
/// `as u32` wraps to ~4 billion and the allocation is clamped to `max_texture_size` instead of
/// the real (tiny) size.
fn clamp_surface_size(size: Size<DevicePixels>, max_texture_size: u32) -> (u32, u32) {
    let width = size.width.0.max(0) as u32;
    let height = size.height.0.max(0) as u32;
    let clamped_width = width.min(max_texture_size);
    let clamped_height = height.min(max_texture_size);
    (clamped_width.max(1), clamped_height.max(1))
}

/// Logs when `clamped` means the requested size was truncated by `max_texture_size`.
///
/// Kept separate from [`clamp_surface_size`] so the hot resize path can warn only when the
/// clamped configuration actually changes; a window dragged while larger than the limit would
/// otherwise log on every resize event.
fn warn_if_clamped(
    size: Size<DevicePixels>,
    max_texture_size: u32,
    clamped_width: u32,
    clamped_height: u32,
) {
    let width = size.width.0.max(0) as u32;
    let height = size.height.0.max(0) as u32;
    if clamped_width != width || clamped_height != height {
        warn!(
            "Requested surface size ({}, {}) exceeds maximum texture dimension {}. \
             Clamping to ({}, {}). Window content may not fill the entire window.",
            width, height, max_texture_size, clamped_width, clamped_height
        );
    }
}

/// Returns the visible items in draw order. Contiguous visibility borrows the original
/// batch; only a sparse batch needs an allocation and an exactly sized gather.
fn visible_items<'a, T, F>(
    items: &'a [T],
    viewport: &Bounds<ScaledPixels>,
    bounds: F,
) -> std::borrow::Cow<'a, [T]>
where
    T: Clone,
    F: Fn(&T) -> Bounds<ScaledPixels>,
{
    use std::borrow::Cow;

    let mut first = None;
    let mut end = 0;
    let mut count = 0;
    for (index, item) in items.iter().enumerate() {
        if bounds(item).intersects(viewport) {
            first.get_or_insert(index);
            end = index + 1;
            count += 1;
        }
    }
    let Some(first) = first else {
        return Cow::Borrowed(&items[..0]);
    };
    let span = &items[first..end];
    if span.len() == count {
        return Cow::Borrowed(span);
    }

    let mut visible = Vec::with_capacity(count);
    visible.extend(span.iter().filter(|item| bounds(item).intersects(viewport)).cloned());
    Cow::Owned(visible)
}

fn visible_transformed_items<'a, T: Clone>(
    items: &'a [T],
    viewport: &Bounds<ScaledPixels>,
    geometry: impl Fn(&T) -> (Bounds<ScaledPixels>, &TransformationMatrix),
) -> std::borrow::Cow<'a, [T]> {
    // Use the same scene-space rectangle as the shared Scene's ordering/culling.
    visible_items(items, viewport, |item| {
        let (bounds, transform) = geometry(item);
        if *transform == TransformationMatrix::unit() {
            bounds
        } else {
            transform.aabb_of_rect(bounds)
        }
    })
}

#[cfg(test)]
mod visibility_tests {
    use super::{GpuBackground, Quad, TransformationMatrix, visible_items, visible_transformed_items};
    use hgpui::{Bounds, ScaledPixels, bounds, point, size};
    use std::cell::Cell;

    fn rect(x: f32, width: f32) -> Bounds<ScaledPixels> {
        bounds(
            point(ScaledPixels(x), ScaledPixels(0.0)),
            size(ScaledPixels(width), ScaledPixels(2.0)),
        )
    }

    #[test]
    fn viewport_culling_keeps_quads_moved_into_view_and_borrows_the_source_batch() {
        let viewport = rect(0.0, 100.0);
        let translate_x = |x| {
            TransformationMatrix::unit().translate(point(ScaledPixels(x), ScaledPixels(0.0)))
        };
        let quads: [Quad<GpuBackground>; 3] = [
            Quad {
                bounds: rect(8.0, 3.0),
                transformation: translate_x(120.0),
                ..Default::default()
            },
            Quad {
                bounds: rect(-24.0, 16.0),
                transformation: translate_x(40.0),
                ..Default::default()
            },
            Quad {
                bounds: rect(20.0, 6.0),
                ..Default::default()
            },
        ];
        let visible = visible_transformed_items(&quads, &viewport, |quad| {
            (quad.bounds, &quad.transformation)
        });
        assert_eq!(visible.len(), 2);
        assert_eq!(visible[0].bounds, quads[1].bounds, "the translated-in quad must be first");
        assert_eq!(visible.as_ptr(), quads[1..].as_ptr());
    }

    #[test]
    fn contiguous_visibility_uses_one_scan_and_no_clones() {
        struct Item<'a>(&'a Cell<usize>);
        impl Clone for Item<'_> {
            fn clone(&self) -> Self {
                self.0.set(self.0.get() + 1);
                Self(self.0)
            }
        }

        let clones = Cell::new(0);
        let checks = Cell::new(0);
        let items = (0..64).map(|_| Item(&clones)).collect::<Vec<_>>();
        let visible = visible_items(&items, &rect(0.0, 100.0), |_| {
            checks.set(checks.get() + 1);
            rect(10.0, 1.0)
        });
        assert_eq!(visible.len(), 64);
        eprintln!("bounds checks: {}, clones: {}", checks.get(), clones.get());
        assert_eq!((checks.get(), clones.get()), (64, 0));
        assert_eq!(visible.as_ptr(), items.as_ptr());
    }

    #[test]
    fn trimmed_contiguous_and_sparse_batches_keep_draw_order() {
        use std::borrow::Cow;
        let viewport = rect(0.0, 100.0);
        let positions = [-10.0, 10.0, 12.0, 200.0];
        let contiguous = visible_items(&positions, &viewport, |x| rect(*x, 1.0));
        assert!(matches!(&contiguous, Cow::Borrowed(_)));
        assert_eq!(contiguous.as_ptr(), positions[1..].as_ptr());
        assert_eq!(contiguous.as_ref(), &[10.0, 12.0]);

        let positions = [12.0, 200.0, 10.0, 300.0, 14.0];
        let sparse = visible_items(&positions, &viewport, |x| rect(*x, 1.0));
        assert!(matches!(&sparse, Cow::Owned(_)));
        assert_eq!(sparse.as_ref(), &[12.0, 10.0, 14.0]);

        let hidden = visible_items(&[200.0], &viewport, |x| rect(*x, 1.0));
        assert!(matches!(hidden, Cow::Borrowed([])));
    }
}

pub struct WgpuSurfaceConfig {
    pub size: Size<DevicePixels>,
    pub transparent: bool,
    /// Preferred presentation mode. When `Some`, the renderer will use this
    /// mode if supported by the surface, falling back to `Fifo`.
    /// When `None`, defaults to `Fifo` (VSync).
    ///
    /// Mobile platforms may prefer `Mailbox` (triple-buffering) to avoid
    /// blocking in `get_current_texture()` during lifecycle transitions.
    pub preferred_present_mode: Option<wgpu::PresentMode>,
}

struct WgpuPipelines {
    quads: wgpu::RenderPipeline,
    smoothed_quads: wgpu::RenderPipeline,
    shadows: wgpu::RenderPipeline,
    smoothed_shadows: wgpu::RenderPipeline,
    path_rasterization: wgpu::RenderPipeline,
    paths: wgpu::RenderPipeline,
    underlines: wgpu::RenderPipeline,
    mono_sprites: wgpu::RenderPipeline,
    subpixel_sprites: Option<wgpu::RenderPipeline>,
    poly_sprites: wgpu::RenderPipeline,
    smoothed_poly_sprites: wgpu::RenderPipeline,
    #[allow(dead_code)]
    surfaces: wgpu::RenderPipeline,
    /// Copies a source texture into the (smaller) target with one bilinear tap. Used both to
    /// downsample the scene into the half-resolution blur texture and to blit the offscreen
    /// scene into the swapchain at the end of the frame.
    blur_downsample: wgpu::RenderPipeline,
    /// One axis of a separable gaussian blur; direction is supplied per draw via [`BlurParams`].
    blur: wgpu::RenderPipeline,
    /// Composites a blurred texture into a rounded rectangle (with clip + opacity).
    blur_composite: wgpu::RenderPipeline,
}

const GRADIENT_STOP_STRIDE: u64 = std::mem::size_of::<LinearColorStop>() as u64;

struct WgpuBindGroupLayouts {
    globals: wgpu::BindGroupLayout,
    gradient_globals: wgpu::BindGroupLayout,
    instances: wgpu::BindGroupLayout,
    instances_with_texture: wgpu::BindGroupLayout,
    surfaces: wgpu::BindGroupLayout,
    blur: wgpu::BindGroupLayout,
}

/// Shared GPU context reference, used to coordinate device recovery across multiple windows.
pub type GpuContext = Rc<RefCell<Option<WgpuContext>>>;

/// GPU resources that must be dropped together during device recovery.
struct WgpuPathTargets {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    msaa: Option<(wgpu::Texture, wgpu::TextureView)>,
}

struct WgpuResources {
    device: Arc<wgpu::Device>,
    queue: Arc<wgpu::Queue>,
    surface: wgpu::Surface<'static>,
    pipelines: WgpuPipelines,
    bind_group_layouts: WgpuBindGroupLayouts,
    atlas_sampler: wgpu::Sampler,
    surface_sampler: wgpu::Sampler,
    /// One reused uniform buffer holding [`BlurParams`] for every blur pass in a frame, each at a
    /// distinct (alignment-strided) offset. Avoids allocating a buffer per pass; distinct offsets
    /// mean `write_buffer`'s last-write-at-submit semantics don't clobber earlier passes.
    blur_params_buffer: OnceCell<wgpu::Buffer>,
    /// Spill buffers for frames that need more than [`BLUR_PARAMS_SLOTS`] blur passes. Reusing a
    /// slot would rewrite params that already-recorded (but not yet submitted) passes still read
    /// at execution time, corrupting earlier blurs. Retained across frames and dropped with the
    /// resources on device loss.
    blur_params_extra: RefCell<Vec<wgpu::Buffer>>,
    globals_buffer: wgpu::Buffer,
    globals_bind_group: wgpu::BindGroup,
    gradient_globals_bind_group: wgpu::BindGroup,
    path_globals_bind_group: wgpu::BindGroup,
    /// Frame-wide content-mask chain arena, bound at `@group(0) @binding(2)` in every
    /// shader pipeline. Grown on demand when a frame needs more chains.
    content_mask_buffer: wgpu::Buffer,
    content_mask_capacity: u64,
    /// Fingerprint and length of the arena currently in `content_mask_buffer`; `None` after a
    /// capacity growth forces the next frame to upload.
    content_mask_uploaded: Option<(u64, usize)>,
    /// Only allocated for frames with out-of-line gradient stops. Until then the gradient
    /// bind groups alias one stop-sized range of `content_mask_buffer` as a dummy binding.
    gradient_stops_buffer: Option<wgpu::Buffer>,
    instance_buffer: wgpu::Buffer,
    path_targets: [OnceCell<WgpuPathTargets>; PATH_TARGET_SLOTS],
    /// Blur offscreen targets. Allocated lazily (only when a frame actually uses a blur filter)
    /// so apps that never blur pay no extra VRAM. `None`/empty until first use.
    ///
    /// Full-resolution offscreen color target the scene is rendered into so that blur passes
    /// can sample already-painted content; blitted to the swapchain at the end of the frame.
    scene_color_texture: Option<wgpu::Texture>,
    scene_color_view: Option<wgpu::TextureView>,
    /// Half-resolution ping/pong targets for the downsample + separable gaussian passes.
    blur_ping_texture: Option<wgpu::Texture>,
    blur_ping_view: Option<wgpu::TextureView>,
    blur_pong_texture: Option<wgpu::Texture>,
    blur_pong_view: Option<wgpu::TextureView>,
    /// Full-resolution offscreen targets a content-filter (`filter`) group renders into before
    /// being blurred and composited back. One per nesting level (indexed by depth) so nested
    /// content blurs isolate correctly, up to [`hgpui::MAX_FILTER_GROUP_DEPTH`]; deeper nests render inline.
    group_textures: Vec<wgpu::Texture>,
    group_views: Vec<wgpu::TextureView>,
    /// Full-resolution snapshot used by color-only backdrop filters, which read and write the
    /// same target. Allocated lazily on the first such filter; blur filters use ping/pong.
    filter_scratch_texture: Option<wgpu::Texture>,
    filter_scratch_view: Option<wgpu::TextureView>,
}

impl WgpuResources {
    fn invalidate_intermediate_textures(&mut self) {
        self.path_targets = Default::default();
        self.scene_color_texture = None;
        self.scene_color_view = None;
        self.blur_ping_texture = None;
        self.blur_ping_view = None;
        self.blur_pong_texture = None;
        self.blur_pong_view = None;
        self.group_textures.clear();
        self.group_views.clear();
        self.filter_scratch_texture = None;
        self.filter_scratch_view = None;
    }
}

/// Number of [`BlurParams`] slots in one blur-params buffer (one per blur pass per frame).
/// Each frame uses 4 passes per backdrop/group plus one blit; 256 covers dozens of filters.
/// Frames that exceed it allocate an additional spill buffer rather than overwriting live
/// parameters (see [`WgpuRenderer::make_blur_bind_group`]).
const BLUR_PARAMS_SLOTS: u64 = 256;

fn blur_uniform_buffer<'a>(
    storage: &'a OnceCell<wgpu::Buffer>,
    device: &wgpu::Device,
    stride: u64,
) -> &'a wgpu::Buffer {
    storage.get_or_init(|| device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("blur_params_buffer"),
        size: stride * BLUR_PARAMS_SLOTS,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    }))
}

#[cfg(test)]
#[test]
#[ignore = "real GPU resource benchmark; run this test in isolation"]
fn filter_uniforms_allocate_only_on_first_pass() {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let Ok(adapter) = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())) else {
        eprintln!("WGPU filter buffer measurement skipped (no adapter)");
        return;
    };
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).unwrap();
    let stride = (std::mem::size_of::<BlurParams>() as u64)
        .next_multiple_of(u64::from(device.limits().min_uniform_buffer_offset_alignment));
    let storage = OnceCell::new();
    assert!(storage.get().is_none());
    let first = blur_uniform_buffer(&storage, &device, stride);
    assert_eq!(first.size(), stride * BLUR_PARAMS_SLOTS);
    assert!(std::ptr::eq(first, blur_uniform_buffer(&storage, &device, stride)));
    queue.write_buffer(first, 0, bytemuck::bytes_of(&BlurParams::zeroed()));
    eprintln!("WGPU filter parameter ByteWidth without effects: {} -> 0; first active pass allocates the same buffer", first.size());
}

pub struct WgpuRenderer {
    /// Shared GPU context for device recovery coordination.
    #[allow(dead_code)]
    context: Option<GpuContext>,
    /// Compositor GPU hint for adapter selection.
    #[allow(dead_code)]
    compositor_gpu: Option<CompositorGpuHint>,
    /// Application-requested extra wgpu features/limits, stored for device recovery.
    #[allow(dead_code)]
    extra_requirements: Option<WgpuDeviceRequirements>,
    resources: Option<WgpuResources>,
    surface_config: wgpu::SurfaceConfiguration,
    atlas: Arc<WgpuAtlas>,
    path_globals_offset: u64,
    gamma_offset: u64,
    instance_buffer_capacity: u64,
    max_buffer_size: u64,
    storage_buffer_alignment: u64,
    /// Stride between [`BlurParams`] slots in `blur_params_buffer`, and a per-frame bump cursor
    /// (in slots) handed out to blur passes. Cell so the `&self` blur helpers can advance it.
    blur_params_stride: u64,
    blur_params_slot: std::cell::Cell<u64>,
    /// Set after the first frame that spills past [`BLUR_PARAMS_SLOTS`], so the warning is
    /// emitted once instead of on every frame of a pathologically filter-heavy scene.
    blur_params_overflow_warned: std::cell::Cell<bool>,
    /// Scene draw calls recorded during the current frame. A `Cell` because the `&self` draw
    /// helpers issue the draws; copied into `frame_stats` when the frame is submitted.
    #[cfg(feature = "frame-stats")]
    draw_call_count: std::cell::Cell<usize>,
    rendering_params: RenderingParameters,
    is_bgr: bool,
    dual_source_blending: bool,
    adapter_info: wgpu::AdapterInfo,
    transparent_alpha_mode: wgpu::CompositeAlphaMode,
    opaque_alpha_mode: wgpu::CompositeAlphaMode,
    max_texture_size: u32,
    last_error: Arc<Mutex<Option<String>>>,
    failed_frame_count: u32,
    device_lost: std::sync::Arc<std::sync::atomic::AtomicBool>,
    surface_configured: bool,
    needs_redraw: bool,
    /// Per-frame draw statistics for profiling overdraw
    #[cfg(feature = "frame-stats")]
    frame_stats: FrameDrawStats,
}

impl WgpuRenderer {
    fn resources(&self) -> &WgpuResources {
        self.resources
            .as_ref()
            .expect("GPU resources not available")
    }

    fn resources_mut(&mut self) -> &mut WgpuResources {
        self.resources
            .as_mut()
            .expect("GPU resources not available")
    }

    /// Creates a new WgpuRenderer from raw window handles.
    ///
    /// The `gpu_context` is a shared reference that coordinates GPU context across
    /// multiple windows. The first window to create a renderer will initialize the
    /// context; subsequent windows will share it.
    ///
    /// # Safety
    /// The caller must ensure that the window handle remains valid for the lifetime
    /// of the returned renderer.
    pub fn new<W>(
        gpu_context: GpuContext,
        window: &W,
        config: WgpuSurfaceConfig,
        compositor_gpu: Option<CompositorGpuHint>,
        extra_requirements: Option<WgpuDeviceRequirements>,
    ) -> anyhow::Result<Self>
    where
        W: HasWindowHandle + HasDisplayHandle + std::fmt::Debug + Send + Sync + Clone + 'static,
    {
        let window_handle = window
            .window_handle()
            .map_err(|e| anyhow::anyhow!("Failed to get window handle: {e}"))?;

        let target = wgpu::SurfaceTargetUnsafe::RawHandle {
            // Fall back to the display handle already provided via InstanceDescriptor::display.
            raw_display_handle: None,
            raw_window_handle: window_handle.as_raw(),
        };

        // Use the existing context's instance if available, otherwise create a new one.
        // The surface must be created with the same instance that will be used for
        // adapter selection, otherwise wgpu will panic.
        let instance = gpu_context
            .borrow()
            .as_ref()
            .map(|ctx| ctx.instance.clone())
            .unwrap_or_else(|| WgpuContext::instance(Box::new(window.clone())));

        // Safety: The caller guarantees that the window handle is valid for the
        // lifetime of this renderer. In practice, the RawWindow struct is created
        // from the native window handles and the surface is dropped before the window.
        let surface = unsafe {
            instance
                .create_surface_unsafe(target)
                .map_err(|e| anyhow::anyhow!("Failed to create surface: {e}"))?
        };

        let mut ctx_ref = gpu_context.borrow_mut();
        let context = match ctx_ref.as_mut() {
            Some(context) => {
                context.check_compatible_with_surface(&surface)?;
                context
            }
            None => ctx_ref.insert(WgpuContext::new_with_lazy_gl(
                // Reuse the instance the surface was created from. Creating a second
                // instance here leaves the surface and its adapters in different
                // registries, and `Surface::get_capabilities` panics on the adapter id.
                instance,
                &surface,
                compositor_gpu,
                false, // reject_software = false (default behavior)
                extra_requirements.as_ref(),
            )?),
        };

        let atlas = Arc::new(WgpuAtlas::from_context(context));

        Self::new_internal(
            Some(Rc::clone(&gpu_context)),
            context,
            surface,
            config,
            compositor_gpu,
            extra_requirements,
            atlas,
        )
    }

    fn new_internal(
        gpu_context: Option<GpuContext>,
        context: &WgpuContext,
        surface: wgpu::Surface<'static>,
        config: WgpuSurfaceConfig,
        compositor_gpu: Option<CompositorGpuHint>,
        extra_requirements: Option<WgpuDeviceRequirements>,
        atlas: Arc<WgpuAtlas>,
    ) -> anyhow::Result<Self> {
        let surface_caps = surface.get_capabilities(&context.adapter);
        let preferred_formats = [
            wgpu::TextureFormat::Bgra8Unorm,
            wgpu::TextureFormat::Rgba8Unorm,
        ];
        let surface_format = preferred_formats
            .iter()
            .find(|f| surface_caps.formats.contains(f))
            .copied()
            .or_else(|| surface_caps.formats.iter().find(|f| !f.is_srgb()).copied())
            .or_else(|| surface_caps.formats.first().copied())
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "Surface reports no supported texture formats for adapter {:?}",
                    context.adapter.get_info().name
                )
            })?;

        let pick_alpha_mode =
            |preferences: &[wgpu::CompositeAlphaMode]| -> anyhow::Result<wgpu::CompositeAlphaMode> {
                preferences
                    .iter()
                    .find(|p| surface_caps.alpha_modes.contains(p))
                    .copied()
                    .or_else(|| surface_caps.alpha_modes.first().copied())
                    .ok_or_else(|| {
                        anyhow::anyhow!(
                            "Surface reports no supported alpha modes for adapter {:?}",
                            context.adapter.get_info().name
                        )
                    })
            };

        let transparent_alpha_mode = pick_alpha_mode(&[
            wgpu::CompositeAlphaMode::PreMultiplied,
            wgpu::CompositeAlphaMode::Inherit,
        ])?;

        let opaque_alpha_mode = pick_alpha_mode(&[
            wgpu::CompositeAlphaMode::Opaque,
            wgpu::CompositeAlphaMode::Inherit,
        ])?;

        let alpha_mode = if config.transparent {
            transparent_alpha_mode
        } else {
            opaque_alpha_mode
        };

        let device = Arc::clone(&context.device);
        let max_texture_size = device.limits().max_texture_dimension_2d;

        // Shares the negative-size guard and max-texture-dimension clamp with the resize paths.
        let (surface_width, surface_height) = clamp_surface_size(config.size, max_texture_size);
        warn_if_clamped(config.size, max_texture_size, surface_width, surface_height);

        let surface_config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format: surface_format,
            width: surface_width,
            height: surface_height,
            present_mode: config
                .preferred_present_mode
                .filter(|mode| surface_caps.present_modes.contains(mode))
                .unwrap_or(wgpu::PresentMode::Fifo),
            desired_maximum_frame_latency: 2,
            alpha_mode,
            view_formats: vec![],
        };
        // Configure the surface immediately. The adapter selection process already validated
        // that this adapter can successfully configure this surface.
        surface.configure(&context.device, &surface_config);

        let queue = Arc::clone(&context.queue);
        let dual_source_blending = context.supports_dual_source_blending();

        let rendering_params = RenderingParameters::new(&context.adapter, surface_format);
        let bind_group_layouts = Self::create_bind_group_layouts(&device);
        let pipelines = Self::create_pipelines(
            &device,
            &bind_group_layouts,
            surface_format,
            alpha_mode,
            rendering_params.path_sample_count,
            dual_source_blending,
        );

        let atlas_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("atlas_sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });

        let surface_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("surface_sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });

        let uniform_alignment = device.limits().min_uniform_buffer_offset_alignment as u64;
        let blur_params_stride =
            (std::mem::size_of::<BlurParams>() as u64).next_multiple_of(uniform_alignment);

        let globals_size = std::mem::size_of::<GlobalParams>() as u64;
        let gamma_size = std::mem::size_of::<GammaParams>() as u64;
        let path_globals_offset = globals_size.next_multiple_of(uniform_alignment);
        let gamma_offset = (path_globals_offset + globals_size).next_multiple_of(uniform_alignment);

        let globals_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("globals_buffer"),
            size: gamma_offset + gamma_size,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let max_buffer_size = device.limits().max_buffer_size;
        let storage_buffer_alignment = device.limits().min_storage_buffer_offset_alignment as u64;
        let initial_instance_buffer_capacity = 2 * 1024 * 1024;
        let instance_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("instance_buffer"),
            size: initial_instance_buffer_capacity,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let content_mask_capacity = 8 * std::mem::size_of::<ContentMask<ScaledPixels>>() as u64;
        let content_mask_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("content_mask_buffer"),
            size: content_mask_capacity,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let globals_bind_group = Self::create_globals_bind_group(
            &device,
            &bind_group_layouts.globals,
            &globals_buffer,
            [0, gamma_offset],
            &content_mask_buffer,
            None,
            "globals_bind_group",
        );
        let [gradient_globals_bind_group, path_globals_bind_group] =
            Self::create_gradient_globals_bind_groups(
                &device,
                &bind_group_layouts.gradient_globals,
                &globals_buffer,
                [path_globals_offset, gamma_offset],
                &content_mask_buffer,
                None,
            );

        let adapter_info = context.adapter.get_info();

        let last_error: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let last_error_clone = Arc::clone(&last_error);
        device.on_uncaptured_error(Arc::new(move |error| {
            let mut guard = last_error_clone.lock().unwrap();
            *guard = Some(error.to_string());
        }));

        let resources = WgpuResources {
            device,
            queue,
            surface,
            pipelines,
            bind_group_layouts,
            atlas_sampler,
            surface_sampler,
            blur_params_buffer: OnceCell::new(),
            blur_params_extra: RefCell::new(Vec::new()),
            globals_buffer,
            globals_bind_group,
            gradient_globals_bind_group,
            path_globals_bind_group,
            content_mask_buffer,
            content_mask_capacity,
            content_mask_uploaded: None,
            gradient_stops_buffer: None,
            instance_buffer,
            path_targets: Default::default(),
            scene_color_texture: None,
            scene_color_view: None,
            blur_ping_texture: None,
            blur_ping_view: None,
            blur_pong_texture: None,
            blur_pong_view: None,
            group_textures: Vec::new(),
            group_views: Vec::new(),
            filter_scratch_texture: None,
            filter_scratch_view: None,
        };

        Ok(Self {
            context: gpu_context,
            compositor_gpu,
            extra_requirements,
            resources: Some(resources),
            surface_config,
            atlas,
            path_globals_offset,
            gamma_offset,
            instance_buffer_capacity: initial_instance_buffer_capacity,
            max_buffer_size,
            storage_buffer_alignment,
            blur_params_stride,
            blur_params_slot: std::cell::Cell::new(0),
            blur_params_overflow_warned: std::cell::Cell::new(false),
            #[cfg(feature = "frame-stats")]
            draw_call_count: std::cell::Cell::new(0),
            rendering_params,
            is_bgr: false,
            dual_source_blending,
            adapter_info,
            transparent_alpha_mode,
            opaque_alpha_mode,
            max_texture_size,
            last_error,
            failed_frame_count: 0,
            device_lost: context.device_lost_flag(),
            surface_configured: true,
            needs_redraw: false,
            #[cfg(feature = "frame-stats")]
            frame_stats: FrameDrawStats::default(),
        })
    }

    fn create_globals_bind_group(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        globals_buffer: &wgpu::Buffer,
        [globals_offset, gamma_offset]: [u64; 2],
        content_mask_buffer: &wgpu::Buffer,
        gradient_stops: Option<wgpu::BindingResource<'_>>,
        label: &str,
    ) -> wgpu::BindGroup {
        let mut entries: smallvec::SmallVec<[wgpu::BindGroupEntry<'_>; 4]> = smallvec::smallvec![
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: globals_buffer,
                    offset: globals_offset,
                    size: NonZeroU64::new(std::mem::size_of::<GlobalParams>() as u64),
                }),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: globals_buffer,
                    offset: gamma_offset,
                    size: NonZeroU64::new(std::mem::size_of::<GammaParams>() as u64),
                }),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: content_mask_buffer.as_entire_binding(),
            },
        ];
        if let Some(resource) = gradient_stops {
            entries.push(wgpu::BindGroupEntry {
                binding: interface::GRADIENT_STOPS_BINDING,
                resource,
            });
        }
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(label),
            layout,
            entries: &entries,
        })
    }

    fn create_gradient_globals_bind_groups(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        globals_buffer: &wgpu::Buffer,
        [path_globals_offset, gamma_offset]: [u64; 2],
        content_mask_buffer: &wgpu::Buffer,
        gradient_stops_buffer: Option<&wgpu::Buffer>,
    ) -> [wgpu::BindGroup; 2] {
        let gradient_stops = || match gradient_stops_buffer {
            Some(buffer) => buffer.as_entire_binding(),
            None => wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                buffer: content_mask_buffer,
                offset: 0,
                size: NonZeroU64::new(GRADIENT_STOP_STRIDE),
            }),
        };
        [
            Self::create_globals_bind_group(
                device,
                layout,
                globals_buffer,
                [0, gamma_offset],
                content_mask_buffer,
                Some(gradient_stops()),
                "gradient_globals_bind_group",
            ),
            Self::create_globals_bind_group(
                device,
                layout,
                globals_buffer,
                [path_globals_offset, gamma_offset],
                content_mask_buffer,
                Some(gradient_stops()),
                "path_globals_bind_group",
            ),
        ]
    }

    fn create_bind_group_layouts(device: &wgpu::Device) -> WgpuBindGroupLayouts {
        let global_entries = [
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: NonZeroU64::new(std::mem::size_of::<GlobalParams>() as u64),
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: NonZeroU64::new(std::mem::size_of::<GammaParams>() as u64),
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 2,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: interface::GRADIENT_STOPS_BINDING,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: NonZeroU64::new(GRADIENT_STOP_STRIDE),
                },
                count: None,
            },
        ];
        let globals = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("globals_layout"),
            entries: &global_entries[..3],
        });
        let gradient_globals = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("gradient_globals_layout"),
            entries: &global_entries,
        });

        let storage_buffer_entry = |binding: u32| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only: true },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };

        let instances = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("instances_layout"),
            entries: &[storage_buffer_entry(0)],
        });

        let instances_with_texture =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("instances_with_texture_layout"),
                entries: &[
                    storage_buffer_entry(0),
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 2,
                        visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    },
                ],
            });

        let surfaces = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("surfaces_layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: NonZeroU64::new(
                            std::mem::size_of::<SurfaceParams>() as u64
                        ),
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        let blur = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("blur_layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: NonZeroU64::new(std::mem::size_of::<BlurParams>() as u64),
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        WgpuBindGroupLayouts {
            globals,
            gradient_globals,
            instances,
            instances_with_texture,
            surfaces,
            blur,
        }
    }

    fn create_pipelines(
        device: &wgpu::Device,
        layouts: &WgpuBindGroupLayouts,
        surface_format: wgpu::TextureFormat,
        alpha_mode: wgpu::CompositeAlphaMode,
        path_sample_count: u32,
        dual_source_blending: bool,
    ) -> WgpuPipelines {
        // Diagnostic guard: verify the device actually has
        // DUAL_SOURCE_BLENDING. We have a crash report (ZED-5G1) where a
        // feature mismatch caused a wgpu-hal abort, but we haven't
        // identified the code path that produces the mismatch. This
        // guard prevents the crash and logs more evidence.
        // Remove this check once:
        // a) We find and fix the root cause, or
        // b) There are no reports of this warning appearing for some time.
        let device_has_feature = device
            .features()
            .contains(wgpu::Features::DUAL_SOURCE_BLENDING);
        if dual_source_blending && !device_has_feature {
            log::error!(
                "BUG: dual_source_blending flag is true but device does not \
                 have DUAL_SOURCE_BLENDING enabled (device features: {:?}). \
                 Falling back to mono text rendering. Please report this at \
                 https://github.com/zed-industries/zed/issues",
                device.features(),
            );
        }
        let dual_source_blending = dual_source_blending && device_has_feature;

        let base_shader_source = hgpui_render::artifacts::BASE_WGSL;
        let shader_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("gpui_shaders"),
            source: wgpu::ShaderSource::Wgsl(std::borrow::Cow::Borrowed(base_shader_source)),
        });

        // `SUBPIXEL_WGSL` is a complete module of its own. It must be compiled separately:
        // it redeclares the shared constants and helpers that `BASE_WGSL` also declares, and
        // its `enable dual_source_blending;` directive is only legal before the first global
        // declaration — appending its source to the base module fails naga validation.
        let subpixel_shader_module = if dual_source_blending {
            Some(device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("gpui_subpixel_shaders"),
                source: wgpu::ShaderSource::Wgsl(std::borrow::Cow::Borrowed(
                    hgpui_render::artifacts::SUBPIXEL_WGSL,
                )),
            }))
        } else {
            None
        };

        let blend_mode = match alpha_mode {
            wgpu::CompositeAlphaMode::PreMultiplied => {
                wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING
            }
            _ => wgpu::BlendState::ALPHA_BLENDING,
        };

        let color_target = wgpu::ColorTargetState {
            format: surface_format,
            blend: Some(blend_mode),
            write_mask: wgpu::ColorWrites::ALL,
        };

        let create_pipeline = |name: &str,
                               vs_entry: &str,
                               fs_entry: &str,
                               globals_layout: &wgpu::BindGroupLayout,
                               data_layout: &wgpu::BindGroupLayout,
                               topology: wgpu::PrimitiveTopology,
                               color_targets: &[Option<wgpu::ColorTargetState>],
                               sample_count: u32,
                               module: &wgpu::ShaderModule| {
            let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some(&format!("{name}_layout")),
                bind_group_layouts: &[Some(globals_layout), Some(data_layout)],
                immediate_size: 0,
            });

            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(name),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module,
                    entry_point: Some(vs_entry),
                    buffers: &[],
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module,
                    entry_point: Some(fs_entry),
                    targets: color_targets,
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                }),
                primitive: wgpu::PrimitiveState {
                    topology,
                    strip_index_format: None,
                    front_face: wgpu::FrontFace::Ccw,
                    cull_mode: None,
                    polygon_mode: wgpu::PolygonMode::Fill,
                    unclipped_depth: false,
                    conservative: false,
                },
                depth_stencil: None,
                multisample: wgpu::MultisampleState {
                    count: sample_count,
                    mask: !0,
                    alpha_to_coverage_enabled: false,
                },
                multiview_mask: None,
                cache: None,
            })
        };

        let quads = create_pipeline(
            "quads",
            "quad_vertex",
            "quad_fragment",
            &layouts.gradient_globals,
            &layouts.instances,
            wgpu::PrimitiveTopology::TriangleStrip,
            &[Some(color_target.clone())],
            1,
            &shader_module,
        );

        let smoothed_quads = create_pipeline(
            "smoothed_quads",
            "vertex_smoothed_quad",
            "fragment_smoothed_quad",
            &layouts.gradient_globals,
            &layouts.instances,
            wgpu::PrimitiveTopology::TriangleStrip,
            &[Some(color_target.clone())],
            1,
            &shader_module,
        );

        let shadows = create_pipeline(
            "shadows",
            "shadow_vertex",
            "shadow_fragment",
            &layouts.gradient_globals,
            &layouts.instances,
            wgpu::PrimitiveTopology::TriangleStrip,
            &[Some(color_target.clone())],
            1,
            &shader_module,
        );

        let smoothed_shadows = create_pipeline(
            "smoothed_shadows",
            "vertex_smoothed_shadow",
            "fragment_smoothed_shadow",
            &layouts.gradient_globals,
            &layouts.instances,
            wgpu::PrimitiveTopology::TriangleStrip,
            &[Some(color_target.clone())],
            1,
            &shader_module,
        );

        let path_rasterization = create_pipeline(
            "path_rasterization",
            "path_rasterization_vertex",
            "path_rasterization_fragment",
            &layouts.gradient_globals,
            &layouts.instances,
            wgpu::PrimitiveTopology::TriangleList,
            &[Some(wgpu::ColorTargetState {
                format: surface_format,
                blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                write_mask: wgpu::ColorWrites::ALL,
            })],
            path_sample_count,
            &shader_module,
        );

        let paths_blend = wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            },
        };

        let paths = create_pipeline(
            "paths",
            "path_sprite_vertex",
            "path_sprite_fragment",
            &layouts.globals,
            &layouts.instances_with_texture,
            wgpu::PrimitiveTopology::TriangleStrip,
            &[Some(wgpu::ColorTargetState {
                format: surface_format,
                blend: Some(paths_blend),
                write_mask: wgpu::ColorWrites::ALL,
            })],
            1,
            &shader_module,
        );

        let underlines = create_pipeline(
            "underlines",
            "underline_vertex",
            "underline_fragment",
            &layouts.globals,
            &layouts.instances,
            wgpu::PrimitiveTopology::TriangleStrip,
            &[Some(color_target.clone())],
            1,
            &shader_module,
        );

        let mono_sprites = create_pipeline(
            "mono_sprites",
            "monochrome_sprite_vertex",
            "monochrome_sprite_fragment",
            &layouts.globals,
            &layouts.instances_with_texture,
            wgpu::PrimitiveTopology::TriangleStrip,
            &[Some(color_target.clone())],
            1,
            &shader_module,
        );

        let subpixel_sprites = if let Some(subpixel_module) = &subpixel_shader_module {
            let subpixel_blend = wgpu::BlendState {
                color: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::Src1,
                    dst_factor: wgpu::BlendFactor::OneMinusSrc1,
                    operation: wgpu::BlendOperation::Add,
                },
                alpha: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::One,
                    dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                    operation: wgpu::BlendOperation::Add,
                },
            };

            Some(create_pipeline(
                "subpixel_sprites",
                "subpixel_sprite_vertex",
                "subpixel_sprite_fragment",
                &layouts.globals,
                &layouts.instances_with_texture,
                wgpu::PrimitiveTopology::TriangleStrip,
                &[Some(wgpu::ColorTargetState {
                    format: surface_format,
                    blend: Some(subpixel_blend),
                    write_mask: wgpu::ColorWrites::COLOR,
                })],
                1,
                subpixel_module,
            ))
        } else {
            None
        };

        let poly_sprites = create_pipeline(
            "poly_sprites",
            "polychrome_sprite_vertex",
            "polychrome_sprite_fragment",
            &layouts.globals,
            &layouts.instances_with_texture,
            wgpu::PrimitiveTopology::TriangleStrip,
            &[Some(color_target.clone())],
            1,
            &shader_module,
        );

        let smoothed_poly_sprites = create_pipeline(
            "smoothed_poly_sprites",
            "vertex_smoothed_polychrome_sprite",
            "fragment_smoothed_polychrome_sprite",
            &layouts.globals,
            &layouts.instances_with_texture,
            wgpu::PrimitiveTopology::TriangleStrip,
            &[Some(color_target.clone())],
            1,
            &shader_module,
        );

        let surfaces = create_pipeline(
            "surfaces",
            "surface_vertex",
            "surface_fragment",
            &layouts.globals,
            &layouts.surfaces,
            wgpu::PrimitiveTopology::TriangleStrip,
            &[Some(color_target)],
            1,
            &shader_module,
        );

        // Blur pipelines all sample one texture into another; the downsample and gaussian passes
        // overwrite their (intermediate) target, while the composite blends over the scene.
        let no_blend_target = wgpu::ColorTargetState {
            format: surface_format,
            blend: None,
            write_mask: wgpu::ColorWrites::ALL,
        };

        let blur_downsample = create_pipeline(
            "blur_downsample",
            "blur_vertex",
            "blur_downsample_fragment",
            &layouts.globals,
            &layouts.blur,
            wgpu::PrimitiveTopology::TriangleList,
            &[Some(no_blend_target.clone())],
            1,
            &shader_module,
        );

        let blur = create_pipeline(
            "blur",
            "blur_vertex",
            "blur_fragment",
            &layouts.globals,
            &layouts.blur,
            wgpu::PrimitiveTopology::TriangleList,
            &[Some(no_blend_target)],
            1,
            &shader_module,
        );

        // The blurred sample is premultiplied (blurring against the transparent, rgb=0 region
        // around the source scales rgb with the fading alpha), so the composite outputs
        // premultiplied and blends premultiplied — straight alpha blending would multiply rgb by
        // alpha a second time and darken the faded edges. Independent of the window's alpha mode.
        let premultiplied_target = wgpu::ColorTargetState {
            format: surface_format,
            blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
            write_mask: wgpu::ColorWrites::ALL,
        };
        let blur_composite = create_pipeline(
            "blur_composite",
            "blur_composite_vertex",
            "blur_composite_fragment",
            &layouts.globals,
            &layouts.blur,
            wgpu::PrimitiveTopology::TriangleStrip,
            &[Some(premultiplied_target)],
            1,
            &shader_module,
        );

        WgpuPipelines {
            quads,
            smoothed_quads,
            shadows,
            smoothed_shadows,
            path_rasterization,
            paths,
            underlines,
            mono_sprites,
            subpixel_sprites,
            poly_sprites,
            smoothed_poly_sprites,
            surfaces,
            blur_downsample,
            blur,
            blur_composite,
        }
    }

    fn create_path_intermediate(
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
        width: u32,
        height: u32,
    ) -> (wgpu::Texture, wgpu::TextureView) {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("path_intermediate"),
            size: wgpu::Extent3d {
                width: width.max(1),
                height: height.max(1),
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        (texture, view)
    }

    /// Full-resolution color-filter snapshot target. Only needs to be a copy destination and a
    /// sampled texture: the composite renders into the scene target, not into the snapshot.
    fn create_filter_scratch(
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
        width: u32,
        height: u32,
    ) -> (wgpu::Texture, wgpu::TextureView) {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("filter_scratch"),
            size: wgpu::Extent3d {
                width: width.max(1),
                height: height.max(1),
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        (texture, view)
    }

    fn create_msaa_if_needed(
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
        width: u32,
        height: u32,
        sample_count: u32,
    ) -> Option<(wgpu::Texture, wgpu::TextureView)> {
        if sample_count <= 1 {
            return None;
        }
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("path_msaa"),
            size: wgpu::Extent3d {
                width: width.max(1),
                height: height.max(1),
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        Some((texture, view))
    }

    pub fn update_drawable_size(&mut self, size: Size<DevicePixels>) {
        // Clamp first and compare the clamped size: comparing the raw window size against the
        // already-clamped config made every resize event past `max_texture_size` look like a
        // change, reconfiguring the surface and reallocating all intermediates every frame.
        let (width, height) = clamp_surface_size(size, self.max_texture_size);

        if width != self.surface_config.width || height != self.surface_config.height {
            // Only warn when the clamped configuration changes; otherwise every resize event of
            // an oversized window would log the same line.
            warn_if_clamped(size, self.max_texture_size, width, height);
            self.surface_config.width = width;
            self.surface_config.height = height;
            let surface_config = self.surface_config.clone();

            // GPU resources may not exist yet, skip rather than panicking
            let Some(resources) = self.resources.as_mut() else {
                return;
            };

            // Wait for any in-flight GPU work to complete before destroying textures
            if let Err(e) = resources.device.poll(wgpu::PollType::Wait {
                submission_index: None,
                timeout: None,
            }) {
                warn!("Failed to poll device during resize: {e:?}");
            }

            // Destroy old textures before allocating new ones to avoid GPU memory spikes
            for targets in resources.path_targets.iter().filter_map(OnceCell::get) {
                targets.texture.destroy();
                if let Some((texture, _)) = &targets.msaa {
                    texture.destroy();
                }
            }
            for texture in [
                &resources.scene_color_texture,
                &resources.blur_ping_texture,
                &resources.blur_pong_texture,
            ]
            .into_iter()
            .flatten()
            {
                texture.destroy();
            }
            for texture in &resources.group_textures {
                texture.destroy();
            }

            resources
                .surface
                .configure(&resources.device, &surface_config);

            // Invalidate intermediate textures - they will be lazily recreated
            // in draw() after we confirm the surface is healthy. This avoids
            // panics when the device/surface is in an invalid state during resize.
            resources.invalidate_intermediate_textures();
        }
    }

    fn path_targets(&self, target: PathTarget) -> &WgpuPathTargets {
        let resources = self.resources();
        resources.path_targets[target.slot()].get_or_init(|| {
            let [width, height] = target.size();
            let format = self.surface_config.format;
            let (texture, view) = Self::create_path_intermediate(&resources.device, format, width, height);
            let msaa = Self::create_msaa_if_needed(&resources.device, format, width, height, self.rendering_params.path_sample_count);
            WgpuPathTargets { texture, view, msaa }
        })
    }

    /// Allocates the sampleable root without creating half-resolution scratch.
    fn ensure_scene_color(&mut self) {
        if self.resources().scene_color_texture.is_some() {
            return;
        }
        let format = self.surface_config.format;
        let width = self.surface_config.width;
        let height = self.surface_config.height;
        let resources = self.resources_mut();
        let (t, v) = Self::create_path_intermediate(&resources.device, format, width, height);
        resources.scene_color_texture = Some(t);
        resources.scene_color_view = Some(v);
    }

    /// Allocates the half-resolution scratch pair only for frames that use Gaussian passes.
    fn ensure_gaussian_targets(&mut self) {
        if self.resources().blur_ping_texture.is_some() {
            return;
        }
        let format = self.surface_config.format;
        let blur_width = (self.surface_config.width / 2).max(1);
        let blur_height = (self.surface_config.height / 2).max(1);
        let resources = self.resources_mut();
        let (t, v) =
            Self::create_path_intermediate(&resources.device, format, blur_width, blur_height);
        resources.blur_ping_texture = Some(t);
        resources.blur_ping_view = Some(v);
        let (t, v) =
            Self::create_path_intermediate(&resources.device, format, blur_width, blur_height);
        resources.blur_pong_texture = Some(t);
        resources.blur_pong_view = Some(v);
        // Content-filter group targets are allocated on demand (`ensure_group_textures`):
        // full-resolution targets for every nesting level would be a large fixed VRAM cost for
        // apps that only use backdrop filters or no filters at all.
    }

    /// Allocates the color-filter snapshot target on the first frame that needs it.
    fn ensure_filter_scratch(&mut self) {
        if self.resources().filter_scratch_texture.is_some() {
            return;
        }
        let format = self.surface_config.format;
        let width = self.surface_config.width;
        let height = self.surface_config.height;
        let resources = self.resources_mut();
        let (texture, view) = Self::create_filter_scratch(&resources.device, format, width, height);
        resources.filter_scratch_texture = Some(texture);
        resources.filter_scratch_view = Some(view);
    }

    /// Creates content-filter group targets up to `required` nesting levels.
    fn ensure_group_textures(&mut self, required: usize) {
        let format = self.surface_config.format;
        let width = self.surface_config.width;
        let height = self.surface_config.height;
        let resources = self.resources_mut();
        while resources.group_views.len() < required {
            let (t, v) = Self::create_path_intermediate(&resources.device, format, width, height);
            resources.group_textures.push(t);
            resources.group_views.push(v);
        }
    }

    pub fn set_subpixel_layout(&mut self, is_bgr: bool) {
        self.is_bgr = is_bgr;
    }

    pub fn update_transparency(&mut self, transparent: bool) {
        let new_alpha_mode = if transparent {
            self.transparent_alpha_mode
        } else {
            self.opaque_alpha_mode
        };

        if new_alpha_mode != self.surface_config.alpha_mode {
            self.surface_config.alpha_mode = new_alpha_mode;
            let surface_config = self.surface_config.clone();
            let path_sample_count = self.rendering_params.path_sample_count;
            let dual_source_blending = self.dual_source_blending;
            let Some(resources) = self.resources.as_mut() else {
                return;
            };
            resources
                .surface
                .configure(&resources.device, &surface_config);
            resources.pipelines = Self::create_pipelines(
                &resources.device,
                &resources.bind_group_layouts,
                surface_config.format,
                surface_config.alpha_mode,
                path_sample_count,
                dual_source_blending,
            );
        }
    }

    #[allow(dead_code)]
    pub fn viewport_size(&self) -> Size<DevicePixels> {
        Size {
            width: DevicePixels(self.surface_config.width as i32),
            height: DevicePixels(self.surface_config.height as i32),
        }
    }

    pub fn sprite_atlas(&self) -> &Arc<WgpuAtlas> {
        &self.atlas
    }

    pub fn supports_dual_source_blending(&self) -> bool {
        self.dual_source_blending
    }

    pub fn gpu_context(&self) -> (Arc<wgpu::Device>, Arc<wgpu::Queue>) {
        let resources = self.resources();
        (resources.device.clone(), resources.queue.clone())
    }

    pub fn gpu_specs(&self) -> GpuSpecs {
        GpuSpecs {
            is_software_emulated: self.adapter_info.device_type == wgpu::DeviceType::Cpu,
            device_name: self.adapter_info.name.clone(),
            driver_name: self.adapter_info.driver.clone(),
            driver_info: self.adapter_info.driver_info.clone(),
        }
    }

    pub fn max_texture_size(&self) -> u32 {
        self.max_texture_size
    }

    /// Returns the draw statistics from the last frame. Requires the `frame-stats` feature.
    #[cfg(feature = "frame-stats")]
    pub fn frame_stats(&self) -> FrameDrawStats {
        self.frame_stats
    }

    pub fn draw(&mut self, scene: &Scene) -> bool {
        // Reset per-frame stats
        collect_frame_stats! { self.frame_stats = FrameDrawStats::default(); }

        // Bail out early if the surface has been unconfigured (e.g. during
        // Android background/rotation transitions).  Attempting to acquire
        // a texture from an unconfigured surface can block indefinitely on
        // some drivers (Adreno).
        if !self.surface_configured {
            return false;
        }

        let last_error = self.last_error.lock().unwrap().take();
        if let Some(error) = last_error {
            self.failed_frame_count += 1;
            log::error!(
                "GPU error during frame (failure {} of 10): {error}",
                self.failed_frame_count
            );

            // TBD. Does retrying more actually help?
            if self.failed_frame_count > 10 {
                panic!("Too many consecutive GPU errors. Last error: {error}");
            } else if self.failed_frame_count > 5 {
                if let Some(res) = self.resources.as_mut() {
                    res.invalidate_intermediate_textures();
                }
                self.atlas.clear();
                self.needs_redraw = true;
                self.failed_frame_count = 0;
                return false;
            }
        } else {
            self.failed_frame_count = 0;
        }

        self.atlas.before_frame();

        let frame = match self.resources().surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(frame) => frame,
            wgpu::CurrentSurfaceTexture::Suboptimal(frame) => {
                // Textures must be destroyed before the surface can be reconfigured.
                drop(frame);
                let surface_config = self.surface_config.clone();
                let resources = self.resources_mut();
                resources
                    .surface
                    .configure(&resources.device, &surface_config);
                return false;
            }
            wgpu::CurrentSurfaceTexture::Lost | wgpu::CurrentSurfaceTexture::Outdated => {
                let surface_config = self.surface_config.clone();
                let resources = self.resources_mut();
                resources
                    .surface
                    .configure(&resources.device, &surface_config);
                return false;
            }
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => {
                return false;
            }
            wgpu::CurrentSurfaceTexture::Validation => {
                *self.last_error.lock().unwrap() =
                    Some("Surface texture validation error".to_string());
                return false;
            }
        };

        let mask_stride = std::mem::size_of::<ContentMask<ScaledPixels>>() as u64;
        let mask_bytes = (scene.mask_chains.len().max(1) as u64) * mask_stride;
        let gradient_bytes = std::mem::size_of_val(scene.gradient_stops.as_slice()) as u64;
        if !self.ensure_scene_buffer_capacity(mask_bytes, gradient_bytes) {
            return false;
        }

        let use_offscreen = hgpui_render::needs_sampleable_root(scene);
        if use_offscreen {
            self.ensure_scene_color();
            // A color-only backdrop filter reads and writes the same target; snapshot it first.
            if scene.backdrop_filters.iter().any(|filter| {
                combined_blur_radius(&filter.filters) <= 0.0
                    && color_filter_matrix(&filter.filters).is_some()
            }) {
                self.ensure_filter_scratch();
            }
        }
        if hgpui_render::needs_gaussian_targets(scene) {
            self.ensure_gaussian_targets();
        }
        let required_groups = hgpui_render::filter_group_depth(
            scene.filter_boundaries.iter().map(|boundary| boundary.is_start),
        );
        if required_groups > 0 {
            self.ensure_group_textures(required_groups);
        }

        let frame_view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());

        let gamma_params = GammaParams {
            gamma_ratios: self.rendering_params.gamma_ratios,
            grayscale_enhanced_contrast: self.rendering_params.grayscale_enhanced_contrast,
            subpixel_enhanced_contrast: self.rendering_params.subpixel_enhanced_contrast,
            is_bgr: self.is_bgr as u32,
            _pad: 0,
        };

        let globals = GlobalParams {
            viewport_size: [
                self.surface_config.width as f32,
                self.surface_config.height as f32,
            ],
            premultiplied_alpha: if self.surface_config.alpha_mode
                == wgpu::CompositeAlphaMode::PreMultiplied
            {
                1
            } else {
                0
            },
            pad: 0,
        };

        let path_globals = GlobalParams {
            premultiplied_alpha: 0,
            ..globals
        };

        {
            let resources = self.resources();
            resources.queue.write_buffer(
                &resources.globals_buffer,
                0,
                bytemuck::bytes_of(&globals),
            );
            resources.queue.write_buffer(
                &resources.globals_buffer,
                self.path_globals_offset,
                bytemuck::bytes_of(&path_globals),
            );
            resources.queue.write_buffer(
                &resources.globals_buffer,
                self.gamma_offset,
                bytemuck::bytes_of(&gamma_params),
            );
        }

        // Upload this frame's content-mask chains. The arena is indexed by every primitive's
        // `mask_chain` field; it must be in place before the render pass records any draws.
        {
            let fingerprint = scene.mask_chains_fingerprint();
            let uploaded = (fingerprint, scene.mask_chains.len());
            let resources = self.resources_mut();
            if resources.content_mask_uploaded != Some(uploaded) {
                if !scene.mask_chains.is_empty() {
                    let data = unsafe { Self::instance_bytes(&scene.mask_chains) };
                    resources
                        .queue
                        .write_buffer(&resources.content_mask_buffer, 0, data);
                }
                resources.content_mask_uploaded = Some(uploaded);
            }
        }

        if !scene.gradient_stops.is_empty() {
            let resources = self.resources();
            let buffer = resources.gradient_stops_buffer.as_ref().unwrap();
            let data = unsafe { Self::instance_bytes(&scene.gradient_stops) };
            resources.queue.write_buffer(buffer, 0, data);
        }

        // Create viewport bounds for frustum culling (in ScaledPixels, which are device pixels)
        let viewport_bounds = Bounds {
            origin: Point {
                x: ScaledPixels(0.0),
                y: ScaledPixels(0.0),
            },
            size: Size {
                width: ScaledPixels(self.surface_config.width as f32),
                height: ScaledPixels(self.surface_config.height as f32),
            },
        };

        loop {
            let mut instance_offset: u64 = 0;
            // Reset the blur-params bump cursor each (re)render of the scene. Spill buffers are
            // retained across frames so a filter-heavy scene does not reallocate them every
            // frame; they are still referenced only by bind groups from the current frame.
            self.blur_params_slot.set(0);
            collect_frame_stats! { self.draw_call_count.set(0); }
            // An overflow restarts the whole scene; reset the per-batch counters too, otherwise
            // the aborted attempt's counts are added again on the retry.
            collect_frame_stats! { self.frame_stats = FrameDrawStats::default(); }
            let mut overflow = false;

            let mut encoder =
                self.resources()
                    .device
                    .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                        label: Some("main_encoder"),
                    });

            // Backdrop filters sample already-painted pixels. Without a backdrop, composite
            // directly into the swapchain, including when isolated content groups are present.
            let scene_color_view = if use_offscreen {
                Some(
                    self.resources()
                        .scene_color_view
                        .as_ref()
                        .expect("scene_color_view allocated by ensure_scene_color")
                        .clone(),
                )
            } else {
                None
            };
            // The active render target. While inside a content-filter (`filter`) group it points
            // at a group texture so the group renders in isolation.
            let mut current_target = match &scene_color_view {
                Some(view) => view.clone(),
                None => frame_view.clone(),
            };
            // The texture behind `current_target`, needed for copy-based color composites.
            let mut current_texture = match &scene_color_view {
                Some(_) => self
                    .resources()
                    .scene_color_texture
                    .as_ref()
                    .expect("scene_color_texture allocated by ensure_scene_color")
                    .clone(),
                None => frame.texture.clone(),
            };
            // Isolated content groups may still run when the root is the swapchain image.
            let group_views = self.resources().group_views[..required_groups].to_vec();
            let group_textures = self.resources().group_textures[..required_groups].to_vec();
            // (boundary, parent target + texture to composite back into, whether isolated).
            let mut filter_stack: Vec<(
                FilterBoundary,
                wgpu::TextureView,
                wgpu::Texture,
                bool,
            )> = Vec::new();

            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("main_pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &current_target,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                            store: wgpu::StoreOp::Store,
                        },
                        depth_slice: None,
                    })],
                    depth_stencil_attachment: None,
                    ..Default::default()
                });

                for batch in scene.batches() {
                    // Counted here instead of a separate `batches().count()` pass.
                    collect_frame_stats! { self.frame_stats.total_batches += 1; }
                    let ok = match batch {
                        PrimitiveBatch::Quads { range, smoothed } => {
                            let quads = &scene.quads[range];
                            let visible_quads = visible_transformed_items(quads, &viewport_bounds, |q| {
                                (q.bounds, &q.transformation)
                            });
                            collect_frame_stats! { self.frame_stats.quads += visible_quads.len(); }
                            if !visible_quads.is_empty() {
                                self.draw_quads(&visible_quads, smoothed, &mut instance_offset, &mut pass)
                            } else {
                                true
                            }
                        }
                        PrimitiveBatch::Shadows { range, smoothed } => {
                            let shadows = &scene.shadows[range];
                            let visible_shadows =
                                visible_items(shadows, &viewport_bounds, |s| s.bounds);
                            collect_frame_stats! { self.frame_stats.shadows += visible_shadows.len(); }
                            if !visible_shadows.is_empty() {
                                self.draw_shadows(&visible_shadows, smoothed, &mut instance_offset, &mut pass)
                            } else {
                                true
                            }
                        }
                        PrimitiveBatch::Paths(range) => {
                            let paths = &scene.paths[range];
                            let visible_paths =
                                visible_items(paths, &viewport_bounds, |p| p.bounds);
                            collect_frame_stats! { self.frame_stats.paths += visible_paths.len(); }
                            if visible_paths.is_empty() {
                                continue;
                            }

                            drop(pass);

                            // Cull the batch for real: previously `paths` was passed here and
                            // to the sprite pass below, so off-viewport paths were still
                            // rasterized despite `visible_paths` being computed.
                            let target = PathTarget::for_paths([self.surface_config.width, self.surface_config.height], &visible_paths);
                            let did_draw = self.draw_paths_to_intermediate(
                                &mut encoder,
                                &visible_paths,
                                target,
                                &mut instance_offset,
                            );

                            pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                                label: Some("main_pass_continued"),
                                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                                    view: &current_target,
                                    resolve_target: None,
                                    ops: wgpu::Operations {
                                        load: wgpu::LoadOp::Load,
                                        store: wgpu::StoreOp::Store,
                                    },
                                    depth_slice: None,
                                })],
                                depth_stencil_attachment: None,
                                ..Default::default()
                            });

                            if did_draw {
                                self.draw_paths_from_intermediate(
                                    &visible_paths,
                                    target,
                                    &mut instance_offset,
                                    &mut pass,
                                )
                            } else {
                                false
                            }
                        }
                        PrimitiveBatch::Underlines(range) => {
                            let underlines = &scene.underlines[range];
                            let visible_underlines =
                                visible_transformed_items(underlines, &viewport_bounds, |u| {
                                    (u.bounds, &u.transformation)
                                });
                            collect_frame_stats! { self.frame_stats.underlines += visible_underlines.len(); }
                            if !visible_underlines.is_empty() {
                                self.draw_underlines(&visible_underlines, &mut instance_offset, &mut pass)
                            } else {
                                true
                            }
                        }
                        PrimitiveBatch::MonochromeSprites { texture_id, range } => {
                            let sprites = &scene.monochrome_sprites[range];
                            let visible_sprites =
                                visible_transformed_items(sprites, &viewport_bounds, |s| {
                                    (s.bounds, &s.transformation)
                                });
                            collect_frame_stats! { self.frame_stats.monochrome_sprites += visible_sprites.len(); }
                            if !visible_sprites.is_empty() {
                                self.draw_monochrome_sprites(&visible_sprites, texture_id, &mut instance_offset, &mut pass)
                            } else {
                                true
                            }
                        }
                        PrimitiveBatch::SubpixelSprites { texture_id, range } => {
                            let sprites = &scene.subpixel_sprites[range];
                            let visible_sprites =
                                visible_transformed_items(sprites, &viewport_bounds, |s| {
                                    (s.bounds, &s.transformation)
                                });
                            collect_frame_stats! { self.frame_stats.subpixel_sprites += visible_sprites.len(); }
                            if !visible_sprites.is_empty() {
                                self.draw_subpixel_sprites(&visible_sprites, texture_id, &mut instance_offset, &mut pass)
                            } else {
                                true
                            }
                        }
                        PrimitiveBatch::PolychromeSprites { texture_id, range, smoothed } => {
                            let sprites = &scene.polychrome_sprites[range];
                            let visible_sprites =
                                visible_transformed_items(sprites, &viewport_bounds, |s| {
                                    (s.bounds, &s.transformation)
                                });
                            collect_frame_stats! { self.frame_stats.polychrome_sprites += visible_sprites.len(); }
                            if !visible_sprites.is_empty() {
                                self.draw_polychrome_sprites(&visible_sprites, texture_id, smoothed, &mut instance_offset, &mut pass)
                            } else {
                                true
                            }
                        }
                        PrimitiveBatch::Surfaces(range) => {
                            let surfaces = &scene.surfaces[range];
                            let visible_surfaces =
                                visible_items(surfaces, &viewport_bounds, |s| s.bounds);
                            collect_frame_stats! { self.frame_stats.surfaces += visible_surfaces.len(); }
                            if !visible_surfaces.is_empty() {
                                self.draw_surfaces(&visible_surfaces, &mut pass)
                            } else {
                                true
                            }
                        }
                        PrimitiveBatch::BackdropFilters(range) => {
                            let filters = &scene.backdrop_filters[range];
                            let visible_filters =
                                visible_items(filters, &viewport_bounds, |f| f.bounds);
                            collect_frame_stats! { self.frame_stats.backdrop_filters += visible_filters.len(); }
                            if !visible_filters.is_empty() {
                                // Interrupt the current pass, blur the content painted so far behind
                                // each backdrop's rounded rect, then resume drawing on top.
                                drop(pass);
                                for filter in visible_filters.iter() {
                                    self.draw_backdrop_filter(
                                        &mut encoder,
                                        filter,
                                        &current_target,
                                        &current_texture,
                                    );
                                }
                                pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                                    label: Some("main_pass_continued"),
                                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                                        view: &current_target,
                                        resolve_target: None,
                                        ops: wgpu::Operations {
                                            load: wgpu::LoadOp::Load,
                                            store: wgpu::StoreOp::Store,
                                        },
                                        depth_slice: None,
                                    })],
                                    depth_stencil_attachment: None,
                                    ..Default::default()
                                });
                            }
                            true
                        }
                        PrimitiveBatch::FilterBoundary(ix) => {
                            collect_frame_stats! { self.frame_stats.filter_boundaries += 1; }
                            let boundary = scene.filter_boundaries[ix].clone();
                            if boundary.is_start {
                                // Each isolated nesting level uses its own group texture from the
                                // pool (indexed by current isolation depth). Beyond the pool size
                                // (hgpui::MAX_FILTER_GROUP_DEPTH) deeper filters render inline without isolation
                                // rather than corrupting an outer group.
                                let depth = filter_stack.iter().filter(|entry| entry.3).count();
                                if depth < group_views.len() {
                                    drop(pass);
                                    let parent = current_target.clone();
                                    let parent_texture = current_texture.clone();
                                    current_target = group_views[depth].clone();
                                    current_texture = group_textures[depth].clone();
                                    filter_stack.push((boundary, parent, parent_texture, true));
                                    pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                                        label: Some("filter_group"),
                                        color_attachments: &[Some(
                                            wgpu::RenderPassColorAttachment {
                                                view: &current_target,
                                                resolve_target: None,
                                                ops: wgpu::Operations {
                                                    load: wgpu::LoadOp::Clear(
                                                        wgpu::Color::TRANSPARENT,
                                                    ),
                                                    store: wgpu::StoreOp::Store,
                                                },
                                                depth_slice: None,
                                            },
                                        )],
                                        depth_stencil_attachment: None,
                                        ..Default::default()
                                    });
                                } else {
                                    filter_stack.push((
                                        boundary,
                                        current_target.clone(),
                                        current_texture.clone(),
                                        false,
                                    ));
                                }
                            } else if let Some((boundary, parent, parent_texture, isolated)) =
                                filter_stack.pop()
                            {
                                if isolated {
                                    drop(pass);
                                    let corner_radii = [
                                        boundary.corner_radii.top_left.0,
                                        boundary.corner_radii.top_right.0,
                                        boundary.corner_radii.bottom_right.0,
                                        boundary.corner_radii.bottom_left.0,
                                    ];
                                    if boundary.clip_group {
                                        self.clip_composite(
                                            &mut encoder,
                                            &current_target,
                                            &parent,
                                            boundary.bounds,
                                            corner_radii,
                                            boundary.opacity,
                                        );
                                    } else {
                                        self.blur_and_composite(
                                            &mut encoder,
                                            &current_target,
                                            &parent,
                                            boundary.bounds,
                                            boundary.content_mask,
                                            boundary.mask_chain,
                                            corner_radii,
                                            &boundary.filters,
                                            boundary.opacity,
                                            false,
                                        );
                                    }
                                    current_target = parent;
                                    current_texture = parent_texture;
                                    pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                                        label: Some("main_pass_continued"),
                                        color_attachments: &[Some(
                                            wgpu::RenderPassColorAttachment {
                                                view: &current_target,
                                                resolve_target: None,
                                                ops: wgpu::Operations {
                                                    load: wgpu::LoadOp::Load,
                                                    store: wgpu::StoreOp::Store,
                                                },
                                                depth_slice: None,
                                            },
                                        )],
                                        depth_stencil_attachment: None,
                                        ..Default::default()
                                    });
                                }
                            }
                            true
                        }
                    };
                    if !ok {
                        overflow = true;
                        break;
                    }
                }
            }

            if overflow {
                drop(encoder);
                if self.instance_buffer_capacity >= self.max_buffer_size {
                    log::error!(
                        "instance buffer size grew too large: {}",
                        self.instance_buffer_capacity
                    );
                    // The encoder was dropped without submitting, so this frame contains no
                    // rendered content. Presenting it would show a stale/cleared swapchain
                    // image while reporting success (and suppressing the caller's retry).
                    // Drop the acquired frame and report failure instead.
                    drop(frame);
                    return false;
                }
                self.grow_instance_buffer();
                continue;
            }

            collect_frame_stats! { self.frame_stats.total_draw_calls = self.draw_call_count.get(); }

            // Present the offscreen scene by copying it into the swapchain texture. Skipped when
            // rendering went straight to the swapchain (no filters this frame).
            if let Some(scene_color_view) = &scene_color_view {
                self.blit_to_frame(&mut encoder, scene_color_view, &frame_view);
            }

            self.resources()
                .queue
                .submit(std::iter::once(encoder.finish()));
            frame.present();
            return true;
        }
    }

    fn draw_quads(
        &self,
        quads: &[Quad<GpuBackground>],
        smoothed: bool,
        instance_offset: &mut u64,
        pass: &mut wgpu::RenderPass<'_>,
    ) -> bool {
        let data = unsafe { Self::instance_bytes(quads) };
        let resources = self.resources();
        let pipeline = if smoothed {
            &resources.pipelines.smoothed_quads
        } else {
            &resources.pipelines.quads
        };
        self.draw_instances(
            data,
            quads.len() as u32,
            pipeline,
            &resources.gradient_globals_bind_group,
            instance_offset,
            pass,
        )
    }

    fn draw_shadows(
        &self,
        shadows: &[Shadow<GpuBackground>],
        smoothed: bool,
        instance_offset: &mut u64,
        pass: &mut wgpu::RenderPass<'_>,
    ) -> bool {
        let data = unsafe { Self::instance_bytes(shadows) };
        let resources = self.resources();
        let pipeline = if smoothed {
            &resources.pipelines.smoothed_shadows
        } else {
            &resources.pipelines.shadows
        };
        self.draw_instances(
            data,
            shadows.len() as u32,
            pipeline,
            &resources.gradient_globals_bind_group,
            instance_offset,
            pass,
        )
    }

    fn draw_underlines(
        &self,
        underlines: &[Underline],
        instance_offset: &mut u64,
        pass: &mut wgpu::RenderPass<'_>,
    ) -> bool {
        let data = unsafe { Self::instance_bytes(underlines) };
        let resources = self.resources();
        self.draw_instances(
            data,
            underlines.len() as u32,
            &resources.pipelines.underlines,
            &resources.globals_bind_group,
            instance_offset,
            pass,
        )
    }

    fn draw_monochrome_sprites(
        &self,
        sprites: &[MonochromeSprite],
        texture_id: AtlasTextureId,
        instance_offset: &mut u64,
        pass: &mut wgpu::RenderPass<'_>,
    ) -> bool {
        let tex_info = self.atlas.get_texture_info(texture_id);
        let data = unsafe { Self::instance_bytes(sprites) };
        self.draw_instances_with_texture(data, sprites.len() as u32, &tex_info.view, &self.resources().pipelines.mono_sprites, instance_offset, pass)
    }

    fn draw_subpixel_sprites(
        &self,
        sprites: &[SubpixelSprite],
        texture_id: AtlasTextureId,
        instance_offset: &mut u64,
        pass: &mut wgpu::RenderPass<'_>,
    ) -> bool {
        let tex_info = self.atlas.get_texture_info(texture_id);
        let resources = self.resources();
        let pipeline = resources
            .pipelines
            .subpixel_sprites
            .as_ref()
            .unwrap_or(&resources.pipelines.mono_sprites);
        let data = unsafe { Self::instance_bytes(sprites) };
        self.draw_instances_with_texture(data, sprites.len() as u32, &tex_info.view, pipeline, instance_offset, pass)
    }

    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    fn draw_surfaces(&self, surfaces: &[PaintSurface], pass: &mut wgpu::RenderPass<'_>) -> bool {
        let resources = self.resources();
        for surface in surfaces {
            let Some(wgpu_texture) = surface.texture.downcast_ref::<wgpu::Texture>() else {
                continue;
            };

            let texture_view = wgpu_texture.create_view(&wgpu::TextureViewDescriptor::default());

            let params = SurfaceParams {
                bounds: surface.bounds.into(),
                content_mask: surface.content_mask.into(),
                color_format: 0,
                opacity: 1.0,
                padding0: 0,
                padding1: 0,
                padding2: 0,
                padding3: 0,
                padding4: 0,
                padding5: 0,
            };

            // All `Queue::write_buffer` calls are applied before the command buffer is
            // submitted, so the previous shared buffer (written at offset 0 for every surface)
            // made every draw in this pass read the *last* surface's params. Allocate a tiny
            // uniform buffer per surface instead; surfaces are rare (embedded platform views),
            // so the per-frame allocation is negligible.
            let uniform_buffer = resources.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("surface_uniform_buffer"),
                size: std::mem::size_of::<SurfaceParams>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            resources
                .queue
                .write_buffer(&uniform_buffer, 0, bytemuck::bytes_of(&params));

            let bind_group = resources
                .device
                .create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("surface_bind_group"),
                    layout: &resources.bind_group_layouts.surfaces,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: uniform_buffer.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(&texture_view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::TextureView(&texture_view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 3,
                            resource: wgpu::BindingResource::Sampler(&resources.surface_sampler),
                        },
                    ],
                });

            pass.set_pipeline(&resources.pipelines.surfaces);
            pass.set_bind_group(0, &resources.globals_bind_group, &[]);
            pass.set_bind_group(1, &bind_group, &[]);
            pass.draw(0..interface::SURFACES.fixed_draw().unwrap().1, 0..1);
            collect_frame_stats! { self.draw_call_count.set(self.draw_call_count.get() + 1); }
        }
        true
    }

    #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
    fn draw_surfaces(&self, _surfaces: &[PaintSurface], _pass: &mut wgpu::RenderPass<'_>) -> bool {
        true
    }

    /// Build a bind group for a blur pass. Writes `params` into the next slot of the shared
    /// `blur_params_buffer` (no per-pass allocation) and references that slot, the source texture,
    /// and the filtering sampler. Distinct per-pass offsets keep `write_buffer`'s
    /// last-write-at-submit semantics from clobbering earlier passes within a frame.
    ///
    /// A frame that needs more than [`BLUR_PARAMS_SLOTS`] passes spills into an additional
    /// buffer; reusing a slot would rewrite parameters that already-recorded passes still read
    /// when the command buffer executes.
    fn make_blur_bind_group(
        &self,
        params: BlurParams,
        source: &wgpu::TextureView,
    ) -> wgpu::BindGroup {
        let resources = self.resources();
        let pass_index = self.blur_params_slot.get();
        self.blur_params_slot.set(pass_index + 1);
        let buffer_index = (pass_index / BLUR_PARAMS_SLOTS) as usize;
        let slot = pass_index % BLUR_PARAMS_SLOTS;
        let offset = slot * self.blur_params_stride;

        let params_buffer = if buffer_index == 0 {
            blur_uniform_buffer(
                &resources.blur_params_buffer,
                &resources.device,
                self.blur_params_stride,
            ).clone()
        } else {
            let mut extra = resources.blur_params_extra.borrow_mut();
            if extra.len() < buffer_index {
                if !self.blur_params_overflow_warned.get() {
                    warn!(
                        "A frame uses more than {} blur-parameter slots; allocating spill \
                         buffers so earlier passes keep their parameters.",
                        BLUR_PARAMS_SLOTS
                    );
                    self.blur_params_overflow_warned.set(true);
                }
                while extra.len() < buffer_index {
                    extra.push(resources.device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some("blur_params_buffer_spill"),
                        size: self.blur_params_stride * BLUR_PARAMS_SLOTS,
                        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                        mapped_at_creation: false,
                    }));
                }
            }
            extra[buffer_index - 1].clone()
        };

        resources
            .queue
            .write_buffer(&params_buffer, offset, bytemuck::bytes_of(&params));
        resources
            .device
            .create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("blur_bind_group"),
                layout: &resources.bind_group_layouts.blur,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                            buffer: &params_buffer,
                            offset,
                            size: NonZeroU64::new(std::mem::size_of::<BlurParams>() as u64),
                        }),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(source),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::Sampler(&resources.surface_sampler),
                    },
                ],
            })
    }

    /// Run a full-screen (3-vertex) blur pass that overwrites `target` by sampling `source`.
    /// `scissor` (x, y, w, h, in `target` pixels) limits fragment work to the region that
    /// actually feeds the composite — the element bounds dilated by the kernel radius.
    fn run_blur_pass(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        label: &str,
        pipeline: &wgpu::RenderPipeline,
        target: &wgpu::TextureView,
        source: &wgpu::TextureView,
        params: BlurParams,
        scissor: [u32; 4],
    ) {
        let bind_group = self.make_blur_bind_group(params, source);
        let resources = self.resources();
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some(label),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            })],
            depth_stencil_attachment: None,
            ..Default::default()
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &resources.globals_bind_group, &[]);
        pass.set_bind_group(1, &bind_group, &[]);
        pass.set_scissor_rect(scissor[0], scissor[1], scissor[2], scissor[3]);
        pass.draw(0..interface::BLUR.fixed_draw().unwrap().1, 0..1);
    }

    /// Composites an isolated clip-group target into its parent, applying the rounded-rect
    /// coverage once. No blur passes run.
    fn clip_composite(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        source: &wgpu::TextureView,
        target: &wgpu::TextureView,
        bounds: Bounds<ScaledPixels>,
        corner_radii: [f32; 4],
        opacity: f32,
    ) {
        // Deliberately a full-surface content mask with no ancestor mask chain: a clip group's
        // subtree is rendered into `source` while the ancestor masks are still active
        // (`with_clip_group` sets `mask_chain: 0` and leaves the group's rounded clip to this
        // composite), so its pixels are already clipped. Re-applying the ancestor mask here
        // would compound antialiasing at the edges.
        let full_content_mask = Bounds {
            origin: Point {
                x: ScaledPixels(0.0),
                y: ScaledPixels(0.0),
            },
            size: Size {
                width: ScaledPixels(self.surface_config.width as f32),
                height: ScaledPixels(self.surface_config.height as f32),
            },
        };
        let params = BlurParams {
            bounds: bounds.into(),
            content_mask: full_content_mask.into(),
            content_mask_radii: [0.0; 4],
            mask_chain: 0,
            corner_radii,
            opacity,
            clip_rounded: 1.0,
            ..Default::default()
        };
        let bind_group = self.make_blur_bind_group(params, source);
        let resources = self.resources();
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("clip_composite"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            })],
            depth_stencil_attachment: None,
            ..Default::default()
        });
        pass.set_pipeline(&resources.pipelines.blur_composite);
        pass.set_bind_group(0, &resources.globals_bind_group, &[]);
        pass.set_bind_group(1, &bind_group, &[]);
        pass.draw(0..interface::BLUR_COMPOSITE.fixed_draw().unwrap().1, 0..1);
    }

    /// Apply `filters` to `source` and composite the result into `target`, clipped to
    /// `bounds`/`corner_radii`/`content_mask` and modulated by `opacity`. Shared by the backdrop
    /// and content-filter paths. Blur chains use the half-resolution ping/pong textures as
    /// scratch; color-only chains composite the source directly.
    #[allow(clippy::too_many_arguments)]
    fn blur_and_composite(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        source: &wgpu::TextureView,
        target: &wgpu::TextureView,
        bounds: Bounds<ScaledPixels>,
        content_mask: ContentMask<ScaledPixels>,
        mask_chain: u32,
        corner_radii: [f32; 4],
        filters: &[ScaledFilter],
        opacity: f32,
        // Backdrop clips to the rounded rect; content (`filter`) bleeds past its bounds.
        clip_rounded: bool,
    ) {
        let blur_radius = combined_blur_radius(filters);
        let color_filter = color_filter_matrix(filters);
        // Sigma is halved because the blur runs at half resolution.
        let sigma = (blur_radius * 0.5).max(0.0);
        if sigma <= 0.0 {
            if let Some(color_filter) = color_filter {
                self.filter_composite(
                    encoder,
                    source,
                    target,
                    bounds,
                    content_mask,
                    mask_chain,
                    corner_radii,
                    Some(color_filter),
                    opacity,
                    clip_rounded,
                );
            }
            return;
        }
        let full_w = self.surface_config.width;
        let full_h = self.surface_config.height;
        let Some(plan) = blur_pass_plan(bounds, blur_radius, clip_rounded, full_w, full_h) else {
            return;
        };
        let blur_width = (full_w / 2).max(1) as f32;
        let blur_height = (full_h / 2).max(1) as f32;

        // Owned handles so the passes below don't borrow `self`.
        let (ping, pong) = {
            let resources = self.resources();
            match (
                resources.blur_ping_view.as_ref(),
                resources.blur_pong_view.as_ref(),
            ) {
                (Some(ping), Some(pong)) => (ping.clone(), pong.clone()),
                _ => return,
            }
        };

        // Downsample source -> ping, then separable gaussian ping -> pong -> ping.
        self.run_blur_pass(
            encoder,
            "blur_downsample",
            &self.resources().pipelines.blur_downsample,
            &ping,
            source,
            BlurParams {
                downsample: 1.0,
                // The element's box: this pass mirrors the taps that leave it back inside,
                // rather than letting them read the transparent surround (see `mirror_into_rect`).
                bounds: bounds.into(),
                ..Default::default()
            },
            plan.downsample,
        );
        self.run_blur_pass(
            encoder,
            "blur_horizontal",
            &self.resources().pipelines.blur,
            &pong,
            &ping,
            BlurParams {
                direction: [1.0 / blur_width, 0.0],
                sigma: plan.sigma,
                tap_count: plan.tap_count,
                tap_step: plan.tap_step,
                ..Default::default()
            },
            plan.horizontal,
        );
        self.run_blur_pass(
            encoder,
            "blur_vertical",
            &self.resources().pipelines.blur,
            &ping,
            &pong,
            BlurParams {
                direction: [0.0, 1.0 / blur_height],
                sigma: plan.sigma,
                tap_count: plan.tap_count,
                tap_step: plan.tap_step,
                ..Default::default()
            },
            plan.vertical,
        );

        // The plan preserves the original backdrop box / expanded content-blur geometry.
        self.filter_composite(
            encoder,
            &ping,
            target,
            plan.composite_bounds,
            content_mask,
            mask_chain,
            corner_radii,
            color_filter,
            opacity,
            clip_rounded,
        );
    }

    /// Composite one filtered sample into `target`, applying the folded color matrix (when
    /// present) and the content/rounded-rect coverage. Used by color-only chains and as the
    /// final pass of blur chains.
    #[allow(clippy::too_many_arguments)]
    fn filter_composite(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        source: &wgpu::TextureView,
        target: &wgpu::TextureView,
        bounds: Bounds<ScaledPixels>,
        content_mask: ContentMask<ScaledPixels>,
        mask_chain: u32,
        corner_radii: [f32; 4],
        color_filter: Option<ColorFilterMatrix>,
        opacity: f32,
        clip_rounded: bool,
    ) {
        let matrix = color_filter.unwrap_or_default();
        let params = BlurParams {
            bounds: bounds.into(),
            content_mask: content_mask.bounds.into(),
            content_mask_radii: [
                content_mask.corner_radii.top_left.0,
                content_mask.corner_radii.top_right.0,
                content_mask.corner_radii.bottom_right.0,
                content_mask.corner_radii.bottom_left.0,
            ],
            mask_chain,
            corner_radii,
            opacity,
            clip_rounded: if clip_rounded { 1.0 } else { 0.0 },
            color_matrix_row0: matrix.rows[0],
            color_matrix_row1: matrix.rows[1],
            color_matrix_row2: matrix.rows[2],
            color_matrix_row3: matrix.rows[3],
            color_offset: matrix.offset,
            color_filter: if color_filter.is_some() { 1.0 } else { 0.0 },
            ..Default::default()
        };
        let bind_group = self.make_blur_bind_group(params, source);
        let resources = self.resources();
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("filter_composite"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            })],
            depth_stencil_attachment: None,
            ..Default::default()
        });
        pass.set_pipeline(&resources.pipelines.blur_composite);
        pass.set_bind_group(0, &resources.globals_bind_group, &[]);
        pass.set_bind_group(1, &bind_group, &[]);
        pass.draw(0..interface::BLUR_COMPOSITE.fixed_draw().unwrap().1, 0..1);
    }

    /// Filter the content painted so far behind `filter.bounds` and composite it back.
    fn draw_backdrop_filter(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        filter: &BackdropFilter,
        scene_color_view: &wgpu::TextureView,
        scene_color_texture: &wgpu::Texture,
    ) {
        let blur_radius = combined_blur_radius(&filter.filters);
        if blur_radius <= 0.0 {
            // Color-only backdrop: snapshot the element's box first, because the source and
            // destination are the same render target.
            let Some(color_filter) = color_filter_matrix(&filter.filters) else {
                return;
            };
            let width = self.surface_config.width;
            let height = self.surface_config.height;
            let Some([x, y, copy_width, copy_height]) =
                filter_copy_region(filter.bounds, width, height)
            else {
                return;
            };
            let (scratch_texture, scratch_view) = {
                let resources = self.resources();
                match (
                    resources.filter_scratch_texture.as_ref(),
                    resources.filter_scratch_view.as_ref(),
                ) {
                    (Some(texture), Some(view)) => (texture.clone(), view.clone()),
                    _ => return,
                }
            };
            encoder.copy_texture_to_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: scene_color_texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d { x, y, z: 0 },
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyTextureInfo {
                    texture: &scratch_texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d { x, y, z: 0 },
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::Extent3d {
                    width: copy_width,
                    height: copy_height,
                    depth_or_array_layers: 1,
                },
            );
            self.filter_composite(
                encoder,
                &scratch_view,
                scene_color_view,
                filter.bounds,
                filter.content_mask,
                filter.mask_chain,
                [
                    filter.corner_radii.top_left.0,
                    filter.corner_radii.top_right.0,
                    filter.corner_radii.bottom_right.0,
                    filter.corner_radii.bottom_left.0,
                ],
                Some(color_filter),
                filter.opacity,
                true,
            );
            return;
        }

        self.blur_and_composite(
            encoder,
            scene_color_view,
            scene_color_view,
            filter.bounds,
            filter.content_mask,
            filter.mask_chain,
            [
                filter.corner_radii.top_left.0,
                filter.corner_radii.top_right.0,
                filter.corner_radii.bottom_right.0,
                filter.corner_radii.bottom_left.0,
            ],
            &filter.filters,
            filter.opacity,
            true,
        );
    }

    /// Copy the offscreen scene texture into the swapchain texture.
    fn blit_to_frame(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        source: &wgpu::TextureView,
        frame_view: &wgpu::TextureView,
    ) {
        let bind_group = self.make_blur_bind_group(BlurParams::default(), source);
        let resources = self.resources();
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("scene_blit"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: frame_view,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            })],
            depth_stencil_attachment: None,
            ..Default::default()
        });
        pass.set_pipeline(&resources.pipelines.blur_downsample);
        pass.set_bind_group(0, &resources.globals_bind_group, &[]);
        pass.set_bind_group(1, &bind_group, &[]);
        pass.draw(0..interface::BLUR_DOWNSAMPLE.fixed_draw().unwrap().1, 0..1);
    }

    fn draw_polychrome_sprites(
        &self,
        sprites: &[PolychromeSprite],
        texture_id: AtlasTextureId,
        smoothed: bool,
        instance_offset: &mut u64,
        pass: &mut wgpu::RenderPass<'_>,
    ) -> bool {
        let tex_info = self.atlas.get_texture_info(texture_id);
        let data = unsafe { Self::instance_bytes(sprites) };
        let pipeline = if smoothed {
            &self.resources().pipelines.smoothed_poly_sprites
        } else {
            &self.resources().pipelines.poly_sprites
        };
        self.draw_instances_with_texture(data, sprites.len() as u32, &tex_info.view, pipeline, instance_offset, pass)
    }

    fn draw_instances(
        &self,
        data: &[u8],
        instance_count: u32,
        pipeline: &wgpu::RenderPipeline,
        globals_bind_group: &wgpu::BindGroup,
        instance_offset: &mut u64,
        pass: &mut wgpu::RenderPass<'_>,
    ) -> bool {
        if instance_count == 0 {
            return true;
        }
        let Some((offset, size)) = self.write_to_instance_buffer(instance_offset, data) else {
            return false;
        };
        let resources = self.resources();
        let bind_group = resources
            .device
            .create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &resources.bind_group_layouts.instances,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.instance_binding(offset, size),
                }],
            });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, globals_bind_group, &[]);
        pass.set_bind_group(1, &bind_group, &[]);
        pass.draw(0..4, 0..instance_count);
        // One batched draw call regardless of instance count.
        collect_frame_stats! { self.draw_call_count.set(self.draw_call_count.get() + 1); }
        true
    }

    fn draw_instances_with_texture(
        &self,
        data: &[u8],
        instance_count: u32,
        texture_view: &wgpu::TextureView,
        pipeline: &wgpu::RenderPipeline,
        instance_offset: &mut u64,
        pass: &mut wgpu::RenderPass<'_>,
    ) -> bool {
        if instance_count == 0 {
            return true;
        }
        let Some((offset, size)) = self.write_to_instance_buffer(instance_offset, data) else {
            return false;
        };
        let resources = self.resources();
        let bind_group = resources
            .device
            .create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &resources.bind_group_layouts.instances_with_texture,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: self.instance_binding(offset, size),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(texture_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::Sampler(&resources.atlas_sampler),
                    },
                ],
            });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &resources.globals_bind_group, &[]);
        pass.set_bind_group(1, &bind_group, &[]);
        pass.draw(0..4, 0..instance_count);
        collect_frame_stats! { self.draw_call_count.set(self.draw_call_count.get() + 1); }
        true
    }

    unsafe fn instance_bytes<T>(instances: &[T]) -> &[u8] {
        unsafe {
            std::slice::from_raw_parts(
                instances.as_ptr() as *const u8,
                std::mem::size_of_val(instances),
            )
        }
    }

    fn draw_paths_from_intermediate(
        &self,
        paths: &[Path<ScaledPixels, GpuBackground>],
        target: PathTarget,
        instance_offset: &mut u64,
        pass: &mut wgpu::RenderPass<'_>,
    ) -> bool {
        let first_path = &paths[0];
        let sprites: Vec<PathSprite> = if paths.last().map(|p| &p.order) == Some(&first_path.order)
        {
            paths
                .iter()
                .map(|p| target.sprite(p.clipped_bounds()))
                .collect()
        } else {
            let mut bounds = first_path.clipped_bounds();
            for path in paths.iter().skip(1) {
                bounds = bounds.union(&path.clipped_bounds());
            }
            vec![target.sprite(bounds)]
        };

        let resources = self.resources();
        let Some(path_targets) = resources.path_targets[target.slot()].get() else {
            return true;
        };

        let sprite_data = unsafe { Self::instance_bytes(&sprites) };
        self.draw_instances_with_texture(
            sprite_data,
            sprites.len() as u32,
            &path_targets.view,
            &resources.pipelines.paths,
            instance_offset,
            pass,
        )
    }

    fn draw_paths_to_intermediate(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        paths: &[Path<ScaledPixels, GpuBackground>],
        target: PathTarget,
        instance_offset: &mut u64,
    ) -> bool {
        let mut vertices = Vec::new();
        for path in paths {
            vertices.extend(path.vertices.iter().map(|vertex| target.vertex(path, vertex)));
        }

        if vertices.is_empty() {
            return true;
        }

        let vertex_data = unsafe { Self::instance_bytes(&vertices) };
        let Some((vertex_offset, vertex_size)) =
            self.write_to_instance_buffer(instance_offset, vertex_data)
        else {
            return false;
        };

        let resources = self.resources();
        let data_bind_group = resources
            .device
            .create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("path_rasterization_bind_group"),
                layout: &resources.bind_group_layouts.instances,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.instance_binding(vertex_offset, vertex_size),
                }],
            });

        let targets = self.path_targets(target);
        let (target_view, resolve_target) = if let Some((_, msaa_view)) = &targets.msaa {
            (msaa_view, Some(&targets.view))
        } else {
            (&targets.view, None)
        };

        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("path_rasterization_pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target_view,
                    resolve_target,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                ..Default::default()
            });

            pass.set_pipeline(&resources.pipelines.path_rasterization);
            pass.set_bind_group(0, &resources.path_globals_bind_group, &[]);
            pass.set_bind_group(1, &data_bind_group, &[]);
            pass.draw(0..vertices.len() as u32, 0..1);
            collect_frame_stats! { self.draw_call_count.set(self.draw_call_count.get() + 1); }
        }

        true
    }

    /// Grows the frame-wide arenas and rebinds the groups that reference either new buffer.
    fn ensure_scene_buffer_capacity(&mut self, mask_bytes: u64, gradient_bytes: u64) -> bool {
        let path_globals_offset = self.path_globals_offset;
        let gamma_offset = self.gamma_offset;

        let resources = self.resources_mut();
        let grow_masks = mask_bytes > resources.content_mask_capacity;
        let gradient_capacity = resources
            .gradient_stops_buffer
            .as_ref()
            .map_or(0, wgpu::Buffer::size);
        let grow_gradients = gradient_bytes > gradient_capacity;
        if !grow_masks && !grow_gradients {
            return true;
        }

        if grow_gradients {
            let limits = resources.device.limits();
            let limit = limits.max_buffer_size.min(limits.max_storage_buffer_binding_size);
            if gradient_bytes > limit {
                log::error!(
                    "gradient-stop arena requires {gradient_bytes} bytes, device supports {limit}"
                );
                return false;
            }
            let capacity = gradient_bytes.next_power_of_two().min(limit);
            resources.gradient_stops_buffer =
                Some(resources.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("gradient_stops_buffer"),
                    size: capacity,
                    usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }));
        }

        if grow_masks {
            let capacity = mask_bytes.next_power_of_two().max(64 * 48);
            log::info!("increased content-mask buffer size to {capacity}");
            resources.content_mask_buffer =
                resources.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("content_mask_buffer"),
                    size: capacity,
                    usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
            resources.content_mask_capacity = capacity;
            resources.content_mask_uploaded = None;
            resources.globals_bind_group = Self::create_globals_bind_group(
                &resources.device,
                &resources.bind_group_layouts.globals,
                &resources.globals_buffer,
                [0, gamma_offset],
                &resources.content_mask_buffer,
                None,
                "globals_bind_group",
            );
        }

        [resources.gradient_globals_bind_group, resources.path_globals_bind_group] =
            Self::create_gradient_globals_bind_groups(
                &resources.device,
                &resources.bind_group_layouts.gradient_globals,
                &resources.globals_buffer,
                [path_globals_offset, gamma_offset],
                &resources.content_mask_buffer,
                resources.gradient_stops_buffer.as_ref(),
            );
        true
    }

    fn grow_instance_buffer(&mut self) {
        let new_capacity = (self.instance_buffer_capacity * 2).min(self.max_buffer_size);
        log::info!("increased instance buffer size to {}", new_capacity);
        let resources = self.resources_mut();
        resources.instance_buffer = resources.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("instance_buffer"),
            size: new_capacity,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.instance_buffer_capacity = new_capacity;
    }

    fn write_to_instance_buffer(
        &self,
        instance_offset: &mut u64,
        data: &[u8],
    ) -> Option<(u64, NonZeroU64)> {
        let offset = (*instance_offset).next_multiple_of(self.storage_buffer_alignment);
        let size = (data.len() as u64).max(16);
        if offset + size > self.instance_buffer_capacity {
            return None;
        }
        let resources = self.resources();
        resources
            .queue
            .write_buffer(&resources.instance_buffer, offset, data);
        *instance_offset = offset + size;
        Some((offset, NonZeroU64::new(size).expect("size is at least 16")))
    }

    fn instance_binding(&self, offset: u64, size: NonZeroU64) -> wgpu::BindingResource<'_> {
        wgpu::BindingResource::Buffer(wgpu::BufferBinding {
            buffer: &self.resources().instance_buffer,
            offset,
            size: Some(size),
        })
    }

    /// Mark the surface as unconfigured so rendering is skipped until a new
    /// surface is provided via [`replace_surface`](Self::replace_surface).
    ///
    /// This does **not** drop the renderer — the device, queue, atlas, and
    /// pipelines stay alive.  Use this when the native window is destroyed
    /// (e.g. Android `TerminateWindow`) but you intend to re-create the
    /// surface later without losing cached atlas textures.
    pub fn unconfigure_surface(&mut self) {
        self.surface_configured = false;
        // Drop intermediate textures since they reference the old surface size.
        if let Some(res) = self.resources.as_mut() {
            res.invalidate_intermediate_textures();
        }
    }

    /// Replace the wgpu surface with a new one (e.g. after Android destroys
    /// and recreates the native window).  Keeps the device, queue, atlas, and
    /// all pipelines intact so cached `AtlasTextureId`s remain valid.
    ///
    /// The `instance` **must** be the same [`wgpu::Instance`] that was used to
    /// create the adapter and device (i.e. from the [`WgpuContext`]).  Using a
    /// different instance will cause a "Device does not exist" panic because
    /// the wgpu device is bound to its originating instance.
    pub fn replace_surface<W: HasWindowHandle>(
        &mut self,
        window: &W,
        config: WgpuSurfaceConfig,
        instance: &wgpu::Instance,
    ) -> anyhow::Result<()> {
        let window_handle = window
            .window_handle()
            .map_err(|e| anyhow::anyhow!("Failed to get window handle: {e}"))?;

        let surface = create_surface(instance, window_handle.as_raw())?;

        let (width, height) = clamp_surface_size(config.size, self.max_texture_size);
        warn_if_clamped(config.size, self.max_texture_size, width, height);

        let alpha_mode = if config.transparent {
            self.transparent_alpha_mode
        } else {
            self.opaque_alpha_mode
        };

        self.surface_config.width = width;
        self.surface_config.height = height;
        self.surface_config.alpha_mode = alpha_mode;
        if let Some(mode) = config.preferred_present_mode {
            self.surface_config.present_mode = mode;
        }

        {
            let res = self
                .resources
                .as_mut()
                .expect("GPU resources not available");
            // The old surface may still have swapchain images in flight; wait before replacing
            // it, matching the teardown policy in `update_drawable_size`.
            if let Err(e) = res.device.poll(wgpu::PollType::Wait {
                submission_index: None,
                timeout: None,
            }) {
                warn!("Failed to poll device while replacing surface: {e:?}");
            }
            surface.configure(&res.device, &self.surface_config);
            res.surface = surface;

            // Invalidate intermediate textures — they'll be recreated lazily.
            res.invalidate_intermediate_textures();
        }

        self.surface_configured = true;

        Ok(())
    }

    pub fn destroy(&mut self) {
        // Release surface-bound GPU resources eagerly so the underlying native
        // window can be destroyed before the renderer itself is dropped.
        self.resources.take();
    }

    /// Returns true if the GPU device was lost and recovery is needed.
    pub fn device_lost(&self) -> bool {
        self.device_lost.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Returns true if a redraw is needed because GPU state was cleared.
    /// Calling this method clears the flag.
    pub fn needs_redraw(&mut self) -> bool {
        std::mem::take(&mut self.needs_redraw)
    }

    /// Recovers from a lost GPU device by recreating the renderer with a new context.
    ///
    /// Call this after detecting `device_lost()` returns true.
    ///
    /// This method coordinates recovery across multiple windows:
    /// - The first window to call this will recreate the shared context
    /// - Subsequent windows will adopt the already-recovered context
    pub fn recover<W>(&mut self, window: &W) -> anyhow::Result<()>
    where
        W: HasWindowHandle + HasDisplayHandle + std::fmt::Debug + Send + Sync + Clone + 'static,
    {
        let gpu_context = self.context.as_ref().expect("recover requires gpu_context");

        // Check if another window already recovered the context
        let needs_new_context = gpu_context
            .borrow()
            .as_ref()
            .is_none_or(|ctx| ctx.device_lost());

        let window_handle = window
            .window_handle()
            .map_err(|e| anyhow::anyhow!("Failed to get window handle: {e}"))?;

        let surface = if needs_new_context {
            log::warn!("GPU device lost, recreating context...");

            // Drop old resources to release Arc<Device>/Arc<Queue> and GPU resources
            self.resources = None;
            *gpu_context.borrow_mut() = None;

            // Wait briefly for the GPU driver to stabilize, then try to
            // recreate the context without software renderers. If this fails
            // the caller should request another frame and retry — the real GPU
            // may need more time to come back (e.g. after suspend/resume).
            std::thread::sleep(std::time::Duration::from_millis(350));

            let instance = WgpuContext::instance(Box::new(window.clone()));
            let surface = create_surface(&instance, window_handle.as_raw())?;
            let new_context = WgpuContext::new_rejecting_software(
                instance,
                &surface,
                self.compositor_gpu,
                self.extra_requirements.as_ref(),
            )?;
            *gpu_context.borrow_mut() = Some(new_context);
            surface
        } else {
            let ctx_ref = gpu_context.borrow();
            let instance = &ctx_ref.as_ref().unwrap().instance;
            create_surface(instance, window_handle.as_raw())?
        };

        let config = WgpuSurfaceConfig {
            size: hgpui::Size {
                width: hgpui::DevicePixels(self.surface_config.width as i32),
                height: hgpui::DevicePixels(self.surface_config.height as i32),
            },
            transparent: self.surface_config.alpha_mode != wgpu::CompositeAlphaMode::Opaque,
            preferred_present_mode: Some(self.surface_config.present_mode),
        };
        let gpu_context = Rc::clone(gpu_context);
        let ctx_ref = gpu_context.borrow();
        let context = ctx_ref.as_ref().expect("context should exist");

        self.resources = None;
        self.atlas.handle_device_lost(context);

        let extra_reqs = self.extra_requirements.clone();
        *self = Self::new_internal(
            Some(gpu_context.clone()),
            context,
            surface,
            config,
            self.compositor_gpu,
            extra_reqs,
            self.atlas.clone(),
        )?;

        log::info!("GPU recovery complete");
        Ok(())
    }
}

fn create_surface(
    instance: &wgpu::Instance,
    raw_window_handle: raw_window_handle::RawWindowHandle,
) -> anyhow::Result<wgpu::Surface<'static>> {
    unsafe {
        instance
            .create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle {
                // Fall back to the display handle already provided via InstanceDescriptor::display.
                raw_display_handle: None,
                raw_window_handle,
            })
            .map_err(|e| anyhow::anyhow!("{e}"))
    }
}

struct RenderingParameters {
    path_sample_count: u32,
    gamma_ratios: [f32; 4],
    grayscale_enhanced_contrast: f32,
    subpixel_enhanced_contrast: f32,
}

impl RenderingParameters {
    fn new(adapter: &wgpu::Adapter, surface_format: wgpu::TextureFormat) -> Self {
        use std::env;

        let format_features = adapter.get_texture_format_features(surface_format);
        let path_sample_count = [4, 2, 1]
            .into_iter()
            .find(|&n| format_features.flags.sample_count_supported(n))
            .unwrap_or(1);

        let gamma = env::var("ZED_FONTS_GAMMA")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(1.8_f32)
            .clamp(1.0, 2.2);
        let gamma_ratios = get_gamma_correction_ratios(gamma);

        let grayscale_enhanced_contrast = env::var("ZED_FONTS_GRAYSCALE_ENHANCED_CONTRAST")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(1.0_f32)
            .max(0.0);

        let subpixel_enhanced_contrast = env::var("ZED_FONTS_SUBPIXEL_ENHANCED_CONTRAST")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(0.5_f32)
            .max(0.0);

        Self {
            path_sample_count,
            gamma_ratios,
            grayscale_enhanced_contrast,
            subpixel_enhanced_contrast,
        }
    }
}

#[cfg(test)]
mod path_layout_tests {
    use hgpui_render::abi::PathRasterizationVertex;
    use std::mem::{offset_of, size_of};

    /// The WGSL `PathRasterizationVertex` must see the same field offsets as the Rust
    /// `repr(C)` struct: 8 / 8 / 80 / 16 / 16 / 4 / 12 = 144 bytes. A drift here silently
    /// misreads the mask, the gradient box and the clip chain for every path vertex.
    #[test]
    fn path_rasterization_vertex_layout_matches_wgsl() {
        assert_eq!(size_of::<PathRasterizationVertex>(), 144);
        assert_eq!(offset_of!(PathRasterizationVertex, xy_position), 0);
        assert_eq!(offset_of!(PathRasterizationVertex, curve_position), 8);
        assert_eq!(offset_of!(PathRasterizationVertex, color), 16);
        assert_eq!(offset_of!(PathRasterizationVertex, bounds), 96);
        assert_eq!(offset_of!(PathRasterizationVertex, content_mask), 112);
        assert_eq!(offset_of!(PathRasterizationVertex, mask_chain), 128);
        assert_eq!(offset_of!(PathRasterizationVertex, tile_info), 132);
    }
}
