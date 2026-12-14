# S04 managed startup tests

Run from `elastos/` in each tree with `cargo test --offline -p elastos-server --bins managed`.

## S03 parent `f372403dd`

I verified the temporary export against the parent tree, then copied S04's
`server_infra/managed_tests.rs` and the two test-only `FAIL_PENDING_MARKER`
hunks in `localhost_file_migration.rs`. I bound `marker_start` to
`legacy_marker_start` and used S03's `Some(plan)` and `None` in place of
`LocalRoots::Ready(plan)` and `LocalRoots::Deferred`. The startup code stayed unchanged.

Cargo exited 101. Of 19 tests, 15 passed and four failed. These were the
first failed assertions in each test, with lines from the parent fixture.

| Test in `server_infra::managed_tests` | Line | Failed assertion |
| --- | ---: | --- |
| `matching_marker_cannot_repair_missing_roots_or_bypass_auth` | 768 | `startup.prepare("fixture").is_err()` |
| `unknown_marker_keeps_roots_absent` | 680 | `present.is_empty()` |
| `pending_foreign_marker_waits_for_replacement_before_creating_roots` | 754 | `root.join("ElastOS/System/Auth").is_dir()` |
| `pending_local_write_keeps_library_reads_available_without_publishing` | 844 | `matches!(roots, Some(MarkerPlan::Write))` |

The matching marker let preparation succeed with missing roots. When the
marker read failed, the Runtime child reported this result before it exited.

```text
created ["AppCapsules", "ElastOS", "Local", "Users", "UsersAI"], object eligible true, refusal Local apps come back on when the update finishes.
```

## S04 candidate `7bb79ecc4`

The same command passed all 19 tests (exit 0), including all four above.
The existing-root test for foreign or malformed markers and the Home probe
passed on both trees.

With `ELASTOS_TEST_RESTORE_BOOLEAN_MARKER=1 cargo test --offline -p elastos-server --bins managed`,
18 passed and only `unknown_marker_keeps_roots_absent` failed (exit 101).
The legacy check reproduced the exact child output above at
`managed_tests.rs:687`, where the test checks `present.is_empty()`.
