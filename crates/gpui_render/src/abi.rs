//! Host-side ABI for data uploaded to the unified shaders.
//!
//! The scene primitives themselves live in `hgpui::scene` and are uploaded directly; these
//! helper types cover the renderer-local payloads that used to be duplicated in every backend.

use hgpui::{Bounds, GpuBackground, Point, ScaledPixels};

/// Per-frame globals shared by every pipeline.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GlobalUniforms {
    pub viewport_size: [f32; 2],
    pub premultiplied_alpha: u32,
    pub padding: u32,
}

/// Font rasterization parameters.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FontRasterizationUniforms {
    pub gamma_ratios: [f32; 4],
    pub grayscale_enhanced_contrast: f32,
    pub subpixel_enhanced_contrast: f32,
    pub uses_blue_green_red_subpixel_order: u32,
    pub padding: u32,
}

/// One path sprite (the texture-space quad produced by rasterizing vector paths).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PathSprite {
    pub bounds: Bounds<ScaledPixels>,
    /// Scene-space origin x/y and square texture edge; zero edge uses the full viewport.
    pub tile_info: [u32; 3],
    pub padding: u32,
}

/// One vertex of a rasterized vector path.
///
/// Layout mirrors the three shader backends: 144 bytes with the content mask carried alongside
/// the path's own gradient box.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PathRasterizationVertex {
    pub xy_position: Point<ScaledPixels>,
    pub curve_position: Point<f32>,
    pub color: GpuBackground,
    /// The path's own bounds: the gradient box.
    pub bounds: Bounds<ScaledPixels>,
    /// The content mask's bounds, used for clip distances and the legacy fallback.
    pub content_mask: Bounds<ScaledPixels>,
    /// Reference to the scene's content-mask chain arena (see `Scene::mask_chains`). The chain
    /// carries the mask's corner radii and fades, so they are not duplicated per vertex.
    pub mask_chain: u32,
    /// Scene-space origin x/y and square target edge. Zero edge is the original full target.
    /// Reuses the former padding, keeping the D3D11 raw-view stride at 144 bytes.
    pub tile_info: [u32; 3],
}

/// Parameters shared by the blur downsample / gaussian / composite passes.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BlurUniforms {
    pub bounds: Bounds<ScaledPixels>,
    pub content_mask: Bounds<ScaledPixels>,
    pub content_mask_radii: [f32; 4],
    /// Packed reference into the frame's content-mask chain arena; the chain carries the mask's
    /// corner radii and fades.
    pub mask_chain: u32,
    pub padding0: u32,
    pub padding1: u32,
    pub padding2: u32,
    pub corner_radii: [f32; 4],
    pub direction: [f32; 2],
    pub sigma: f32,
    pub opacity: f32,
    pub tap_count: f32,
    pub tap_step: f32,
    pub clip_rounded: f32,
    pub downsample: f32,
    /// Rows of the folded color-filter matrix, applied to straight-alpha sRGB in the composite
    /// pass. Identity when `color_filter` is 0, in which case the shader skips it entirely.
    pub color_matrix_row0: [f32; 4],
    pub color_matrix_row1: [f32; 4],
    pub color_matrix_row2: [f32; 4],
    pub color_matrix_row3: [f32; 4],
    /// Constant term of the color-filter transform (CSS filter offsets).
    pub color_offset: [f32; 4],
    /// `1.0` enables the color matrix, `0.0` leaves the sampled color untouched.
    pub color_filter: f32,
    pub padding3: f32,
    pub padding4: f32,
    pub padding5: f32,
}

/// Uniform for the surface (YUV/RGBA texture) pipeline.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SurfaceUniforms {
    pub bounds: Bounds<ScaledPixels>,
    pub content_mask: hgpui::ContentMask<ScaledPixels>,
    /// 0 = RGBA, 1 = YUV (biplanar Y + CbCr).
    pub color_format: u32,
    pub opacity: f32,
    pub padding0: u32,
    pub padding1: u32,
    pub padding2: u32,
    pub padding3: u32,
    pub padding4: u32,
    pub padding5: u32,
}

const _: () = {
    assert!(std::mem::size_of::<GlobalUniforms>() == 16);
    assert!(std::mem::size_of::<FontRasterizationUniforms>() == 32);
    assert!(std::mem::size_of::<PathSprite>() == 32);
    assert!(std::mem::size_of::<PathRasterizationVertex>() == 144);
    assert!(std::mem::size_of::<BlurUniforms>() == 208);
    assert!(std::mem::size_of::<SurfaceUniforms>() == 96);
};
