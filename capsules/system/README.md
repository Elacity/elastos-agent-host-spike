# System

System shows a person how their Home is set up and changes what needs no
passkey: appearance, the Home view, sharing with contacts, guests, Community,
the look for updates, agents, chains and the technical details of every app and
service. It is an app with the larger screen (`docs/UI_V03.md`).

**Home does the careful steps.** Passkeys, wallets for sign-in, accounts, the
Recovery Kit, the passphrase, updates, keys for hosted models, web access,
allowing agents, their tasks and files, and starting one are not in this app. It
says how they stand and opens Home's own page for them with `settings.open`, at
the agent that the person pressed. That page comes with Home
(`capsules/home/browser/settings`), is served at `/apps/system/`, and opens
without this app: when the app is missing, was refused or does not start, System
is that page. Home goes there directly from its setup, from Inbox and from
Wallet, and System's menu on the desktop has Passkeys and Recovery. So no fault
of this app keeps anybody out of their Home. Which of the two opens is one
switch, `SYSTEM_STARTS_AS_APP` in `gateway_home_page.rs`; a launch can name the
other one with `view=app` or `view=page`.

What the app asks:

| Name | Operations | Who answers |
| --- | --- | --- |
| `localhost://system/home` | `look`, `change` | Home, `gateway_system_app.rs` |
| `localhost://services/offers` | `list`, `change` | Home, `gateway_sharing.rs` |
| `elastos://home/settings` | `appearance`, `guests`, `channel`, `open` | Home's service `settings` |

Home asks for the passkey itself where `guests` lets new people in and where
`channel` changes.

The first two names belong to this app of Home's own release. Opening it is the
person's yes to them, and no other app can get them. Their closed lists are the
enums `Look`, `Change` and `SharingCall`. Home answers with the same routes that
its own page uses, for the person who opened the app, so each check is there
once.

The source:

- `src/data.rs`: what Home answers. Every field may be missing.
- `src/app.rs`: what each control leads to. No calls. `app/answers.rs` has what
  an answer changes, `app/pull.rs` the sliders, and `app/look.rs` the search and
  what the app looks at by itself.
- `src/view.rs` and `src/view/`: the screens and all words.
- `src/program.rs`: makes the calls, one at a time.

Build with `scripts/build-component-capsule.sh capsules/system` and test with
`cargo test --manifest-path capsules/system/Cargo.toml`. In a browser:
`scripts/system-app-smoke.mjs` draws every screen, and
`scripts/system-app-desk-smoke.mjs` uses System in the desktop. Both take the
screens from `scripts/lib/system-app-screens.json`. After a change of the
screens the test `the_browser_draws_the_screens_of_today` says so, and with
ELASTOS_SYSTEM_SCREENS=print it writes them out anew. The installed program is
tried by `scripts/v3-acceptance/path-30-system.py`.
