# WalletConnect

Home draws this app through `elastos:ui@0.3`. The app shows the connection,
the current requests and updates from Home. It passes on button presses.
Home owns the conversation with the phone, the pairing, the review and the
decision for each request. The app keeps only presentation state in memory.

Run `cargo test --locked --manifest-path capsules/wallet-walletconnect/sealed/Cargo.toml`
from the repository root. The tests feed replies into the same event and
screen code as the component and check the elements with Home's frame rules.
Build with `scripts/build-component-capsule.sh capsules/wallet-walletconnect/sealed`.

## Home service for the sealed screen

Home answers these calls of the Wallet service only to its own WalletConnect
app, while that launch is open. Wallet's other operations stay with Wallet.
`gateway_phone_wallet_service.rs` serves them.

| Wallet operation | Input | Home's part |
| --- | --- | --- |
| `phone-state` | `{}` | Read the view, including answers that have just reached Wallet. |
| `phone-connect` | `{}` | Start or replace a code and return the picture name once. |
| `phone-disconnect` | `{}` | End the connection or cancel a code, including recovery from an unreadable record. |
| `phone-link` | `{"address":"…","chain_id":20}` | Ask about the selected address and return the view. |
| `phone-review` | `{"request_id":"wallet-request:00112233445566778899aabbccddeeff"}` | Look up the current request, show its full contents in Home, obtain the person's decision and return the view. Home owns the payload hash and the one use of the answer. |
| `phone-permission` | `{}` | Ask an admin in Home's own question whether WalletConnect may connect wallets. The person's passkey decides, as in Inbox. |

Wallet opens the screen with `{"start":"1"}` or `{"request_id":"…"}`
(`_next/wallet/src/app.rs`). `{"start":"1"}` carries on the press of Connect
in Wallet once the window is shown: it asks for the permission or shows a
code, and leaves a connection that stands as it is. A request is only
selected. Every other change comes from a press. A poll repeats only
`phone-state`.

Each success is the view of `gateway_phone_wallet.rs`, with `asked` from
`gateway_phone_wallet_requests.rs` and numbered `news`. For example, a new
code gives

```json
{
  "schema": "elastos.wallet.phone/v1",
  "stage": "code",
  "until": 1800000300,
  "code_id": "one",
  "picture": "walletconnect/first",
  "phone": null,
  "accounts": [],
  "line": "open",
  "asked": [],
  "news": []
}
```

- **Picture.** Home keeps the raw `code` and renders it as a PNG for the
  window that requested it. Only the create response supplies a `picture`
  name for `Picture::Home`. Home's picture lookup answers that name for this
  window while the code is current. The pairing text includes a secret, so
  the app gets only the picture.
- **Replacement.** Each code view has the same nonsecret `code_id` until
  replacement. Each replacement gets a distinct ID even when `until` is
  unchanged. The ID and the part of the picture name after `walletconnect/`
  use 1 to 256 ASCII letters, digits, dots, underscores or hyphens. A read
  supplies just the ID and expiry. Home invalidates the picture on
  replacement or expiry and sends a change event. The screen also checks on
  refresh and while visible.
- **Review.** Home shows the whole request in its own question. The person's
  yes counts once, for that request as it was shown and on the connection it
  was shown for. A request that changed, or a connection that ended in
  between, is refused. The app receives only the view that follows.
- **Refusals.** Home returns the JSON body `{"code":"phone_unreadable"}`
  or the other codes of `gateway_phone_wallet.rs`, including on conflict. It
  passes through `{"error":"walletconnect_internet_off"}` on Turn Off.
- **Permission.** While WalletConnect is off, Home adds `permission`: `ask`
  for an admin, `admin` for other people, and `cleanup` while the previous
  session is still being cleared. With `ask`, Show code opens Home's
  question. After a yes the screen shows a code. After a no WalletConnect
  stays off.
- **Availability.** Wallet has `connections.walletconnect: true` when Home
  can use the sealed connector, and false otherwise. The sealed package needs
  Home's verified project configuration. The page still needs its JavaScript
  bundle. Where the sealed connector is installed, the page's routes are
  closed.
- **Separate work.** Key handling, sign-in and turning WalletConnect off stay
  with their existing owners. The screen has no controls for them. An
  installed journey needs these replies and a real wallet on a phone.

The [page reader list](../README.md) explains why the old files remain.
