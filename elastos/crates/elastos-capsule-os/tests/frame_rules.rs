use elastos_capsule_os::Document;
use elastos_frame_rules::MAX_ACTION_BYTES;

#[test]
fn a_button_respects_the_frame_action_limit() {
    let mut page = Document::new();
    let action = "a".repeat(MAX_ACTION_BYTES);
    page.button(&action, "Add").unwrap();
    assert!(page.button(&format!("{action}b"), "More").is_err());
    assert_eq!(page.blocks().len(), 1);
}
