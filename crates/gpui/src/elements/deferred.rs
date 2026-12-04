use crate::{
    AnyElement, App, Bounds, ContentMask, Element, GlobalElementId, InspectorElementId,
    IntoElement, LayoutId, Pixels, Window,
};

/// Builds a `Deferred` element, which delays the layout and paint of its child.
pub fn deferred(child: impl IntoElement) -> Deferred {
    Deferred {
        child: Some(child.into_any_element()),
        priority: DeferredPriority::Value(0),
        content_mask: None,
        ignore_mask: false,
    }
}

/// An element which delays the painting of its child until after all of
/// its ancestors, while keeping its layout as part of the current element tree.
pub struct Deferred {
    child: Option<AnyElement>,
    priority: DeferredPriority,
    content_mask: Option<ContentMask<Pixels>>,
    ignore_mask: bool,
}

/// How a deferred element's priority is determined.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DeferredPriority {
    /// One higher than the enclosing deferred draw, saturating at `usize::MAX`.
    /// Without an enclosing deferred draw, the priority is one.
    Auto,
    /// An explicit priority, independent of any enclosing deferred draw.
    Value(usize),
}

impl From<usize> for DeferredPriority {
    fn from(priority: usize) -> Self {
        Self::Value(priority)
    }
}

impl DeferredPriority {
    pub(crate) fn resolve(self, parent_priority: usize) -> usize {
        match self {
            Self::Auto => parent_priority.saturating_add(1),
            Self::Value(priority) => priority,
        }
    }
}

impl Deferred {
    /// Sets an explicit priority; higher values are drawn above lower ones.
    pub fn with_priority(self, priority: usize) -> Self {
        self.priority(priority)
    }

    /// Sets this deferred element's priority relative to other deferred draws.
    pub fn priority(mut self, priority: impl Into<DeferredPriority>) -> Self {
        self.priority = priority.into();
        self
    }

    /// Draws one priority higher than the enclosing deferred draw, or at priority one at the root.
    pub fn priority_auto(self) -> Self {
        self.priority(DeferredPriority::Auto)
    }

    /// Restricts the element to an additional window-coordinate mask during prepaint and paint.
    /// The mask still applies when ancestor clips are bypassed with [`Self::ignore_mask`].
    pub fn content_mask(mut self, mask: ContentMask<Pixels>) -> Self {
        self.content_mask = Some(mask);
        self
    }

    /// Lets this deferred element paint and receive pointer events outside ancestor clips.
    ///
    /// The viewport, an explicit [`Self::content_mask`], and clips inside the element still apply.
    pub fn ignore_mask(mut self) -> Self {
        self.ignore_mask = true;
        self
    }
}

impl Element for Deferred {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<crate::ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let layout_id = self.child.as_mut().unwrap().request_layout(window, cx);
        (layout_id, ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        _cx: &mut App,
    ) {
        let child = self.child.take().unwrap();
        let element_offset = window.element_offset();
        window.defer_draw_with_options(
            child,
            element_offset,
            self.priority,
            self.content_mask,
            self.ignore_mask,
        );
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        _window: &mut Window,
        _cx: &mut App,
    ) {
    }
}

impl IntoElement for Deferred {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        Context, Entity, StyleRefinement, TestAppContext, Window, anchored, deferred, div, point,
        prelude::*, px, size,
    };

    #[hgpui::test]
    fn deferred_popup_uses_the_same_rectangular_clip_for_paint_and_clicks(cx: &mut TestAppContext) {
        use crate::{Modifiers, VisualTestContext};
        use std::{cell::Cell, rc::Rc};

        const POPUP: u32 = 0x336699;
        struct ClipProbe {
            escape: bool,
            explicit: bool,
            clicks: Rc<Cell<usize>>,
        }
        impl Render for ClipProbe {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let clicks = self.clicks.clone();
                let popup = deferred(
                    div()
                        .id("popup")
                        .absolute()
                        .left(px(80.))
                        .top(px(10.))
                        .size(px(60.))
                        .background(crate::rgb(POPUP))
                        .on_click(move |_, _, _| clicks.set(clicks.get() + 1)),
                );
                let popup = if self.explicit {
                    popup.content_mask(crate::ContentMask {
                        bounds: crate::Bounds {
                            origin: point(px(85.), px(10.)),
                            size: size(px(30.), px(50.)),
                        },
                        corner_radii: Default::default(),
                        fade_out: Default::default(),
                    })
                } else {
                    popup
                };
                div().relative().size(px(100.)).overflow_hidden().child(
                    if self.escape { popup.ignore_mask() } else { popup },
                )
            }
        }

        for (escape, explicit, clip_right, expected_clicks) in [
            (false, false, 100., 2),
            (true, false, 120., 4),
            (false, true, 100., 1),
            (true, true, 115., 2),
        ] {
            let clicks = Rc::new(Cell::new(0));
            let view_clicks = clicks.clone();
            let window = cx.open_window(size(px(120.), px(120.)), move |_, _| ClipProbe {
                escape,
                explicit,
                clicks: view_clicks,
            });
            let mut visual = VisualTestContext::from_window(window.into(), cx);
            visual.run_until_parked();
            for x in [82., 90., 110., 119.] {
                visual.simulate_click(point(px(x), px(25.)), Modifiers::default());
            }
            let right = visual.update(|window, _| {
                let solid = crate::Background::from(crate::rgb(POPUP)).solid;
                let popup = window
                    .rendered_frame
                    .scene
                    .quads
                    .iter()
                    .find(|quad| quad.background.solid == solid)
                    .expect("popup quad missing");
                popup.content_mask.bounds.right().0 / window.scale_factor()
            });
            assert_eq!(
                (right, clicks.get()),
                (clip_right, expected_clicks),
                "escape={escape}, explicit={explicit}"
            );
        }
    }

    #[hgpui::test]
    fn deferred_can_opt_out_of_ancestor_clip_masks(cx: &mut TestAppContext) {
        struct ClipProbe {
            ignore_mask: bool,
        }

        impl Render for ClipProbe {
            fn render(
                &mut self,
                _window: &mut Window,
                _cx: &mut Context<Self>,
            ) -> impl IntoElement {
                let popup = deferred(
                    anchored()
                        .position(point(px(80.), px(0.)))
                        .child(div().size(px(60.)).background(crate::rgb(0x336699))),
                );
                let popup = if self.ignore_mask {
                    popup.ignore_mask()
                } else {
                    popup
                };

                div()
                    .size(px(100.))
                    .overflow_hidden()
                    .rounded(px(20.))
                    .child(popup)
            }
        }

        for (ignore_mask, expect_clipped) in [(false, true), (true, false)] {
            let window = cx.add_window(move |_, _| ClipProbe { ignore_mask });
            let window: crate::AnyWindowHandle = window.into();
            cx.update_window(window, |_, window, cx| {
                window.draw(cx).clear(cx);
                let quads = &window.rendered_frame.scene.quads;
                assert!(!quads.is_empty(), "the deferred popup should be painted");
                if expect_clipped {
                    assert!(
                        quads.iter().any(|quad| {
                            quad.mask_chain != 0 || quad.content_mask.corner_radii.top_left.0 > 0.
                        }),
                        "default deferred draws must retain the ancestor rounded clip"
                    );
                } else {
                    assert!(
                        quads.iter().all(|quad| quad.mask_chain == 0),
                        "ignore_mask must omit ancestor masks from deferred primitives"
                    );
                }
            })
            .unwrap();
        }
    }

    #[hgpui::test]
    fn deferred_mask_escape_keeps_viewport_and_local_clip_on_cached_replay(cx: &mut TestAppContext) {
        use std::{cell::Cell, rc::Rc};

        const POPUP: u32 = 0x336699;
        const CONTENT: u32 = 0x669933;

        struct ClipProbe(Rc<Cell<usize>>);
        impl Render for ClipProbe {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                self.0.set(self.0.get() + 1);
                div()
                    .relative()
                    .size(px(100.))
                    .rounded(px(12.))
                    .overflow_hidden()
                    .child(
                        deferred(
                            div()
                                .absolute()
                                .left(px(80.))
                                .top(px(5.))
                                .size(px(60.))
                                .background(crate::rgb(POPUP))
                                .child(div().size(px(20.)).rounded(px(5.)).overflow_hidden().child(
                                    div().flex_none().size(px(40.)).background(crate::rgb(CONTENT)),
                                )),
                        )
                        .ignore_mask(),
                    )
            }
        }

        struct CachedRoot(Entity<ClipProbe>);
        impl Render for CachedRoot {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().size_full().child(self.0.clone().cached(StyleRefinement::default().size_full()))
            }
        }

        let renders = Rc::new(Cell::new(0));
        let window = cx.open_window(size(px(120.), px(120.)), {
            let renders = renders.clone();
            move |_, cx| CachedRoot(cx.new(|_| ClipProbe(renders)))
        });
        cx.run_until_parked();

        let check_scene = |cx: &mut TestAppContext| {
            window.update(cx, |_, window, _| {
                let quad = |rgb| {
                    let solid = crate::Background::from(crate::rgb(rgb)).solid;
                    window
                        .rendered_frame
                        .scene
                        .quads
                        .iter()
                        .find(|quad| quad.background.solid == solid)
                        .expect("popup quad missing")
                };
                let popup = quad(POPUP);
                let viewport_right = window.viewport_size().width.scale(window.scale_factor());
                assert!(
                    popup.bounds.right() > viewport_right,
                    "probe must extend past the viewport"
                );
                assert_eq!(popup.content_mask.bounds.right(), viewport_right);
                assert_eq!(popup.mask_chain, 0, "no inherited clip on the escaped popup");

                let content = quad(CONTENT);
                assert_eq!(
                    content.content_mask.bounds.size.width,
                    px(20.).scale(window.scale_factor())
                );
                assert!(content.bounds.size.width > content.content_mask.bounds.size.width);
                assert!(
                    content.content_mask.corner_radii.top_left.0 > 0.,
                    "the popup's own clip must remain rounded"
                );
            }).unwrap();
        };
        check_scene(cx);
        let before = renders.get();
        assert!(before > 0);
        window.update(cx, |_, _, cx| cx.notify()).unwrap();
        cx.run_until_parked();
        assert_eq!(renders.get(), before, "the second frame must replay the cached subtree");
        check_scene(cx);
    }

    /// A stand-in for a dock panel hosting a popover (deferred draw) whose
    /// content opens another popover (a deferred draw created while
    /// prepainting the first one's content).
    #[hgpui::test]
    fn auto_priority_is_recomputed_when_cached_deferred_content_replays(cx: &mut TestAppContext) {
        use std::{cell::Cell, rc::Rc};

        const MENU: u32 = 0x225588;
        const SIBLING: u32 = 0x884411;

        struct CachedMenu(Rc<Cell<usize>>);
        impl Render for CachedMenu {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                self.0.set(self.0.get() + 1);
                deferred(div().size_full().background(crate::rgb(MENU))).priority_auto()
            }
        }

        struct Root {
            priority: usize,
            menu: Entity<CachedMenu>,
        }
        impl Render for Root {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
                    .size_full()
                    .child(
                        deferred(div().absolute().size(px(32.)).background(crate::rgb(SIBLING)))
                            .with_priority(5),
                    )
                    .child(
                        deferred(div().absolute().size(px(32.)).child(
                            self.menu.clone().cached(StyleRefinement::default().size_full()),
                        ))
                        .priority(self.priority),
                    )
            }
        }

        let renders = Rc::new(Cell::new(0));
        let renders_in_menu = renders.clone();
        let handle = cx.open_window(size(px(120.), px(100.)), |_, cx| Root {
            priority: 9,
            menu: cx.new(|_| CachedMenu(renders_in_menu)),
        });
        cx.run_until_parked();
        let order = |window: &Window, color| {
            let color = crate::Background::from(crate::rgb(color)).solid;
            window.rendered_frame.scene.quads.iter()
                .find(|quad| quad.background.solid == color)
                .expect("deferred quad missing")
                .order
        };
        let initial_renders = renders.get();
        assert!(initial_renders > 0);
        handle.update(cx, |root, window, cx| {
            assert!(order(window, MENU) > order(window, SIBLING));
            root.priority = 2;
            cx.notify();
        }).unwrap();
        cx.run_until_parked();
        handle.update(cx, |_, window, _| {
            assert_eq!(renders.get(), initial_renders, "inner view must be replayed");
            assert!(order(window, MENU) < order(window, SIBLING));
        }).unwrap();
    }

    struct PanelView;

    impl Render for PanelView {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div().key_context("Panel").size_full().child(
                deferred(
                    anchored().position(point(px(10.), px(10.))).child(
                        div().key_context("Popover").w(px(200.)).h(px(200.)).child(
                            deferred(
                                anchored().position(point(px(30.), px(30.))).child(
                                    div()
                                        .key_context("NestedMenu")
                                        .debug_selector(|| "NESTED_MENU".into())
                                        .w(px(50.))
                                        .h(px(50.)),
                                ),
                            )
                            .with_priority(2),
                        ),
                    ),
                )
                .with_priority(1),
            )
        }
    }

    struct RootView {
        panel: Entity<PanelView>,
    }

    impl Render for RootView {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div().key_context("Root").size_full().child(
                self.panel
                    .clone()
                    .cached(StyleRefinement::default().size_full()),
            )
        }
    }

    /// Regression test for a crash with nested deferred draws (e.g. a popover
    /// menu inside a popover hosted by a cached dock panel). Prepaint indices
    /// recorded during the deferred draw rounds must index the same
    /// `deferred_draws` vector that `reuse_prepaint` slices on the next frame;
    /// previously they were measured against a transient per-round vector, so
    /// reusing the panel's subtree grafted the wrong deferred draws and
    /// panicked in the dispatch tree.
    #[hgpui::test]
    fn test_nested_deferred_draws_with_reused_views(cx: &mut TestAppContext) {
        let window = cx.open_window(size(px(800.), px(600.)), |_, cx| {
            let panel = cx.new(|_| PanelView);
            RootView { panel }
        });
        cx.run_until_parked();

        let menu_bounds = window
            .update(cx, |_, window, _| {
                window
                    .rendered_frame
                    .debug_bounds
                    .get("NESTED_MENU")
                    .copied()
            })
            .unwrap()
            .expect("NESTED_MENU debug bounds not found");
        assert_eq!(menu_bounds.size, size(px(50.), px(50.)));

        // Re-render only the root view; the panel is cached, so its subtree -
        // including both deferred draw records - is reused from the previous
        // frame.
        window.update(cx, |_, _, cx| cx.notify()).unwrap();
        cx.run_until_parked();

        // Reuse the subtree a second time, exercising ranges that were
        // themselves recorded during a reused frame.
        window.update(cx, |_, _, cx| cx.notify()).unwrap();
        cx.run_until_parked();

        // Re-render the panel itself again to prove the popovers still draw.
        window
            .update(cx, |root, _, cx| {
                root.panel.update(cx, |_, cx| cx.notify());
            })
            .unwrap();
        cx.run_until_parked();

        window
            .update(cx, |_, window, _| {
                assert_eq!(window.rendered_frame.deferred_draws.len(), 2);
                assert!(
                    window
                        .rendered_frame
                        .debug_bounds
                        .contains_key("NESTED_MENU")
                );
            })
            .unwrap();
    }
}
