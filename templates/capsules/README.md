# Capsule templates

For a new app, run `elastos capsule init <name>` with the installed program. It
writes a project that builds without this repository. Replace its
`local-development` author before you publish it. See
[A new app with the installed program](../../docs/CAPSULE_AUTHORING.md#a-new-app-with-the-installed-program).

The templates here are for work inside this repository. Copy one template to
`capsules/<name>` and rename every `example-*` identifier.
Do not combine templates unless the resulting package still has one role and
one authority boundary.

- [`component-app`](component-app/) is an executable no-WASI Component that
  names `elastos:core@0.1` and `elastos:ui@0.2`, as `elastos capsule init` does.
  After you rename the copy, run `cargo generate-lockfile` in its folder.
  From the repository root, run `scripts/build-component-capsule.sh capsules/<name>`.
- [`web-app`](web-app/) is a web projection over capsule-scoped Runtime facts
  and intents. Only the apps that come with a release of ElastOS have this form:
  `elastos capsule install` and `elastos publish --bundle` refuse it.
- [`viewer-content`](viewer-content/) contains matching viewer and content
  manifests with explicit accepted-content declarations.
- [`provider-contract`](provider-contract/) defines a provider manifest
  contract. Activation requires Runtime registration, capability mapping,
  denial tests, and audit tests.

Read [Capsule Authoring](../../docs/CAPSULE_AUTHORING.md) before using a
template. From the repository root, run
`node scripts/check-capsule-templates.mjs` after editing them.
