# Archive Dependency And Release Policy

Archive enables a family only when `object-provider` provides bounded support.

## Runtime Boundary

- Archive is a sealed app with the larger screen, `elastos:ui@0.3`, without a
  page of its own. It never gets the archive.
- Opening an archive in Library is the permission, for that file, that person
  and that sign-in. Home keeps the record and answers three questions about the
  file: `archive_entries`, `archive_preview_entry` and `archive_extract_entries`
  (`elastos/crates/elastos-server/src/api/opened_archives.rs`).
- The list comes in parts and has up to 10,000 items, as many as Library
  extracts from one archive. The app names items by their number in that list.
- Home copies items out only after the person confirmed it on Home's page, once
  for each confirmation. Each archive has a window of its own, and a confirmation
  counts only in the window where the person gave it. The app names a folder by
  its short name in the list that Home gave it, or any other folder of the person
  by its address in Library, and a new folder in it, but none of Home's own.
- Home copies in at most 20 steps, says how far it is, and stops between two
  steps when the person says so. When the archive changed since the person saw
  the list, Home copies nothing.
- `object-provider` owns archive byte reads, path normalization, unsafe-entry
  rejection, selected writes, conflict policy, progress/cancel receipts, and
  WebSpace write-back policy.
- WebSpace archive reads use mounted `localhost://WebSpaces/...` handles. Any
  resolver-private `target_uri`, credentials, endpoint tokens, Kubo/IPFS handles,
  or host paths must be redacted from Archive receipts.

## Enabled Families

- `.zip`: enabled for list, bounded safe entry preview, selected extract/import,
  folder download, and provider-owned ZIP creation.
- `.tar`: enabled for list, bounded safe entry preview, and selected
  extract/import.
- `.tar.gz` / `.tgz`: enabled for list, bounded safe entry preview, selected
  extract/import, and folder download.

All enabled families must use relative UTF-8 paths only. Absolute paths,
traversal, symlinks, devices, hardlinks, FIFOs, and other non-file entries are
blocked or rejected before write. Library keeps no name that begins or ends with
a space, so Archive blocks an entry with such a part in its path. Extract Here
writes to a new folder and leaves that space out.

## Generic Family Review Gate

No generic non-tar/non-zip family is approved in this branch.

Before enabling a new family, the owner must record:

- Dependency license and redistribution posture.
- Maintenance status, upstream CVE posture, and release cadence.
- Memory and CPU bounds for listing, preview, and extraction.
- Streaming/listing support without unbounded in-memory expansion.
- Unsafe-entry handling equivalent to current ZIP/tar policy.
- Password/encrypted archive posture, including explicit fail-closed behavior.
- Runtime/build impact and platform support.
- Security owner approval.

## Current Decisions

- `.7z`: first candidate for future review, but not enabled in this branch.
- `.rar`: blocked until licensing, decompression safety, and redistribution are
  explicitly approved.
- `.tar.xz`, `.tar.bz2`, `.tar.zst`, `.xz`, `.bz2`, `.zst`, `.lz4`, and plain
  `.gz`: policy-gated until dependency and release review is complete.

Unsupported families remain visible as policy-gated archives in Library
Properties and Archive. They can be inspected for object identity and
policy status, but entry browsing, preview, and extraction fail closed.
