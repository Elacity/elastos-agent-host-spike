# Plant Evidence

## 2026-12-01 — `excess_provider_connections_are_closed_without_new_tasks` hang guard

Task: fix a Linux-only test hang in
`elastos/crates/elastos-runtime/src/provider/local_model_broker.rs` where an
unbounded `UnixStream::connect` could block the suite for ~65 minutes.

Broker analysis: the accept loop in `start` polls `listener.accept()`
unconditionally and, at `MAX_CONNECTIONS`, accepts the excess connection and
drops it (closing it). The broker never stops accepting, so the fix bounds the
test's waits instead of changing broker code.

### Plant 1 — red (broker holds excess connections open)

Temporary broker change (reverted before commit): in the accept arm, the
`try_acquire_owned` failure path stashed the excess connection in a
`Vec<UnixStream>` (`else { stashed.push(client); continue }`) instead of
dropping it, so the broker accepted but never closed the excess connection.

Result — fast timeout failure, not a hang:

```
thread 'provider::local_model_broker::tests::excess_provider_connections_are_closed_without_new_tasks' panicked at crates/elastos-runtime/src/provider/local_model_broker.rs:478:14:
excess connection close timed out: Elapsed(())
test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 483 filtered out; finished in 1.12s
```

### Plant 2 — green (broker change reverted, guard in place)

After restoring the broker and keeping the new `tokio::time::timeout` guards
on every connect and the close read:

```
test result: ok. 4 passed; 0 failed; 0 ignored; 0 measured; 480 filtered out; finished in 0.11s
```

Five consecutive runs: `4 passed; 0 failed` each, ~0.11s per run.

### Limitation

The reported Linux failure mode (a unix connect blocking on a full accept
backlog) could not be reproduced on this macOS arm64 machine; the plant
demonstrates the guarded test failing in seconds when the broker misbehaves on
the same resource (excess connection handling). The connect guards use the
identical `tokio::time::timeout` pattern as the close guard shown above.
