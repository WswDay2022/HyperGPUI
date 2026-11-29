use refineable::{IsEmpty, Refineable};

#[derive(Clone, Refineable)]
struct NoFields {}

#[derive(Clone, Default, Refineable)]
struct HasField {
    visible: bool,
}

#[test]
fn empty_named_struct_can_be_refined() {
    let mut value = NoFields {};
    let refinement = NoFieldsRefinement::default();
    assert!(refinement.is_empty());
    assert!(!refinement.is_some());
    value.refine(&refinement);
    assert!(value.subtract(&refinement).is_empty());
}

#[test]
fn setting_an_ordinary_field_makes_the_patch_nonempty() {
    let value = HasField::default();
    let mut refinement = HasFieldRefinement::default();
    assert!(refinement.is_empty());
    refinement.visible = Some(true);
    assert!(!refinement.is_empty());
    assert!(value.refined(refinement).visible);
}
