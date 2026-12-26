# Authentication Audit Chain

Runtime authentication state becomes audit-chain protected on its first
authority write. Audit events, chain links, retained anchors, chain state, and
the external activation checkpoint are signed by the Runtime Ed25519 identity.
Event and chain hashes remain SHA-256.

`audit-chain-required.json` uses
`elastos.audit.chain-activation/v2`. Its signed checkpoint records the current
chain head and retained-anchor boundary outside `auth-state.json`. A valid
signed auth state may advance that checkpoint after a crash between the two
atomic writes. It may not move the checkpoint backwards, replace a head at the
same sequence, remove a retained anchor, or substitute an anchor at the same
sequence.

Both files are written through private, unique temporary files, flushed before
rename, and followed by a parent-directory sync. Auth state, activation state,
and their lock files must be regular non-symlink files under regular
non-symlink auth directories.

Runtime fully verifies audit bytes when it loads a file outside the verified
cache. During a locked mutation, save compares retained events and links with
the verified loaded prefix and verifies signatures and hashes for the changed
suffix, anchor, and chain state. A changed device-key identity requires full
verification. After its own atomic write, Runtime reads the published file
under a stable identity and compares its bytes with the serialized state. It
fills the cache only when those bytes match and the auth file, activation
checkpoint, and device-key identities remain stable. The auth-file identity
includes inode, size, modification and change times, and a SHA-256 content hash.
A mismatch or a write failure leaves the cache cold. Auth state still reaches
disk before its signed checkpoint, and the retained window stays at 512 events
plus the signed anchor. The owner's events that leave the window go to a second
list of at most 512, signed as a whole together with the anchor's sequence.
`auth.session.refreshed`, `object.provider.*`, `library.viewer.*` and
`browser.chain_read.*` do not go there: they would push out the rest. What an app asks on the Bus
(`component.invoke.*`) does. Folders, properties and previews in Library leave no
event at all. A file opened in an app, a download and a change to a file do.

`owner-audit-required.json` is a signed witness of that list: its range, hash and
the anchor's sequence. It is not in the signed checkpoint, because older versions
refuse a checkpoint with an unknown field. Runtime saves the witness once,
directly before `auth-state.json`; an interrupted save leaves it ahead, which is
accepted when the list is whole, or where the first list was about to begin. A
witness that cannot be read or saved never stops a save. A list that does not
fit is reported and never refuses a start.

## Compatibility Policy

There is no automatic legacy migration and no offline migration script in this
branch. An existing auth state that contains authority or audit history without
the signed chain state is preserved but rejected before expiry pruning. Back it
up and start with a fresh data root. Do not delete or rewrite the old state and
do not describe its pre-chain history as complete or verifiable.

A missing activation file is recoverable only from a fully verified signed
chain state, which closes the crash window between the auth-state and checkpoint
writes. A stale activation schema, invalid signature, retained-checkpoint
rollback, truncation, substitution, or unchained authority remains fail-closed.

This is a split-state local rollback witness, not trusted monotonic hardware or
an external transparency log. It detects an auth-state rollback while the
checkpoint is retained independently. A coordinated rollback or deletion of
the entire data root, or compromise of the Runtime signing key, requires an
operator-retained external backup or receipt to detect and is not claimed here.
