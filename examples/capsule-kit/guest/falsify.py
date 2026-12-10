#!/usr/bin/env python3
"""Break each check of the capsule kit's guest crate, see its test fail, restore it.

Usage: RUST_TEST_THREADS=2 python3 -I falsify.py [--check] [name-part ...]

Each falsifier replaces exact text in one file under src/ (it must occur
once), rebuilds the tests (a mutant that does not compile proves nothing, so
the run stops), runs every named test, and requires every one to FAIL. The
file is restored from its saved bytes afterwards, also on error or Ctrl-C.
The runner is the kit's own (examples/capsule-kit/falsify). The input-list
and resident-loop cases run in the runner's exact-set mode: the whole test
file must fail exactly the tests each names, so an undeclared failure cannot
hide. The resident-loop cases break src/v2/resident.rs and are scored by
tests/v2_resident.rs.

The photo and documents viewers also break this crate's code in their own
falsify scripts, where their own tests must notice (the image checks, the
URI check, the write).
"""
import pathlib
import re
import sys

HERE = pathlib.Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "falsify"))
import falsify_kit as kit  # noqa: E402

# (name, file under src/, exact old text, new text, tests that must fail)
CASES = [
    # The Bus answers.
    ("provider status ignored", "bus.rs",
     'Some("ok") if parsed.has_data => Ok(parsed),',
     '_ if parsed.has_data => Ok(parsed),',
     ["an_error_answer_that_also_carries_data_is_still_an_error"]),
    ("a read answer longer than asked is taken", "bus.rs",
     "    if content.len() as u64 > length {",
     "    if false && content.len() as u64 > length {",
     ["a_read_answer_longer_than_asked_is_refused"]),
    ("an answer with no data is taken", "bus.rs",
     'Some("ok") => Err(CallError::Shape("provider answer has no data".into())),',
     'Some("ok") => Ok(parsed),',
     ["a_write_answer_without_data_is_refused"]),
    # The write.
    ("the write does not say append", "bus.rs",
     'body.push_str(r#"{"append":false,"content":["#);',
     'body.push_str(r#"{"content":["#);',
     ["the_write_body_is_the_json_the_provider_takes", "the_write_is_one_byte_array_with_append_false"]),
    ("the write drops a digit of 100", "bus.rs",
     "        if *byte >= 100 {",
     "        if *byte > 100 {",
     ["the_write_body_is_the_json_the_provider_takes"]),
    # The refusals and their bus-error.
    ("a refused grant is not denied", "read.rs",
     "            Refusal::NoGrant { .. } => BusFailure::Denied(message),",
     "            Refusal::NoGrant { .. } => BusFailure::Internal(message),",
     ["every_refusal_names_the_app_and_maps_to_its_bus_error"]),
    ("a malformed answer is invalid, not internal", "read.rs",
     "                CallError::Bus(BusFailure::Internal(_)) | CallError::Shape(_) => {\n                    BusFailure::Internal(message)",
     "                CallError::Bus(BusFailure::Internal(_)) | CallError::Shape(_) => {\n                    BusFailure::Invalid(message)",
     ["every_refusal_names_the_app_and_maps_to_its_bus_error", "an_answer_without_byte_content_stops_the_run"]),
    ("a refusal does not name its app", "read.rs",
     "        let name = app.name;",
     '        let name = "app";',
     ["every_refusal_names_the_app_and_maps_to_its_bus_error"]),
    ("a refused grant is taken as granted", "read.rs",
     "    bus.request(resource, action, reason)\n        .map_err(",
     "    bus.request(resource, action, reason)\n        .or_else(|_| Ok::<String, BusFailure>(String::new()))\n        .map_err(",
     ["a_refused_grant_is_no_grant_for_that_resource"]),
    # The reads.
    ("a bounded read refuses an exact fit", "read.rs",
     "        if bytes.len() as u64 > limit {",
     "        if bytes.len() as u64 >= limit {",
     ["a_bounded_read_takes_an_exact_fit_and_refuses_one_byte_more", "a_bounded_read_goes_on_from_what_it_was_given"]),
    ("a bounded read starts again from the start", "read.rs",
     "        let chunk = read_at(bus, uri, grant, offset, ask)?;",
     "        let chunk = read_at(bus, uri, grant, 0, ask)?;",
     ["a_bounded_read_goes_on_from_what_it_was_given", "a_bounded_read_takes_an_exact_fit_and_refuses_one_byte_more"]),
    ("a counted read is not counted", "read.rs",
     "    *left -= bytes.len() as u64;",
     "    let _ = bytes.len();",
     ["a_counted_read_takes_what_it_returned_off_the_budget"]),
    ("a counted read takes what it asked for, not what came", "read.rs",
     "    *left -= bytes.len() as u64;",
     "    *left -= length;",
     ["a_counted_read_takes_what_it_returned_off_the_budget"]),
    ("a counted read may ask past what is left", "read.rs",
     '    assert!(length <= *left, "a read past what the run may read");\n',
     "",
     ["a_counted_read_never_asks_past_what_is_left"]),
    # The URI check.
    # Strips the real prefix when it fits and any localhost path otherwise:
    # the valid URIs still pass, and the wrong-folder assertion is what fails.
    ("a path outside the folder is taken as under it", "uri.rs",
     "    let Some(relative) = uri.strip_prefix(prefix) else {",
     '    let Some(relative) = uri.strip_prefix(prefix).or_else(|| uri.strip_prefix("localhost://")) else {',
     ["an_input_uri_names_one_object_under_its_folder", "an_item_uri_under_another_folder_is_refused"]),
    ("dot-dot segments allowed", "uri.rs",
     '.any(|part| part.is_empty() || part == "." || part == "..")',
     '.any(|part| part.is_empty() || part == ".")',
     ["an_input_uri_names_one_object_under_its_folder"]),
    ("a query is allowed", "uri.rs",
     "if relative.contains(['?', '#', '\\\\'])",
     "if relative.contains(['#', '\\\\'])",
     ["an_input_uri_names_one_object_under_its_folder"]),
    # The text checks.
    ("control characters count as text", "text.rs",
     "!c.is_control() || matches!(c, '\\t' | '\\n' | '\\r')",
     "!c.is_control() || matches!(c, '\\t' | '\\n' | '\\r' | '\\0')",
     ["text_is_utf8_with_no_control_character_but_tab_and_line_ends", "a_head_may_end_inside_a_character_only_if_the_document_goes_on"]),
    ("a UTF-16 head is read as UTF-8", "text.rs",
     "    if other_encoding(head) {",
     "    if false && other_encoding(head) {",
     ["a_head_in_another_encoding_is_refused"]),
    ("a head may end inside a character when the document does not go on", "text.rs",
     "Err(err) if more && err.error_len().is_none() => {",
     "Err(err) if err.error_len().is_none() => {",
     ["a_head_may_end_inside_a_character_only_if_the_document_goes_on"]),
    # The fake Runtime checks bodies as the localhost provider does.
    ("the fake takes unknown fields", "fake.rs",
     "    if let Some(key) = object.keys().find(|key| !allowed.contains(&key.as_str())) {",
     "    if let Some(key) = object.keys().find(|_| false) {",
     ["the_fake_refuses_bodies_the_localhost_provider_refuses",
      "k5e_a_digest_body_with_a_key_other_than_path_offset_length_is_refused"]),
]


# The input list (`list.rs`): one case per rule. Each must fail exactly its own
# kit test, so these run in the exact-set mode: the whole test file must fail
# exactly the declared test.
LIST = [
    ("a list takes an extra top-level key", "list.rs",
     '.find(|key| !matches!(key.as_str(), "schema" | "items"))',
     '.find(|key| !matches!(key.as_str(), "schema" | "items" | "x"))',
     ["a_list_with_an_unknown_top_level_field_is_refused"]),
    ("a list skips the schema check", "list.rs",
     '    if list.get("schema").and_then(Value::as_str) != Some(schema) {',
     '    if false && list.get("schema").and_then(Value::as_str) != Some(schema) {',
     ["a_list_with_another_schema_is_refused"]),
    ("a list takes items that are not a list", "list.rs",
     '    let items = list\n        .get("items")\n        .and_then(Value::as_array)\n        .ok_or_else(|| format!("{noun} items must be a list"))?;',
     '    let items = match list.get("items") {\n        Some(Value::Array(items)) => items,\n        _ => return Ok(Vec::new()),\n    };',
     ["a_list_whose_items_is_not_a_list_is_refused"]),
    ("a list may be empty", "list.rs",
     "    if items.is_empty() {",
     "    if false && items.is_empty() {",
     ["a_list_with_no_items_is_refused"]),
    ("a list takes one item over its cap", "list.rs",
     "    if items.len() > limit {",
     "    if items.len() >= limit {",
     ["a_list_takes_its_cap_and_refuses_one_item_more"]),
    ("an item need not be an object", "list.rs",
     '    let object = value\n        .as_object()\n        .ok_or_else(|| "must be a JSON object".to_string())?;',
     "    let empty = serde_json::Map::new();\n    let object = value.as_object().unwrap_or(&empty);",
     ["an_item_that_is_not_an_object_is_refused"]),
    ("an item takes an extra field", "list.rs",
     '    key == "uri" || rules.item_fields.contains(&key)',
     '    key == "uri" || rules.item_fields.contains(&key) || key == "token"',
     ["an_item_with_an_unknown_field_is_refused"]),
    ("an item uri need not be a string", "list.rs",
     '    let uri = value\n        .get("uri")\n        .and_then(Value::as_str)\n        .ok_or_else(|| "uri must be a string".to_string())?;',
     '    let uri = value\n        .get("uri")\n        .and_then(Value::as_str)\n        .unwrap_or("");',
     ["an_item_whose_uri_is_not_a_string_is_refused"]),
    ("an item uri skips the caller's prefix", "list.rs",
     "    check_object_uri(uri, rules.prefix)?;",
     '    check_object_uri(uri, "localhost://Users/self/")?;',
     ["an_item_uri_under_another_folder_is_refused"]),
]


# The Bus v2 resident loop (`v2/resident.rs`), scored by tests/v2_resident.rs
# in the exact-set mode. The Bus v2 proof's falsify.py breaks the same cleanup
# call, where its host test must read "cleanup ran 0 time(s)".
RESIDENT = [
    ("the loop never runs the cleanup", "v2/resident.rs",
     "        self.0.cleanup();\n",
     "",
     ["stream_close_runs_cleanup_exactly_once_and_returns_within_the_grace_period",
      "a_handler_error_runs_cleanup_once_and_keeps_the_error",
      "an_early_return_runs_cleanup_once",
      "a_loop_dropped_by_the_guest_runs_cleanup_once_whatever_it_was_waiting_for"]),
    ("the loop awaits after the close", "v2/resident.rs",
     "    Ok(Ended::Closed)\n",
     "    std::future::pending::<()>().await;\n    Ok(Ended::Closed)\n",
     ["stream_close_runs_cleanup_exactly_once_and_returns_within_the_grace_period"]),
]

RESIDENT_TESTS = ["--test", "v2_resident"]


def build():
    kit.cargo_compiles(HERE, ["--lib"])


def build_resident():
    kit.cargo_compiles(HERE, RESIDENT_TESTS)


def resident_test_fails(name):
    return kit.cargo_test_fails(HERE, RESIDENT_TESTS, name)


def resident_test_failures():
    """Every test in tests/v2_resident.rs that fails while a mutant is in place."""
    result = kit.run(["cargo", "test", "--locked", *RESIDENT_TESTS], HERE)
    if "test result:" not in result.stdout:
        print(result.stdout[-3000:], result.stderr[-3000:])
        raise SystemExit("a falsifier stops the tests")
    return {
        match.group(1)
        for match in (re.match(r"^test (\S+)(?: - should panic)? \.\.\. FAILED$", line) for line in result.stdout.splitlines())
        if match
    }


def test_fails(name):
    return kit.cargo_test_fails(HERE, ["--lib"], f"tests::{name}")


def test_failures():
    """Every test that fails in the whole test file while a mutant is in place."""
    result = kit.run(["cargo", "test", "--locked", "--lib"], HERE)
    if "test result:" not in result.stdout:
        print(result.stdout[-3000:], result.stderr[-3000:])
        raise SystemExit("a falsifier stops the tests")
    failed = set()
    for line in result.stdout.splitlines():
        match = re.match(r"^test (tests::\S+)(?: - should panic)? \.\.\. FAILED$", line)
        if match:
            failed.add(match.group(1).split("::", 1)[-1])
    return failed


def main():
    cases = [(name, HERE / "src" / relative, [(old, new)], tests) for name, relative, old, new, tests in CASES]
    list_cases = [(name, HERE / "src" / relative, [(old, new)], tests) for name, relative, old, new, tests in LIST]
    resident_cases = [(name, HERE / "src" / relative, [(old, new)], tests) for name, relative, old, new, tests in RESIDENT]
    kit.main(
        [
            (cases, build, test_fails, None, True, test_failures),
            (list_cases, build, test_fails, None, True, test_failures),
            (resident_cases, build_resident, resident_test_fails, None, True, resident_test_failures),
        ],
        done=f"all {len(CASES) + len(LIST) + len(RESIDENT)} kit guest falsifiers caught",
    )


if __name__ == "__main__":
    main()
