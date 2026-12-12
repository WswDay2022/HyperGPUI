//! Typed shader contracts shared by the build script and the three backends.

use crate::abi::{
    BlurUniforms, FontRasterizationUniforms, GlobalUniforms, PathRasterizationVertex, PathSprite,
    SurfaceUniforms,
};

/// Shader-declared data that can be uploaded without serialization.
///
/// # Safety
/// Implementors need a stable C-compatible layout and must match the WGSL declaration.
pub unsafe trait BufferData: Sized {
    const WGSL_TYPE: &'static str;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StorageAbi {
    pub wgsl_type: &'static str,
    pub rust_stride: usize,
}

pub const fn storage_abi<T: BufferData>() -> StorageAbi {
    StorageAbi {
        wgsl_type: T::WGSL_TYPE,
        rust_stride: std::mem::size_of::<T>(),
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DataLayout {
    Instances,
    TexturedInstances,
    MonochromeSprites,
    SubpixelSprites,
    NativeOnly,
    Surface,
    Blur,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum VertexCount {
    Rectangle,
    FullscreenTriangle,
    Dynamic,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PrimitiveTopology {
    TriangleList,
    TriangleStrip,
}

#[derive(Clone, Copy)]
pub struct Pipeline {
    pub label: &'static str,
    pub vertex_entry: &'static str,
    pub fragment_entry: &'static str,
    pub topology: PrimitiveTopology,
    pub data_layout: DataLayout,
    pub vertex_count: VertexCount,
}

impl Pipeline {
    /// Topology and vertex count for a draw that generates its geometry from the vertex index.
    /// Dynamic vertex streams supply their own count instead.
    pub const fn fixed_draw(self) -> Option<(PrimitiveTopology, u32)> {
        let count = match self.vertex_count {
            VertexCount::Rectangle => 4,
            VertexCount::FullscreenTriangle => 3,
            VertexCount::Dynamic => return None,
        };
        Some((self.topology, count))
    }
}

macro_rules! define_pipelines {
    ($($name:ident: $label:literal, $vertex:ident, $fragment:ident, $topology:ident, $layout:ident, $vertices:ident;)*) => {
        $(
            pub const $name: Pipeline = Pipeline {
                label: $label,
                vertex_entry: stringify!($vertex),
                fragment_entry: stringify!($fragment),
                topology: PrimitiveTopology::$topology,
                data_layout: DataLayout::$layout,
                vertex_count: VertexCount::$vertices,
            };
        )*

        pub const ALL: &[Pipeline] = &[$($name),*];
    };
}

define_pipelines! {
    QUADS: "quad", quad_vertex, quad_fragment, TriangleStrip, Instances, Rectangle;
    SMOOTHED_QUADS: "smoothed_quad", vertex_smoothed_quad, fragment_smoothed_quad, TriangleStrip, Instances, Rectangle;
    SHADOWS: "shadow", shadow_vertex, shadow_fragment, TriangleStrip, Instances, Rectangle;
    SMOOTHED_SHADOWS: "smoothed_shadow", vertex_smoothed_shadow, fragment_smoothed_shadow, TriangleStrip, Instances, Rectangle;
    PATH_RASTERIZATION: "path_rasterization", path_rasterization_vertex, path_rasterization_fragment, TriangleList, Instances, Dynamic;
    PATHS: "path_sprite", path_sprite_vertex, path_sprite_fragment, TriangleStrip, TexturedInstances, Rectangle;
    UNDERLINES: "underline", underline_vertex, underline_fragment, TriangleStrip, Instances, Rectangle;
    MONOCHROME_SPRITES: "monochrome_sprite", monochrome_sprite_vertex, monochrome_sprite_fragment, TriangleStrip, MonochromeSprites, Rectangle;
    SUBPIXEL_SPRITES: "subpixel_sprite", subpixel_sprite_vertex, subpixel_sprite_fragment, TriangleStrip, SubpixelSprites, Rectangle;
    POLYCHROME_SPRITES: "polychrome_sprite", polychrome_sprite_vertex, polychrome_sprite_fragment, TriangleStrip, TexturedInstances, Rectangle;
    SMOOTHED_POLYCHROME_SPRITES: "smoothed_polychrome_sprite", vertex_smoothed_polychrome_sprite, fragment_smoothed_polychrome_sprite, TriangleStrip, TexturedInstances, Rectangle;
    SURFACES: "surface", surface_vertex, surface_fragment, TriangleStrip, Surface, Rectangle;
    BLUR_DOWNSAMPLE: "blur_downsample", blur_vertex, blur_downsample_fragment, TriangleList, Blur, FullscreenTriangle;
    BLUR: "blur", blur_vertex, blur_fragment, TriangleList, Blur, FullscreenTriangle;
    BLUR_COMPOSITE: "blur_composite", blur_composite_vertex, blur_composite_fragment, TriangleStrip, Blur, Rectangle;
}

pub const EMOJI_RASTERIZATION: Pipeline = Pipeline {
    label: "emoji_rasterization",
    vertex_entry: "vertex_emoji_rasterization",
    fragment_entry: "fragment_emoji_rasterization",
    topology: PrimitiveTopology::TriangleStrip,
    data_layout: DataLayout::NativeOnly,
    vertex_count: VertexCount::Rectangle,
};

pub const GLOBAL_BIND_GROUP: u32 = 0;
pub const DATA_BIND_GROUP: u32 = 1;
pub const GLOBAL_UNIFORMS_BINDING: u32 = 0;
pub const FONT_RASTERIZATION_BINDING: u32 = 1;
pub const DATA_BUFFER_BINDING: u32 = 0;
pub const PRIMARY_TEXTURE_BINDING: u32 = 1;
pub const SECONDARY_TEXTURE_BINDING: u32 = 2;
pub const PRIMARY_SAMPLER_BINDING: u32 = 2;
pub const SURFACE_SAMPLER_BINDING: u32 = 3;
pub const RECTANGLE_VERTEX_COUNT: u32 = 4;
pub const FULLSCREEN_TRIANGLE_VERTEX_COUNT: u32 = 3;
pub const DX11_DRAW_CONSTANTS_REGISTER: u32 = 3;
/// HLSL texture register for the frame-wide content-mask chain arena. t2/t3 are the instance
/// buffer and atlas textures; t5 is unused by every pipeline.
pub const CONTENT_MASKS_TEXTURE_REGISTER: u32 = 5;
/// MSL buffer slot for the same arena. 0/1 are globals + font uniforms, 2 is the per-draw
/// instance buffer, 3 holds array sizes; 4 is free.
pub const CONTENT_MASKS_MSL_BUFFER: u8 = 4;
/// Group-0 read-only storage binding for the frame-wide linear gradient stop arena.
pub const GRADIENT_STOPS_BINDING: u32 = 3;
/// HLSL texture register for the gradient stop arena.
pub const GRADIENT_STOPS_TEXTURE_REGISTER: u32 = 6;
/// MSL buffer slot for the gradient stop arena.
pub const GRADIENT_STOPS_MSL_BUFFER: u8 = 5;

macro_rules! buffer_data {
    ($($rust:ty => $wgsl:literal),* $(,)?) => {
        $(
            unsafe impl BufferData for $rust {
                const WGSL_TYPE: &'static str = $wgsl;
            }
        )*
    };
}

buffer_data! {
    GlobalUniforms => "GlobalUniforms",
    FontRasterizationUniforms => "FontRasterizationUniforms",
    SurfaceUniforms => "SurfaceUniforms",
    BlurUniforms => "BlurUniforms",
    hgpui::Quad<hgpui::GpuBackground> => "Quad",
    hgpui::Shadow<hgpui::GpuBackground> => "Shadow",
    hgpui::LinearColorStop => "LinearColorStop",
    hgpui::Underline => "Underline",
    hgpui::MonochromeSprite => "MonochromeSprite",
    hgpui::SubpixelSprite => "SubpixelSprite",
    hgpui::PolychromeSprite => "PolychromeSprite",
    PathSprite => "PathSprite",
    PathRasterizationVertex => "PathRasterizationVertex",
}

pub const SCENE_STORAGE_ABI: &[StorageAbi] = &[
    storage_abi::<hgpui::Quad<hgpui::GpuBackground>>(),
    storage_abi::<hgpui::Shadow<hgpui::GpuBackground>>(),
    storage_abi::<hgpui::LinearColorStop>(),
    storage_abi::<hgpui::Underline>(),
    storage_abi::<hgpui::MonochromeSprite>(),
    storage_abi::<hgpui::SubpixelSprite>(),
    storage_abi::<hgpui::PolychromeSprite>(),
    storage_abi::<PathSprite>(),
    storage_abi::<PathRasterizationVertex>(),
];

/// CPU layout metadata consumed by the shader compiler.
#[doc(hidden)]
pub struct SceneBufferLayout {
    pub name: &'static str,
    pub size: usize,
    pub fields: &'static [(&'static str, usize)],
}

macro_rules! layout {
    ($ty:ty, $name:literal, $($field:ident),+ $(,)?) => {
        SceneBufferLayout {
            name: $name,
            size: std::mem::size_of::<$ty>(),
            fields: &[$((stringify!($field), std::mem::offset_of!($ty, $field))),+],
        }
    };
}

/// Mirrors of `hgpui::SceneHsla` and `hgpui::GpuBackground` for layout introspection;
/// their fields are not accessible outside `hgpui`.
#[repr(C)]
pub struct AbiHsla {
    h: f32,
    s: f32,
    l: f32,
    a: f32,
}

#[repr(C)]
pub struct AbiBackground {
    tag: u32,
    color_space: u32,
    solid: hgpui::SceneHsla,
    gradient_angle_or_pattern_height: f32,
    colors: [hgpui::LinearColorStop; 2],
    radial_center_y: f32,
    radial_size_or_stop_offset: u32,
    conic_center_x_bits_or_stop_count: u32,
}

#[doc(hidden)]
pub const SCENE_BUFFER_LAYOUTS: &[SceneBufferLayout] = &[
    layout!(hgpui::Bounds<hgpui::ScaledPixels>, "Bounds", origin, size),
    layout!(hgpui::Corners<hgpui::ScaledPixels>, "Corners", top_left, top_right, bottom_right, bottom_left),
    layout!(hgpui::Edges<hgpui::ScaledPixels>, "Edges", top, right, bottom, left),
    layout!(AbiHsla, "Hsla", h, s, l, a),
    layout!(hgpui::LinearColorStop, "LinearColorStop", color, percentage),
    layout!(AbiBackground, "Background", tag, color_space, solid, gradient_angle_or_pattern_height, colors, radial_center_y, radial_size_or_stop_offset, conic_center_x_bits_or_stop_count),
    layout!(hgpui::ContentMask<hgpui::ScaledPixels>, "ContentMask", bounds, corner_radii, fade_out),
    layout!(hgpui::TransformationMatrix, "TransformationMatrix", rotation_scale, translation),
    layout!(hgpui::Quad<hgpui::GpuBackground>, "Quad", order, border_style, border_dashed_length, border_dashed_gap, bounds, content_mask, background, border_color, corner_radii, border_widths, corner_smoothing, mask_chain, transformation),
    layout!(hgpui::Shadow<hgpui::GpuBackground>, "Shadow", order, blur_radius, bounds, corner_radii, content_mask, color, element_bounds, element_corner_radii, inset_and_mask_chain, corner_smoothing),
    layout!(hgpui::Underline, "Underline", order, mask_chain, bounds, content_mask, color, thickness, wavy, transformation, padding),
    layout!(hgpui::MonochromeSprite, "MonochromeSprite", order, mask_chain, bounds, content_mask, color, tile, transformation),
    layout!(hgpui::SubpixelSprite, "SubpixelSprite", order, mask_chain, bounds, content_mask, color, tile, transformation),
    layout!(hgpui::PolychromeSprite, "PolychromeSprite", order, grayscale, opacity, corner_smoothing, bounds, content_mask, corner_radii, tile, transformation, mask_chain, padding1),
    layout!(PathSprite, "PathSprite", bounds, tile_info, padding),
    layout!(PathRasterizationVertex, "PathRasterizationVertex", xy_position, curve_position, color, bounds, content_mask, mask_chain, tile_info),
    layout!(GlobalUniforms, "GlobalUniforms", viewport_size, premultiplied_alpha, padding),
    layout!(FontRasterizationUniforms, "FontRasterizationUniforms", gamma_ratios, grayscale_enhanced_contrast, subpixel_enhanced_contrast, uses_blue_green_red_subpixel_order, padding),
    layout!(BlurUniforms, "BlurUniforms", bounds, content_mask, content_mask_radii, mask_chain, padding0, padding1, padding2, corner_radii, direction, sigma, opacity, tap_count, tap_step, clip_rounded, downsample, color_matrix_row0, color_matrix_row1, color_matrix_row2, color_matrix_row3, color_offset, color_filter, padding3, padding4, padding5),
    layout!(SurfaceUniforms, "SurfaceUniforms", bounds, content_mask, color_format, opacity, padding0, padding1, padding2, padding3, padding4, padding5),
];

/// Scene structs that are laid out as plain scalars/vectors on the GPU.
pub fn is_scalar_wrapper<T>() -> bool {
    std::mem::size_of::<T>() == 4
}

const _: () = {
    assert!(std::mem::size_of::<AbiHsla>() == std::mem::size_of::<hgpui::SceneHsla>());
    assert!(std::mem::size_of::<hgpui::LinearColorStop>() == 20);
    assert!(std::mem::size_of::<AbiBackground>() == 80);
    assert!(std::mem::size_of::<hgpui::GpuBackground>() == 80);
    assert!(std::mem::size_of::<hgpui::Quad<hgpui::GpuBackground>>() == 304);
    assert!(std::mem::offset_of!(hgpui::Quad<hgpui::GpuBackground>, transformation) == 280);
    assert!(std::mem::offset_of!(hgpui::TransformationMatrix, translation) == 16);
    assert!(std::mem::size_of::<hgpui::Shadow<hgpui::GpuBackground>>() == 208);
    assert!(std::mem::size_of::<hgpui::Underline>() == 128);
    assert!(std::mem::size_of::<hgpui::MonochromeSprite>() == 144);
    assert!(std::mem::size_of::<hgpui::SubpixelSprite>() == 144);
    assert!(std::mem::size_of::<hgpui::PolychromeSprite>() == 160);
};
