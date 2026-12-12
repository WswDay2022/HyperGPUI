// todo("windows"): remove
#![cfg_attr(windows, allow(dead_code))]

use collections::{FxHashMap, FxHasher};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    AtlasTextureId, AtlasTile, Background, Bounds, ContentMask, Corners, Edges, Pixels, Point,
    GpuBackground, LinearColorStop, Radians, ScaledFilter, ScaledPixels, Size, bounds_tree::BoundsTree, point,
};
use smallvec::SmallVec;
use std::{
    fmt::Debug,
    iter::Peekable,
    ops::{Add, Range, Sub},
    slice,
    sync::Arc,
};

#[allow(non_camel_case_types, unused)]
#[expect(missing_docs)]
pub type PathVertex_ScaledPixels = PathVertex<ScaledPixels>;

#[expect(missing_docs)]
pub type DrawOrder = u32;

/// A nonzero smoothing value selects the smoothed corner pipeline.
fn has_corner_smoothing(corner_smoothing: f32) -> bool {
    corner_smoothing > 0.0
}


/// Maximum nesting depth of isolated filter groups.
pub const MAX_FILTER_GROUP_DEPTH: usize = 2;

/// Default length of each border dash, as a multiple of the border width.
pub(crate) const DEFAULT_BORDER_DASHED_LENGTH: f32 = 2.0;
/// Default gap between border dashes, as a multiple of the border width.
pub(crate) const DEFAULT_BORDER_DASHED_GAP: f32 = 1.0;

/// A boolean stored as a `u32` so that GPU-facing structs contain no
/// compiler-inserted padding bytes, which would be undefined behavior to
/// reinterpret as `&[u8]` when writing instance buffers. Guaranteed to be
/// `0` or `1` by construction; shaders read it as a `u32`/`uint`.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
#[repr(transparent)]
pub struct PaddedBool32(u32);

impl From<bool> for PaddedBool32 {
    fn from(value: bool) -> Self {
        PaddedBool32(value as u32)
    }
}

#[derive(Default)]
#[expect(missing_docs)]
pub struct Scene {
    pub(crate) paint_operations: Vec<PaintOperation>,
    primitive_bounds: BoundsTree<ScaledPixels>,
    layer_stack: Vec<PaintLayer>,
    pub shadows: Vec<Shadow<GpuBackground>>,
    pub quads: Vec<Quad<GpuBackground>>,
    pub paths: Vec<Path<ScaledPixels, GpuBackground>>,
    #[doc(hidden)]
    pub gradient_stops: Vec<LinearColorStop>,
    gradient_spans: FxHashMap<usize, (Arc<[LinearColorStop]>, u32)>,
    pub underlines: Vec<Underline>,
    pub monochrome_sprites: Vec<MonochromeSprite>,
    pub subpixel_sprites: Vec<SubpixelSprite>,
    pub polychrome_sprites: Vec<PolychromeSprite>,
    pub surfaces: Vec<PaintSurface>,
    pub backdrop_filters: Vec<BackdropFilter>,
    pub filter_boundaries: Vec<FilterBoundary>,
    /// Every distinct chain of nested content masks used by this frame, flattened one after
    /// another. Primitives reference a `(offset, len)` span in this arena through their
    /// `mask_chain` field; fragment shaders evaluate the whole chain (`max` of the individual
    /// rounded-rect signed distances) instead of the single lossy intersected mask. A chain
    /// stores the *raw* masks of every `overflow_hidden` ancestor, so an inset child is still
    /// clipped by its parent's real corner arc.
    pub mask_chains: Vec<ContentMask<ScaledPixels>>,
    /// `(offset, len)` of each distinct chain inside [`Scene::mask_chains`]. Only used for
    /// deduplication while painting; it is not uploaded to the GPU.
    mask_chain_spans: Vec<(usize, usize)>,
    /// Hash of each distinct chain, mapping to its span indices. Turns the old linear dedup
    /// scan into a hash lookup while still comparing the full slice on a hit.
    mask_chain_index: FxHashMap<u64, SmallVec<[usize; 4]>>,
    /// Incrementally updated fingerprint of [`Scene::mask_chains`]. Backends use it to skip
    /// re-uploading an arena whose contents did not change since the previous frame.
    mask_chains_fingerprint: u64,
}

struct PaintLayer {
    bounds: Bounds<ScaledPixels>,
    order: DrawOrder,
}

/// Fingerprint of an empty mask-chain arena. `Scene` derives `Default`, so this must be zero.
const EMPTY_MASK_CHAIN_FINGERPRINT: u64 = 0;

#[expect(missing_docs)]
impl Scene {
    pub fn clear(&mut self) {
        self.paint_operations.clear();
        self.primitive_bounds.clear();
        self.layer_stack.clear();
        self.paths.clear();
        self.shadows.clear();
        self.quads.clear();
        self.gradient_stops.clear();
        self.gradient_spans.clear();
        self.underlines.clear();
        self.monochrome_sprites.clear();
        self.subpixel_sprites.clear();
        self.polychrome_sprites.clear();
        self.surfaces.clear();
        self.backdrop_filters.clear();
        self.filter_boundaries.clear();
        self.mask_chains.clear();
        self.mask_chain_spans.clear();
        self.mask_chain_index.clear();
        self.mask_chains_fingerprint = EMPTY_MASK_CHAIN_FINGERPRINT;
    }

    /// Interns a chain of raw content masks and returns the reference stored on primitives.
    ///
    /// The reference packs `len` in the top byte and the arena offset in the low 24 bits, so
    /// zero means "no clip chain" and the shader can loop over exactly `len` masks. Chains are
    /// deduplicated by content: most primitives in a frame share the same ancestor stack.
    pub fn intern_mask_chain(&mut self, masks: &[ContentMask<ScaledPixels>]) -> u32 {
        if masks.is_empty() {
            return 0;
        }
        let hash = Self::hash_mask_chain(masks);
        if let Some(span_indices) = self.mask_chain_index.get(&hash) {
            for &span_index in span_indices {
                let (offset, len) = self.mask_chain_spans[span_index];
                if len == masks.len() && self.mask_chains[offset..offset + len] == *masks {
                    return Self::pack_mask_chain(offset, len);
                }
            }
        }
        let offset = self.mask_chains.len();
        let len = masks.len();
        self.mask_chains.extend_from_slice(masks);
        self.mask_chain_spans.push((offset, len));
        let span_index = self.mask_chain_spans.len() - 1;
        self.mask_chain_index
            .entry(hash)
            .or_default()
            .push(span_index);
        self.mask_chains_fingerprint = self
            .mask_chains_fingerprint
            .wrapping_mul(0x9E37_79B9_7F4A_7C15)
            ^ hash.rotate_left(17)
            ^ (len as u64).wrapping_mul(0x0000_0100_0000_01B3);
        Self::pack_mask_chain(offset, len)
    }

    /// Fingerprint of the current mask-chain arena. Equal fingerprints (with equal lengths)
    /// mean the bytes a backend uploaded last frame are still current.
    pub fn mask_chains_fingerprint(&self) -> u64 {
        self.mask_chains_fingerprint
    }

    fn hash_mask_chain(masks: &[ContentMask<ScaledPixels>]) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut hasher = FxHasher::default();
        masks.len().hash(&mut hasher);
        for mask in masks {
            mask.bounds.origin.x.0.to_bits().hash(&mut hasher);
            mask.bounds.origin.y.0.to_bits().hash(&mut hasher);
            mask.bounds.size.width.0.to_bits().hash(&mut hasher);
            mask.bounds.size.height.0.to_bits().hash(&mut hasher);
            for radius in [
                mask.corner_radii.top_left.0,
                mask.corner_radii.top_right.0,
                mask.corner_radii.bottom_right.0,
                mask.corner_radii.bottom_left.0,
            ] {
                radius.to_bits().hash(&mut hasher);
            }
            for fade in [
                mask.fade_out.top.0,
                mask.fade_out.right.0,
                mask.fade_out.bottom.0,
                mask.fade_out.left.0,
            ] {
                fade.to_bits().hash(&mut hasher);
            }
        }
        hasher.finish()
    }

    fn pack_mask_chain(offset: usize, len: usize) -> u32 {
        assert!(
            offset <= 0x00FF_FFFF && len <= 0x7F,
            "content-mask chain arena overflow (offset {offset}, len {len})"
        );
        ((len as u32) << 24) | offset as u32
    }

    pub fn len(&self) -> usize {
        self.paint_operations.len()
    }

    pub fn push_layer(&mut self, bounds: Bounds<ScaledPixels>) {
        let order = self.primitive_bounds.insert(bounds);
        self.layer_stack.push(PaintLayer { bounds, order });
        self.paint_operations
            .push(PaintOperation::StartLayer(bounds));
    }

    pub fn pop_layer(&mut self) {
        self.layer_stack.pop();
        self.paint_operations.push(PaintOperation::EndLayer);
    }

    /// Raise the draw-order floor so every primitive inserted afterwards sorts above everything
    /// inserted before. Called before painting deferred draws so overlays (popovers,
    /// drag images) sort above the main scene — and a deferred backdrop's order can't fall inside
    /// a content-filter (`filter`) order range left behind by the main scene.
    pub fn raise_order_floor(&mut self) {
        let floor = self.primitive_bounds.max_order() + 1;
        self.primitive_bounds.set_order_floor(floor);
    }

    /// Converts authoring paint into its scene-local GPU representation. A shared ramp
    /// is copied once per frame; cached primitives retain the authoring paint for replay.
    #[doc(hidden)]
    pub fn pack_background(&mut self, background: &Background) -> GpuBackground {
        let Some(stops) = background.extended_colors.as_ref().filter(|stops| stops.len() > 2) else {
            return background.gpu_packed(None);
        };
        let key = stops.as_ptr() as usize;
        let offset = match self.gradient_spans.get(&key) {
            Some((_, offset)) => *offset,
            None => {
                let offset = self.gradient_stops.len();
                assert!(stops.len() <= u32::MAX as usize - offset, "gradient stop arena overflow");
                self.gradient_stops.extend_from_slice(stops);
                // Keep the allocation alive so its address cannot be reused during this frame.
                self.gradient_spans.insert(key, (stops.clone(), offset as u32));
                offset as u32
            }
        };
        background.gpu_packed(Some((offset, stops.len() as u32)))
    }

    pub fn insert_primitive(&mut self, primitive: impl Into<Primitive>) {
        let mut primitive = primitive.into();
        let clipped_bounds = primitive
            .ordering_bounds()
            .intersect(&primitive.content_mask().bounds);

        // Keep boundary pairs even if clipped out: an unmatched marker would corrupt the
        // renderer's target stack. Both markers are ordering barriers, regardless of overlap.
        let is_filter_boundary = matches!(primitive, Primitive::FilterBoundary(_));

        if clipped_bounds.is_empty() && !is_filter_boundary {
            return;
        }

        let order = if is_filter_boundary {
            let order_bounds = if clipped_bounds.is_empty() {
                *primitive.bounds()
            } else {
                clipped_bounds
            };
            let order = self.primitive_bounds.insert_above_all(order_bounds);
            // Even a disjoint child must follow the start, and all subsequent siblings
            // must follow the end. Neither is guaranteed by spatial ordering alone.
            self.primitive_bounds.set_order_floor(order + 1);
            order
        } else if let Some(layer) = self.layer_stack.last_mut() {
            if layer.order < self.primitive_bounds.order_floor() {
                // A layer may span a boundary. Reserve a new order on first use in this
                // segment, then resume sharing it rather than inserting each primitive.
                layer.order = self.primitive_bounds.insert(layer.bounds);
            }
            layer.order
        } else {
            self.primitive_bounds.insert(clipped_bounds)
        };
        match &mut primitive {
            Primitive::Shadow(shadow) => {
                shadow.order = order;
                let color = self.pack_background(&shadow.color);
                self.shadows.push(shadow.with_color(color));
            }
            Primitive::Quad(quad) => {
                quad.order = order;
                let background = self.pack_background(&quad.background);
                let border_color = self.pack_background(&quad.border_color);
                self.quads.push(quad.with_colors(background, border_color));
            }
            Primitive::Path(path) => {
                path.order = order;
                path.id = PathId(self.paths.len());
                let color = self.pack_background(&path.color);
                self.paths.push(path.clone().into_gpu(color));
            }
            Primitive::Underline(underline) => {
                underline.order = order;
                self.underlines.push(*underline);
            }
            Primitive::MonochromeSprite(sprite) => {
                sprite.order = order;
                self.monochrome_sprites.push(*sprite);
            }
            Primitive::SubpixelSprite(sprite) => {
                sprite.order = order;
                self.subpixel_sprites.push(*sprite);
            }
            Primitive::PolychromeSprite(sprite) => {
                sprite.order = order;
                self.polychrome_sprites.push(*sprite);
            }
            Primitive::Surface(surface) => {
                surface.order = order;
                self.surfaces.push(surface.clone());
            }
            Primitive::BackdropFilter(filter) => {
                filter.order = order;
                self.backdrop_filters.push(filter.clone());
            }
            Primitive::FilterBoundary(boundary) => {
                boundary.order = order;
                self.filter_boundaries.push(boundary.clone());
            }
        }
        self.paint_operations
            .push(PaintOperation::Primitive(primitive));
    }

    pub fn replay(&mut self, range: Range<usize>, prev_scene: &Scene) {
        for operation in &prev_scene.paint_operations[range] {
            match operation {
                PaintOperation::Primitive(primitive) => {
                    let mut primitive = primitive.clone();
                    // A replayed primitive still carries the previous frame's chain reference;
                    // the new frame's arena starts empty, so copy its masks across and remap.
                    self.remap_mask_chain(&mut primitive, prev_scene);
                    self.insert_primitive(primitive)
                }
                PaintOperation::StartLayer(bounds) => self.push_layer(*bounds),
                PaintOperation::EndLayer => self.pop_layer(),
            }
        }
    }

    fn remap_mask_chain(&mut self, primitive: &mut Primitive, prev_scene: &Scene) {
        let old = match primitive {
            Primitive::Shadow(shadow) => shadow.mask_chain(),
            Primitive::Quad(quad) => quad.mask_chain,
            Primitive::Path(path) => path.mask_chain,
            Primitive::Underline(underline) => underline.mask_chain,
            Primitive::MonochromeSprite(sprite) => sprite.mask_chain,
            Primitive::SubpixelSprite(sprite) => sprite.mask_chain,
            Primitive::PolychromeSprite(sprite) => sprite.mask_chain,
            Primitive::Surface(_) => return,
            Primitive::BackdropFilter(filter) => filter.mask_chain,
            Primitive::FilterBoundary(boundary) => boundary.mask_chain,
        };
        if old == 0 {
            return;
        }
        let len = (old >> 24) as usize;
        let offset = (old & 0x00FF_FFFF) as usize;
        let new = self.intern_mask_chain(&prev_scene.mask_chains[offset..offset + len]);
        match primitive {
            Primitive::Shadow(shadow) => shadow.set_mask_chain(new),
            Primitive::Quad(quad) => quad.mask_chain = new,
            Primitive::Path(path) => path.mask_chain = new,
            Primitive::Underline(underline) => underline.mask_chain = new,
            Primitive::MonochromeSprite(sprite) => sprite.mask_chain = new,
            Primitive::SubpixelSprite(sprite) => sprite.mask_chain = new,
            Primitive::PolychromeSprite(sprite) => sprite.mask_chain = new,
            Primitive::Surface(_) => {}
            Primitive::BackdropFilter(filter) => filter.mask_chain = new,
            Primitive::FilterBoundary(boundary) => boundary.mask_chain = new,
        }
    }

    pub fn finish(&mut self) {
        self.shadows.sort_by_key(|shadow| shadow.order);
        self.quads.sort_by_key(|quad| quad.order);
        self.paths.sort_by_key(|path| path.order);
        self.underlines.sort_by_key(|underline| underline.order);
        self.monochrome_sprites
            .sort_by_key(|sprite| (sprite.order, sprite.tile.tile_id));
        self.subpixel_sprites
            .sort_by_key(|sprite| (sprite.order, sprite.tile.tile_id));
        self.polychrome_sprites
            .sort_by_key(|sprite| (sprite.order, sprite.tile.tile_id));
        self.surfaces.sort_by_key(|surface| surface.order);
        self.backdrop_filters.sort_by_key(|filter| filter.order);
        // Boundary markers have distinct orders; the order floor keeps children strictly
        // between their markers, even if their bounds don't overlap the group.
        self.filter_boundaries
            .sort_by_key(|boundary| (boundary.order, !boundary.is_start));
    }

    #[cfg_attr(
        all(
            any(target_os = "linux", target_os = "freebsd"),
            not(any(feature = "x11", feature = "wayland"))
        ),
        allow(dead_code)
    )]
    pub fn batches(&self) -> impl Iterator<Item = PrimitiveBatch> + '_ {
        BatchIterator {
            shadows_start: 0,
            shadows_iter: self.shadows.iter().peekable(),
            quads_start: 0,
            quads_iter: self.quads.iter().peekable(),
            paths_start: 0,
            paths_iter: self.paths.iter().peekable(),
            underlines_start: 0,
            underlines_iter: self.underlines.iter().peekable(),
            monochrome_sprites_start: 0,
            monochrome_sprites_iter: self.monochrome_sprites.iter().peekable(),
            subpixel_sprites_start: 0,
            subpixel_sprites_iter: self.subpixel_sprites.iter().peekable(),
            polychrome_sprites_start: 0,
            polychrome_sprites_iter: self.polychrome_sprites.iter().peekable(),
            surfaces_start: 0,
            surfaces_iter: self.surfaces.iter().peekable(),
            backdrop_filters_start: 0,
            backdrop_filters_iter: self.backdrop_filters.iter().peekable(),
            filter_boundaries_start: 0,
            filter_boundaries_iter: self.filter_boundaries.iter().peekable(),
        }
    }
}

/// Internal representation of [`palette::Hsla`] which is layout sensitive, as its provided to the renderer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[repr(C)]
pub struct SceneHsla {
    /// Hue, in a range from 0 to 1
    pub(crate) h: f32,
    /// Saturation, in a range from 0 to 1
    pub(crate) s: f32,
    /// Lightness, in a range from 0 to 1
    pub(crate) l: f32,
    /// Alpha, in a range from 0 to 1
    pub(crate) a: f32,
}
impl Into<palette::Hsla> for SceneHsla {
    fn into(self) -> palette::Hsla {
        palette::Hsla::new(self.h * 360.0, self.s, self.l, self.a)
    }
}
impl From<palette::Hsla> for SceneHsla {
    fn from(hsla: palette::Hsla) -> Self {
        Self {
            h: hsla.hue.into_positive_degrees() / 360.0,
            s: hsla.saturation,
            l: hsla.lightness,
            a: hsla.alpha,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Default)]
#[cfg_attr(
    all(
        any(target_os = "linux", target_os = "freebsd"),
        not(any(feature = "x11", feature = "wayland"))
    ),
    allow(dead_code)
)]
pub(crate) enum PrimitiveKind {
    // Lowest discriminant: at an equal order, a content-filter group-start is emitted before
    // the group's own content so the renderer redirects rendering before any child draws.
    FilterBoundaryStart,
    Shadow,
    #[default]
    Quad,
    Path,
    Underline,
    MonochromeSprite,
    SubpixelSprite,
    PolychromeSprite,
    Surface,
    BackdropFilter,
    // Highest discriminant: at an equal order, a group-end is emitted after the group's content
    // so the renderer composites the filtered group only once every child has been drawn.
    FilterBoundaryEnd,
}

pub(crate) enum PaintOperation {
    Primitive(Primitive),
    StartLayer(Bounds<ScaledPixels>),
    EndLayer,
}

#[derive(Clone)]
#[expect(missing_docs)]
pub enum Primitive {
    Shadow(Shadow),
    Quad(Quad),
    Path(Path<ScaledPixels>),
    Underline(Underline),
    MonochromeSprite(MonochromeSprite),
    SubpixelSprite(SubpixelSprite),
    PolychromeSprite(PolychromeSprite),
    Surface(PaintSurface),
    BackdropFilter(BackdropFilter),
    FilterBoundary(FilterBoundary),
}

#[expect(missing_docs)]
impl Primitive {
    pub fn bounds(&self) -> &Bounds<ScaledPixels> {
        match self {
            Primitive::Shadow(shadow) => &shadow.bounds,
            Primitive::Quad(quad) => &quad.bounds,
            Primitive::Path(path) => &path.bounds,
            Primitive::Underline(underline) => &underline.bounds,
            Primitive::MonochromeSprite(sprite) => &sprite.bounds,
            Primitive::SubpixelSprite(sprite) => &sprite.bounds,
            Primitive::PolychromeSprite(sprite) => &sprite.bounds,
            Primitive::Surface(surface) => &surface.bounds,
            Primitive::BackdropFilter(filter) => &filter.bounds,
            Primitive::FilterBoundary(boundary) => &boundary.bounds,
        }
    }

    pub fn content_mask(&self) -> &ContentMask<ScaledPixels> {
        match self {
            Primitive::Shadow(shadow) => &shadow.content_mask,
            Primitive::Quad(quad) => &quad.content_mask,
            Primitive::Path(path) => &path.content_mask,
            Primitive::Underline(underline) => &underline.content_mask,
            Primitive::MonochromeSprite(sprite) => &sprite.content_mask,
            Primitive::SubpixelSprite(sprite) => &sprite.content_mask,
            Primitive::PolychromeSprite(sprite) => &sprite.content_mask,
            Primitive::Surface(surface) => &surface.content_mask,
            Primitive::BackdropFilter(filter) => &filter.content_mask,
            Primitive::FilterBoundary(boundary) => &boundary.content_mask,
        }
    }

    /// The bounds used for scene ordering and occlusion culling: the primitive's layout
    /// bounds mapped through its transform when it has one.
    ///
    /// The bounds tree assigns draw orders from these, and untransformed bounds would let a
    /// transformed primitive sort below content painted after it that it visually covers (the
    /// later content reuses a low order because the tree sees no overlap) — painter's order
    /// would then be violated, e.g. a card translated over the next row covering that row's
    /// border.
    pub fn ordering_bounds(&self) -> Bounds<ScaledPixels> {
        fn mapped(
            bounds: &Bounds<ScaledPixels>,
            transformation: &TransformationMatrix,
        ) -> Bounds<ScaledPixels> {
            if *transformation == TransformationMatrix::unit() {
                *bounds
            } else {
                transformation.aabb_of_rect(*bounds)
            }
        }

        match self {
            Primitive::Quad(quad) => mapped(&quad.bounds, &quad.transformation),
            Primitive::Underline(underline) => mapped(&underline.bounds, &underline.transformation),
            Primitive::MonochromeSprite(sprite) => mapped(&sprite.bounds, &sprite.transformation),
            Primitive::SubpixelSprite(sprite) => mapped(&sprite.bounds, &sprite.transformation),
            Primitive::PolychromeSprite(sprite) => mapped(&sprite.bounds, &sprite.transformation),
            Primitive::Shadow(_)
            | Primitive::Path(_)
            | Primitive::Surface(_)
            | Primitive::BackdropFilter(_)
            | Primitive::FilterBoundary(_) => *self.bounds(),
        }
    }
}

#[cfg_attr(
    all(
        any(target_os = "linux", target_os = "freebsd"),
        not(any(feature = "x11", feature = "wayland"))
    ),
    allow(dead_code)
)]
struct BatchIterator<'a> {
    shadows_start: usize,
    shadows_iter: Peekable<slice::Iter<'a, Shadow<GpuBackground>>>,
    quads_start: usize,
    quads_iter: Peekable<slice::Iter<'a, Quad<GpuBackground>>>,
    paths_start: usize,
    paths_iter: Peekable<slice::Iter<'a, Path<ScaledPixels, GpuBackground>>>,
    underlines_start: usize,
    underlines_iter: Peekable<slice::Iter<'a, Underline>>,
    monochrome_sprites_start: usize,
    monochrome_sprites_iter: Peekable<slice::Iter<'a, MonochromeSprite>>,
    subpixel_sprites_start: usize,
    subpixel_sprites_iter: Peekable<slice::Iter<'a, SubpixelSprite>>,
    polychrome_sprites_start: usize,
    polychrome_sprites_iter: Peekable<slice::Iter<'a, PolychromeSprite>>,
    surfaces_start: usize,
    surfaces_iter: Peekable<slice::Iter<'a, PaintSurface>>,
    backdrop_filters_start: usize,
    backdrop_filters_iter: Peekable<slice::Iter<'a, BackdropFilter>>,
    filter_boundaries_start: usize,
    filter_boundaries_iter: Peekable<slice::Iter<'a, FilterBoundary>>,
}

impl<'a> Iterator for BatchIterator<'a> {
    type Item = PrimitiveBatch;

    fn next(&mut self) -> Option<Self::Item> {
        let mut orders_and_kinds = [
            (
                self.shadows_iter.peek().map(|s| s.order),
                PrimitiveKind::Shadow,
            ),
            (self.quads_iter.peek().map(|q| q.order), PrimitiveKind::Quad),
            (self.paths_iter.peek().map(|q| q.order), PrimitiveKind::Path),
            (
                self.underlines_iter.peek().map(|u| u.order),
                PrimitiveKind::Underline,
            ),
            (
                self.monochrome_sprites_iter.peek().map(|s| s.order),
                PrimitiveKind::MonochromeSprite,
            ),
            (
                self.subpixel_sprites_iter.peek().map(|s| s.order),
                PrimitiveKind::SubpixelSprite,
            ),
            (
                self.polychrome_sprites_iter.peek().map(|s| s.order),
                PrimitiveKind::PolychromeSprite,
            ),
            (
                self.surfaces_iter.peek().map(|s| s.order),
                PrimitiveKind::Surface,
            ),
            (
                self.backdrop_filters_iter.peek().map(|f| f.order),
                PrimitiveKind::BackdropFilter,
            ),
            (
                self.filter_boundaries_iter.peek().map(|b| b.order),
                // The same vec yields both start and end markers; the discriminant decides
                // where the next marker sorts relative to draw batches at an equal order
                // (start before content, end after).
                match self.filter_boundaries_iter.peek() {
                    Some(boundary) if boundary.is_start => PrimitiveKind::FilterBoundaryStart,
                    _ => PrimitiveKind::FilterBoundaryEnd,
                },
            ),
        ];
        orders_and_kinds.sort_by_key(|(order, kind)| (order.unwrap_or(u32::MAX), *kind));

        let first = orders_and_kinds[0];
        let second = orders_and_kinds[1];
        let (batch_kind, max_order_and_kind) = if first.0.is_some() {
            (first.1, (second.0.unwrap_or(u32::MAX), second.1))
        } else {
            return None;
        };

        match batch_kind {
            PrimitiveKind::Shadow => {
                let smoothed =
                    has_corner_smoothing(self.shadows_iter.peek().unwrap().corner_smoothing);
                let shadows_start = self.shadows_start;
                let mut shadows_end = shadows_start + 1;
                self.shadows_iter.next();
                while self
                    .shadows_iter
                    .next_if(|shadow| {
                        (shadow.order, batch_kind) < max_order_and_kind
                            && has_corner_smoothing(shadow.corner_smoothing) == smoothed
                    })
                    .is_some()
                {
                    shadows_end += 1;
                }
                self.shadows_start = shadows_end;
                Some(PrimitiveBatch::Shadows {
                    range: shadows_start..shadows_end,
                    smoothed,
                })
            }
            PrimitiveKind::Quad => {
                let smoothed = has_corner_smoothing(self.quads_iter.peek().unwrap().corner_smoothing);
                let quads_start = self.quads_start;
                let mut quads_end = quads_start + 1;
                self.quads_iter.next();
                while self
                    .quads_iter
                    .next_if(|quad| {
                        (quad.order, batch_kind) < max_order_and_kind
                            && has_corner_smoothing(quad.corner_smoothing) == smoothed
                    })
                    .is_some()
                {
                    quads_end += 1;
                }
                self.quads_start = quads_end;
                Some(PrimitiveBatch::Quads {
                    range: quads_start..quads_end,
                    smoothed,
                })
            }
            PrimitiveKind::Path => {
                let paths_start = self.paths_start;
                let mut paths_end = paths_start + 1;
                self.paths_iter.next();
                while self
                    .paths_iter
                    .next_if(|path| (path.order, batch_kind) < max_order_and_kind)
                    .is_some()
                {
                    paths_end += 1;
                }
                self.paths_start = paths_end;
                Some(PrimitiveBatch::Paths(paths_start..paths_end))
            }
            PrimitiveKind::Underline => {
                let underlines_start = self.underlines_start;
                let mut underlines_end = underlines_start + 1;
                self.underlines_iter.next();
                while self
                    .underlines_iter
                    .next_if(|underline| (underline.order, batch_kind) < max_order_and_kind)
                    .is_some()
                {
                    underlines_end += 1;
                }
                self.underlines_start = underlines_end;
                Some(PrimitiveBatch::Underlines(underlines_start..underlines_end))
            }
            PrimitiveKind::MonochromeSprite => {
                let texture_id = self.monochrome_sprites_iter.peek().unwrap().tile.texture_id;
                let sprites_start = self.monochrome_sprites_start;
                let mut sprites_end = sprites_start + 1;
                self.monochrome_sprites_iter.next();
                while self
                    .monochrome_sprites_iter
                    .next_if(|sprite| {
                        (sprite.order, batch_kind) < max_order_and_kind
                            && sprite.tile.texture_id == texture_id
                    })
                    .is_some()
                {
                    sprites_end += 1;
                }
                self.monochrome_sprites_start = sprites_end;
                Some(PrimitiveBatch::MonochromeSprites {
                    texture_id,
                    range: sprites_start..sprites_end,
                })
            }
            PrimitiveKind::SubpixelSprite => {
                let texture_id = self.subpixel_sprites_iter.peek().unwrap().tile.texture_id;
                let sprites_start = self.subpixel_sprites_start;
                let mut sprites_end = sprites_start + 1;
                self.subpixel_sprites_iter.next();
                while self
                    .subpixel_sprites_iter
                    .next_if(|sprite| {
                        (sprite.order, batch_kind) < max_order_and_kind
                            && sprite.tile.texture_id == texture_id
                    })
                    .is_some()
                {
                    sprites_end += 1;
                }
                self.subpixel_sprites_start = sprites_end;
                Some(PrimitiveBatch::SubpixelSprites {
                    texture_id,
                    range: sprites_start..sprites_end,
                })
            }
            PrimitiveKind::PolychromeSprite => {
                let first_sprite = self.polychrome_sprites_iter.peek().unwrap();
                let texture_id = first_sprite.tile.texture_id;
                let smoothed = has_corner_smoothing(first_sprite.corner_smoothing);
                let sprites_start = self.polychrome_sprites_start;
                let mut sprites_end = sprites_start + 1;
                self.polychrome_sprites_iter.next();
                while self
                    .polychrome_sprites_iter
                    .next_if(|sprite| {
                        (sprite.order, batch_kind) < max_order_and_kind
                            && sprite.tile.texture_id == texture_id
                            && has_corner_smoothing(sprite.corner_smoothing) == smoothed
                    })
                    .is_some()
                {
                    sprites_end += 1;
                }
                self.polychrome_sprites_start = sprites_end;
                Some(PrimitiveBatch::PolychromeSprites {
                    texture_id,
                    range: sprites_start..sprites_end,
                    smoothed,
                })
            }
            PrimitiveKind::Surface => {
                let surfaces_start = self.surfaces_start;
                let mut surfaces_end = surfaces_start + 1;
                self.surfaces_iter.next();
                while self
                    .surfaces_iter
                    .next_if(|surface| (surface.order, batch_kind) < max_order_and_kind)
                    .is_some()
                {
                    surfaces_end += 1;
                }
                self.surfaces_start = surfaces_end;
                Some(PrimitiveBatch::Surfaces(surfaces_start..surfaces_end))
            }
            PrimitiveKind::BackdropFilter => {
                let backdrop_filters_start = self.backdrop_filters_start;
                let mut backdrop_filters_end = backdrop_filters_start + 1;
                self.backdrop_filters_iter.next();
                while self
                    .backdrop_filters_iter
                    .next_if(|filter| (filter.order, batch_kind) < max_order_and_kind)
                    .is_some()
                {
                    backdrop_filters_end += 1;
                }
                self.backdrop_filters_start = backdrop_filters_end;
                Some(PrimitiveBatch::BackdropFilters(
                    backdrop_filters_start..backdrop_filters_end,
                ))
            }
            // Boundaries are emitted one at a time (never merged) so the renderer can switch
            // render targets at exactly the right point in the batch stream.
            PrimitiveKind::FilterBoundaryStart | PrimitiveKind::FilterBoundaryEnd => {
                let index = self.filter_boundaries_start;
                self.filter_boundaries_iter.next();
                self.filter_boundaries_start = index + 1;
                Some(PrimitiveBatch::FilterBoundary(index))
            }
        }
    }
}

#[derive(Debug)]
#[cfg_attr(
    all(
        any(target_os = "linux", target_os = "freebsd"),
        not(any(feature = "x11", feature = "wayland"))
    ),
    allow(dead_code)
)]
#[allow(missing_docs)]
pub enum PrimitiveBatch {
    Shadows {
        range: Range<usize>,
        smoothed: bool,
    },
    Quads {
        range: Range<usize>,
        smoothed: bool,
    },
    Paths(Range<usize>),
    Underlines(Range<usize>),
    MonochromeSprites {
        texture_id: AtlasTextureId,
        range: Range<usize>,
    },
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    SubpixelSprites {
        texture_id: AtlasTextureId,
        range: Range<usize>,
    },
    PolychromeSprites {
        texture_id: AtlasTextureId,
        range: Range<usize>,
        smoothed: bool,
    },
    Surfaces(Range<usize>),
    BackdropFilters(Range<usize>),
    /// A single content-filter group boundary; index into [`Scene::filter_boundaries`]. Read
    /// `is_start` to tell whether this opens the group (switch render target) or closes it
    /// (filter the offscreen target and composite it back).
    FilterBoundary(usize),
}

impl PrimitiveBatch {
    #[expect(missing_docs)]
    pub fn label(&self) -> String {
        match self {
            Self::Shadows { range, smoothed } => {
                format!("shadows ({}{})", range.len(), if *smoothed { ", smoothed" } else { "" })
            }
            Self::Quads { range, smoothed } => {
                format!("quads ({}{})", range.len(), if *smoothed { ", smoothed" } else { "" })
            }
            Self::Paths(range) => format!("paths ({})", range.len()),
            Self::Underlines(range) => format!("underlines ({})", range.len()),
            Self::MonochromeSprites { texture_id, range } => {
                format!(
                    "monochrome sprites ({}) on atlas {}",
                    range.len(),
                    texture_id.index
                )
            }
            Self::SubpixelSprites { texture_id, range } => {
                format!(
                    "subpixel sprites ({}) on atlas {}",
                    range.len(),
                    texture_id.index
                )
            }
            Self::PolychromeSprites {
                texture_id,
                range,
                smoothed,
            } => {
                format!(
                    "polychrome sprites ({}{}) on atlas {}",
                    range.len(),
                    if *smoothed { ", smoothed" } else { "" },
                    texture_id.index
                )
            }
            Self::Surfaces(range) => format!("surfaces ({})", range.len()),
            Self::BackdropFilters(range) => format!("backdrop filters ({})", range.len()),
            Self::FilterBoundary(ix) => format!("filter boundary ({ix})"),
        }
    }
}

#[derive(Debug, Copy, Clone)]
#[repr(C)]
#[expect(missing_docs)]
pub struct Quad<B = Background> {
    pub order: DrawOrder,
    pub border_style: BorderStyle,
    pub border_dashed_length: f32,
    pub border_dashed_gap: f32,
    pub bounds: Bounds<ScaledPixels>,
    pub content_mask: ContentMask<ScaledPixels>,
    pub background: B,
    pub border_color: B,
    pub corner_radii: Corners<ScaledPixels>,
    pub border_widths: Edges<ScaledPixels>,
    pub corner_smoothing: f32,
    /// Reference to the clip chain this quad was painted under (see [`Scene::mask_chains`]);
    /// `0` means no chain.
    pub mask_chain: u32,
    /// Transform applied at draw time, around the element's center (defaults to the identity).
    pub transformation: TransformationMatrix,
}

impl Quad {
    fn with_colors(&self, background: GpuBackground, border_color: GpuBackground) -> Quad<GpuBackground> {
        Quad {
            order: self.order,
            border_style: self.border_style,
            border_dashed_length: self.border_dashed_length,
            border_dashed_gap: self.border_dashed_gap,
            bounds: self.bounds,
            content_mask: self.content_mask,
            background,
            border_color,
            corner_radii: self.corner_radii,
            border_widths: self.border_widths,
            corner_smoothing: self.corner_smoothing,
            mask_chain: self.mask_chain,
            transformation: self.transformation,
        }
    }
}

impl<B: Default> Default for Quad<B> {
    fn default() -> Self {
        Self {
            order: Default::default(),
            border_style: BorderStyle::default(),
            border_dashed_length: DEFAULT_BORDER_DASHED_LENGTH,
            border_dashed_gap: DEFAULT_BORDER_DASHED_GAP,
            bounds: Default::default(),
            content_mask: Default::default(),
            background: Default::default(),
            border_color: Default::default(),
            corner_radii: Default::default(),
            border_widths: Default::default(),
            corner_smoothing: 0.0,
            mask_chain: 0,
            transformation: TransformationMatrix::default(),
        }
    }
}

impl From<Quad> for Primitive {
    fn from(quad: Quad) -> Self {
        Primitive::Quad(quad)
    }
}

#[derive(Debug, Copy, Clone)]
#[repr(C)]
#[expect(missing_docs)]
pub struct Underline {
    pub order: DrawOrder,
    /// Reference to the clip chain (see [`Scene::mask_chains`]); `0` means no chain.
    pub mask_chain: u32,

    pub bounds: Bounds<ScaledPixels>,
    pub content_mask: ContentMask<ScaledPixels>,
    pub color: SceneHsla,
    pub thickness: ScaledPixels,
    pub wavy: PaddedBool32,
    /// The matrix the underline's vertices are drawn through (an ancestor CSS
    /// transform). Passed alongside the bounds so shaders can transform the
    /// axis-aligned position into the ancestor's space before rounding it to
    /// device pixels.
    pub transformation: TransformationMatrix,
    /// Pads the stride to 128 bytes. Direct3D 11 raw-buffer views require 16-byte-aligned
    /// byte offsets, and sprite/underline batches address instances at `index * stride`.
    pub padding: [u32; 2],
}

impl From<Underline> for Primitive {
    fn from(underline: Underline) -> Self {
        Primitive::Underline(underline)
    }
}

#[derive(Debug, Copy, Clone)]
#[repr(C)]
#[expect(missing_docs)]
pub struct Shadow<B = Background> {
    pub order: DrawOrder,
    pub blur_radius: ScaledPixels,
    pub bounds: Bounds<ScaledPixels>,
    pub corner_radii: Corners<ScaledPixels>,
    pub content_mask: ContentMask<ScaledPixels>,
    /// The shadow color or gradient.
    pub color: B,
    pub element_bounds: Bounds<ScaledPixels>,
    pub element_corner_radii: Corners<ScaledPixels>,
    /// Bit 0: `1` for an inset shadow, `0` for a drop shadow. The remaining 31 bits carry the
    /// packed clip-chain reference (see [`Scene::mask_chains`]); packing both into the existing
    /// field keeps the shadow stride at 208 bytes instead of growing the instance by 16.
    pub inset_and_mask_chain: u32,
    pub corner_smoothing: f32,
}

impl Shadow {
    fn with_color(&self, color: GpuBackground) -> Shadow<GpuBackground> {
        Shadow {
            order: self.order,
            blur_radius: self.blur_radius,
            bounds: self.bounds,
            corner_radii: self.corner_radii,
            content_mask: self.content_mask,
            color,
            element_bounds: self.element_bounds,
            element_corner_radii: self.element_corner_radii,
            inset_and_mask_chain: self.inset_and_mask_chain,
            corner_smoothing: self.corner_smoothing,
        }
    }


    /// Packs the inset flag and clip-chain reference into one word. The chain reference has a
    /// 7-bit length, so its top bit is always zero and the shift is lossless.
    pub fn pack_inset_and_mask_chain(inset: bool, mask_chain: u32) -> u32 {
        (mask_chain << 1) | inset as u32
    }

}

impl<B> Shadow<B> {
    /// The packed clip-chain reference stored in the high bits of the inset word.
    pub fn mask_chain(&self) -> u32 {
        self.inset_and_mask_chain >> 1
    }

    /// Replaces the packed clip-chain reference, preserving the inset flag.
    pub fn set_mask_chain(&mut self, mask_chain: u32) {
        self.inset_and_mask_chain =
            Shadow::pack_inset_and_mask_chain(self.inset_and_mask_chain & 1 != 0, mask_chain);
    }

    /// Whether this is an inset shadow.
    pub fn inset(&self) -> bool {
        self.inset_and_mask_chain & 1 != 0
    }
}

impl From<Shadow> for Primitive {
    fn from(shadow: Shadow) -> Self {
        Primitive::Shadow(shadow)
    }
}

/// A backdrop filter blurs (and may otherwise filter) the content already rendered behind
/// `bounds`, compositing the result into a rounded rectangle — the frosted-glass effect.
/// Emitted by [`crate::Window::paint_backdrop_filter`]; produces the CSS `backdrop-filter` effect.
#[derive(Default, Debug, Clone)]
#[expect(missing_docs)]
pub struct BackdropFilter {
    pub order: DrawOrder,
    pub bounds: Bounds<ScaledPixels>,
    pub content_mask: ContentMask<ScaledPixels>,
    pub corner_radii: Corners<ScaledPixels>,
    /// The filter chain applied to the backdrop, in scene (device-pixel) space. Identity filters
    /// are dropped at paint time, so a `BackdropFilter` is only emitted when this is non-empty.
    ///
    /// Inline capacity is 4: a `SmallVec<[ScaledFilter; 4]>` is the same size as capacity 1 here
    /// (the heap repr already occupies that space), so chains up to 4 filters avoid allocating
    /// at no extra struct size.
    pub filters: SmallVec<[ScaledFilter; 4]>,
    /// Element opacity captured at paint time, multiplied into the composited result.
    pub opacity: f32,
    /// Reference to the clip chain (see [`Scene::mask_chains`]); `0` means no chain.
    pub mask_chain: u32,
}

impl From<BackdropFilter> for Primitive {
    fn from(filter: BackdropFilter) -> Self {
        Primitive::BackdropFilter(filter)
    }
}

/// The start or end marker of a content-filter (`filter`) isolation group. The element's
/// subtree is painted between a matched start/end pair; the renderer redirects that span into
/// an offscreen target, filters it, and composites it back at `bounds`. Produces the CSS
/// `filter` effect (e.g. blurring the element and its children as a single group).
#[derive(Debug, Clone)]
#[expect(missing_docs)]
pub struct FilterBoundary {
    pub order: DrawOrder,
    pub bounds: Bounds<ScaledPixels>,
    pub content_mask: ContentMask<ScaledPixels>,
    pub corner_radii: Corners<ScaledPixels>,
    /// The filter chain applied to the isolated group, in scene (device-pixel) space. Identity
    /// filters are dropped at paint time, so a `FilterBoundary` is only emitted when non-empty.
    /// Inline capacity 4 (same struct size as 1 here — see [`BackdropFilter::filters`]).
    pub filters: SmallVec<[ScaledFilter; 4]>,
    pub opacity: f32,
    /// `true` for the start marker (opens the group), `false` for the end marker (closes it).
    pub is_start: bool,
    /// Reference to the clip chain (see [`Scene::mask_chains`]); `0` means no chain.
    pub mask_chain: u32,
    /// Whether this boundary is a group-level rounded clip rather than a filter group.
    ///
    /// A clip group renders its subtree into the isolated target and composites it back once,
    /// clipped to `bounds`/`corner_radii`, instead of applying the rounded mask to every child
    /// primitive. This matches CSS `overflow: hidden` + `border-radius` / `clip-path` at the
    /// group level.
    pub clip_group: bool,
}

impl From<FilterBoundary> for Primitive {
    fn from(boundary: FilterBoundary) -> Self {
        Primitive::FilterBoundary(boundary)
    }
}

/// The style of a border.
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[repr(C)]
pub enum BorderStyle {
    /// A solid border.
    #[default]
    Solid = 0,
    /// A dashed border.
    Dashed = 1,
}

/// A data type representing a 2 dimensional transformation that can be applied to an element.
#[derive(Debug, Clone, Copy, PartialEq)]
#[repr(C)]
pub struct TransformationMatrix {
    /// 2x2 matrix containing rotation and scale,
    /// stored row-major
    pub rotation_scale: [[f32; 2]; 2],
    /// translation vector
    pub translation: [f32; 2],
}

impl Eq for TransformationMatrix {}

impl TransformationMatrix {
    /// The unit matrix, has no effect.
    pub fn unit() -> Self {
        Self {
            rotation_scale: [[1.0, 0.0], [0.0, 1.0]],
            translation: [0.0, 0.0],
        }
    }

    /// Move the origin by a given point
    pub fn translate(mut self, point: Point<ScaledPixels>) -> Self {
        self.compose(Self {
            rotation_scale: [[1.0, 0.0], [0.0, 1.0]],
            translation: [point.x.0, point.y.0],
        })
    }

    /// Clockwise rotation in radians around the origin
    pub fn rotate(self, angle: Radians) -> Self {
        self.compose(Self {
            rotation_scale: [
                [angle.0.cos(), -angle.0.sin()],
                [angle.0.sin(), angle.0.cos()],
            ],
            translation: [0.0, 0.0],
        })
    }

    /// Scale around the origin
    pub fn scale(self, size: Size<f32>) -> Self {
        self.compose(Self {
            rotation_scale: [[size.width, 0.0], [0.0, size.height]],
            translation: [0.0, 0.0],
        })
    }

    /// Perform matrix multiplication with another transformation
    /// to produce a new transformation that is the result of
    /// applying both transformations: first, `other`, then `self`.
    #[inline]
    pub fn compose(self, other: TransformationMatrix) -> TransformationMatrix {
        if other == Self::unit() {
            return self;
        }
        // Perform matrix multiplication
        TransformationMatrix {
            rotation_scale: [
                [
                    self.rotation_scale[0][0] * other.rotation_scale[0][0]
                        + self.rotation_scale[0][1] * other.rotation_scale[1][0],
                    self.rotation_scale[0][0] * other.rotation_scale[0][1]
                        + self.rotation_scale[0][1] * other.rotation_scale[1][1],
                ],
                [
                    self.rotation_scale[1][0] * other.rotation_scale[0][0]
                        + self.rotation_scale[1][1] * other.rotation_scale[1][0],
                    self.rotation_scale[1][0] * other.rotation_scale[0][1]
                        + self.rotation_scale[1][1] * other.rotation_scale[1][1],
                ],
            ],
            translation: [
                self.translation[0]
                    + self.rotation_scale[0][0] * other.translation[0]
                    + self.rotation_scale[0][1] * other.translation[1],
                self.translation[1]
                    + self.rotation_scale[1][0] * other.translation[0]
                    + self.rotation_scale[1][1] * other.translation[1],
            ],
        }
    }

    /// Apply transformation to a point, mainly useful for debugging
    pub fn apply(&self, point: Point<Pixels>) -> Point<Pixels> {
        let input = [point.x.0, point.y.0];
        let mut output = self.translation;
        for (i, output_cell) in output.iter_mut().enumerate() {
            for (k, input_cell) in input.iter().enumerate() {
                *output_cell += self.rotation_scale[i][k] * *input_cell;
            }
        }
        Point::new(output[0].into(), output[1].into())
    }

    /// Whether this matrix maps axis-aligned rectangles to axis-aligned rectangles, i.e.
    /// it is a pure translate/scale with no rotation or skew.
    pub fn is_axis_aligned(&self) -> bool {
        self.rotation_scale[0][1] == 0.0 && self.rotation_scale[1][0] == 0.0
    }

    /// Maps a point in scaled (device-pixel) space through this matrix.
    fn map_scaled_point(&self, point: Point<ScaledPixels>) -> Point<ScaledPixels> {
        Point::new(
            ScaledPixels(
                self.rotation_scale[0][0] * point.x.0
                    + self.rotation_scale[0][1] * point.y.0
                    + self.translation[0],
            ),
            ScaledPixels(
                self.rotation_scale[1][0] * point.x.0
                    + self.rotation_scale[1][1] * point.y.0
                    + self.translation[1],
            ),
        )
    }

    /// Maps an axis-aligned rectangle through this matrix. Exact when
    /// [`is_axis_aligned`](Self::is_axis_aligned) holds; negative scales are normalized so the
    /// result stays a well-formed rectangle.
    pub fn map_rect(&self, rect: Bounds<ScaledPixels>) -> Bounds<ScaledPixels> {
        let origin = self.map_scaled_point(rect.origin);
        let bottom_right = self.map_scaled_point(rect.bottom_right());
        Bounds::from_corners(
            Point::new(
                ScaledPixels(origin.x.0.min(bottom_right.x.0)),
                ScaledPixels(origin.y.0.min(bottom_right.y.0)),
            ),
            Point::new(
                ScaledPixels(origin.x.0.max(bottom_right.x.0)),
                ScaledPixels(origin.y.0.max(bottom_right.y.0)),
            ),
        )
    }

    /// The axis-aligned bounding box of `rect` mapped through this matrix. Unlike
    /// [`map_rect`](Self::map_rect) this is also correct for rotation and skew: all four
    /// corners are mapped and folded.
    pub fn aabb_of_rect(&self, rect: Bounds<ScaledPixels>) -> Bounds<ScaledPixels> {
        let bottom_right = rect.bottom_right();
        let corners = [
            rect.origin,
            Point::new(bottom_right.x, rect.origin.y),
            bottom_right,
            Point::new(rect.origin.x, bottom_right.y),
        ];
        let mut min = self.map_scaled_point(corners[0]);
        let mut max = min;
        for corner in &corners[1..] {
            let mapped = self.map_scaled_point(*corner);
            min = Point::new(
                ScaledPixels(min.x.0.min(mapped.x.0)),
                ScaledPixels(min.y.0.min(mapped.y.0)),
            );
            max = Point::new(
                ScaledPixels(max.x.0.max(mapped.x.0)),
                ScaledPixels(max.y.0.max(mapped.y.0)),
            );
        }
        Bounds::from_corners(min, max)
    }
}

impl Default for TransformationMatrix {
    fn default() -> Self {
        Self::unit()
    }
}

#[derive(Copy, Clone, Debug)]
#[repr(C)]
#[expect(missing_docs)]
pub struct MonochromeSprite {
    pub order: DrawOrder,
    /// Reference to the clip chain (see [`Scene::mask_chains`]); `0` means no chain.
    pub mask_chain: u32,
    pub bounds: Bounds<ScaledPixels>,
    pub content_mask: ContentMask<ScaledPixels>,
    pub color: SceneHsla,
    pub tile: AtlasTile,
    pub transformation: TransformationMatrix,
}

impl From<MonochromeSprite> for Primitive {
    fn from(sprite: MonochromeSprite) -> Self {
        Primitive::MonochromeSprite(sprite)
    }
}

#[derive(Copy, Clone, Debug)]
#[repr(C)]
#[expect(missing_docs)]
pub struct SubpixelSprite {
    pub order: DrawOrder,
    /// Reference to the clip chain (see [`Scene::mask_chains`]); `0` means no chain.
    pub mask_chain: u32,

    pub bounds: Bounds<ScaledPixels>,
    pub content_mask: ContentMask<ScaledPixels>,
    pub color: SceneHsla,
    pub tile: AtlasTile,
    pub transformation: TransformationMatrix,
}

impl From<SubpixelSprite> for Primitive {
    fn from(sprite: SubpixelSprite) -> Self {
        Primitive::SubpixelSprite(sprite)
    }
}

#[derive(Copy, Clone, Debug)]
#[repr(C)]
#[expect(missing_docs)]
pub struct PolychromeSprite {
    pub order: DrawOrder,
    pub grayscale: PaddedBool32,
    pub opacity: f32,
    pub corner_smoothing: f32,
    pub bounds: Bounds<ScaledPixels>,
    pub content_mask: ContentMask<ScaledPixels>,
    pub corner_radii: Corners<ScaledPixels>,
    pub tile: AtlasTile,
    /// The matrix the sprite is drawn through (an ancestor CSS transform).
    /// Only the vertex positions are transformed; the fragment shader samples
    /// the tile via `local_position` in the untransformed (pre-paint) space.
    pub transformation: TransformationMatrix,
    /// Reference to the clip chain (see [`Scene::mask_chains`]); `0` means no chain.
    pub mask_chain: u32,
    /// Pads the stride to 160 bytes so every instance address is 16-byte aligned, as D3D11
    /// raw-buffer views require. See [`Underline::padding`].
    pub padding1: u32,
}

impl From<PolychromeSprite> for Primitive {
    fn from(sprite: PolychromeSprite) -> Self {
        Primitive::PolychromeSprite(sprite)
    }
}

#[derive(Clone, Debug)]
#[allow(missing_docs)]
pub struct PaintSurface {
    pub order: DrawOrder,
    pub bounds: Bounds<ScaledPixels>,
    pub content_mask: ContentMask<ScaledPixels>,
    #[cfg(target_os = "macos")]
    pub image_buffer: core_video::pixel_buffer::CVPixelBuffer,
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    pub texture: std::sync::Arc<dyn std::any::Any + Send + Sync>,
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    pub texture_size: Size<crate::DevicePixels>,
}

impl From<PaintSurface> for Primitive {
    fn from(surface: PaintSurface) -> Self {
        Primitive::Surface(surface)
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
#[expect(missing_docs)]
pub struct PathId(pub usize);

/// A line made up of a series of vertices and control points.
#[derive(Clone, Debug)]
#[expect(missing_docs)]
pub struct Path<P: Clone + Debug + Default + PartialEq, B = Background> {
    pub id: PathId,
    pub order: DrawOrder,
    pub bounds: Bounds<P>,
    pub content_mask: ContentMask<P>,
    pub vertices: Vec<PathVertex<P>>,
    pub color: B,
    /// Reference to the clip chain (see [`Scene::mask_chains`]); `0` means no chain.
    pub mask_chain: u32,
    start: Point<P>,
    current: Point<P>,
    contour_count: usize,
}

impl<P: Clone + Debug + Default + PartialEq> Path<P> {
    /// Replace authoring paint with packed GPU paint for this scene.
    #[doc(hidden)]
    pub fn into_gpu(self, color: GpuBackground) -> Path<P, GpuBackground> {
        Path {
            id: self.id,
            order: self.order,
            bounds: self.bounds,
            content_mask: self.content_mask,
            vertices: self.vertices,
            color,
            mask_chain: self.mask_chain,
            start: self.start,
            current: self.current,
            contour_count: self.contour_count,
        }
    }
}

impl Path<Pixels> {
    /// Create a new path with the given starting point.
    pub fn new(start: Point<Pixels>) -> Self {
        Self {
            id: PathId(0),
            order: DrawOrder::default(),
            vertices: Vec::new(),
            start,
            current: start,
            bounds: Bounds {
                origin: start,
                size: Default::default(),
            },
            content_mask: Default::default(),
            color: Default::default(),
            mask_chain: 0,
            contour_count: 0,
        }
    }

    /// Scale this path by the given factor.
    pub fn scale(&self, factor: f32) -> Path<ScaledPixels> {
        Path {
            id: self.id,
            order: self.order,
            bounds: self.bounds.scale(factor),
            content_mask: self.content_mask.scale(factor),
            vertices: self
                .vertices
                .iter()
                .map(|vertex| vertex.scale(factor))
                .collect(),
            start: self.start.map(|start| start.scale(factor)),
            current: self.current.scale(factor),
            contour_count: self.contour_count,
            color: self.color.clone(),
            mask_chain: self.mask_chain,
        }
    }

    /// Move the start, current point to the given point.
    pub fn move_to(&mut self, to: Point<Pixels>) {
        self.contour_count += 1;
        self.start = to;
        self.current = to;
    }

    /// Draw a straight line from the current point to the given point.
    pub fn line_to(&mut self, to: Point<Pixels>) {
        self.contour_count += 1;
        if self.contour_count > 1 {
            self.push_triangle(
                (self.start, self.current, to),
                (point(0., 1.), point(0., 1.), point(0., 1.)),
            );
        }
        self.current = to;
    }

    /// Draw a curve from the current point to the given point, using the given control point.
    pub fn curve_to(&mut self, to: Point<Pixels>, ctrl: Point<Pixels>) {
        self.contour_count += 1;
        if self.contour_count > 1 {
            self.push_triangle(
                (self.start, self.current, to),
                (point(0., 1.), point(0., 1.), point(0., 1.)),
            );
        }

        self.push_triangle(
            (self.current, ctrl, to),
            (point(0., 0.), point(0.5, 0.), point(1., 1.)),
        );
        self.current = to;
    }

    /// Push a triangle to the Path.
    pub fn push_triangle(
        &mut self,
        xy: (Point<Pixels>, Point<Pixels>, Point<Pixels>),
        st: (Point<f32>, Point<f32>, Point<f32>),
    ) {
        self.bounds = self
            .bounds
            .union(&Bounds {
                origin: xy.0,
                size: Default::default(),
            })
            .union(&Bounds {
                origin: xy.1,
                size: Default::default(),
            })
            .union(&Bounds {
                origin: xy.2,
                size: Default::default(),
            });

        self.vertices.push(PathVertex {
            xy_position: xy.0,
            st_position: st.0,
            content_mask: Default::default(),
        });
        self.vertices.push(PathVertex {
            xy_position: xy.1,
            st_position: st.1,
            content_mask: Default::default(),
        });
        self.vertices.push(PathVertex {
            xy_position: xy.2,
            st_position: st.2,
            content_mask: Default::default(),
        });
    }
}

impl<T, B> Path<T, B>
where
    T: Clone + Debug + Default + PartialEq + PartialOrd + Add<T, Output = T> + Sub<Output = T>,
{
    #[allow(unused)]
    #[expect(missing_docs)]
    pub fn clipped_bounds(&self) -> Bounds<T> {
        self.bounds.intersect(&self.content_mask.bounds)
    }
}

impl From<Path<ScaledPixels>> for Primitive {
    fn from(path: Path<ScaledPixels>) -> Self {
        Primitive::Path(path)
    }
}

#[derive(Clone, Debug)]
#[repr(C)]
#[expect(missing_docs)]
pub struct PathVertex<P: Clone + Debug + Default + PartialEq> {
    pub xy_position: Point<P>,
    pub st_position: Point<f32>,
    pub content_mask: ContentMask<P>,
}

#[expect(missing_docs)]
impl PathVertex<Pixels> {
    pub fn scale(&self, factor: f32) -> PathVertex<ScaledPixels> {
        PathVertex {
            xy_position: self.xy_position.scale(factor),
            st_position: self.st_position,
            content_mask: self.content_mask.scale(factor),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Point, Size};

    fn sp(value: f32) -> ScaledPixels {
        ScaledPixels(value)
    }

    /// All test primitives cover the same region so the bounds tree assigns strictly
    /// increasing orders in insertion order — making the expected batch order deterministic.
    fn full_bounds() -> Bounds<ScaledPixels> {
        Bounds {
            origin: Point {
                x: sp(0.0),
                y: sp(0.0),
            },
            size: Size {
                width: sp(100.0),
                height: sp(100.0),
            },
        }
    }

    fn mask() -> ContentMask<ScaledPixels> {
        ContentMask {
            bounds: full_bounds(),
            corner_radii: Corners::default(),

            fade_out: Default::default(),
        }
    }

    fn quad() -> Quad {
        Quad {
            bounds: full_bounds(),
            content_mask: mask(),
            ..Default::default()
        }
    }

    #[test]
    fn linear_gradient_arena_reuses_shared_ramps_and_remaps_replay() {
        use crate::{linear_color_stop, linear_gradient, rgb};
        let a = linear_gradient(90.0, [0.0, 0.5, 1.0].map(|at| linear_color_stop(rgb(0), at)));
        let b = linear_gradient(90.0, [0.0, 0.25, 0.75, 1.0].map(|at| linear_color_stop(rgb(0xffffff), at)));
        let mut previous = Scene::default();
        previous.insert_primitive(quad());
        assert!(previous.gradient_stops.is_empty());
        previous.insert_primitive(Quad {
            background: a.clone(),
            border_color: a.clone(),
            ..quad()
        });
        assert_eq!(previous.gradient_stops, a.stops());
        let old = previous.quads[1].background;
        assert_eq!(previous.quads[1].border_color, old);

        let mut replay = Scene::default();
        replay.pack_background(&b);
        replay.replay(1..2, &previous);
        assert_eq!(replay.gradient_stops, [b.stops(), a.stops()].concat());
        let expected = a.gpu_packed(Some((4, 3)));
        assert_ne!(old, expected);
        assert_eq!(replay.quads[0].background, expected);
        assert_eq!(replay.quads[0].border_color, expected);
        replay.clear();
        assert_eq!(replay.pack_background(&a), old);
    }

    #[test]
    fn mask_chain_intern_dedupes_by_content_and_tracks_fingerprint() {
        let mut scene = Scene::default();
        let rounded = ContentMask {
            bounds: full_bounds(),
            corner_radii: Corners {
                top_left: sp(4.0),
                top_right: sp(4.0),
                bottom_right: sp(4.0),
                bottom_left: sp(4.0),
            },
            fade_out: Default::default(),
        };
        let square = mask();

        let first = scene.intern_mask_chain(&[rounded, square]);
        assert_eq!(first >> 24, 2, "the reference must pack the chain length");
        assert_eq!(first & 0x00FF_FFFF, 0, "the first chain starts at offset 0");
        assert_eq!(scene.mask_chains.len(), 2);
        let fingerprint = scene.mask_chains_fingerprint();

        let deduped = scene.intern_mask_chain(&[rounded, square]);
        assert_eq!(deduped, first, "identical chains must share a reference");
        assert_eq!(scene.mask_chains.len(), 2, "dedup must not append again");
        assert_eq!(
            scene.mask_chains_fingerprint(),
            fingerprint,
            "dedup must not move the fingerprint"
        );

        let _ = scene.intern_mask_chain(&[square]);
        assert_eq!(scene.mask_chains.len(), 3);
        assert_ne!(scene.mask_chains_fingerprint(), fingerprint);

        scene.clear();
        assert!(scene.mask_chains.is_empty());
        assert_eq!(scene.mask_chains_fingerprint(), 0);
    }

    /// A 100x100 quad whose bounds don't overlap `full_bounds()` (used to exercise the
    /// order-reuse path: non-overlapping content reuses low draw-orders).
    fn detached_quad() -> Quad {
        let bounds = Bounds {
            origin: Point {
                x: sp(200.0),
                y: sp(200.0),
            },
            size: Size {
                width: sp(100.0),
                height: sp(100.0),
            },
        };
        Quad {
            bounds,
            content_mask: ContentMask {
                bounds,
                corner_radii: Corners::default(),

                fade_out: Default::default(),
            },
            ..Default::default()
        }
    }

    fn boundary(is_start: bool) -> FilterBoundary {
        FilterBoundary {
            order: 0,
            bounds: full_bounds(),
            content_mask: mask(),
            corner_radii: Corners::default(),
            filters: smallvec::smallvec![ScaledFilter::Blur(sp(8.0))],
            opacity: 1.0,
            is_start,
            mask_chain: 0,
            clip_group: false,
        }
    }

    fn backdrop() -> BackdropFilter {
        BackdropFilter {
            bounds: full_bounds(),
            content_mask: mask(),
            corner_radii: Corners::default(),
            filters: smallvec::smallvec![ScaledFilter::Blur(sp(20.0))],
            opacity: 1.0,
            ..Default::default()
        }
    }

    #[test]
    fn corner_smoothing_splits_quad_batches() {
        let mut scene = Scene::default();
        let mask = ContentMask {
            bounds: Bounds {
                origin: point(ScaledPixels(0.0), ScaledPixels(0.0)),
                size: Size {
                    width: ScaledPixels(64.0),
                    height: ScaledPixels(64.0),
                },
            },
            ..Default::default()
        };
        scene.insert_primitive(Quad {
            bounds: Bounds {
                origin: point(ScaledPixels(0.0), ScaledPixels(0.0)),
                size: Size {
                    width: ScaledPixels(10.0),
                    height: ScaledPixels(10.0),
                },
            },
            content_mask: mask,
            ..Default::default()
        });
        scene.insert_primitive(Quad {
            bounds: Bounds {
                origin: point(ScaledPixels(20.0), ScaledPixels(20.0)),
                size: Size {
                    width: ScaledPixels(10.0),
                    height: ScaledPixels(10.0),
                },
            },
            content_mask: mask,
            corner_smoothing: 1.0,
            ..Default::default()
        });
        scene.finish();
        let labels: Vec<String> = scene.batches().map(|batch| batch.label()).collect();
        assert_eq!(
            labels.iter().filter(|label| label.starts_with("quads")).count(),
            2,
            "plain and smoothed quads must not share a draw batch: {labels:?}"
        );
        assert!(
            labels.iter().any(|label| label.contains("smoothed")),
            "the smoothed quad batch must be marked: {labels:?}"
        );
    }

    fn batch_kinds(scene: &mut Scene) -> Vec<&'static str> {
        scene.finish();
        scene
            .batches()
            .map(|batch| match batch {
                PrimitiveBatch::Quads { .. } => "quad",
                PrimitiveBatch::BackdropFilters(_) => "backdrop",
                PrimitiveBatch::FilterBoundary(ix) => {
                    if scene.filter_boundaries[ix].is_start {
                        "start"
                    } else {
                        "end"
                    }
                }
                _ => "other",
            })
            .collect()
    }

    #[test]
    fn content_filter_group_brackets_its_children() {
        let mut scene = Scene::default();
        // Background painted before the filtered element.
        scene.insert_primitive(quad());
        // A content-filtered element: start marker, its child, end marker.
        scene.insert_primitive(boundary(true));
        scene.insert_primitive(quad());
        scene.insert_primitive(boundary(false));

        // The start must precede the group's child and the end must follow it, so the
        // renderer can redirect rendering for exactly the group's span.
        assert_eq!(
            batch_kinds(&mut scene),
            vec!["quad", "start", "quad", "end"]
        );
    }

    #[test]
    fn clip_group_brackets_children_outside_its_bounds() {
        let mut scene = Scene::default();
        let clip_boundary = |is_start| FilterBoundary {
            clip_group: true,
            filters: Default::default(),
            corner_radii: Corners::all(sp(8.0)),
            ..boundary(is_start)
        };
        scene.insert_primitive(quad());
        scene.insert_primitive(clip_boundary(true));
        scene.insert_primitive(detached_quad());
        scene.insert_primitive(clip_boundary(false));

        assert_eq!(batch_kinds(&mut scene), ["quad", "start", "quad", "end"]);
    }

    #[test]
    fn filter_boundaries_split_enclosing_paint_layer_batches_on_replay() {
        let layer_bounds = Bounds {
            origin: full_bounds().origin,
            size: Size {
                width: sp(320.0),
                height: sp(320.0),
            },
        };
        let expected = ["quad", "start", "quad", "start", "quad", "end", "quad", "end", "quad"];
        let mut scene = Scene::default();
        scene.push_layer(layer_bounds);
        scene.insert_primitive(quad());
        let start = scene.len();
        scene.insert_primitive(boundary(true));
        scene.insert_primitive(quad());
        scene.insert_primitive(boundary(true));
        scene.insert_primitive(detached_quad());
        scene.insert_primitive(boundary(false));
        scene.insert_primitive(quad());
        scene.insert_primitive(boundary(false));
        let subtree = start..scene.len();
        scene.insert_primitive(quad());
        scene.pop_layer();
        assert_eq!(batch_kinds(&mut scene), expected);

        let mut replayed = Scene::default();
        replayed.push_layer(layer_bounds);
        replayed.insert_primitive(quad());
        replayed.replay(subtree, &scene);
        replayed.insert_primitive(quad());
        replayed.pop_layer();
        assert_eq!(batch_kinds(&mut replayed), expected);
    }

    // Note: this validates only the *scene ordering* of nested filter boundaries (start/child/
    // end interleaving), not that a renderer actually isolates both levels — that depends on the
    // backend's group-texture pool (see MAX_FILTER_DEPTH) and is exercised by the `blur` example.
    #[test]
    fn nested_content_filters_emit_well_nested_ordering() {
        let mut scene = Scene::default();
        scene.insert_primitive(boundary(true)); // outer start
        scene.insert_primitive(quad()); // outer child
        scene.insert_primitive(boundary(true)); // inner start
        scene.insert_primitive(quad()); // inner child
        scene.insert_primitive(boundary(false)); // inner end
        scene.insert_primitive(boundary(false)); // outer end

        assert_eq!(
            batch_kinds(&mut scene),
            vec!["start", "quad", "start", "quad", "end", "end"]
        );
    }

    #[test]
    fn content_after_a_filter_group_sorts_above_it() {
        let mut scene = Scene::default();
        // A content-filtered element: start marker, its child, end marker.
        scene.insert_primitive(boundary(true));
        scene.insert_primitive(quad());
        scene.insert_primitive(boundary(false));
        // A sibling painted after the group that does NOT overlap it. Without the close-time
        // order-floor it would reuse the lowest order, tie with the start marker, and be swept
        // into the group (start, quad, quad, end); it must instead sort after the end marker.
        scene.insert_primitive(detached_quad());

        assert_eq!(
            batch_kinds(&mut scene),
            vec!["start", "quad", "end", "quad"]
        );
    }

    #[test]
    fn backdrop_filter_sorts_before_a_later_overlapping_quad() {
        let mut scene = Scene::default();
        // Content behind the frosted panel.
        scene.insert_primitive(quad());
        // The panel: its backdrop snapshot, then its (translucent) background quad on top.
        scene.insert_primitive(backdrop());
        scene.insert_primitive(quad());

        assert_eq!(batch_kinds(&mut scene), vec!["quad", "backdrop", "quad"]);
    }
}
