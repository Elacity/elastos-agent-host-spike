# Sharing

Sharing is a Bus v2 component. It shows one person what they share with their
contacts (the AI model, hosted models, the Browser Engine and the Browser Exit of
this Home) and what they asked their contacts for. System > Sharing opens it. It
is in no launcher and not in Marketplace.

The app asks for one name, `localhost://services/offers`, with two operations:
`list` and `change`. Opening the app is the person's yes to these two, and no
other app can get them. Home keeps the choices, checks every change, sends the
requests and answers (`gateway_sharing.rs`). The call reaches Home over the
closed list in `home_door.rs`.

`src/sharing.rs` has the screens and what each control does, without any call.
`src/lib.rs` joins them to the Bus.

Build with `scripts/build-component-capsule.sh capsules/services` and test with
`cargo test --manifest-path capsules/services/Cargo.toml`. The old
`/apps/services/` page is gone and answers `web_projection_removed: services`.
Choices saved by an earlier release are in the same file and are read as before.
