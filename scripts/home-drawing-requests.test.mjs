// What the windows of apps ask of Home in Home's own page:
// capsules/home/browser/drawing/requests.js. One answer for each question, for
// the window that asked, and one thing at a time over all windows.
import assert from "node:assert/strict";
import { test } from "node:test";
import { createRequests } from "../capsules/home/browser/drawing/requests.js";

const later = () => new Promise((resolve) => setTimeout(resolve, 0));
const kit = (window = 0, run = "r1", app = "kit") => ({ app, run, window });

function home(more = {}) {
  const open = [];
  const did = [];
  const note = (kind) => (...what) => { did.push([kind, ...what]); };
  const asks = (kind) => (identity, what, ...rest) => new Promise((resolve, reject) => {
    open.push({ kind, run: identity.run, what, resolve, reject, signal: rest.at(-1).signal });
  });
  const requests = createRequests({
    does: note("does"), openLink: note("openLink"), share: note("share"),
    passkey: asks("passkey"), wallet: asks("wallet"), renew: async () => "t2", ...more,
  });
  return { requests, open, did };
}

test("one passkey at a time, and each proof goes to the window that asked", async () => {
  const { requests, open } = home();
  const [first, second] = [requests.of(kit()), requests.of(kit(0, "r2"))];
  assert.equal(first.covered(), false);
  const answers = [first.passkey("a", { id: 1 }), second.passkey("b", { id: 2 })];
  await later();
  assert.deepEqual(open.map((one) => [one.run, one.what]), [["r1", "a"]], "the second one waits");
  assert.ok(first.covered() && second.covered(), "no window takes Escape meanwhile");
  open[0].resolve("proof-1");
  await later();
  assert.deepEqual(open.map((one) => one.what), ["a", "b"]);
  // A second answer to the first one is nobody's.
  open[0].resolve("proof-x");
  open[1].resolve("proof-2");
  assert.deepEqual(await Promise.all(answers), ["proof-1", "proof-2"]);
  assert.equal(first.covered(), false);
});

test("a question that ended frees the line, waiting or standing", async () => {
  const { requests, open } = home();
  const window = requests.of(kit());
  const [one, two] = [new AbortController(), new AbortController()];
  const first = window.passkey("a", {}, { signal: one.signal });
  const second = window.passkey("b", {}, { signal: two.signal });
  const third = window.passkey("c", {});
  await later();
  // The one that waits is told at once, and is never shown.
  two.abort();
  await assert.rejects(second, { name: "AbortError" });
  assert.deepEqual(open.map(({ what }) => what), ["a"]);
  // Home's passkey hears of the end. Also one that does not listen keeps nobody waiting.
  one.abort();
  await assert.rejects(first, { name: "AbortError" });
  assert.ok(open[0].signal.aborted);
  await later();
  assert.deepEqual(open.map(({ what }) => what), ["a", "c"]);
  open[0].resolve("late");
  open[1].reject(new Error("The passkey was not read"));
  await assert.rejects(third, /was not read/);
  await later();
  assert.equal(window.covered(), false);
  await assert.rejects(window.passkey("d", {}, { signal: AbortSignal.abort() }), { name: "AbortError" });
  assert.equal(open.length, 2);
});

test("only Wallet asks about a payment, and by its number alone", async () => {
  const { requests, open } = home();
  const number = "0123456789abcdef0123456789abcdef";
  await assert.rejects(requests.of(kit()).wallet(number), { name: "NotAllowedError" });
  const wallet = requests.of(kit(0, "w", "wallet"));
  for (const wrong of ["", "1", `${number}0`, number.toUpperCase(), undefined, { number }]) {
    await assert.rejects(wallet.wallet(wrong), { name: "NotAllowedError" });
  }
  const over = wallet.wallet(number, new AbortController().signal);
  await later();
  assert.deepEqual(open.map(({ kind, what }) => [kind, what]), [["wallet", number]]);
  open[0].resolve();
  await over;
  for (const [operation, request] of [["", {}], ["x".repeat(129), {}], ["a", null], ["a", []], [1, {}]]) {
    await assert.rejects(wallet.passkey(operation, request), { name: "NotAllowedError" });
  }
  assert.equal(open.length, 1);
});

test("a run gets one new launch for all of its windows, and a closed one hears nothing", async () => {
  let asked = 0;
  const { requests } = home({ renew: async () => { asked += 1; return `t${asked + 1}`; } });
  const heard = [];
  const mount = (identity, live = () => true) => requests.joins({ identity, live, update: (news) => heard.push([identity.run, identity.window, news]) });
  mount(kit(0));
  mount(kit(1));
  mount(kit(0, "r2"));
  mount(kit(2), () => false);
  const all = await Promise.all([requests.of(kit(0)).renew(), requests.of(kit(1)).renew()]);
  assert.deepEqual([all, asked], [["t2", "t2"], 1]);
  assert.deepEqual(heard.splice(0), [["r1", 0, { token: "t2" }], ["r1", 1, { token: "t2" }]]);
  await requests.of(kit(0)).renew();
  assert.equal(asked, 2, "hours later it is another one");
  heard.length = 0;
  requests.tell({ events: [{ scope: "inbox" }] });
  assert.equal(heard.length, 3);
  const { requests: signedOut } = home({ renew: async () => "" });
  await assert.rejects(signedOut.of(kit()).renew(), { name: "NotAllowedError" });
});

test("what an app says acts only when it is on Home's list", (t) => {
  t.mock.method(console, "warn", () => {});
  const { requests, did } = home();
  const window = requests.of(kit());
  window.ask("open_app", { app: "library", start: null });
  window.ask("window", { window: 1, title: "Two" });
  window.ask("open_app", { app: "../x", start: null });
  window.ask("constructor", {});
  window.ask("close", { window: 0 });
  assert.deepEqual(did.splice(0).map(([, , said]) => said), [
    { kind: "open_app", ask: { app: "library", query: {} } }, { kind: "window", ask: { window: 1, title: "Two" } },
  ]);
  window.close();
  assert.deepEqual(did.splice(0), [["does", { app: "kit", run: "r1", window: 0 }, { kind: "close", ask: { window: 0 } }]], "its own window, and no other");
  for (const url of ["https://example.org/a", "javascript:alert(1)", "https://me@example.org", "blob:https://a.example/1", "", null]) window.openLink(url);
  assert.deepEqual(did.splice(0), [["openLink", "https://example.org/a"]]);
  window.share("localhost://Users/me/a.txt");
  const library = requests.of(kit(0, "l", "library"));
  library.share("https://example.org");
  library.share("localhost://Users/me/a.txt");
  assert.deepEqual(did, [["share", { app: "library", run: "l", window: 0 }, "localhost://Users/me/a.txt"]]);
});
