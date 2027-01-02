# Browser

Websites in tabs, as a sealed app. It runs apart from Home and gets no
connection, no address of Home, no key and no picture of a page.

- `src/app.rs`: what a person does, and what the app asks of Home for it.
- `src/page.rs`: the screens.
- `src/state.rs`: what Home's service `browser` says.
- `src/lib.rs`: the program for the app library, and the calls to Home.
- `src/tests.rs`: every screen and every answer of Home, `cargo test`.

Home's side is `elastos/crates/elastos-server/src/api/gateway_browser_app.rs`.
It owns the Engine's session of a run of the app. The picture goes from the
Engine to Home's own page (`capsules/home/browser/gui/screen/service-display.js`); the
app only names it in `surface.shows`. The operations are in
[docs/UI_V03.md](../../../docs/UI_V03.md#browser).

A person's cookies, sign-ins and history are in the profile of the Engine, one
for each person, as with the Browser page of 2.0.2 and 3.0. The app keeps
nothing by itself.
