use hgpui::{
    AnyElement, Div, ElementId, Empty, InteractiveElement, Interactivity, IntoElement,
    ParentElement, StatefulInteractiveElement, StyleRefinement, Styled, div,
};

#[derive(hgpui::Styled, hgpui::ParentElement, hgpui::InteractiveElement)]
struct Card<C>
where
    C: Extend<AnyElement>,
{
    #[style]
    style: StyleRefinement,
    #[children]
    children: C,
    #[interactivity]
    interactivity: Interactivity,
}

impl<C> IntoElement for Card<C>
where
    C: Extend<AnyElement> + IntoIterator<Item = AnyElement>,
{
    type Element = Div;

    fn into_element(self) -> Self::Element {
        let mut element = div();
        *element.interactivity() = self.interactivity;
        element.extend(self.children);
        element.refine_style(&self.style)
    }
}

#[derive(hgpui::InteractiveElement, hgpui::StatefulInteractiveElement)]
struct Control((), #[interactivity] Interactivity);

fn assign_stateful_id(element: &mut impl StatefulInteractiveElement) {
    element.interactivity().element_id = Some(ElementId::from("derived-control"));
}

#[test]
fn derives_element_traits_for_a_div_wrapper() {
    let mut control = Control((), Interactivity::default());
    assign_stateful_id(&mut control);
    assert_eq!(
        control.1.element_id,
        Some(ElementId::from("derived-control"))
    );

    let mut card = Card {
        style: StyleRefinement::default(),
        children: Vec::<AnyElement>::new(),
        interactivity: control.1,
    }
    .opacity(0.5)
    .child(Empty);
    card.interactivity().active = Some(true);
    assert_eq!(card.children.len(), 1);
    assert!(card.children[0].downcast_mut::<Empty>().is_some());

    let mut element = card.into_element();
    assert_eq!(element.style().opacity, Some(0.5));
    assert_eq!(element.interactivity().active, Some(true));
    assert_eq!(
        element.interactivity().element_id,
        Some(ElementId::from("derived-control"))
    );
}
