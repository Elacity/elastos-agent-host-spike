# ElastOS patch

Source: the crates.io `iroh-base` 1.4.1 package, SHA-256
`43b72366b16001af3a51574233df88ca6d62da0215807549a769e7de887da803`.
The package's source files are preserved. Registry marker files `.cargo-ok` and
`.cargo_vcs_info.json` are omitted. The package names its two licences and carries
neither text, so both stand here as `iroh-gossip` ships them.

The standalone lock file uses the versions of the other two forks: `curve25519-dalek`
5.1.0, `serde_json` 1.0.157, `url` 2.5.9 and `form_urlencoded` 1.2.3. The vendor
provenance records them. Home does not build from this lock file.

`SecretKey` is either a key that this process holds, as upstream, or a kept key:
the public key and a `KeptKey` that asks its holder for a signature
(`SecretKey::kept`). Home starts Carrier with a kept key, so the process that
serves Home's pages takes part in every handshake and never has the key.

- `SecretKey::sign_as` tells the holder what the bytes are. A relay's challenge
  goes there as the challenge (`ToSign::RelayChallenge`): the bytes to sign look
  like any other digest, so the holder derives them itself.
- A holder that gives no signature leaves one of zeros, which no peer accepts.
- A kept key is not serialized, and `to_bytes` gives zeros. The hidden
  `as_signing_key` has no caller and is gone.

The vendored `iroh-relay` uses `sign_as` for a relay's challenge and exports
`protos::handshake::challenge_message`.

Drop this patch and the workspace patch entry when upstream takes a signer
instead of a key and `a_kept_key_signs_through_its_holder_and_gives_nothing_away`
passes against that release.
