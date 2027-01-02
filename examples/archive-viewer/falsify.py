#!/usr/bin/env python3
"""Break each rule of the archive viewer, see its test fail, restore it.

Usage: RUST_TEST_THREADS=2 python3 -I falsify.py [--runtime] [--check] [name-part ...]
       --runtime  run only the component falsifiers, rebuilding the component
                  for each and running the host-test crate

Each falsifier replaces one exact text (it must occur once), requires the
mutant to compile, runs every named test, and requires every one to fail.
Then the whole suite runs under the mutant: every test the case does not name
must still pass, so a mutant proves its own rule only. The file is restored
from its saved bytes afterwards, also on error or Ctrl-C.
The runner is the capsule kit's (`examples/capsule-kit/falsify`).

`restore_interrupted_plants` recovers the source files a killed run left
planted, for `SNAPSHOT_FILES`. Known limits: it copies the snapshot over the
sources unconditionally, because that snapshot holds only clean bytes and
cannot tell a source edited after a kill from the bytes a plant left, so an
edit made after a kill is lost. The kit owner
`examples/capsule-kit/surface/page-client.js`, which the page client mutants
rewrite in place, is outside this snapshot.

F-numbers here are the design's (examples/archive-viewer/DESIGN.md, "Falsifier
plan"); the core covers F1, F2, F4, F5, F6, F6b, F6c, F7 to F17, F19 to F25,
F26 to F28, F29 to F31, F32, F33, F40 to F42. The format-independent name,
path, kind, status and duplicate rules have one owner in `src/listing.rs`:
the cases for them anchor there, and F44 plants a change in that module to
prove the P-rule test runs the one copy. The lettered cases F6d to F6f,
F15b, F16b, F19b, F21b to F21g, F22b, F23b to F23d, F25b to F25f, F30b, F30c,
F41b to F41e, F5b to F5e and F26b cover bounds, comparisons and request fields DESIGN states
but gives no row, and F32 covers the whole view's cap. tar has no F-number in
DESIGN; its own rules are T1 to T10 (header checksum, octal size, data bound,
prefix path, typeflag, zero-block end marker, budget stop, entry cap, format
order and nested-archive name). The runtime group (`--runtime`) runs F3 (the streaming ratio check), F35
(grant), F36 (fuel) and F43 (declared totals) in the host test, in the
component.
"""
import pathlib
import re
import shutil
import sys

HERE = pathlib.Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "capsule-kit" / "falsify"))
import falsify_kit as kit  # noqa: E402

SNAPSHOT_FILES = (
    "src/lib.rs",
    "src/listing.rs",
    "src/tar.rs",
    "src/zip.rs",
    "src/preview.rs",
    "src/request.rs",
    "surface/browser/reader.js",
    "surface/browser/page-client.js",
    "surface/browser/docs-render.js",
)


def restore_interrupted_plants(root=HERE):
    """Restore the snapshot left by an interrupted verification run."""
    snapshot = pathlib.Path(root) / ".verify-snapshot"
    if not (snapshot / "INCOMPLETE").exists():
        return
    for name in SNAPSHOT_FILES:
        if not (snapshot / name).is_file():
            print(f"archive-viewer: snapshot is missing {snapshot / name}", file=sys.stderr)
            raise SystemExit(1)
    for name in SNAPSHOT_FILES:
        shutil.copyfile(snapshot / name, pathlib.Path(root) / name)
    shutil.rmtree(snapshot)


# (name, file under the crate, exact old text, new text, tests that must fail)
CASES = [
    # B4, B4a and B4c: records that share bytes.
    ("F6 overlapping records are accepted",
     "src/zip.rs",
     "        if second.local_offset < first.local_end {",
     "        if false {",
     ["entries_that_share_data_refuse_the_archive",
      "entries_that_overlap_only_after_the_local_extra_field_refuse_the_archive",
      "entries_that_share_a_local_header_region_refuse_the_archive"]),
    ("F6b the local extra field is ignored",
     "src/zip.rs",
     "            .checked_add(LOCAL_HEADER_BYTES + u64::from(name_len) + u64::from(extra_len));",
     "            .checked_add(LOCAL_HEADER_BYTES + u64::from(name_len));",
     ["entries_that_overlap_only_after_the_local_extra_field_refuse_the_archive"]),
    ("F6c the overlap check uses only the payload",
     "src/zip.rs",
     "    let mut order: Vec<usize> = (0..entries.len()).collect();\n"
     "    order.sort_by_key(|index| entries[*index].local_offset);\n"
     "    for pair in order.windows(2) {\n"
     "        let (first, second) = (&entries[pair[0]], &entries[pair[1]]);\n"
     "        if second.local_offset < first.local_end {",
     "    let mut order: Vec<usize> = (0..entries.len()).collect();\n"
     "    order.sort_by_key(|index| entries[*index].data_start);\n"
     "    for pair in order.windows(2) {\n"
     "        let (first, second) = (&entries[pair[0]], &entries[pair[1]]);\n"
     "        if second.data_start < first.local_end {",
     ["entries_that_share_a_local_header_region_refuse_the_archive",
      "entries_that_overlap_only_after_the_local_extra_field_refuse_the_archive"]),
    # P1 to P9: the names.
    ("F7 absolute names pass",
     "src/listing.rs",
     "    if bytes.first() == Some(&b'/') {\n        return Err(\"absolute_name\");\n    }\n"
     "    if bytes.len() >= 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic() {\n"
     "        return Err(\"absolute_name\");\n    }",
     "    if false {\n        return Err(\"absolute_name\");\n    }\n"
     "    if false && bytes.len() >= 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic() {\n"
     "        return Err(\"absolute_name\");\n    }",
     ["absolute_names_are_blocked",
      "a_tar_prefix_is_still_subject_to_the_name_rules"]),
    ("F8 dot segments pass",
     "src/listing.rs",
     'part.is_empty() || part == "." || part == ".."',
     'part.is_empty() || part == "."',
     ["dot_and_empty_segments_are_blocked",
      "a_tar_prefix_is_still_subject_to_the_name_rules"]),
    ("F9 a backslash passes",
     "src/listing.rs",
     "    if path.contains('\\\\') {\n        return Err(\"backslash\");\n    }",
     "    if false {\n        return Err(\"backslash\");\n    }",
     ["a_backslash_is_blocked"]),
    ("F10 the bidi range is dropped",
     "src/listing.rs",
     "matches!(c, '\\u{202a}'..='\\u{202e}' | '\\u{2066}'..='\\u{2069}')",
     "false",
     ["control_and_bidi_characters_are_blocked"]),
    ("F11 an unmarked non-ASCII name passes",
     "src/listing.rs",
     "    } else if name.iter().all(|byte| (0x20..=0x7e).contains(byte)) {",
     "    } else if true {",
     ["names_are_utf8_when_marked_and_ascii_otherwise",
      "a_signed_checksum_header_is_accepted"]),
    ("F12 duplicates keep the first",
     "src/listing.rs",
     "        if seen.get(&entry.name).copied().unwrap_or(0) > 1",
     "        if seen.get(&entry.name).copied().unwrap_or(0) > 100",
     ["duplicate_names_are_both_blocked",
      "duplicate_tar_names_are_both_blocked",
      "a_partial_tar_listing_still_blocks_duplicates",
      "a_blocked_tar_entry_is_skipped_with_its_status"]),
    ("F13 look-alikes are merged by a lower-cased key",
     "src/listing.rs",
     "        *seen.entry(entry.name.clone()).or_insert(0) += 1;",
     "        *seen.entry(entry.name.to_ascii_lowercase()).or_insert(0) += 1;",
     ["names_that_differ_only_in_case_are_both_listed"]),
    ("F14 the directory hides the file of its path",
     "src/listing.rs",
     "        *seen.entry(entry.name.clone()).or_insert(0) += 1;",
     "        *seen.entry(entry.name.strip_suffix(b\"/\").unwrap_or(&entry.name).to_vec()).or_insert(0) += 1;",
     ["a_file_and_a_directory_of_one_path_are_both_listed"]),
    ("F15 the caps are doubled",
     "src/lib.rs",
     "pub const MAX_ENTRIES: usize = 256;",
     "pub const MAX_ENTRIES: usize = 512;",
     ["too_many_entries_refuse_the_archive",
      "too_many_tar_entries_refuse_the_archive"]),
    ("F15 the name cap is doubled",
     "src/lib.rs",
     "pub const MAX_NAME_BYTES: usize = 255;",
     "pub const MAX_NAME_BYTES: usize = 510;",
     ["a_name_over_its_cap_is_blocked",
      "a_full_width_tar_name_and_prefix_are_kept"]),
    ("F15 the segment cap is doubled",
     "src/lib.rs",
     "pub const MAX_SEGMENTS: usize = 32;",
     "pub const MAX_SEGMENTS: usize = 64;",
     ["a_name_with_33_segments_is_blocked"]),
    ("F15 the trailing slash counts as a segment",
     "src/listing.rs",
     "    if trimmed.split('/').count() > MAX_SEGMENTS {",
     "    if path.split('/').count() > MAX_SEGMENTS {",
     ["a_directory_with_32_segments_is_listed"]),
    ("F16 the mode check is removed",
     "src/zip.rs",
     "    let other = !matches!(unix, 0 | 0o100000 | 0o040000);",
     "    let other = false && !matches!(unix, 0 | 0o100000 | 0o040000);",
     ["a_symlink_entry_is_blocked", "other_entry_kinds_are_blocked"]),
    ("F16b the DOS directory attribute is ignored",
     "src/zip.rs",
     '    if name.ends_with(b"/") || unix == 0o040000 || dos_directory {',
     '    if name.ends_with(b"/") || unix == 0o040000 {',
     ["a_dos_directory_entry_is_listed_as_a_directory",
      "a_dos_directory_with_data_is_blocked"]),
    ("F17 a nested archive is opened",
     "src/zip.rs",
     "    let length = LOCAL_HEADER_BYTES + u64::from(entry.name_len);",
     "    if entry.kind == Kind::Archive {\n"
     "        let _ = reader.read(entry.data_start, entry.compressed_size);\n"
     "    }\n"
     "    let length = LOCAL_HEADER_BYTES + u64::from(entry.name_len);",
     ["a_nested_archive_is_listed_not_opened"]),
    # L1 to L4.
    ("F19 the tail search reads 2 KiB",
     "src/lib.rs",
     "pub const MAX_COMMENT_BYTES: u64 = 1024;",
     "pub const MAX_COMMENT_BYTES: u64 = 2048;",
     ["a_comment_over_1_kib_refuses_the_archive_without_reading_it"]),
    ("F19b a short tail answer is accepted",
     "src/zip.rs",
     "    if tail.len() as u64 != tail_length {",
     "    if false {",
     ["a_short_tail_response_refuses_the_archive"]),
    ("F20 the last end record wins",
     "src/zip.rs",
     "    match candidates.len() {\n        1 => {}",
     "    match candidates.len() {\n        1 | 2 => {}",
     ["two_end_records_refuse_the_archive"]),
    ("F21 the gap check is removed",
     "src/zip.rs",
     "    if directory_offset + directory_size != end_offset {",
     "    if false {",
     ["a_directory_that_does_not_end_at_the_end_record_refuses_the_archive"]),
    ("F22 the record count is not checked",
     "src/zip.rs",
     "    if entries.len() != usize::from(count) {",
     "    if false {",
     ["a_count_that_differs_from_the_records_refuses_the_archive"]),
    ("F22b the on-disk count is not checked",
     "src/zip.rs",
     "    if on_disk != count {",
     "    if false {",
     ["an_on_disk_count_that_differs_refuses_the_archive"]),
    ("F23 the record lengths are not bounded",
     "src/zip.rs",
     "        if next > end {",
     "        if next > end && false {",
     ["a_record_that_runs_past_the_directory_refuses_the_archive"]),
    # L5: the local header before an entry is shown.
    ("F24 the local name compare is removed",
     "src/zip.rs",
     "    if name != entry.name.as_slice() {",
     "    if false {",
     ["a_local_name_that_differs_skips_the_entry"]),
    ("F25 the local method compare is removed",
     "src/zip.rs",
     "    if u16_at(header, 8) != Some(entry.method) {",
     "    if false {",
     ["a_local_header_that_differs_skips_the_entry"]),
    # Methods and encryption.
    ("F29 method 12 is treated as stored",
     "src/listing.rs",
     "    if method != 0 && method != 8 {",
     "    if false {",
     ["other_methods_are_listed_unsupported",
      "a_requested_unsupported_entry_is_skipped_with_its_status"]),
    ("F30 encryption flag bit 0 is ignored",
     "src/listing.rs",
     "    if flags & 1 != 0 {",
     "    if false {",
     ["encrypted_entries_are_listed_not_read",
      "a_requested_encrypted_entry_is_skipped_with_its_status"]),
    ("F30c the encrypted payload is read before its status",
     "src/zip.rs",
     "        entry.data_start = data;",
     "        entry.data_start = data;\n"
     "        if entry.flags & 1 != 0 {\n"
     "            let _ = read(reader, data, entry.compressed_size)?;\n"
     "        }",
     ["encrypted_entries_are_listed_not_read",
      "a_requested_encrypted_entry_is_skipped_with_its_status"]),
    # The read budget.
    ("F31 a read is not counted",
     "src/zip.rs",
     "        read_counted(self.bus, self.uri, self.grant, self.left, offset, length)",
     "        capsule_kit_guest::read_at(self.bus, self.uri, self.grant, offset, length)",
     ["every_read_counts_toward_the_budget",
      "the_tar_read_budget_lists_what_fit_and_marks_the_run",
      "a_partial_tar_listing_still_blocks_duplicates",
      "the_tar_object_end_and_the_read_budget_are_told_apart_at_a_block"]),
    # L9: a directory with bytes.
    ("F40 a directory's size is not checked",
     "src/listing.rs",
     "    if kind == Kind::Directory && (uncompressed_size != 0 || compressed_size != 0) {",
     "    if false {",
     ["a_nonempty_directory_is_blocked_and_the_valid_entry_still_lists",
      "a_dos_directory_with_data_is_blocked"]),
    # The request's authority.
    ("F41 the .AppData/ refusal is removed",
     "src/request.rs",
     "    if is_app_data(uri) {",
     "    if false {",
     ["a_request_for_an_appdata_uri_is_refused",
      "a_request_for_an_appdata_case_alias_is_refused"]),
    ("F41b the request schema is not checked",
     "src/request.rs",
     "    if request.get(\"schema\").and_then(Value::as_str) != Some(REQUEST_SCHEMA) {",
     "    if false {",
     ["a_request_with_a_wrong_schema_is_refused"]),
    ("F41c the request index cap is removed",
     "src/request.rs",
     "            if list.len() > MAX_REQUEST_SHOW {",
     "            if false {",
     ["a_request_with_too_many_indexes_is_refused"]),
    ("F41d the kit URI check is removed",
     "src/request.rs",
     "    check_object_uri(uri, USERS_PREFIX)",
     "    Ok(())",
     ["a_request_outside_the_users_folders_is_refused"]),
    ("F41e the request cap is doubled",
     "src/lib.rs",
     "pub const MAX_REQUEST_BYTES: u64 = 4 * 1024;",
     "pub const MAX_REQUEST_BYTES: u64 = 8 * 1024;",
     ["a_request_at_its_cap_is_accepted_and_one_byte_over_is_refused"]),
    # Authority stops, never skips.
    ("F42 a denied read becomes a content skip",
     "src/zip.rs",
     "        read_counted(self.bus, self.uri, self.grant, self.left, offset, length)\n"
     "            .map_err(ReadError::Refusal)",
     "        read_counted(self.bus, self.uri, self.grant, self.left, offset, length)\n"
     "            .map_err(|_| ReadError::Budget)",
     ["a_provider_error_while_listing_stops_the_run_and_writes_nothing",
      "a_denied_read_during_the_directory_read_stops_the_run"]),
    # Bounds DESIGN states but gives no row: an end record and a directory
    # that lie about where their bytes are must refuse the archive.
    ("F6d a local header outside the object is accepted",
     "src/zip.rs",
     "        if header.len() < LOCAL_HEADER_BYTES as usize {",
     "        if false && header.len() < LOCAL_HEADER_BYTES as usize {",
     ["a_local_header_outside_the_object_refuses_the_archive"]),
    ("F6e an entry record passes the directory",
     "src/zip.rs",
     "        if end > directory_offset {",
     "        if false && end > directory_offset {",
     ["an_entry_record_that_passes_the_directory_refuses_the_archive"]),
    ("F6f a local header signature is ignored",
     "src/zip.rs",
     "        if u32_at(&header, 0) != Some(LOCAL_SIGNATURE) {",
     "        if false && u32_at(&header, 0) != Some(LOCAL_SIGNATURE) {",
     ["a_local_header_without_its_signature_refuses_the_archive"]),
    ("F21b a directory outside the object is accepted",
     "src/zip.rs",
     "    if directory_offset > end_offset {",
     "    if false && directory_offset > end_offset {",
     ["a_directory_outside_the_object_is_refused"]),
    ("F21c a multi-disk archive is accepted",
     "src/zip.rs",
     "    if disk != 0 || directory_disk != 0 {",
     "    if false && (disk != 0 || directory_disk != 0) {",
     ["a_multi_disk_archive_is_refused"]),
    ("F21d a zip64 end record is accepted",
     "src/zip.rs",
     "    if count == u16::MAX",
     "    if false && count == u16::MAX",
     ["a_zip64_end_record_is_refused"]),
    ("F21f an entry on another disk is accepted",
     "src/zip.rs",
     "        if start_disk != 0 {",
     "        if false && start_disk != 0 {",
     ["an_entry_on_another_disk_refuses_the_archive"]),
    ("F21g a central zip64 sentinel is accepted",
     "src/zip.rs",
     "        if compressed == u64::from(u32::MAX)\n"
     "            || uncompressed == u64::from(u32::MAX)\n"
     "            || local == u64::from(u32::MAX)\n"
     "        {",
     "        if false\n"
     "            && (compressed == u64::from(u32::MAX)\n"
     "                || uncompressed == u64::from(u32::MAX)\n"
     "                || local == u64::from(u32::MAX))\n"
     "        {",
     ["an_entry_with_a_zip64_sentinel_refuses_the_archive"]),
    ("F23b a record signature is ignored",
     "src/zip.rs",
     "        if u32_at(directory, at) != Some(DIRECTORY_SIGNATURE) {",
     "        if false && u32_at(directory, at) != Some(DIRECTORY_SIGNATURE) {",
     ["a_record_without_its_signature_refuses_the_archive"]),
    ("F23c the directory cap is removed",
     "src/zip.rs",
     "    if directory_size > MAX_DIRECTORY_BYTES {",
     "    if false && directory_size > MAX_DIRECTORY_BYTES {",
     ["a_directory_over_its_cap_is_refused"]),
    # A skipped entry keeps its own status as the reason.
    ("F30b an entry's own status is not its skip reason",
     "src/zip.rs",
     "    if let Err(reason) = shown_status(entry.status) {",
     "    if let Err(reason) = shown_status(Status::Listed) {",
     ["a_requested_encrypted_entry_is_skipped_with_its_status",
      "a_requested_unsupported_entry_is_skipped_with_its_status",
      "a_requested_entry_that_is_blocked_is_not_shown"]),
    # The whole view's cap.
    ("F32 a view over its cap is written",
     "src/lib.rs",
     "    if over > MAX_VIEW_BYTES {",
     "    if false {",
     ["no_view_is_longer_than_its_cap", "a_tar_view_over_its_cap_is_refused"]),
    # B1 to B3: the preview window and the bomb caps.
    ("F1 the preview window grows to 64 KiB",
     "src/preview.rs",
     "pub const OUTPUT_WINDOW_BYTES: u64 = MAX_PREVIEW_BYTES + 1;",
     "pub const OUTPUT_WINDOW_BYTES: u64 = 64 * 1024;",
     ["an_entry_over_the_preview_cap_is_skipped_after_one_byte_past_it"]),
    ("F2 the declared size is not checked first",
     "src/preview.rs",
     "    if entry.uncompressed_size > MAX_PREVIEW_BYTES {",
     "    if false && entry.uncompressed_size > MAX_PREVIEW_BYTES {",
     ["an_entry_declared_over_the_cap_is_not_read",
      "an_oversize_tar_entry_is_skipped_before_its_bytes_are_read"]),
    ("F4 the declared ratio is not checked",
     "src/preview.rs",
     "    if entry.uncompressed_size\n"
     "        > entry\n"
     "            .compressed_size\n"
     "            .saturating_mul(MAX_RATIO)\n"
     "            .saturating_add(RATIO_SLACK_BYTES)\n"
     "    {",
     "    if false\n"
     "        && entry.uncompressed_size\n"
     "            > entry\n"
     "                .compressed_size\n"
     "                .saturating_mul(MAX_RATIO)\n"
     "                .saturating_add(RATIO_SLACK_BYTES)\n"
     "    {",
     ["an_entry_declared_past_the_ratio_is_not_read"]),
    ("F5 the output of skipped entries is not counted",
     "src/lib.rs",
     "                        budget.take(&outcome);",
     "                        if outcome.blocks.is_ok() {\n"
     "                            budget.take(&outcome);\n"
     "                        }",
     ["no_run_inflates_more_than_its_total"]),
    ("F5c the remaining allowance is not counted down",
     "src/preview.rs",
     "        let left = allowance.saturating_sub(produced);",
     "        let left = allowance;",
     ["no_run_inflates_more_than_its_total",
      "a_preview_stops_for_its_budget_before_any_corruption_reason"]),
    ("F5d an exact-fit stream is refused before it can end",
     "src/preview.rs",
     "        let ask = room.min(left);\n"
     "        // The decompressor does not wrap",
     "        let ask = room.min(left);\n"
     "        if ask == 0 {\n"
     "            return Err((produced, consumed as u64, \"inflate_budget\"));\n"
     "        }\n"
     "        // The decompressor does not wrap",
     ["an_exact_fit_stream_ends_within_its_budget"]),
    ("F5e the total inflate cap is raised",
     "src/preview.rs",
     "pub const MAX_INFLATE_BYTES: u64 = 64 * 1024;",
     "pub const MAX_INFLATE_BYTES: u64 = 65 * 1024;",
     ["no_run_inflates_more_than_its_total"]),
    ("F1b the byte past the cap is judged after the stream's own verdict",
     "src/preview.rs",
     "        if produced > MAX_PREVIEW_BYTES {",
     "        if produced > OUTPUT_WINDOW_BYTES {",
     ["a_preview_stops_for_its_budget_before_any_corruption_reason"]),
    ("F5b the compressed cap is not checked",
     "src/preview.rs",
     "    if entry.compressed_size > budget.compressed {",
     "    if false && entry.compressed_size > budget.compressed {",
     ["no_run_reads_more_compressed_data_than_its_cap"]),
    # L6 to L8: the bytes, not the declaration.
    ("F26 the output length is not the declared size",
     "src/preview.rs",
     "                if consumed != data.len() || produced != declared {",
     "                if consumed != data.len() || produced > declared {",
     ["an_entry_longer_or_shorter_than_declared_is_skipped"]),
    ("F26b the compressed stream boundary is ignored",
     "src/preview.rs",
     "                if consumed != data.len() || produced != declared {",
     "                if produced != declared {",
     ["an_entry_with_junk_after_the_stream_is_skipped"]),
    ("F27 the CRC compare is removed",
     "src/preview.rs",
     "        if crc32(&output) != crc {",
     "        if false {",
     ["a_crc_mismatch_skips_the_entry"]),
    ("F28 the stored sizes compare is removed",
     "src/preview.rs",
     "    if entry.method == 0 && entry.compressed_size != entry.uncompressed_size {",
     "    if false {",
     ["a_stored_entry_with_two_sizes_is_skipped"]),
    ("F33 the whole-text check is removed",
     "src/preview.rs",
     '        Err(_) => return Ok(skipped_after(produced, read, consumed, "not_text")),',
     '        Err(_) => "",',
     ["a_text_entry_that_is_not_text_is_skipped",
      "a_tar_binary_entry_is_skipped_not_text"]),
    ("F33b the block cap is ignored",
     "src/preview.rs",
     '        Err(ModelError::TooLong) => return Ok(skipped_after(produced, read, consumed, "too_long")),',
     '        Err(ModelError::TooLong) => Vec::new(),',
     ["a_text_entry_with_too_many_blocks_is_skipped"]),
    # Answers that do not hold what the end record promised.
    ("F21e an object larger than 2^32 is accepted",
     "src/zip.rs",
     "    if low > MAX_ARCHIVE_BYTES {",
     "    if false {",
     ["an_object_larger_than_the_supported_size_is_refused"]),
    ("F23d a short directory answer is parsed",
     "src/zip.rs",
     "    if directory.len() as u64 != directory_size {",
     "    if false {",
     ["a_short_directory_response_refuses_the_archive"]),
    # L5: the remaining local-header comparisons.
    ("F25b the local lengths compare is removed",
     "src/zip.rs",
     "    if name_len != entry.name_len || extra_len != entry.extra_len {",
     "    if false {",
     ["a_local_length_that_differs_skips_the_entry"]),
    ("F25c the local flags compare is removed",
     "src/zip.rs",
     "    if flags & !(1 << 3) != entry.flags & !(1 << 3) {",
     "    if false {",
     ["a_local_flag_that_differs_skips_the_entry"]),
    ("F25d the local CRC compare is removed",
     "src/zip.rs",
     "        if u32_at(header, 14) != entry.crc {",
     "        if false {",
     ["a_local_crc_that_differs_skips_the_entry"]),
    ("F25e the local sizes compare is removed",
     "src/zip.rs",
     "        if local_compressed != entry.compressed_size\n"
     "            || local_uncompressed != entry.uncompressed_size\n"
     "        {",
     "        if false {",
     ["a_local_size_that_differs_skips_the_entry"]),
    ("F25f the data-descriptor guard is ignored",
     "src/zip.rs",
     "    if entry.flags & (1 << 3) == 0 {",
     "    if true {",
     ["a_data_descriptor_flag_is_ignored"]),
    # One owner: the format-independent rules live in src/listing.rs. A plant
    # there must reach the P-rule test, because the module holds the only copy.
    ("F44 the shared listing rule has one owner",
     "src/listing.rs",
     "    if path.len() > MAX_NAME_BYTES {",
     "    if path.len() > MAX_NAME_BYTES + 1 {",
     ["a_name_over_its_cap_is_blocked",
      "a_full_width_tar_name_and_prefix_are_kept"]),
    # tar (ustar): the header walk and its own rules. The shared name, path,
    # kind, status and duplicate rules stay anchored in src/listing.rs.
    ("T1 a header checksum is not verified",
     "src/tar.rs",
     "        let matches = stored == Some(unsigned) || stored.map(|value| value as i64) == Some(signed);",
     "        let matches = stored.is_some() || stored == Some(unsigned) || stored.map(|value| value as i64) == Some(signed);",
     ["a_header_with_a_bad_checksum_refuses_the_archive"]),
    ("T14 the signed checksum is not computed",
     "src/tar.rs",
     "                i64::from(byte as i8)",
     "                i64::from(byte)",
     ["a_signed_checksum_header_is_accepted"]),
    ("T15 the base-256 size refusal is removed",
     "src/tar.rs",
     "        if block[SIZE] & 0x80 != 0 {",
     "        if false {",
     ["a_base_256_size_refuses_the_archive"]),
    ("T16 the magic version is not checked",
     "src/tar.rs",
     "    let version = block.len() >= PROBE_BYTES as usize && &block[MAGIC + 6..MAGIC + 8] == b\"00\";",
     "    let version = block.len() >= PROBE_BYTES as usize;",
     ["a_magic_that_is_not_ustar_nul_00_is_not_tar"]),
    ("T2 the size field is not octal",
     "src/tar.rs",
     "        if bytes[at] != 0 && bytes[at] != b' ' {",
     "        if false {",
     ["a_size_that_is_not_octal_refuses_the_archive",
      "an_octal_field_with_other_padding_refuses_the_archive"]),
    ("T3 an entry's data may pass the object",
     "src/tar.rs",
     "        if end > size || next > size {",
     "        if false && (end > size || next > size) {",
     ["an_entry_whose_size_passes_the_object_refuses_the_archive"]),
    ("T4 the prefix is not part of the path",
     "src/tar.rs",
     "        if !prefix.is_empty() {",
     "        if false && !prefix.is_empty() {",
     ["a_tar_prefix_is_still_subject_to_the_name_rules",
      "a_tar_archive_lists_its_entries",
      "a_full_width_tar_name_and_prefix_are_kept"]),
    ("T5 a non-regular typeflag is listed as a file",
     "src/tar.rs",
     "        _ => Kind::Other,",
     "        _ => Kind::File,",
     ["a_non_regular_tar_typeflag_is_blocked",
      "every_supported_tar_record_type_lists_and_the_walk_continues"]),
    ("T13 a pax extension header is listed as other",
     "src/tar.rs",
     "        if matches!(typeflag, b'x' | b'g' | b'L' | b'K') {",
     "        if matches!(typeflag, b'g' | b'L' | b'K') {",
     ["a_tar_extension_header_refuses_the_archive",
      "every_unsupported_tar_record_type_refuses_the_archive"]),
    ("T22 a record type outside the closed list is listed as other",
     "src/tar.rs",
     "        if !matches!(typeflag, 0 | b'0' | b'1' | b'2' | b'3' | b'4' | b'5' | b'6') {",
     "        if false {",
     ["every_unsupported_tar_record_type_refuses_the_archive",
      "a_tar_extension_header_refuses_the_archive"]),
    ("T23 an object that ends without the marker lists cleanly",
     "src/tar.rs",
     '        if offset >= size {\n'
     '            return Err(Refused::new(\n'
     '                "end_marker",\n'
     '                format!("the object ends at {offset} without two zero blocks"),\n'
     '            )\n'
     '            .into());\n'
     '        }',
     "        if offset >= size {\n            break;\n        }",
     ["a_tar_object_that_ends_after_a_header_refuses_the_archive",
      "a_tar_object_that_ends_after_an_entry_refuses_the_archive",
      "a_tar_object_that_ends_after_two_entries_refuses_the_archive",
      "the_tar_object_end_and_the_read_budget_are_told_apart_at_a_block"]),
    ("T6 a full block after one zero block is taken as the end",
     "src/tar.rs",
     "                second.len() == BLOCK_BYTES as usize && second.iter().all(|&byte| byte == 0);",
     "                second.len() == BLOCK_BYTES as usize;",
     ["one_zero_block_followed_by_a_header_refuses_the_archive",
      "one_zero_block_followed_by_data_refuses_the_archive"]),
    ("T12 one zero block at the end is taken as the end",
     "src/tar.rs",
     "                return Err(refused.into());",
     "                return Ok(stop(size, entries, refused));",
     ["one_zero_block_at_the_end_of_the_object_refuses_the_archive"]),
    ("T7 a spent read budget is a refusal",
     "src/tar.rs",
     "        Err(ReadError::Budget) => Err(TarError::Stopped(Refused::new(",
     "        Err(ReadError::Budget) => Err(TarError::Refused(Refused::new(",
     ["the_tar_read_budget_lists_what_fit_and_marks_the_run",
      "a_partial_tar_listing_still_blocks_duplicates",
      "the_tar_object_end_and_the_read_budget_are_told_apart_at_a_block"]),
    ("T11 a partial listing skips the duplicate rule",
     "src/tar.rs",
     "    block_duplicates(&mut entries);\n    (size, entries, Some(reason))",
     "    block_duplicates(&mut entries[..0]);\n    (size, entries, Some(reason))",
     ["a_partial_tar_listing_still_blocks_duplicates"]),
    ("T8 the entry cap is not checked",
     "src/tar.rs",
     "        if entries.len() == MAX_ENTRIES {",
     "        if false && entries.len() == MAX_ENTRIES {",
     ["too_many_tar_entries_refuse_the_archive"]),
    ("T9 a ZIP end record wins over the first tar header",
     "src/lib.rs",
     "    if tar::is_header(&head) {",
     "    if tar::is_header(&head) && !zip::is_archive(reader)? {",
     ["the_first_block_decides_between_tar_and_zip",
      "a_partial_tar_listing_still_blocks_duplicates"]),
    ("T10 a nested tar archive is listed as a file",
     "src/tar.rs",
     "            if archive_name(path) {",
     "            if archive_name(path) && false {",
     ["a_nested_tar_archive_is_listed_not_opened"]),
    ("T17 a ustar byte later in the block wins over the ZIP signature",
     "src/lib.rs",
     '    if start.starts_with(b"PK\\x03\\x04") || start.starts_with(b"PK\\x05\\x06") {',
     '    if (start.starts_with(b"PK\\x03\\x04") || start.starts_with(b"PK\\x05\\x06"))\n'
     '        && zip::read(reader, 257, 1)? != b"u"\n'
     "    {",
     ["a_zip_with_ustar_bytes_later_in_its_first_block_is_still_zip"]),
    ("T18 a full-width name is cut to nothing",
     "src/tar.rs",
     "        .unwrap_or(bytes.len());",
     "        .unwrap_or(0);",
     ["a_full_width_tar_name_and_prefix_are_kept"]),
    ("T19 an empty name is listed",
     "src/listing.rs",
     '        .any(|part| part.is_empty() || part == "." || part == "..")',
     '        .any(|part| part == "." || part == "..")',
     ["an_empty_tar_name_is_blocked", "dot_and_empty_segments_are_blocked"]),
    ("T20 a short final header is not refused",
     "src/tar.rs",
     "        if block.len() < BLOCK_BYTES as usize {",
     "        if false {",
     ["a_final_header_shorter_than_a_block_refuses_the_archive"]),
    # A tar entry takes the ZIP stored preview path.
    ("T21 a tar entry is never shown",
     "src/lib.rs",
     "                    Format::Tar => listing::shown_status(entry.status),",
     '                    Format::Tar => Err("not_listed"),',
     ["a_tar_text_entry_is_shown_as_the_zip_blocks",
      "a_tar_binary_entry_is_skipped_not_text",
      "an_oversize_tar_entry_is_skipped_before_its_bytes_are_read",
      "a_blocked_tar_entry_is_skipped_with_its_status",
      "a_tar_view_over_its_cap_is_refused"]),
]


# The component runs these in the host test: the component is rebuilt for
# each case, so the mutant reaches the Runtime's own ComponentProvider.
RUNTIME = [
    (
        "F35 the archive read uses no grant (in the component)",
        "src/lib.rs",
        '    let archive_grant = grant(bus, &request.uri, "read", "read the archive to list")?;',
        '    let archive_grant = if cfg!(target_arch = "wasm32") {\n'
        '        grant(bus, &request.uri, "read", "read the archive to list")\n'
        "            .unwrap_or_default()\n"
        "    } else {\n"
        '        grant(bus, &request.uri, "read", "read the archive to list")?\n'
        "    };",
        ["no_grant_stops_the_run_through_the_runtime"],
    ),
    (
        "F3 the streaming ratio check is removed (in the component)",
        "src/preview.rs",
        "        // B2 after every step: one step over the whole stream would hide an\n"
        "        // early burst, so the output is checked against the bytes consumed\n"
        "        // so far. The declared ratio (F4) checked this before the read; this\n"
        "        // is the same rule on the bytes that really came out.\n"
        "        if produced\n"
        "            > (consumed as u64)\n"
        "                .saturating_mul(MAX_RATIO)\n"
        "                .saturating_add(RATIO_SLACK_BYTES)\n"
        "        {\n"
        '            return Err((produced, consumed as u64, "ratio"));\n'
        "        }",
        "        // F3 mutant: the per-step streaming ratio check is removed.",
        ["a_bomb_entry_stops_at_the_ratio_cap"],
    ),
    (
        "F43 the declared total sizes a buffer (in the component)",
        "src/lib.rs",
        "    let mut out = String::new();\n"
        '    out.push_str(r#"{"archive":{"size":"#);',
        "    let total: u64 = listing\n"
        "        .entries\n"
        "        .iter()\n"
        "        .map(|entry| entry.uncompressed_size)\n"
        "        .sum();\n"
        "    let _sized = Vec::<u8>::with_capacity(total as usize);\n"
        "    let mut out = String::new();\n"
        '    out.push_str(r#"{"archive":{"size":"#);',
        ["a_declared_256_mib_total_is_listed_with_bounded_reads_and_memory"],
    ),
]

# F36 changes two files: the counted reader asks one byte a call, and the
# inflate loop copies the whole window once per output byte instead of the
# produced slice once. Neither changes a rule or the output; both cost fuel.
# The second mutation is applied by the group's prepare, because a case names
# one file.
F36 = (
    "F36 the reader and the inflate copy cost fuel (in the component)",
    "src/zip.rs",
    "        read_counted(self.bus, self.uri, self.grant, self.left, offset, length)\n"
    "            .map_err(ReadError::Refusal)",
    "        if cfg!(target_arch = \"wasm32\") {\n"
    "            let mut bytes = Vec::with_capacity(length as usize);\n"
    "            for at in 0..length {\n"
    "                let one =\n"
    "                    read_counted(self.bus, self.uri, self.grant, self.left, offset + at, 1)\n"
    "                        .map_err(ReadError::Refusal)?;\n"
    "                bytes.extend_from_slice(&one);\n"
    "            }\n"
    "            Ok(bytes)\n"
    "        } else {\n"
    "            read_counted(self.bus, self.uri, self.grant, self.left, offset, length)\n"
    "                .map_err(ReadError::Refusal)\n"
    "        }",
    # Not the_worst_archives_run_and_write_their_views: a running app gets new
    # fuel from Home, so a dearer run ends with the same views.
    ["worst_archives_stay_under_their_fuel_ceiling",
     "low_compressibility_text_costs_more_than_repeating_text",
     # A 30-byte local header per entry read one byte a call pushes the
     # 256-entry F43 listing past the fixed 100,000,000 fuel. The mutant
     # changes no rule, and F43's own rule is proven by its own mutant.
     "a_declared_256_mib_total_is_listed_with_bounded_reads_and_memory"],
)

# The inflate loop's copy: once per produced window in the real code; the
# mutant copies the whole window for every output byte, and keeps the output
# identical.
COPY_WINDOW = "        output.extend_from_slice(&dictionary[out_pos..out_pos + out_used]);"
COPY_BYTES = (
    "        for at in 0..out_used {\n"
    "            let window = dictionary[out_pos..out_pos + out_used].to_vec();\n"
    "            output.push(window[at]);\n"
    "        }"
)

PREVIEW = "src/preview.rs"
copy_mutant_saved = None


def build_component():
    """A mutant must reach the built component: rebuild it for the case."""
    kit.build([str(HERE / "build.sh")], HERE, "component build failed under a falsifier")


def apply_copy_mutant():
    """Replaces the window copy once, keeping the original bytes."""
    global copy_mutant_saved
    if copy_mutant_saved is not None:
        return
    path = HERE / PREVIEW
    source = path.read_text()
    if source.count(COPY_WINDOW) != 1:
        raise SystemExit(
            f"expected the window copy once in {path}, found {source.count(COPY_WINDOW)}"
        )
    copy_mutant_saved = path.read_bytes()
    path.write_text(source.replace(COPY_WINDOW, COPY_BYTES))
    kit.stamp([path])


def restore_copy_mutant():
    """Puts the unmutated inflate copy back."""
    global copy_mutant_saved
    if copy_mutant_saved is not None:
        (HERE / PREVIEW).write_bytes(copy_mutant_saved)
        kit.stamp([HERE / PREVIEW])
        copy_mutant_saved = None


def prepare_f36():
    """Applies F36's second mutation once, then builds the component."""
    apply_copy_mutant()
    build_component()


def restore_runtime(args):
    """Puts the unmutated preview back and rebuilds the clean component.

    Every runtime falsifier rebuilds the component, so the artifact must be
    rebuilt from the restored source even when F36 did not run (an F35-only
    or filtered run) or a run was interrupted.
    """
    restore_copy_mutant()
    if "--runtime" in args:
        build_component()


def runtime_test_fails(name):
    return kit.cargo_test_fails(HERE / "host-test", ["--test", "component"], name)


SUITES = []

SUMMARY = re.compile(
    r"^test result: (ok|FAILED)\. (\d+) passed; (\d+) failed; (\d+) ignored;",
    re.M,
)
RESULT = re.compile(r"^test (tests::\S+) \.\.\. (ok|FAILED)$", re.M)


def suite():
    """Runs the whole lib suite and returns its exit code, summary and results."""
    result = kit.run(["cargo", "test", "--locked", "--lib"], HERE)
    summaries = SUMMARY.findall(result.stdout)
    results = dict(RESULT.findall(result.stdout))
    return result.returncode, summaries, results


def baseline():
    """The test names the unmutated suite runs, or stop the run."""
    code, summaries, results = suite()
    if code != 0 or len(summaries) != 1 or summaries[0][0] != "ok":
        raise SystemExit(f"the baseline suite did not pass cleanly:\n{summaries}\n")
    passed = sum(1 for state in results.values() if state == "ok")
    if len(results) != passed or int(summaries[0][1]) != passed:
        raise SystemExit(
            f"the baseline suite ran {len(results)} tests, summary says {summaries[0]}"
        )
    return set(results)


def build():
    kit.cargo_compiles(HERE, ["--lib"])
    # A mutant must change only its own rule: the whole suite runs under it,
    # and every test the case does not name must still pass.
    code, summaries, results = suite()
    SUITES.append({"code": code, "summaries": summaries, "results": results})


def test_fails(name):
    return kit.cargo_test_fails(HERE, ["--lib"], f"tests::{name}")


def check_isolation(cases, args, every_test):
    parts = [arg for arg in args if not arg.startswith("--")]
    executed = [case for case in cases if not parts or any(part in case[0] for part in parts)]
    if len(executed) != len(SUITES):
        raise SystemExit(f"{len(executed)} cases ran, {len(SUITES)} suites were recorded")
    leaked = []
    for case, suite in zip(executed, SUITES):
        named = {"tests::" + name for name in case[-1]}
        summaries = suite["summaries"]
        results = suite["results"]
        problems = []
        if len(summaries) != 1:
            problems.append("the suite did not complete")
        else:
            state, passed, failed, ignored = summaries[0]
            if state != "FAILED" or suite["code"] == 0:
                problems.append("the mutant did not fail the suite")
            if int(ignored) != 0:
                problems.append(f"the suite ignored {ignored} tests")
            if int(passed) + int(failed) != len(results):
                problems.append(f"the summary counts {passed}+{failed} but {len(results)} ran")
            if int(failed) != len(named):
                problems.append(f"{failed} tests failed, {len(named)} are named")
        if set(results) != every_test:
            problems.append("the suite did not run every test")
        failed = {name for name, state in results.items() if state == "FAILED"}
        passed = {name for name, state in results.items() if state == "ok"}
        if failed != named:
            problems.append(f"failed {sorted(failed - named)} beyond the named tests"
                            if failed - named else f"named tests passed: {sorted(named - failed)}")
        unnamed_not_passed = (every_test - named) - passed
        if unnamed_not_passed:
            problems.append(f"unnamed tests did not pass: {sorted(unnamed_not_passed)}")
        if problems:
            leaked.append((case[0], problems))
    if leaked:
        for name, problems in leaked:
            print(f"LEAKED: {name}: {', '.join(problems)}", flush=True)
        raise SystemExit(f"{len(leaked)} falsifier(s) break a test they do not name")
    print(f"all {len(executed)} mutants leave every unnamed test passing")


def convert(listed):
    """The kit's case shape: (name, path, replacements, tests)."""
    return [
        (
            case[0],
            HERE / case[1],
            case[2] if isinstance(case[2], list) else [(case[2], case[3])],
            case[-1],
        )
        for case in listed
    ]


HOST_DIR = HERE / "host-test"
HOST_SUMMARY = re.compile(
    r"^test result: (ok|FAILED)\. (\d+) passed; (\d+) failed; (\d+) ignored;",
    re.M,
)
HOST_RESULT = re.compile(r"^test (\S+) \.\.\. (ok|FAILED)$", re.M)


def host_suite():
    """Runs the whole component host suite and returns its results."""
    result = kit.run(["cargo", "test", "--locked", "--test", "component"], HOST_DIR)
    summaries = HOST_SUMMARY.findall(result.stdout)
    results = dict(HOST_RESULT.findall(result.stdout))
    return result.returncode, summaries, results


def host_baseline():
    """The host tests the unmutated component runs, or stop the run."""
    code, summaries, results = host_suite()
    if code != 0 or len(summaries) != 1 or summaries[0][0] != "ok":
        raise SystemExit(f"the host suite did not pass cleanly:\n{summaries}\n")
    passed = sum(1 for state in results.values() if state == "ok")
    if len(results) != passed or int(summaries[0][1]) != passed:
        raise SystemExit(
            f"the host suite ran {len(results)} tests, summary says {summaries[0]}"
        )
    return set(results)


def check_runtime_isolation(args, host_tests, guest_tests):
    """Every host test a runtime mutant does not name must still pass, and so
    must the whole guest suite.

    The kit runs only the named tests for a runtime case, so the whole host
    suite and the whole guest suite run under each mutant here: same rule as
    the guest cases.
    """
    parts = [arg for arg in args if not arg.startswith("--")]
    groups = [
        (convert(RUNTIME), None, None),
        (convert([F36]), apply_copy_mutant, restore_copy_mutant),
    ]
    executed = []
    leaked = []
    for cases, apply_extra, restore_extra in groups:
        for case in cases:
            if parts and not any(part in case[0] for part in parts):
                continue
            name, path, replacements, tests = case
            saved = path.read_bytes()
            problems = []
            code, summaries, results = 1, [], {}
            guest_code, guest_summaries, guest_results = 1, [], {}
            try:
                text = saved.decode()
                for old, new in replacements:
                    text = text.replace(old, new)
                path.write_text(text)
                if apply_extra is not None:
                    apply_extra()
                kit.planted([path])
                build_component()
                guest_code, guest_summaries, guest_results = suite()
                code, summaries, results = host_suite()
            finally:
                path.write_bytes(saved)
                if restore_extra is not None:
                    restore_extra()
                # After every file is back: this rebuilds the component and
                # requires the restored crate to be compiled.
                kit.restored([path])
            executed.append(name)
            named = set(tests)
            failed = {test for test, state in results.items() if state == "FAILED"}
            passed = {test for test, state in results.items() if state == "ok"}
            if len(summaries) != 1:
                problems.append("the suite did not complete")
            else:
                state, npass, nfail, ignored = summaries[0]
                if state != "FAILED" or code == 0:
                    problems.append("the mutant did not fail the suite")
                if int(ignored) != 0:
                    problems.append(f"the suite ignored {ignored} tests")
                if int(npass) + int(nfail) != len(results):
                    problems.append(f"the summary counts {npass}+{nfail} but {len(results)} ran")
                if int(nfail) != len(named):
                    problems.append(f"{nfail} tests failed, {len(named)} are named")
            if set(results) != host_tests:
                problems.append("the suite did not run every test")
            # The guest suite runs under the same mutant and must pass whole:
            # a mutant that reaches a rule the guest tests check is not the
            # isolated change the case claims.
            gfailed = {test for test, state in guest_results.items() if state == "FAILED"}
            gpassed = {test for test, state in guest_results.items() if state == "ok"}
            if guest_code != 0 or gfailed:
                problems.append(f"the guest suite failed: {sorted(gfailed)}")
            if len(guest_summaries) != 1:
                problems.append("the guest suite did not complete")
            elif guest_summaries[0][0] != "ok" or int(guest_summaries[0][2]) != 0:
                problems.append(f"the guest suite did not pass: {guest_summaries[0]}")
            if set(guest_results) != guest_tests:
                problems.append("the guest suite did not run every guest test")
            if (guest_tests - gpassed):
                problems.append(f"guest tests did not pass: {sorted(guest_tests - gpassed)}")
            if failed != named:
                problems.append(
                    f"failed {sorted(failed - named)} beyond the named tests"
                    if failed - named
                    else f"named tests passed: {sorted(named - failed)}"
                )
            unnamed_not_passed = (host_tests - named) - passed
            if unnamed_not_passed:
                problems.append(f"unnamed tests did not pass: {sorted(unnamed_not_passed)}")
            if problems:
                leaked.append((name, problems))
    if leaked:
        for name, problems in leaked:
            print(f"LEAKED: {name}: {', '.join(problems)}", flush=True)
        raise SystemExit(f"{len(leaked)} runtime falsifier(s) break a test they do not name")
    print(
        f"all {len(executed)} runtime mutants leave every unnamed host test "
        f"and the whole guest suite passing"
    )


FUEL_LINE = re.compile(r"^(.+?): (\d+) fuel \(([\d.]+)% of the Runtime budget\)$", re.M)


def fuel_run():
    """Runs the fuel gate once and returns its printed measurements."""
    result = kit.run(
        ["cargo", "test", "--locked", "--test", "component",
         "worst_archives_stay_under_their_fuel_ceiling", "--", "--nocapture"],
        HOST_DIR,
    )
    return FUEL_LINE.findall(result.stdout)


def measure_variants():
    """Measures the reader-only, inflate-only and combined F36 mutations.

    The gate is the combined mutant; the two singles show that each half
    costs fuel on its own and that the inflate copy is not masked by the
    reader.
    """
    for label, reader, inflate in (
        ("reader only", True, False),
        ("inflate only", False, True),
        ("combined", True, True),
    ):
        zip_path = HERE / F36[1]
        saved = zip_path.read_bytes()
        try:
            if reader:
                zip_path.write_text(saved.decode().replace(F36[2], F36[3]))
            if inflate:
                apply_copy_mutant()
            kit.planted([zip_path if reader else HERE / PREVIEW])
            build_component()
            shares = fuel_run()
        finally:
            zip_path.write_bytes(saved)
            restore_copy_mutant()
            kit.restored([zip_path if reader else HERE / PREVIEW])
        print(f"{label}:", flush=True)
        for archive, fuel, share in shares:
            print(f"  {archive}: {fuel} fuel ({share}%)", flush=True)
    build_component()


def guest_cases_on(args):
    """The plain pass owns the guest falsifiers and their isolation check."""
    return "--runtime" not in args


def main():
    args = sys.argv[1:]
    if "--measure" in args:
        measure_variants()
        return
    check = "--check" in args
    every_test = set() if check else baseline()
    if check:
        # F36's second file, which a case cannot name.
        kit.check([(F36[0], HERE / PREVIEW, [(COPY_WINDOW, COPY_BYTES)], F36[-1])])
        if not guest_cases_on(args):
            kit.check(convert(CASES))
    groups = []
    if guest_cases_on(args):
        groups.append((convert(CASES), build, test_fails, None, True))
    groups.extend([
        (convert(RUNTIME), build_component, runtime_test_fails, "--runtime", False),
        (convert([F36]), prepare_f36, runtime_test_fails, "--runtime", False),
    ])
    parts = [arg for arg in args if not arg.startswith("--")]
    total = sum(
        1 for cases, _, _, flag, _ in groups if flag is None or flag in args
        for case in cases if not parts or any(part in case[0] for part in parts)
    )
    try:
        kit.main(
            groups,
            args,
            done=f"all {total} archive falsifiers caught",
        )
    finally:
        if not check:
            restore_runtime(args)
    if not check:
        if guest_cases_on(args):
            check_isolation(CASES, args, every_test)
        if "--runtime" in args:
            host_tests = host_baseline()
            try:
                check_runtime_isolation(args, host_tests, every_test)
            finally:
                restore_runtime(args)


if __name__ == "__main__":
    main()
