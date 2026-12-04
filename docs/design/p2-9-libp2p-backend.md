# P2-9 libp2p Carrier backend

`elastos-server` keeps the installed Carrier path on Iroh. The libp2p backend is the Cargo feature `libp2p-carrier`. That feature is off by default.

`libp2p` is pinned at `=0.57.1`. That release uses `libp2p-noise` 0.47 and `libp2p-identity` 0.3 (`ed25519-dalek` 3 and `x25519-dalek` 3) on `curve25519-dalek` 5.x. No Cargo.lock in this tree records `curve25519-dalek` older than 5.1.0. RUSTSEC-2026-0620 is not ignored.

The libp2p code, its tests, and the libp2p contract rows compile only with `libp2p-carrier`. The workspace Cargo.lock records the feature's crates so `cargo test --locked --features libp2p-carrier` is reproducible. That record is not part of the default resolve. CI tests the feature on its own. Installed startup retains Iroh.
