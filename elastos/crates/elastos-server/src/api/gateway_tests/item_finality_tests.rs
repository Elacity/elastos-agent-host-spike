/// The chain op only the listing read may ask.
pub(super) const ITEM_FINALITY_OP: &str = "classify_protected_content_item_finality";

/// The head read is classification only: no buy, open, release or rights
/// read can reach it. Outside tests, its op is named in one place -- the
/// listing read's classifier -- and that classifier has one caller, the
/// `/listing` handler, which answers the page and decides nothing.
#[test]
fn item_finality_read_is_reachable_from_the_listing_handler_only() {
    let crates = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut naming = Vec::new();
    let mut stack = vec![crates];
    while let Some(path) = stack.pop() {
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default()
            .to_string();
        if path.is_dir() {
            if matches!(name.as_str(), "target" | "tests" | "gateway_tests") {
                continue;
            }
            for entry in std::fs::read_dir(&path).unwrap() {
                stack.push(entry.unwrap().path());
            }
            continue;
        }
        if !name.ends_with(".rs") || name == "tests.rs" || name.ends_with("_tests.rs") {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        if text.contains(ITEM_FINALITY_OP) {
            naming.push((name, text));
        }
    }
    assert_eq!(
        naming.len(),
        1,
        "{:?}",
        naming.iter().map(|(name, _)| name).collect::<Vec<_>>()
    );
    let (name, text) = &naming[0];
    assert_eq!(name, "gateway_marketplace_listing.rs");
    assert_eq!(text.matches(ITEM_FINALITY_OP).count(), 1);
    // Defined once, called once, from the private handler body. The public
    // handler's tracing wrapper is that body's only caller.
    assert_eq!(text.matches("classify_market_listing_finality(").count(), 2);
    let handler = &text[text.find("async fn marketplace_listing(").unwrap()..];
    let handler = &handler[..handler.find("\n}\n").unwrap()];
    assert!(handler.contains("marketplace_listing_inner("));
    assert_eq!(text.matches("marketplace_listing_inner(").count(), 2);
    let inner = &text[text.find("\nasync fn marketplace_listing_inner(").unwrap()..];
    let inner = &inner[..inner.find("\n}\n").unwrap()];
    assert!(inner.contains("classify_market_listing_finality("));
}
