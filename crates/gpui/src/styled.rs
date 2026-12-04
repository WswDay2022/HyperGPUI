use crate::{
    self as hgpui, AbsoluteLength, AlignContent, AlignItems, AlignSelf, BorderStyle, CssTransform,
    CursorStyle, DefiniteLength, Display, Fill, Filter, FlexDirection, FlexWrap, Font, FontFeatures,
    FontStyle, FontWeight, GridPlacement, GridTemplate, GridTemplateMinSize, JustifyContent, Length,
    Pixels, SharedString, StrikethroughStyle, StyleRefinement, TextAlign, TextOverflow,
    TextStyleRefinement, TextTransform, UnderlineStyle, WhiteSpace, px, relative, rems,
};
pub use hgpui_macros::{
    border_style_methods, box_shadow_style_methods, cursor_style_methods, margin_style_methods,
    overflow_style_methods, padding_style_methods, position_style_methods,
    visibility_style_methods,
};
use palette::{Hsla, IntoColor};
use refineable::Refineable;

const ELLIPSIS: SharedString = SharedString::new_static("…");

/// A trait for elements that can be styled.
/// Use this to opt-in to a utility CSS-like styling API.
// gate on rust-analyzer so rust-analyzer never needs to expand this macro, it takes up to 10 seconds to expand due to inefficiencies in rust-analyzers proc-macro srv
#[cfg_attr(
    all(any(feature = "inspector", debug_assertions), not(rust_analyzer)),
    hgpui_macros::derive_inspector_reflection
)]
pub trait Styled: Sized {
    /// Returns a reference to the style memory of this element.
    fn style(&mut self) -> &mut StyleRefinement;

    /// Applies the specified style properties without resetting unspecified ones.
    fn refine_style(mut self, refinement: &StyleRefinement) -> Self {
        self.style().refine(refinement);
        self
    }

    hgpui_macros::style_helpers!();
    hgpui_macros::visibility_style_methods!();
    hgpui_macros::margin_style_methods!();
    hgpui_macros::padding_style_methods!();
    hgpui_macros::position_style_methods!();
    hgpui_macros::overflow_style_methods!();
    hgpui_macros::cursor_style_methods!();
    hgpui_macros::border_style_methods!();
    hgpui_macros::box_shadow_style_methods!();
    hgpui_macros::transform_style_methods!();

    /// Blur this element's own content and children, like CSS `filter: blur(<radius>)`.
    ///
    /// This isolates the element's subtree, blurs it as a group, and composites the
    /// result back. To blur the content *behind* the element instead (frosted glass),
    /// use [`Styled::backdrop_blur`].
    ///
    /// The element's border stays crisp and opaque: taps that would leave its box mirror its
    /// edge content back inside, the way CSS `backdrop-filter` behaves (Chrome's edge mode
    /// `mirror` since 129). `filter: blur`'s own `edgeMode: none` would dissolve the border into
    /// whatever is behind it instead — on a light page, a white rim as wide as the blur. The
    /// blurred result still spreads up to 3σ past the box.
    ///
    /// *Appends* to the element's filter chain, so it composes with other convenience
    /// setters (`.blur(8.).<other_filter>()`). To replace the whole chain, use
    /// [`Styled::filter`].
    fn blur(mut self, radius: impl Into<Pixels>) -> Self {
        self.style()
            .filter
            .get_or_insert_with(Vec::new)
            .push(Filter::Blur(radius.into()));
        self
    }

    /// Mix this element's colors toward luminance, like CSS `filter: grayscale(<amount>)`.
    /// `1.0` is fully gray; values are clamped to `0..=1`.
    ///
    /// *Appends* to the element's filter chain, like [`Styled::blur`].
    fn grayscale(mut self, amount: f32) -> Self {
        self.style()
            .filter
            .get_or_insert_with(Vec::new)
            .push(Filter::Grayscale(amount));
        self
    }

    /// Mix this element's colors toward sepia, like CSS `filter: sepia(<amount>)`.
    /// `1.0` is fully sepia; values are clamped to `0..=1`.
    ///
    /// *Appends* to the element's filter chain, like [`Styled::blur`].
    fn sepia(mut self, amount: f32) -> Self {
        self.style()
            .filter
            .get_or_insert_with(Vec::new)
            .push(Filter::Sepia(amount));
        self
    }

    /// Scale this element's color saturation, like CSS `filter: saturate(<amount>)`.
    /// `0.0` is grayscale, `1.0` is unchanged, values above `1.0` oversaturate.
    ///
    /// *Appends* to the element's filter chain, like [`Styled::blur`].
    fn saturate(mut self, amount: f32) -> Self {
        self.style()
            .filter
            .get_or_insert_with(Vec::new)
            .push(Filter::Saturate(amount));
        self
    }

    /// Scale this element's brightness, like CSS `filter: brightness(<amount>)`.
    /// `1.0` is unchanged; negative values are clamped to `0.0`.
    ///
    /// *Appends* to the element's filter chain, like [`Styled::blur`].
    fn brightness(mut self, amount: f32) -> Self {
        self.style()
            .filter
            .get_or_insert_with(Vec::new)
            .push(Filter::Brightness(amount));
        self
    }

    /// Scale this element's contrast, like CSS `filter: contrast(<amount>)`.
    /// `1.0` is unchanged; negative values are clamped to `0.0`.
    ///
    /// *Appends* to the element's filter chain, like [`Styled::blur`].
    fn contrast(mut self, amount: f32) -> Self {
        self.style()
            .filter
            .get_or_insert_with(Vec::new)
            .push(Filter::Contrast(amount));
        self
    }

    /// Invert this element's colors, like CSS `filter: invert(<amount>)`.
    /// `1.0` is fully inverted; values are clamped to `0..=1`.
    ///
    /// *Appends* to the element's filter chain, like [`Styled::blur`].
    fn invert(mut self, amount: f32) -> Self {
        self.style()
            .filter
            .get_or_insert_with(Vec::new)
            .push(Filter::Invert(amount));
        self
    }

    /// Rotate this element's hue by `degrees`, like CSS `filter: hue-rotate(<angle>)`.
    ///
    /// *Appends* to the element's filter chain, like [`Styled::blur`].
    fn hue_rotate(mut self, degrees: f32) -> Self {
        self.style()
            .filter
            .get_or_insert_with(Vec::new)
            .push(Filter::HueRotate(degrees));
        self
    }

    /// Scale this element's alpha as a filter, like CSS `filter: opacity(<amount>)`.
    /// `1.0` is unchanged; values are clamped to `0..=1`.
    ///
    /// This differs from [`Styled::opacity`](crate::Styled::opacity), which scales the element
    /// and its descendants as a group without entering the filter chain.
    ///
    /// *Appends* to the element's filter chain, like [`Styled::blur`].
    fn filter_opacity(mut self, amount: f32) -> Self {
        self.style()
            .filter
            .get_or_insert_with(Vec::new)
            .push(Filter::Opacity(amount));
        self
    }

    /// Set (replacing any existing) the full list of filters applied to this element's own
    /// content, like CSS `filter`. To add a single filter to the chain instead, use the
    /// convenience setters such as [`Styled::blur`].
    fn filter(mut self, filters: impl Into<Vec<Filter>>) -> Self {
        self.style().filter = Some(filters.into());
        self
    }

    /// Blur the content rendered behind this element — a frosted-glass effect — like CSS
    /// `backdrop-filter: blur(<radius>)`. Typically paired with a translucent [`Styled::background`]
    /// so the background tints the blurred backdrop.
    ///
    /// The backdrop is taken from behind the element's own box: content outside the box mirrors
    /// its edge back in rather than bleeding across the border (Chrome's `mirror` edge mode since
    /// 129), so a panel moving over content introduces it smoothly.
    ///
    /// *Appends* to the element's backdrop-filter chain. To replace the whole chain, use
    /// [`Styled::backdrop_filter`].
    fn backdrop_blur(mut self, radius: impl Into<Pixels>) -> Self {
        self.style()
            .backdrop_filter
            .get_or_insert_with(Vec::new)
            .push(Filter::Blur(radius.into()));
        self
    }

    /// Desaturate the content behind this element, like CSS
    /// `backdrop-filter: grayscale(<amount>)`.
    ///
    /// *Appends* to the element's backdrop-filter chain, like [`Styled::backdrop_blur`].
    fn backdrop_grayscale(mut self, amount: f32) -> Self {
        self.style()
            .backdrop_filter
            .get_or_insert_with(Vec::new)
            .push(Filter::Grayscale(amount));
        self
    }

    /// Tint the content behind this element toward sepia, like CSS
    /// `backdrop-filter: sepia(<amount>)`.
    ///
    /// *Appends* to the element's backdrop-filter chain, like [`Styled::backdrop_blur`].
    fn backdrop_sepia(mut self, amount: f32) -> Self {
        self.style()
            .backdrop_filter
            .get_or_insert_with(Vec::new)
            .push(Filter::Sepia(amount));
        self
    }

    /// Scale the saturation of the content behind this element, like CSS
    /// `backdrop-filter: saturate(<amount>)`.
    ///
    /// *Appends* to the element's backdrop-filter chain, like [`Styled::backdrop_blur`].
    fn backdrop_saturate(mut self, amount: f32) -> Self {
        self.style()
            .backdrop_filter
            .get_or_insert_with(Vec::new)
            .push(Filter::Saturate(amount));
        self
    }

    /// Scale the brightness of the content behind this element, like CSS
    /// `backdrop-filter: brightness(<amount>)`.
    ///
    /// *Appends* to the element's backdrop-filter chain, like [`Styled::backdrop_blur`].
    fn backdrop_brightness(mut self, amount: f32) -> Self {
        self.style()
            .backdrop_filter
            .get_or_insert_with(Vec::new)
            .push(Filter::Brightness(amount));
        self
    }

    /// Scale the contrast of the content behind this element, like CSS
    /// `backdrop-filter: contrast(<amount>)`.
    ///
    /// *Appends* to the element's backdrop-filter chain, like [`Styled::backdrop_blur`].
    fn backdrop_contrast(mut self, amount: f32) -> Self {
        self.style()
            .backdrop_filter
            .get_or_insert_with(Vec::new)
            .push(Filter::Contrast(amount));
        self
    }

    /// Invert the content behind this element, like CSS
    /// `backdrop-filter: invert(<amount>)`.
    ///
    /// *Appends* to the element's backdrop-filter chain, like [`Styled::backdrop_blur`].
    fn backdrop_invert(mut self, amount: f32) -> Self {
        self.style()
            .backdrop_filter
            .get_or_insert_with(Vec::new)
            .push(Filter::Invert(amount));
        self
    }

    /// Rotate the hue of the content behind this element, like CSS
    /// `backdrop-filter: hue-rotate(<angle>)`.
    ///
    /// *Appends* to the element's backdrop-filter chain, like [`Styled::backdrop_blur`].
    fn backdrop_hue_rotate(mut self, degrees: f32) -> Self {
        self.style()
            .backdrop_filter
            .get_or_insert_with(Vec::new)
            .push(Filter::HueRotate(degrees));
        self
    }

    /// Scale the alpha of the content behind this element, like CSS
    /// `backdrop-filter: opacity(<amount>)`.
    ///
    /// *Appends* to the element's backdrop-filter chain, like [`Styled::backdrop_blur`].
    fn backdrop_filter_opacity(mut self, amount: f32) -> Self {
        self.style()
            .backdrop_filter
            .get_or_insert_with(Vec::new)
            .push(Filter::Opacity(amount));
        self
    }

    /// Set (replacing any existing) the full list of filters applied to the content behind this
    /// element, like CSS `backdrop-filter`. To add a single filter to the chain instead, use the
    /// convenience setters such as [`Styled::backdrop_blur`].
    fn backdrop_filter(mut self, filters: impl Into<Vec<Filter>>) -> Self {
        self.style().backdrop_filter = Some(filters.into());
        self
    }

    /// Applies a CSS-style transform to this element, like CSS `transform`.
    ///
    /// The transform follows the CSS model: it applies to the element's whole painted
    /// output — background, border, text, images, and child elements — as one group,
    /// and it composes down the tree (a child's transform applies inside its parent's).
    /// Layout and hit-testing keep using the element's untransformed bounds, matching
    /// CSS semantics where transforms don't affect layout.
    ///
    /// Paint-time limitations: drop/inset shadows, `path`, `Surface`, and
    /// `backdrop_filter` on a transformed element are not transformed yet, and an
    /// ancestor's clip (e.g. `overflow: hidden`) is applied against the untransformed
    /// bounds, in the ancestor's own space.
    ///
    /// ```
    /// # use hgpui::*;
    /// let _ = div().transform(CssTransform::identity().translate_x(px(10.)).scale(1.5, 1.5));
    /// ```
    fn transform(mut self, transform: impl Into<CssTransform>) -> Self {
        self.style().transform = Some(transform.into());
        self
    }

    /// Sets the display type of the element to `block`.
    /// [Docs](https://tailwindcss.com/docs/display)
    fn block(mut self) -> Self {
        self.style().display = Some(Display::Block);
        self
    }

    /// Sets the display type of the element to `flex`.
    /// [Docs](https://tailwindcss.com/docs/display)
    fn flex(mut self) -> Self {
        self.style().display = Some(Display::Flex);
        self
    }

    /// Sets border space reserved by layout, including percentage widths.
    /// This does not paint a stroke. Pass `LayoutBorder::Paint` to restore the
    /// existing painted-border metrics in a later style refinement.
    fn layout_border(mut self, border: impl Into<crate::LayoutBorder>) -> Self {
        self.style().layout_border = Some(border.into());
        self
    }

    /// Selects whether authored sizes include border and padding.
    fn box_sizing(mut self, sizing: crate::BoxSizing) -> Self {
        self.style().box_sizing = Some(sizing);
        self
    }

    /// Selects LTR/RTL layout without changing text shaping or motion direction.
    fn layout_direction(mut self, direction: crate::LayoutDirection) -> Self {
        self.style().layout_direction = Some(direction);
        self
    }

    /// Marks a replaced layout item such as an image.
    fn item_is_replaced(mut self, replaced: bool) -> Self {
        self.style().item_is_replaced = Some(replaced);
        self
    }

    /// Marks a table-like block child for Taffy's existing sizing rules.
    fn item_is_table(mut self, table: bool) -> Self {
        self.style().item_is_table = Some(table);
        self
    }

    /// Floats this child in block layout.
    fn float(mut self, side: crate::FloatSide) -> Self {
        self.style().float = Some(side);
        self
    }

    /// Clears preceding floats in block layout.
    fn clear(mut self, sides: crate::ClearFloats) -> Self {
        self.style().clear = Some(sides);
        self
    }

    /// Configures Taffy's legacy alignment of block child boxes, not glyphs.
    fn block_text_align(mut self, alignment: crate::BlockTextAlign) -> Self {
        self.style().block_text_align = Some(alignment);
        self
    }

    /// Sets the display type of the element to `grid`.
    /// [Docs](https://tailwindcss.com/docs/display)
    fn grid(mut self) -> Self {
        self.style().display = Some(Display::Grid);
        self
    }

    /// Sets the display type of the element to `none`.
    /// [Docs](https://tailwindcss.com/docs/display)
    fn hidden(mut self) -> Self {
        self.style().display = Some(Display::None);
        self
    }

    /// Set the space to be reserved for rendering the scrollbar.
    ///
    /// This will only affect the layout of the element when overflow for this element is set to
    /// `Overflow::Scroll`.
    fn scrollbar_width(mut self, width: impl Into<AbsoluteLength>) -> Self {
        self.style().scrollbar_width = Some(width.into());
        self
    }

    /// Sets the line wrapping behavior for the element's text.
    fn whitespace(mut self, white_space: WhiteSpace) -> Self {
        self.text_style().white_space = Some(white_space);
        self
    }

    /// Sets the whitespace of the element to `normal`.
    /// [Docs](https://tailwindcss.com/docs/whitespace#normal)
    fn whitespace_normal(self) -> Self {
        self.whitespace(WhiteSpace::Normal)
    }

    /// Sets the whitespace of the element to `nowrap`.
    /// [Docs](https://tailwindcss.com/docs/whitespace#nowrap)
    fn whitespace_nowrap(self) -> Self {
        self.whitespace(WhiteSpace::Nowrap)
    }

    /// Sets the truncate overflowing text with an ellipsis (…) at the end if needed.
    /// [Docs](https://tailwindcss.com/docs/text-overflow#ellipsis)
    fn text_ellipsis(mut self) -> Self {
        self.text_style().text_overflow = Some(TextOverflow::Truncate(ELLIPSIS));
        self
    }

    /// Sets the truncate overflowing text with an ellipsis (…) at the start if needed.
    /// Typically more adequate for file paths where the end is more important than the beginning.
    /// Note: This doesn't exist in Tailwind CSS.
    fn text_ellipsis_start(mut self) -> Self {
        self.text_style().text_overflow = Some(TextOverflow::TruncateStart(ELLIPSIS));
        self
    }

    /// Sets the truncate overflowing text with an ellipsis (…) in the middle if needed.
    /// Preserves the beginning and end of the text. Useful for filenames.
    /// Note: This doesn't exist in Tailwind CSS.
    fn text_ellipsis_middle(mut self) -> Self {
        self.text_style().text_overflow = Some(TextOverflow::TruncateMiddle(ELLIPSIS));
        self
    }

    /// Sets the text overflow behavior of the element.
    fn text_overflow(mut self, overflow: TextOverflow) -> Self {
        self.text_style().text_overflow = Some(overflow);
        self
    }

    /// Set the text alignment of the element.
    fn text_align(mut self, align: TextAlign) -> Self {
        self.text_style().text_align = Some(align);
        self
    }

    /// Sets the text alignment to left
    fn text_left(mut self) -> Self {
        self.text_align(TextAlign::Left)
    }

    /// Sets the text alignment to center
    fn text_center(mut self) -> Self {
        self.text_align(TextAlign::Center)
    }

    /// Sets the text alignment to right
    fn text_right(mut self) -> Self {
        self.text_align(TextAlign::Right)
    }

    /// Sets the letter spacing for text in this element and its children.
    fn letter_spacing(mut self, spacing: impl Into<Pixels>) -> Self {
        self.text_style().letter_spacing = Some(spacing.into());
        self
    }

    /// Sets the case transformation for text in this element and its children.
    fn text_transform(mut self, transform: TextTransform) -> Self {
        self.text_style().text_transform = Some(transform);
        self
    }

    /// Sets the truncate to prevent text from wrapping and truncate overflowing text with an ellipsis (…) if needed.
    /// [Docs](https://tailwindcss.com/docs/text-overflow#truncate)
    fn truncate(mut self) -> Self {
        self.overflow_hidden().whitespace_nowrap().text_ellipsis()
    }

    /// Sets number of lines to show before truncating the text.
    /// [Docs](https://tailwindcss.com/docs/line-clamp)
    fn line_clamp(mut self, lines: usize) -> Self {
        let mut text_style = self.text_style();
        text_style.line_clamp = Some(lines);
        self.overflow_hidden()
    }

    /// Sets the flex direction of the element.
    /// [Docs](https://tailwindcss.com/docs/flex-direction)
    fn flex_direction(mut self, direction: FlexDirection) -> Self {
        self.style().flex_direction = Some(direction);
        self
    }

    /// Sets the flex direction of the element to `column`.
    /// [Docs](https://tailwindcss.com/docs/flex-direction#column)
    fn flex_col(mut self) -> Self {
        self.style().flex_direction = Some(FlexDirection::Column);
        self
    }

    /// Sets the flex direction of the element to `column-reverse`.
    /// [Docs](https://tailwindcss.com/docs/flex-direction#column-reverse)
    fn flex_col_reverse(mut self) -> Self {
        self.style().flex_direction = Some(FlexDirection::ColumnReverse);
        self
    }

    /// Sets the flex direction of the element to `row`.
    /// [Docs](https://tailwindcss.com/docs/flex-direction#row)
    fn flex_row(mut self) -> Self {
        self.style().flex_direction = Some(FlexDirection::Row);
        self
    }

    /// Sets the flex direction of the element to `row-reverse`.
    /// [Docs](https://tailwindcss.com/docs/flex-direction#row-reverse)
    fn flex_row_reverse(mut self) -> Self {
        self.style().flex_direction = Some(FlexDirection::RowReverse);
        self
    }

    /// Sets the element to allow a flex item to grow and shrink as needed, ignoring its initial size.
    /// [Docs](https://tailwindcss.com/docs/flex#flex-1)
    fn flex_1(mut self) -> Self {
        self.style().flex_grow = Some(1.);
        self.style().flex_shrink = Some(1.);
        self.style().flex_basis = Some(relative(0.).into());
        self
    }

    /// Sets the element to allow a flex item to grow and shrink, taking into account its initial size.
    /// [Docs](https://tailwindcss.com/docs/flex#auto)
    fn flex_auto(mut self) -> Self {
        self.style().flex_grow = Some(1.);
        self.style().flex_shrink = Some(1.);
        self.style().flex_basis = Some(Length::Auto);
        self
    }

    /// Sets the element to allow a flex item to shrink but not grow, taking into account its initial size.
    /// [Docs](https://tailwindcss.com/docs/flex#initial)
    fn flex_initial(mut self) -> Self {
        self.style().flex_grow = Some(0.);
        self.style().flex_shrink = Some(1.);
        self.style().flex_basis = Some(Length::Auto);
        self
    }

    /// Sets the element to prevent a flex item from growing or shrinking.
    /// [Docs](https://tailwindcss.com/docs/flex#none)
    fn flex_none(mut self) -> Self {
        self.style().flex_grow = Some(0.);
        self.style().flex_shrink = Some(0.);
        self.style().flex_basis = Some(Length::Auto);
        self
    }

    /// Sets the initial size of flex items for this element.
    /// [Docs](https://tailwindcss.com/docs/flex-basis)
    fn flex_basis(mut self, basis: impl Into<Length>) -> Self {
        self.style().flex_basis = Some(basis.into());
        self
    }

    /// Sets the flex item's grow factor.
    /// [Docs](https://tailwindcss.com/docs/flex-grow)
    fn flex_grow(mut self, grow: f32) -> Self {
        self.style().flex_grow = Some(grow);
        self
    }

    /// Disables flex item growth (flex-grow: 0).
    /// [Docs](https://tailwindcss.com/docs/flex-grow#dont-grow)
    fn flex_grow_0(mut self) -> Self {
        self.style().flex_grow = Some(0.);
        self
    }

    /// Enables flex item growth (flex-grow: 1).
    /// [Docs](https://tailwindcss.com/docs/flex-grow#grow-1)
    fn flex_grow_1(mut self) -> Self {
        self.style().flex_grow = Some(1.);
        self
    }

    /// Sets the flex item's shrink factor.
    /// [Docs](https://tailwindcss.com/docs/flex-shrink)
    fn flex_shrink(mut self, shrink: f32) -> Self {
        self.style().flex_shrink = Some(shrink);
        self
    }

    /// Disables flex item shrinking (flex-shrink: 0).
    /// [Docs](https://tailwindcss.com/docs/flex-shrink#dont-shrink)
    fn flex_shrink_0(mut self) -> Self {
        self.style().flex_shrink = Some(0.);
        self
    }

    /// Enables flex item shrinking (flex-shrink: 1).
    /// [Docs](https://tailwindcss.com/docs/flex-shrink#shrink-1)
    fn flex_shrink_1(mut self) -> Self {
        self.style().flex_shrink = Some(1.);
        self
    }

    /// Sets the element to allow flex items to wrap.
    /// [Docs](https://tailwindcss.com/docs/flex-wrap#wrap-normally)
    fn flex_wrap(mut self) -> Self {
        self.style().flex_wrap = Some(FlexWrap::Wrap);
        self
    }

    /// Sets the element wrap flex items in the reverse direction.
    /// [Docs](https://tailwindcss.com/docs/flex-wrap#wrap-reversed)
    fn flex_wrap_reverse(mut self) -> Self {
        self.style().flex_wrap = Some(FlexWrap::WrapReverse);
        self
    }

    /// Sets the element to prevent flex items from wrapping, causing inflexible items to overflow the container if necessary.
    /// [Docs](https://tailwindcss.com/docs/flex-wrap#dont-wrap)
    fn flex_nowrap(mut self) -> Self {
        self.style().flex_wrap = Some(FlexWrap::NoWrap);
        self
    }

    /// Sets the element to align flex items to the start of the container's cross axis.
    /// [Docs](https://tailwindcss.com/docs/align-items#start)
    fn items_start(mut self) -> Self {
        self.style().align_items = Some(AlignItems::FlexStart);
        self
    }

    /// Sets the element to align flex items to the end of the container's cross axis.
    /// [Docs](https://tailwindcss.com/docs/align-items#end)
    fn items_end(mut self) -> Self {
        self.style().align_items = Some(AlignItems::FlexEnd);
        self
    }

    /// Sets the element to align flex items along the center of the container's cross axis.
    /// [Docs](https://tailwindcss.com/docs/align-items#center)
    fn items_center(mut self) -> Self {
        self.style().align_items = Some(AlignItems::Center);
        self
    }

    /// Sets the element to align flex items along the baseline of the container's cross axis.
    /// [Docs](https://tailwindcss.com/docs/align-items#baseline)
    fn items_baseline(mut self) -> Self {
        self.style().align_items = Some(AlignItems::Baseline);
        self
    }

    /// Sets the element to stretch flex items to fill the available space along the container's cross axis.
    /// [Docs](https://tailwindcss.com/docs/align-items#stretch)
    fn items_stretch(mut self) -> Self {
        self.style().align_items = Some(AlignItems::Stretch);
        self
    }

    /// [Docs](https://tailwindcss.com/docs/align-self)
    fn self_align(mut self, align: AlignSelf) -> Self {
        self.style().align_self = Some(align);
        self
    }

    /// Sets how this specific element is aligned along the container's cross axis.
    /// [Docs](https://tailwindcss.com/docs/align-self#start)
    fn self_start(mut self) -> Self {
        self.style().align_self = Some(AlignSelf::Start);
        self
    }

    /// Sets this element to align against the end of the container's cross axis.
    /// [Docs](https://tailwindcss.com/docs/align-self#end)
    fn self_end(mut self) -> Self {
        self.style().align_self = Some(AlignSelf::End);
        self
    }

    /// Sets this element to align against the start of the container's cross axis.
    /// [Docs](https://tailwindcss.com/docs/align-self#start)
    fn self_flex_start(mut self) -> Self {
        self.style().align_self = Some(AlignSelf::FlexStart);
        self
    }

    /// Sets this element to align against the end of the container's cross axis.
    /// [Docs](https://tailwindcss.com/docs/align-self#end)
    fn self_flex_end(mut self) -> Self {
        self.style().align_self = Some(AlignSelf::FlexEnd);
        self
    }

    /// Sets this element to align along the center of the container's cross axis.
    /// [Docs](https://tailwindcss.com/docs/align-self#center)
    fn self_center(mut self) -> Self {
        self.style().align_self = Some(AlignSelf::Center);
        self
    }

    /// Sets this element to align along the baseline of the container's cross axis.
    /// [Docs](https://tailwindcss.com/docs/align-self#baseline)
    fn self_baseline(mut self) -> Self {
        self.style().align_self = Some(AlignSelf::Baseline);
        self
    }

    /// Sets this element to stretch to fill the available space along the container's cross axis.
    /// [Docs](https://tailwindcss.com/docs/align-self#stretch)
    fn self_stretch(mut self) -> Self {
        self.style().align_self = Some(AlignSelf::Stretch);
        self
    }

    /// Sets block-axis alignment of children (cross-axis alignment for Flex).
    fn align_items(mut self, alignment: AlignItems) -> Self {
        self.style().align_items = Some(alignment);
        self
    }

    /// Sets inline-axis alignment of children within Grid cells.
    fn justify_items(mut self, alignment: crate::JustifyItems) -> Self {
        self.style().justify_items = Some(alignment);
        self
    }

    /// Sets this Grid item's inline-axis alignment within its cell.
    fn justify_self(mut self, alignment: crate::JustifySelf) -> Self {
        self.style().justify_self = Some(alignment);
        self
    }

    /// Sets block-axis distribution of the complete track set.
    fn align_content(mut self, alignment: AlignContent) -> Self {
        self.style().align_content = Some(alignment);
        self
    }

    /// Sets inline-axis distribution of the complete track set.
    fn justify_content(self, alignment: JustifyContent) -> Self {
        self.justify(alignment)
    }

    /// [Docs](https://tailwindcss.com/docs/justify-content)
    fn justify(mut self, justify: JustifyContent) -> Self {
        self.style().justify_content = Some(justify);
        self
    }

    /// Sets the element to justify flex items against the start of the container's main axis.
    /// [Docs](https://tailwindcss.com/docs/justify-content#start)
    fn justify_start(mut self) -> Self {
        self.style().justify_content = Some(JustifyContent::Start);
        self
    }

    /// Sets the element to justify flex items against the end of the container's main axis.
    /// [Docs](https://tailwindcss.com/docs/justify-content#end)
    fn justify_end(mut self) -> Self {
        self.style().justify_content = Some(JustifyContent::End);
        self
    }

    /// Sets the element to justify flex items along the center of the container's main axis.
    /// [Docs](https://tailwindcss.com/docs/justify-content#center)
    fn justify_center(mut self) -> Self {
        self.style().justify_content = Some(JustifyContent::Center);
        self
    }

    /// Sets the element to justify flex items along the container's main axis
    /// such that there is an equal amount of space between each item.
    /// [Docs](https://tailwindcss.com/docs/justify-content#space-between)
    fn justify_between(mut self) -> Self {
        self.style().justify_content = Some(JustifyContent::SpaceBetween);
        self
    }

    /// Sets the element to justify items along the container's main axis such
    /// that there is an equal amount of space on each side of each item.
    /// [Docs](https://tailwindcss.com/docs/justify-content#space-around)
    fn justify_around(mut self) -> Self {
        self.style().justify_content = Some(JustifyContent::SpaceAround);
        self
    }

    /// Sets the element to justify items along the container's main axis such
    /// that there is an equal amount of space around each item, but also
    /// accounting for the doubling of space you would normally see between
    /// each item when using justify-around.
    /// [Docs](https://tailwindcss.com/docs/justify-content#space-evenly)
    fn justify_evenly(mut self) -> Self {
        self.style().justify_content = Some(JustifyContent::SpaceEvenly);
        self
    }

    /// Sets the element to pack content items in their default position as if no align-content value was set.
    /// [Docs](https://tailwindcss.com/docs/align-content#normal)
    fn content_normal(mut self) -> Self {
        self.style().align_content = None;
        self
    }

    /// Sets the element to pack content items in the center of the container's cross axis.
    /// [Docs](https://tailwindcss.com/docs/align-content#center)
    fn content_center(mut self) -> Self {
        self.style().align_content = Some(AlignContent::Center);
        self
    }

    /// Sets the element to pack content items against the start of the container's cross axis.
    /// [Docs](https://tailwindcss.com/docs/align-content#start)
    fn content_start(mut self) -> Self {
        self.style().align_content = Some(AlignContent::FlexStart);
        self
    }

    /// Sets the element to pack content items against the end of the container's cross axis.
    /// [Docs](https://tailwindcss.com/docs/align-content#end)
    fn content_end(mut self) -> Self {
        self.style().align_content = Some(AlignContent::FlexEnd);
        self
    }

    /// Sets the element to pack content items along the container's cross axis
    /// such that there is an equal amount of space between each item.
    /// [Docs](https://tailwindcss.com/docs/align-content#space-between)
    fn content_between(mut self) -> Self {
        self.style().align_content = Some(AlignContent::SpaceBetween);
        self
    }

    /// Sets the element to pack content items along the container's cross axis
    /// such that there is an equal amount of space on each side of each item.
    /// [Docs](https://tailwindcss.com/docs/align-content#space-around)
    fn content_around(mut self) -> Self {
        self.style().align_content = Some(AlignContent::SpaceAround);
        self
    }

    /// Sets the element to pack content items along the container's cross axis
    /// such that there is an equal amount of space between each item.
    /// [Docs](https://tailwindcss.com/docs/align-content#space-evenly)
    fn content_evenly(mut self) -> Self {
        self.style().align_content = Some(AlignContent::SpaceEvenly);
        self
    }

    /// Sets the element to allow content items to fill the available space along the container's cross axis.
    /// [Docs](https://tailwindcss.com/docs/align-content#stretch)
    fn content_stretch(mut self) -> Self {
        self.style().align_content = Some(AlignContent::Stretch);
        self
    }

    /// Sets the aspect ratio of the element.
    /// [Docs](https://tailwindcss.com/docs/aspect-ratio)
    fn aspect_ratio(mut self, ratio: f32) -> Self {
        self.style().aspect_ratio = Some(ratio);
        self
    }

    /// Sets the aspect ratio of the element to 1/1 – equal width and height.
    /// [Docs](https://tailwindcss.com/docs/aspect-ratio)
    fn aspect_square(mut self) -> Self {
        self.style().aspect_ratio = Some(1.0);
        self
    }

    /// Sets the background color of the element.
    fn background<F>(mut self, fill: F) -> Self
    where
        F: Into<Fill>,
        Self: Sized,
    {
        self.style().background = Some(fill.into());
        self
    }

    /// Sets the border style of the element.
    fn border_dashed(mut self) -> Self {
        self.style().border_style = Some(BorderStyle::Dashed);
        self
    }

    /// Sets the length of each border dash, as a multiple of the border width.
    fn border_dashed_length(mut self, length: f32) -> Self {
        self.style().border_dashed_length = Some(length.max(0.0));
        self
    }

    /// Sets the gap between border dashes, as a multiple of the border width.
    fn border_dashed_gap(mut self, gap: f32) -> Self {
        self.style().border_dashed_gap = Some(gap.max(0.0));
        self
    }

    /// Sets rounded-corner smoothing, from circular (`0.0`) to maximum (`1.0`).
    fn corner_smoothing(mut self, amount: f32) -> Self {
        self.style().corner_smoothing = Some(amount.clamp(0.0, 1.0));
        self
    }

    /// Sets a gradient border.
    ///
    /// This is a convenience alias for [`Styled::border_color`] that reads better when the
    /// argument is a gradient.
    fn border_gradient(mut self, gradient: impl Into<hgpui::Background>) -> Self {
        self.style().border_color = Some(gradient.into());
        self
    }

    /// Sets the fade distances applied at the edges of an overflow mask.
    fn overflow_fade(mut self, fade: impl Into<hgpui::Edges<hgpui::AbsoluteLength>>) -> Self {
        let fade = fade.into();
        self.style().overflow_fade = hgpui::EdgesRefinement {
            top: Some(fade.top),
            right: Some(fade.right),
            bottom: Some(fade.bottom),
            left: Some(fade.left),
        };
        self
    }

    /// Clips this element's children as a single rounded group.
    ///
    /// This matches CSS `overflow: hidden` + `border-radius` / `clip-path`: the subtree is
    /// rendered offscreen and the rounded mask is applied once at composite time. Without it,
    /// every child is masked independently and the antialiasing of overlapping layers compounds
    /// at the rounded edge.
    ///
    /// Off by default. Only meaningful together with a rounded overflow clip.
    fn clip_group(mut self) -> Self {
        self.style().clip_group = Some(true);
        self
    }

    /// Explicitly enables or disables group-level rounded clipping. See [`Styled::clip_group`].
    fn clip_group_enabled(mut self, enabled: bool) -> Self {
        self.style().clip_group = Some(enabled);
        self
    }

    /// Returns a mutable reference to the text style that has been configured on this element.
    fn text_style(&mut self) -> &mut TextStyleRefinement {
        let style: &mut StyleRefinement = self.style();
        &mut style.text
    }

    /// Sets the text color of this element.
    ///
    /// This value cascades to its child elements.
    fn text_color(mut self, color: impl IntoColor<Hsla>) -> Self {
        self.text_style().color = Some(color.into_color());
        self
    }

    /// Sets the font weight of this element
    ///
    /// This value cascades to its child elements.
    fn font_weight(mut self, weight: FontWeight) -> Self {
        self.text_style().font_weight = Some(weight);
        self
    }

    /// Sets the background color of this element.
    ///
    /// This value cascades to its child elements.
    fn text_background(mut self, bg: impl IntoColor<Hsla>) -> Self {
        self.text_style().background_color = Some(bg.into_color());
        self
    }

    /// Sets the text size of this element.
    ///
    /// This value cascades to its child elements.
    fn text_size(mut self, size: impl Into<AbsoluteLength>) -> Self {
        self.text_style().font_size = Some(size.into());
        self
    }

    /// Sets the text size to 'extra small'.
    /// [Docs](https://tailwindcss.com/docs/font-size#setting-the-font-size)
    fn text_xs(mut self) -> Self {
        self.text_style().font_size = Some(rems(0.75).into());
        self
    }

    /// Sets the text size to 'small'.
    /// [Docs](https://tailwindcss.com/docs/font-size#setting-the-font-size)
    fn text_sm(mut self) -> Self {
        self.text_style().font_size = Some(rems(0.875).into());
        self
    }

    /// Sets the text size to 'base'.
    /// [Docs](https://tailwindcss.com/docs/font-size#setting-the-font-size)
    fn text_base(mut self) -> Self {
        self.text_style().font_size = Some(rems(1.0).into());
        self
    }

    /// Sets the text size to 'large'.
    /// [Docs](https://tailwindcss.com/docs/font-size#setting-the-font-size)
    fn text_lg(mut self) -> Self {
        self.text_style().font_size = Some(rems(1.125).into());
        self
    }

    /// Sets the text size to 'extra large'.
    /// [Docs](https://tailwindcss.com/docs/font-size#setting-the-font-size)
    fn text_xl(mut self) -> Self {
        self.text_style().font_size = Some(rems(1.25).into());
        self
    }

    /// Sets the text size to 'extra extra large'.
    /// [Docs](https://tailwindcss.com/docs/font-size#setting-the-font-size)
    fn text_2xl(mut self) -> Self {
        self.text_style().font_size = Some(rems(1.5).into());
        self
    }

    /// Sets the text size to 'extra extra extra large'.
    /// [Docs](https://tailwindcss.com/docs/font-size#setting-the-font-size)
    fn text_3xl(mut self) -> Self {
        self.text_style().font_size = Some(rems(1.875).into());
        self
    }

    /// Sets the font style of the element to italic.
    /// [Docs](https://tailwindcss.com/docs/font-style#italicizing-text)
    fn italic(mut self) -> Self {
        self.text_style().font_style = Some(FontStyle::Italic);
        self
    }

    /// Sets the font style of the element to normal (not italic).
    /// [Docs](https://tailwindcss.com/docs/font-style#displaying-text-normally)
    fn not_italic(mut self) -> Self {
        self.text_style().font_style = Some(FontStyle::Normal);
        self
    }

    /// Sets the text decoration to underline.
    /// [Docs](https://tailwindcss.com/docs/text-decoration-line#underling-text)
    fn underline(mut self) -> Self {
        let style = self.text_style();
        style.underline = Some(UnderlineStyle {
            thickness: px(1.),
            ..Default::default()
        });
        self
    }

    /// Sets the decoration of the text to have a line through it.
    /// [Docs](https://tailwindcss.com/docs/text-decoration-line#adding-a-line-through-text)
    fn line_through(mut self) -> Self {
        let style = self.text_style();
        style.strikethrough = Some(StrikethroughStyle {
            thickness: px(1.),
            ..Default::default()
        });
        self
    }

    /// Removes the text decoration on this element.
    ///
    /// This value cascades to its child elements.
    fn text_decoration_none(mut self) -> Self {
        self.text_style().underline = None;
        self
    }

    /// Sets the color for the underline on this element
    fn text_decoration_color(mut self, color: impl IntoColor<Hsla>) -> Self {
        let style = self.text_style();
        let underline = style.underline.get_or_insert_with(Default::default);
        underline.color = Some(color.into_color());
        self
    }

    /// Sets the text decoration style to a solid line.
    /// [Docs](https://tailwindcss.com/docs/text-decoration-style)
    fn text_decoration_solid(mut self) -> Self {
        let style = self.text_style();
        let underline = style.underline.get_or_insert_with(Default::default);
        underline.wavy = false;
        self
    }

    /// Sets the text decoration style to a wavy line.
    /// [Docs](https://tailwindcss.com/docs/text-decoration-style)
    fn text_decoration_wavy(mut self) -> Self {
        let style = self.text_style();
        let underline = style.underline.get_or_insert_with(Default::default);
        underline.wavy = true;
        self
    }

    /// Sets the text decoration to be 0px thick.
    /// [Docs](https://tailwindcss.com/docs/text-decoration-thickness)
    fn text_decoration_0(mut self) -> Self {
        let style = self.text_style();
        let underline = style.underline.get_or_insert_with(Default::default);
        underline.thickness = px(0.);
        self
    }

    /// Sets the text decoration to be 1px thick.
    /// [Docs](https://tailwindcss.com/docs/text-decoration-thickness)
    fn text_decoration_1(mut self) -> Self {
        let style = self.text_style();
        let underline = style.underline.get_or_insert_with(Default::default);
        underline.thickness = px(1.);
        self
    }

    /// Sets the text decoration to be 2px thick.
    /// [Docs](https://tailwindcss.com/docs/text-decoration-thickness)
    fn text_decoration_2(mut self) -> Self {
        let style = self.text_style();
        let underline = style.underline.get_or_insert_with(Default::default);
        underline.thickness = px(2.);
        self
    }

    /// Sets the text decoration to be 4px thick.
    /// [Docs](https://tailwindcss.com/docs/text-decoration-thickness)
    fn text_decoration_4(mut self) -> Self {
        let style = self.text_style();
        let underline = style.underline.get_or_insert_with(Default::default);
        underline.thickness = px(4.);
        self
    }

    /// Sets the text decoration to be 8px thick.
    /// [Docs](https://tailwindcss.com/docs/text-decoration-thickness)
    fn text_decoration_8(mut self) -> Self {
        let style = self.text_style();
        let underline = style.underline.get_or_insert_with(Default::default);
        underline.thickness = px(8.);
        self
    }

    /// Sets the font family of this element and its children.
    fn font_family(mut self, family_name: impl Into<SharedString>) -> Self {
        self.text_style().font_family = Some(family_name.into());
        self
    }

    /// Sets the font features of this element and its children.
    fn font_features(mut self, features: FontFeatures) -> Self {
        self.text_style().font_features = Some(features);
        self
    }

    /// Sets the font of this element and its children.
    fn font(mut self, font: Font) -> Self {
        let Font {
            family,
            features,
            fallbacks,
            weight,
            style,
        } = font;

        let text_style = self.text_style();
        text_style.font_family = Some(family);
        text_style.font_features = Some(features);
        text_style.font_weight = Some(weight);
        text_style.font_style = Some(style);
        text_style.font_fallbacks = fallbacks;

        self
    }

    /// Sets the line height of this element and its children.
    fn line_height(mut self, line_height: impl Into<DefiniteLength>) -> Self {
        self.text_style().line_height = Some(line_height.into());
        self
    }

    /// Sets the opacity of this element and its children.
    /// Ease this element's scroll offset towards its target instead of jumping to it.
    ///
    /// Off by default. Once enabled, *every* change to the offset glides: the wheel, a trackpad,
    /// `scroll_to_item`, anything that sets it. The offset chases the target with a critically
    /// damped spring, which reads as a little damping, and a moment of coasting after you stop.
    ///
    /// Use [`smooth_scroll_with`](Self::smooth_scroll_with) to change the feel.
    fn smooth_scroll(mut self, enabled: bool) -> Self {
        self.style().smooth_scroll = enabled.then(crate::SmoothScroll::default);
        self
    }

    /// Ease this element's scroll offset, with a custom [`SmoothScroll`](crate::SmoothScroll).
    fn smooth_scroll_with(mut self, smooth_scroll: crate::SmoothScroll) -> Self {
        self.style().smooth_scroll = Some(smooth_scroll);
        self
    }

    /// Sets the opacity of this element and everything it paints.
    fn opacity(mut self, opacity: f32) -> Self {
        self.style().opacity = Some(opacity);
        self
    }

    /// Sets the grid columns of this element.
    fn grid_cols(mut self, cols: u16) -> Self {
        self.style().grid_cols = Some(GridTemplate {
            repeat: cols,
            min_size: GridTemplateMinSize::Zero,
        }.into());
        self
    }

    /// Sets the grid columns with min-content minimum sizing.
    /// Unlike grid_cols, it won't shrink to width 0 in AvailableSpace::MinContent constraints.
    fn grid_cols_min_content(mut self, cols: u16) -> Self {
        self.style().grid_cols = Some(GridTemplate {
            repeat: cols,
            min_size: GridTemplateMinSize::MinContent,
        }.into());
        self
    }

    /// Sets the grid columns with max-content maximum sizing for content-based column widths.
    fn grid_cols_max_content(mut self, cols: u16) -> Self {
        self.style().grid_cols = Some(GridTemplate {
            repeat: cols,
            min_size: GridTemplateMinSize::MaxContent,
        }.into());
        self
    }

    /// Sets the grid rows of this element.
    fn grid_rows(mut self, rows: u16) -> Self {
        self.style().grid_rows = Some(GridTemplate {
            repeat: rows,
            min_size: GridTemplateMinSize::Zero,
        }.into());
        self
    }

    /// Sets the grid rows with min-content minimum sizing.
    /// Unlike grid_rows, it won't shrink to height 0 in AvailableSpace::MinContent constraints.
    fn grid_rows_min_content(mut self, rows: u16) -> Self {
        self.style().grid_rows = Some(GridTemplate {
            repeat: rows,
            min_size: GridTemplateMinSize::MinContent,
        }.into());
        self
    }

    /// Sets the grid rows with max-content maximum sizing for content-based row heights.
    fn grid_rows_max_content(mut self, rows: u16) -> Self {
        self.style().grid_rows = Some(GridTemplate {
            repeat: rows,
            min_size: GridTemplateMinSize::MaxContent,
        }.into());
        self
    }

    /// Sets the complete column template. Replaces previous column definitions,
    /// including those set by `grid_cols`, in call/cascade order.
    fn grid_template_columns(mut self, template: impl Into<crate::GridTemplateDefinition>) -> Self {
        self.style().grid_cols = Some(template.into());
        self
    }

    /// Sets the complete column template, using GPUI's `cols` short spelling.
    fn grid_template_cols(self, template: impl Into<crate::GridTemplateDefinition>) -> Self {
        self.grid_template_columns(template)
    }

    /// Sets the complete row template. An empty template clears explicit rows.
    fn grid_template_rows(mut self, template: impl Into<crate::GridTemplateDefinition>) -> Self {
        self.style().grid_rows = Some(template.into());
        self
    }

    /// Sets the cyclic sizes of implicitly created rows. Empty means auto.
    fn grid_auto_rows<T: Into<crate::GridTrackSizingFunction>>(mut self, tracks: impl IntoIterator<Item = T>) -> Self {
        self.style().grid_auto_rows = Some(tracks.into_iter().map(Into::into).collect());
        self
    }

    /// Sets the cyclic sizes of implicitly created columns. Empty means auto.
    fn grid_auto_columns<T: Into<crate::GridTrackSizingFunction>>(mut self, tracks: impl IntoIterator<Item = T>) -> Self {
        self.style().grid_auto_columns = Some(tracks.into_iter().map(Into::into).collect());
        self
    }

    /// Selects row/column automatic placement, with optional dense hole filling.
    fn grid_auto_flow(mut self, flow: crate::GridAutoFlow) -> Self {
        self.style().grid_auto_flow = Some(flow);
        self
    }

    /// Replaces the named rectangular areas. Coordinates are one-based line indices.
    fn grid_template_areas(mut self, areas: impl IntoIterator<Item = crate::GridTemplateArea>) -> Self {
        self.style().grid_template_areas = Some(areas.into_iter().collect());
        self
    }

    /// Sets both column endpoints, including mixed line/span or named placements.
    fn grid_column(mut self, placement: std::ops::Range<GridPlacement>) -> Self {
        self.style().grid_location_mut().column = placement.into();
        self
    }

    /// Sets both row endpoints, including mixed line/span or named placements.
    fn grid_row(mut self, placement: std::ops::Range<GridPlacement>) -> Self {
        self.style().grid_location_mut().row = placement.into();
        self
    }

    /// Places this item in a named area defined by its Grid container.
    fn grid_area(mut self, name: impl Into<SharedString>) -> Self {
        let name = name.into();
        let location = self.style().grid_location_mut();
        location.column = (GridPlacement::NamedLine(name.clone(), 0)..GridPlacement::NamedLine(name.clone(), 0)).into();
        location.row = (GridPlacement::NamedLine(name.clone(), 0)..GridPlacement::NamedLine(name, 0)).into();
        self
    }

    /// Sets only the column start, preserving the other endpoints in the cascade.
    fn col_start(mut self, start: i16) -> Self {
        self.style().grid_location_mut().column.start = Some(GridPlacement::Line(start));
        self
    }

    /// Explicitly resets only the column start to auto.
    fn col_start_auto(mut self) -> Self {
        self.style().grid_location_mut().column.start = Some(GridPlacement::Auto);
        self
    }

    /// Sets only the column end, preserving the other endpoints in the cascade.
    fn col_end(mut self, end: i16) -> Self {
        self.style().grid_location_mut().column.end = Some(GridPlacement::Line(end));
        self
    }

    /// Explicitly resets only the column end to auto.
    fn col_end_auto(mut self) -> Self {
        self.style().grid_location_mut().column.end = Some(GridPlacement::Auto);
        self
    }

    /// Sets both column endpoints to span, without changing row placement.
    fn col_span(mut self, span: u16) -> Self {
        self.style().grid_location_mut().column = (GridPlacement::Span(span)..GridPlacement::Span(span)).into();
        self
    }

    /// Spans all explicit columns, without changing row placement.
    fn col_span_full(mut self) -> Self {
        self.style().grid_location_mut().column = (GridPlacement::Line(1)..GridPlacement::Line(-1)).into();
        self
    }

    /// Sets only the row start, preserving the other endpoints in the cascade.
    fn row_start(mut self, start: i16) -> Self {
        self.style().grid_location_mut().row.start = Some(GridPlacement::Line(start));
        self
    }

    /// Explicitly resets only the row start to auto.
    fn row_start_auto(mut self) -> Self {
        self.style().grid_location_mut().row.start = Some(GridPlacement::Auto);
        self
    }

    /// Sets only the row end, preserving the other endpoints in the cascade.
    fn row_end(mut self, end: i16) -> Self {
        self.style().grid_location_mut().row.end = Some(GridPlacement::Line(end));
        self
    }

    /// Explicitly resets only the row end to auto.
    fn row_end_auto(mut self) -> Self {
        self.style().grid_location_mut().row.end = Some(GridPlacement::Auto);
        self
    }

    /// Sets both row endpoints to span, without changing column placement.
    fn row_span(mut self, span: u16) -> Self {
        self.style().grid_location_mut().row = (GridPlacement::Span(span)..GridPlacement::Span(span)).into();
        self
    }

    /// Spans all explicit rows, without changing column placement.
    fn row_span_full(mut self) -> Self {
        self.style().grid_location_mut().row = (GridPlacement::Line(1)..GridPlacement::Line(-1)).into();
        self
    }

    /// Draws a debug border around this element.
    #[cfg(debug_assertions)]
    fn debug(mut self) -> Self {
        self.style().debug = Some(true);
        self
    }

    /// Draws a debug border on all conforming elements below this element.
    #[cfg(debug_assertions)]
    fn debug_below(mut self) -> Self {
        self.style().debug_below = Some(true);
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CssTransform, div, px, radians};

    #[test]
    fn whitespace_matches_existing_wrap_setters() {
        for (whitespace, mut shortcut) in [
            (WhiteSpace::Normal, div().whitespace_normal()),
            (WhiteSpace::Nowrap, div().whitespace_nowrap()),
        ] {
            assert_eq!(div().whitespace(whitespace).style(), shortcut.style());
            assert_eq!(shortcut.style().text.white_space, Some(whitespace));
        }
    }

    #[test]
    fn refine_style_preserves_unspecified_properties_and_grid_endpoints() {
        let patch = StyleRefinement::default()
            .whitespace(WhiteSpace::Nowrap)
            .row_end_auto();
        let mut element = div()
            .grid()
            .row_start(2)
            .row_end(4)
            .col_start(3)
            .whitespace_normal()
            .text_sm()
            .refine_style(&patch);
        let mut expected = div()
            .grid()
            .row_start(2)
            .row_end_auto()
            .col_start(3)
            .whitespace_nowrap()
            .text_sm();
        assert_eq!(element.style(), expected.style());
    }

    /// The generated shortcuts must be exactly `transform(identity + fn)`, and chaining them must
    /// compose in call order the way CSS composes functions inside one `transform` property.
    #[test]
    fn transform_shortcuts_match_the_builder() {
        assert_eq!(
            div().scale(2.0, 2.0).style().transform,
            Some(CssTransform::identity().scale(2.0, 2.0))
        );
        assert_eq!(
            div().translate_x(px(10.))
                .rotate(radians(0.5))
                .style()
                .transform,
            Some(
                CssTransform::identity()
                    .translate_x(px(10.))
                    .rotate(radians(0.5))
            )
        );
        assert_eq!(
            div().scale_both(1.5)
                .matrix(1.0, 0.0, 0.3, 1.0, px(0.0), px(0.0))
                .style()
                .transform,
            Some(
                CssTransform::identity()
                    .scale_both(1.5)
                    .matrix(1.0, 0.0, 0.3, 1.0, px(0.0), px(0.0))
            )
        );
    }
}
