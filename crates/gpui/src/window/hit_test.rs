//! Borrowed hit paths and optional, frame-owned hitbox details.

use super::{Frame, HitPath, Hitbox, HitboxId};
use crate::{Bounds, Pixels, SharedString};

/// Optional hitbox metadata. An empty fragment list uses the entire hitbox.
/// Otherwise only the union of the fragments can hit, clipped by the hitbox and the content mask's bounds.
#[derive(Debug, Default)]
pub struct HitboxDetails {
    /// Hit regions in window coordinates.
    pub fragments: Vec<Bounds<Pixels>>,
    /// Application-defined labels, in registration order.
    pub tags: Vec<SharedString>,
}

/// The hit path at the last evaluated mouse position, with frontmost hitbox first.
/// This is a view into the frame, not a copy of its hitbox metadata.
pub struct HitTest<'a> {
    pub(super) path: &'a HitPath,
    pub(super) frame: &'a Frame,
}

impl<'a> HitTest<'a> {
    /// The hitboxes eligible for pointer hover, up to and including the first mouse blocker.
    pub fn iter_hovered(&self) -> impl Iterator<Item = &'a HitboxId> + use<'a> {
        self.path.ids.iter().take(self.path.hover_hitbox_count)
    }

    /// The hitboxes eligible for scroll, up to and including the first full occluder.
    pub fn iter_scrollable(&self) -> impl Iterator<Item = &'a HitboxId> + use<'a> {
        self.path.ids.iter()
    }

    /// Looks up a hitbox in the frame, even if it was not under the pointer.
    /// This explicit query may walk the frame; evaluating the hit path never builds a lookup map.
    pub fn entry(&self, id: &HitboxId) -> Option<HitTestEntry<'a>> {
        let (depth, hitbox) = self
            .frame
            .hitboxes
            .iter()
            .rev()
            .enumerate()
            .find(|(_, hitbox)| hitbox.id == *id)?;
        Some(self.make_entry(depth, hitbox))
    }

    /// Walks matching hitboxes and their metadata without allocation.
    /// The frame is visited at most once, even when multiple matches have tags.
    pub fn entries(&self) -> impl Iterator<Item = HitTestEntry<'a>> + '_ {
        let mut boxes = self.frame.hitboxes.iter().rev().enumerate();
        self.iter_scrollable().filter_map(move |id| {
            let (depth, hitbox) = boxes.find(|(_, hitbox)| hitbox.id == *id)?;
            Some(self.make_entry(depth, hitbox))
        })
    }

    fn make_entry(&self, depth: usize, hitbox: &'a Hitbox) -> HitTestEntry<'a> {
        HitTestEntry {
            depth,
            hitbox,
            details: self
                .frame
                .hitbox_details
                .get(&hitbox.id)
                .map(|details| details.as_ref()),
        }
    }
}

/// Borrowed metadata for a hitbox in the frame evaluated by [`HitTest`].
#[derive(Debug)]
pub struct HitTestEntry<'a> {
    depth: usize,
    hitbox: &'a Hitbox,
    details: Option<&'a HitboxDetails>,
}

impl<'a> HitTestEntry<'a> {
    /// Zero-based depth in the frame, from front to back.
    pub fn depth(&self) -> usize {
        self.depth
    }

    /// The original hitbox.
    pub fn hitbox(&self) -> &'a Hitbox {
        self.hitbox
    }

    /// Application-defined labels.
    pub fn tags(&self) -> &'a [SharedString] {
        self.details.map_or(&[], |details| &details.tags)
    }

    /// Explicit hit regions. Empty means the hitbox rectangle.
    pub fn fragments(&self) -> &'a [Bounds<Pixels>] {
        self.details
            .map_or(&[], |details| details.fragments.as_slice())
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        Bounds, ContentMask, CursorStyle, HitboxBehavior, HitboxDetails, ResizeRegion,
        TestAppContext, canvas, div, point, prelude::*, px, size,
    };
    use std::{cell::Cell, rc::Rc};

    #[hgpui::test]
    fn fragmented_hitbox_preserves_hover_and_scroll_occlusion(cx: &mut TestAppContext) {
        let view = cx.add_empty_window();
        let rect = |x, w| Bounds::new(point(px(x), px(0.)), size(px(w), px(60.)));
        view.draw(point(px(0.), px(0.)), size(px(100.), px(60.)), |_, _| {
            canvas(
                move |bounds, window, _| {
                    window.insert_hitbox(bounds, HitboxBehavior::Normal);
                    window.with_content_mask(
                        Some(ContentMask {
                            bounds: rect(0., 85.),
                            corner_radii: Default::default(),
                            fade_out: Default::default(),
                        }),
                        |window| {
                            window.insert_hitbox_with_details(
                                bounds,
                                HitboxBehavior::BlockMouseExceptScroll,
                                HitboxDetails {
                                    fragments: vec![rect(0., 20.), rect(75., 25.)],
                                    tags: vec!["overlay".into()],
                                },
                            );
                        },
                    );
                },
                |_, (), _, _| {},
            )
            .size_full()
            .into_any_element()
        });
        view.update(|window, cx| {
            for (x, expected_matches) in [(10., 2), (50., 1), (80., 2), (95., 1)] {
                window.simulate_mouse_move(point(px(x), px(25.)), cx);
                let test = window.mouse_hit_test();
                assert_eq!(test.iter_scrollable().count(), expected_matches, "at x={x}");
                assert_eq!(test.iter_hovered().count(), 1);
                let first = test.entries().next().unwrap();
                if expected_matches == 2 {
                    assert_eq!(first.tags()[0].as_str(), "overlay");
                    assert_eq!(first.fragments(), &[rect(0., 20.), rect(75., 25.)]);
                    assert_eq!(test.entry(&first.hitbox().id).unwrap().depth(), 0);
                } else {
                    assert!(first.tags().is_empty());
                }
            }
        });
    }

    #[hgpui::test]
    fn dynamic_cursor_updates_within_the_same_hitbox(cx: &mut TestAppContext) {
        let view = cx.add_empty_window();
        let observed = Rc::new(Cell::new(None));
        let watch = observed.clone();
        view.draw(point(px(0.), px(0.)), size(px(100.), px(60.)), |_, _| {
            div()
                .size_full()
                .cursor_with(move |position, bounds| {
                    let style = ResizeRegion::new(px(5.))
                        .hit_test(position, bounds)
                        .map(CursorStyle::from);
                    watch.set(style);
                    style
                })
                .into_any_element()
        });
        view.update(|window, cx| {
            window.active.set(true);
            window.hovered.set(true);
            window.simulate_mouse_move(point(px(1.), px(20.)), cx);
            assert_eq!(observed.get(), Some(CursorStyle::ResizeLeft));
            let id = *window.mouse_hit_test().iter_hovered().next().unwrap();
            window.simulate_mouse_move(point(px(50.), px(2.)), cx);
            assert_eq!(window.mouse_hit_test().iter_hovered().next(), Some(&id));
            assert_eq!(observed.get(), Some(CursorStyle::ResizeUp));
            window.simulate_mouse_move(point(px(50.), px(20.)), cx);
            assert_eq!(observed.get(), None);
        });
    }
}
