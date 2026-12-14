#!/usr/bin/env python3
"""Break each refusal, see its test fail, restore it.

Usage: python3 -I falsify.py [--runtime] [--check] [name-part ...]
       --runtime  also rebuild the component once per runtime falsifier and
                  run host-test
       --check    only confirm every anchor occurs exactly once

Each falsifier replaces one exact text, requires the mutant to compile, runs
the named tests, and requires them to FAIL. The file is restored from its
saved bytes afterwards, also on error or Ctrl-C. The script exits non-zero if
any falsifier is not caught or its text is not found exactly once.

The runner is the capsule kit's (examples/capsule-kit/falsify); this file
holds the cases and says how to run their tests.
"""
from contextlib import ExitStack
import pathlib
import shutil
import sys
import tempfile

HERE = pathlib.Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "capsule-kit" / "falsify"))
import falsify_kit as kit  # noqa: E402

MODEL_SRC = HERE / "model/src"
BLOCKS = "../../../../elastos/crates/elastos-common/src/document_model/mod.rs"
MODEL = (MODEL_SRC / BLOCKS).resolve().parent

# (name, file, exact old text, new text, [(package, test name)])
# package "core" is the docs-viewer guest, "model" is docs-model.
GUEST = [
    # Authority failures stop the run.
    (
        "shelf read without a grant",
        "src/lib.rs",
        'let shelf_grant = grant(bus, SHELF_URI, "read", "read the shelf to show")?;',
        'let shelf_grant = grant(bus, SHELF_URI, "read", "read the shelf to show").unwrap_or_default();',
        [("core", "shelf_without_a_read_grant_stops_before_any_read")],
    ),
    (
        "document read without a grant",
        "src/lib.rs",
        'let item_grant = grant(bus, uri, "read", "read a document on the shelf")?;',
        'let item_grant = grant(bus, uri, "read", "read a document on the shelf").unwrap_or_default();',
        [("core", "document_without_a_read_grant_stops_the_run_and_is_not_skipped")],
    ),
    (
        "pages write without a grant",
        "src/lib.rs",
        'let write_grant = grant(bus, PAGES_URI, "write", "write the checked pages")?;',
        'let write_grant = grant(bus, PAGES_URI, "write", "write the checked pages").unwrap_or_default();',
        [("core", "pages_without_a_write_grant_stops_and_is_not_written")],
    ),
    (
        "provider error on a head read skipped instead of stopping",
        "src/lib.rs",
        "let head = read_counted(bus, uri, &item_grant, &mut budget.read, 0, ask)?;",
        "let head = read_counted(bus, uri, &item_grant, &mut budget.read, 0, ask).unwrap_or_default();",
        [("core", "a_provider_error_stops_the_run_and_is_not_skipped")],
    ),
    (
        "unknown shelf fields allowed",
        "../capsule-kit/guest/src/list.rs",
        '.find(|key| !matches!(key.as_str(), "schema" | "items"))',
        '.find(|key| !matches!(key.as_str(), "schema" | "items" | "x"))',
        [("core", "malformed_shelves_stop_before_any_document_is_read")],
    ),
    (
        "dot-dot segments allowed",
        "../capsule-kit/guest/src/uri.rs",
        '.any(|part| part.is_empty() || part == "." || part == "..")',
        '.any(|part| part.is_empty() || part == ".")',
        [("core", "malformed_shelves_stop_before_any_document_is_read")],
    ),
    # Content failures skip the document.
    (
        "content failure stops the run instead of skipping",
        "src/lib.rs",
        "match check_item(bus, order, uri, &mut budget)? {",
        "match check_item(bus, order, uri, &mut budget)?.map_err(|_| Refusal::InputTooLarge).map(Ok)? {",
        [("core", "content_failures_are_skipped_and_listed_and_the_rest_are_shown_in_order")],
    ),
    (
        "a name that is not a document is read as text",
        "src/lib.rs",
        "let Some(kind) = Kind::from_name(uri) else {",
        "let Some(kind) = Kind::from_name(uri).or(Some(Kind::Text)) else {",
        [("core", "content_failures_are_skipped_and_listed_and_the_rest_are_shown_in_order")],
    ),
    (
        "the head is not checked before reading on",
        "src/lib.rs",
        "if let Err(err) = text::check_head(&head, more) {",
        "if let (false, Err(err)) = (true, text::check_head(&head, more)) {",
        [("core", "a_binary_head_and_an_oversize_document_are_found_without_reading_the_body")],
    ),
    (
        "oversize found by reading the body",
        "src/lib.rs",
        "        if !past.is_empty() {\n            return Ok(Err(Skip::Oversize));",
        "        if false && !past.is_empty() {\n            return Ok(Err(Skip::Oversize));",
        [("core", "a_binary_head_and_an_oversize_document_are_found_without_reading_the_body")],
    ),
    (
        "the shelf budget is found by reading the body",
        "src/lib.rs",
        "        if left < MAX_DOCUMENT_BYTES {",
        "        if false {",
        [("core", "a_document_skipped_after_it_was_read_still_counts_toward_the_shelf_budget")],
    ),
    (
        "a document read in full does not count toward the budget",
        "src/lib.rs",
        "&mut budget.read, offset, ask)?;",
        "&mut { u64::MAX }, offset, ask)?;",
        [
            ("core", "a_shelf_stops_taking_documents_at_its_budget_without_reading_the_one_that_would_pass_it"),
            ("core", "a_document_skipped_after_it_was_read_still_counts_toward_the_shelf_budget"),
        ],
    ),
    (
        "a head is not counted toward the budget",
        "src/lib.rs",
        "&mut budget.read, 0, ask)?;",
        "&mut { u64::MAX }, 0, ask)?;",
        [
            ("core", "a_short_document_that_is_not_text_still_counts_toward_the_shelf_budget"),
            ("core", "no_shelf_reads_more_than_its_budget"),
        ],
    ),
    (
        "the whole document is not checked as text",
        "src/lib.rs",
        "let text = match text::check_whole(&bytes) {",
        "let text = match Ok::<&str, TextError>(std::str::from_utf8(&bytes).unwrap_or(\"\")) {",
        [("core", "content_failures_are_skipped_and_listed_and_the_rest_are_shown_in_order")],
    ),
    (
        "a document that is too long is shown empty",
        "src/lib.rs",
        "Err(ModelError::TooLong) => return Ok(Err(Skip::TooLong)),",
        "Err(ModelError::TooLong) => Vec::new(),",
        [("core", "content_failures_are_skipped_and_listed_and_the_rest_are_shown_in_order")],
    ),
    (
        "a shelf may show more than its cap",
        "src/lib.rs",
        "    if size > budget.written {",
        "    if false && size > budget.written {",
        [("core", "a_document_that_renders_past_what_a_shelf_may_show_is_skipped")],
    ),
    (
        "the pages cap counts only the blocks",
        "src/lib.rs",
        "    let size = entry.len() as u64 + 1;",
        "    let size = rendered.len() as u64;",
        [
            ("core", "a_document_whose_blocks_fit_but_whose_pages_would_not_is_skipped"),
            ("core", "no_pages_are_longer_than_their_cap"),
        ],
    ),
    (
        "a skipped entry takes nothing from the pages",
        "src/lib.rs",
        "                budget.written -= entry.len() as u64 + 1;",
        "                let _ = entry.len();",
        [("core", "no_pages_are_longer_than_their_cap")],
    ),
    (
        "no room is held back for entries skipped later",
        "src/lib.rs",
        "        written: MAX_PAGES_BYTES.saturating_sub(frame + held.iter().sum::<u64>()),",
        "        written: MAX_PAGES_BYTES.saturating_sub(frame + held.iter().sum::<u64>()) + held.iter().sum::<u64>(),",
        [("core", "no_pages_are_longer_than_their_cap")],
    ),
    (
        "the write does not say append",
        "../capsule-kit/guest/src/bus.rs",
        'body.push_str(r#"{"append":false,"content":["#);',
        'body.push_str(r#"{"content":["#);',
        [("core", "the_write_is_one_byte_array_with_append_false"), ("core", "a_shelf_is_read_and_its_pages_are_written")],
    ),
    # The model: what a block may hold.
    (
        "no cap on blocks",
        MODEL / "mod.rs",
        "    if blocks.len() >= MAX_BLOCKS {",
        "    if false && blocks.len() >= MAX_BLOCKS {",
        [("model", "too_many_blocks_spans_or_items_is_too_long")],
    ),
    (
        "no cap on spans",
        MODEL / "markdown.rs",
        "        if self.spans.len() >= MAX_SPANS {",
        "        if false && self.spans.len() >= MAX_SPANS {",
        [("model", "too_many_blocks_spans_or_items_is_too_long")],
    ),
    (
        "an image keeps its source",
        MODEL / "markdown.rs",
        'spans.plain_str(&format!("[image: {label}]"));',
        'spans.plain_str(&format!("[image: {label}]({})", "src"));',
        [("model", "links_and_images_become_text_and_html_stays_text")],
    ),
]

# The kit's straight writer and the `json!` serializer it replaced. The JSON
# bytes are the same, so only the fuel gate can tell them apart.
WRITE_BODY = '''pub fn write_body(uri: &str, content: &[u8]) -> String {
    let path = serde_json::to_string(uri).expect("a string always serializes");
    let mut body = String::with_capacity(content.len() * 4 + path.len() + 40);
    body.push_str(r#"{"append":false,"content":["#);
    for (index, byte) in content.iter().enumerate() {
        if index > 0 {
            body.push(',');
        }
        if *byte >= 100 {
            body.push(char::from(b'0' + byte / 100));
        }
        if *byte >= 10 {
            body.push(char::from(b'0' + byte / 10 % 10));
        }
        body.push(char::from(b'0' + byte % 10));
    }
    body.push_str(r#"],"path":"#);
    body.push_str(&path);
    body.push('}');
    body
}'''
JSON_WRITE_BODY = '''pub fn write_body(uri: &str, content: &[u8]) -> String {
    json!({ "path": uri, "content": content, "append": false }).to_string()
}'''

RUNTIME = [
    (
        "a name that is not a document is read (in the component)",
        "src/lib.rs",
        "let Some(kind) = Kind::from_name(uri) else {",
        "let Some(kind) = Kind::from_name(uri).or(Some(Kind::Text)) else {",
        ["content_failures_are_skipped_and_listed_through_the_runtime"],
    ),
    (
        "document read without a grant (in the component)",
        "src/lib.rs",
        'let item_grant = grant(bus, uri, "read", "read a document on the shelf")?;',
        'let item_grant = grant(bus, uri, "read", "read a document on the shelf").unwrap_or_default();',
        ["no_grant_stops_the_run_through_the_runtime"],
    ),
    (
        "pages written as a string (in the component)",
        "src/lib.rs",
        "    bus::write_bytes(bus, PAGES_URI, &write_grant, text.as_bytes()).map_err(|error| {",
        "    bus::write_string(bus, PAGES_URI, &write_grant, &text).map_err(|error| {",
        ["a_shelf_is_shown_and_its_pages_are_written"],
    ),
    (
        "a closer is found by scanning, not by the index (in the component)",
        MODEL / "markdown.rs",
        "        let close = Index::at(&self.next_bracket, start + 1);",
        "        let close = (start + 1..self.len).find(|&i| chars[i] == ']').unwrap_or(self.len);",
        ["worst_case_shelves_stay_under_80_percent_of_the_runtime_fuel"],
    ),
    (
        "the write builds a value per byte (in the component)",
        "../capsule-kit/guest/src/bus.rs",
        WRITE_BODY,
        JSON_WRITE_BODY,
        ["the_worst_case_shelf_is_written_without_a_value_per_byte"],
    ),
]

# The bundle: what this app adds to the bundle tool (whose own checks have
# their falsifiers in examples/photo-viewer/falsify-bundle.py).
BUNDLE = [
    (
        "the page ships its whole source folder",
        "../photo-viewer/bundle/src/pack.rs",
        "    for file in &files {",
        "    let whole_dir = crate::listing::open_dir(source)?;\n    let mut whole = Vec::new();\n    crate::listing::walk_regular_files(\n        &whole_dir,\n        \"\",\n        &source.display().to_string(),\n        &mut |_, _, relative, _| {\n            whole.push(relative.to_string());\n            Ok(())\n        },\n    )?;\n    files = whole;\n    for file in &files {",
        ["each_capsule_ships_only_what_it_runs_from"],
    ),
    (
        "the surface ships without its core's CID",
        "bundle-test/tests/bundle.rs",
        '            .map(|cid| ("docs-viewer".to_string(), cid.to_string()))',
        '            .filter(|_| false)\n            .map(|cid| ("docs-viewer".to_string(), cid.to_string()))',
        ["the_surface_names_its_core_by_cid_and_nothing_else_selects_it"],
    ),
]

# The Bus v2 reader (bus2/), in the Bus v2 proof's stub host.
BUS2 = [
    (
        "the reader does not count what arrives",
        "../capsule-kit/guest/src/v2.rs",
        "        if part.len() > cap - bytes.len() {",
        "        if false && part.len() > cap - bytes.len() {",
        ["the_reader_refuses_more_bytes_than_it_asked_for_even_if_they_arrive"],
    ),
    (
        "the reader uses the bytes before the trailing future",
        "../capsule-kit/guest/src/v2.rs",
        "    trailer.await.map_err(ReadFailure::Trailer)?;",
        "    let _ = trailer;",
        ["nothing_partial_is_shown_when_a_read_fails_at_the_end"],
    ),
    (
        "a refused grant is shown as a frame instead of ending the run",
        "bus2/guests/docs/src/lib.rs",
        "    let bytes = match read_document(uri).await? {",
        "    let bytes = match read_document(uri).await.unwrap_or_else(|e| Err(reason(&e))) {",
        ["a_refused_grant_ends_the_run_with_its_reason"],
    ),
    (
        "a frame is not cut to what a frame holds",
        "bus2/guests/docs/src/lib.rs",
        "            nodes: MAX_NODES - reserve,",
        "            nodes: usize::MAX - reserve,",
        ["a_long_document_is_cut_to_one_frame_and_the_frame_says_so"],
    ),
    (
        "any refused present is a more line",
        "bus2/guests/docs/src/lib.rs",
        '                    BusError::Invalid(why) if why == ANSWER_DOES_NOT_FIT => "… more is not shown",',
        '                    BusError::Invalid(_) => "… more is not shown",',
        ["a_present_refused_for_another_reason_is_a_plain_line"],
    ),
    (
        "a control character in the document name is read",
        "bus2/guests/docs/src/lib.rs",
        "    if control_refusal(uri).is_some() {\n        return Ok(vec![paragraph(PLAIN_NOT_SHOWN)]);",
        "    if false {\n        return Ok(vec![paragraph(PLAIN_NOT_SHOWN)]);",
        ["a_control_character_in_the_document_name_is_a_plain_line"],
    ),
    (
        "the reader keeps running after its events close",
        "bus2/guests/docs/src/lib.rs",
        "        Ok(())\n    }\n}\n\nexport!(Reader);",
        "        loop {\n            core::hint::black_box(0u8);\n        }\n    }\n}\n\nexport!(Reader);",
        ["a_resident_reader_shows_each_document_it_is_sent_and_stops_when_its_events_close"],
    ),
    (
        "the reader reads a name that is not a document",
        "bus2/guests/docs/src/lib.rs",
        "    let Some(kind) = Kind::from_name(uri) else {",
        "    let Some(kind) = Kind::from_name(uri).or(Some(Kind::Text)) else {",
        ["a_document_not_shown_gets_a_frame_that_says_so_and_the_reader_goes_on"],
    ),
]

# The busy guest is the Bus v2 proof's, built by verify.sh and never mutated.
BUS2_GUESTS = ["-p", "docs-bus2-guest"]

# The string write the "pages written as a string" mutant calls; it exists
# only while that mutant is in place.
WRITE_STRING = '''
pub fn write_string(bus: &mut dyn Bus, uri: &str, grant: &str, content: &str) -> Result<(), CallError> {
    let body = serde_json::json!({ "path": uri, "content": content }).to_string();
    let reply = bus.invoke(uri, "write", body.as_bytes(), grant).map_err(CallError::Bus)?;
    ok_reply(&reply).map(|_| ())
}
'''


def model_case(name, path, old, new, tests, copies):
    # docs-model imports the shared parser by path. Check both anchors, then
    # have the kit switch only the example's import to a private mutant and
    # back. Cargo must recompile docs-model in both directions.
    lib = MODEL_SRC / "lib.rs"
    include = f'#[path = "{BLOCKS}"]'
    original = (name, path, [(old, new)], tests)
    if copies is None:  # --check stays read-only
        kit.check([(name, lib, [(include, "")])])
        return original

    folder = copies.enter_context(tempfile.TemporaryDirectory(dir=MODEL_SRC))
    copy = shutil.copytree(MODEL, pathlib.Path(folder) / "blocks")
    source = copy / path.name
    kit.check([(name, source, [(old, new)])])
    source.write_text(source.read_text().replace(old, new))
    mutant = f'#[path = "{copy.relative_to(MODEL_SRC)}/mod.rs"]'
    return name, lib, [(include, mutant)], tests


def cases(listed, copies):
    out = []
    for name, relative, old, new, tests in listed:
        path = HERE / relative
        if path.parent == MODEL:
            out.append(model_case(name, path, old, new, tests, copies))
            continue
        appends = [(HERE.parent / "capsule-kit/guest/src/bus.rs", WRITE_STRING)] if "write_string" in new else []
        out.append((name, path, [(old, new)], tests, appends))
    return out


def build_guest():
    kit.cargo_compiles(HERE, ["--workspace", "--lib"])


def guest_test_fails(test):
    package, name = test
    crates = {"core": "docs-viewer", "model": "docs-model"}
    module = "blocks::tests" if package == "model" else "tests"
    return kit.cargo_test_fails(HERE, ["-p", crates[package], "--lib"], f"{module}::{name}")


def build_component():
    kit.build([str(HERE / "build.sh")], HERE, "component build failed under a falsifier")


def runtime_test_fails(name):
    return kit.cargo_test_fails(HERE / "host-test", ["--test", "component"], name)


def bundle_test_fails(name):
    return kit.cargo_test_fails(HERE / "bundle-test", ["--test", "bundle"], name)


BUS2_BUILD = ["cargo", "build", "--locked", "--release", "--target", "wasm32-unknown-unknown", *BUS2_GUESTS]


def build_bus2_guests():
    # From bus2/, so rustup picks its toolchain (Rust 1.95.0).
    return kit.run(BUS2_BUILD, HERE / "bus2")


def build_bus2():
    kit.build(BUS2_BUILD, HERE / "bus2", "a Bus v2 falsifier does not compile")


def bus2_test_fails(name):
    return kit.cargo_test_fails(HERE / "bus2", ["-p", "docs-bus2-host-test", "--test", "docs"], name)


def main():
    args = sys.argv[1:]
    with ExitStack() as stack:
        copies = None if "--check" in args else stack
        run_cases(args, copies)


def run_cases(args, copies):
    try:
        kit.main(
            [
                (cases(GUEST, copies), build_guest, guest_test_fails, None, False),
                (cases(BUNDLE, copies), None, bundle_test_fails, None, False),
                (cases(BUS2, copies), build_bus2, bus2_test_fails, None, False),
                (cases(RUNTIME, copies), build_component, runtime_test_fails, "--runtime", False),
            ],
            args,
        )
    finally:
        if "--check" not in args:
            # Leave the unmutated guests and component in place.
            if build_bus2_guests().returncode != 0:
                raise SystemExit("restoring the Bus v2 guest build failed")
            if "--runtime" in args and kit.run([str(HERE / "build.sh")], HERE).returncode != 0:
                raise SystemExit("restoring the component build failed")


if __name__ == "__main__":
    main()
