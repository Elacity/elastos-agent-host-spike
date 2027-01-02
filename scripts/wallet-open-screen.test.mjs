import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";
import { isScreenRoute, readScreenMessage } from "../capsules/home/browser/home-screen-frames.js";
import { hasKeys, screenOf, tokenOf } from "../capsules/home/browser/gui/desk/contents.js";
import { signableRequest } from "../capsules/wallet-walletconnect/browser/walletconnect-window-state.mjs";
import "../capsules/home/browser/words.js";

const source = path => readFileSync(new URL("../capsules/" + path, import.meta.url), "utf8");
const host = source("home/browser/home-shell-host.js");
const phone = source("wallet-walletconnect/browser/wallet-walletconnect.js");
const target = "wallet-walletconnect";
const turn = () => new Promise(resolve => setImmediate(resolve));

for (const kind of ["metamask", "unisat"]) {
  test(kind + " changes refresh sealed Wallet without a connector window", async t => {
    const events = [], handlers = new Map();
    const waiting = Promise.withResolvers();
    const provider = {
      on: (name, listener) => handlers.set(name, listener),
      request: () => waiting.promise, requestAccounts: () => waiting.promise,
      getNetwork() {}, getAccounts() {}, signMessage() {},
    };
    globalThis.document = { querySelector: () => null };
    globalThis.window = Object.assign(new EventTarget(), { unisat: provider });
    t.after(() => { delete globalThis.document; delete globalThis.window; });
    window.addEventListener("eip6963:requestProvider", () => {
      const info = { name: "MetaMask", rdns: "io.metamask", uuid: "test" };
      window.dispatchEvent(new CustomEvent("eip6963:announceProvider", { detail: { info, provider } }));
    });
    const wallets = await import("../capsules/home/browser/home-wallet-connector-host.js?" + kind);
    const services = [];
    const mount = source("home/browser/gui/screen/mount.js");
    const update = vm.runInNewContext(mount.slice(mount.indexOf("const SERVICES ="), mount.indexOf("// -- the screen")) + "\nchanged", {
      first: true, life: { live: () => true }, sayer: { async say({ changed }) { services.push(changed.service); } },
    });
    const broadcastHomeRuntimeEvents = group => { events.push(...group); update(group); };
    const question = host.slice(host.indexOf("const homeWalletQuestion ="), host.indexOf("// Wallet opens it, and Inbox leads back"));
    const ask = vm.runInNewContext(question + "\nhomeWalletQuestion({ createWalletQuestion: options => options.wallets })", {
      ...wallets, broadcastHomeRuntimeEvents, walletQuestion: null, document, requestPasskeyStepUp() {}, copyHomeRecoveryKey() {},
    });
    const effect = ask("wallet-" + kind, "fixture", { kind: "link" });
    waiting.resolve([]);
    await assert.rejects(effect);
    handlers.get("accountsChanged")(kind === "metamask" ? ["0x" + "2".repeat(40)] : ["bc1q" + "a".repeat(38)]);
    if (kind === "metamask") handlers.get("chainChanged")("0x14");
    else handlers.get("networkChanged")("livenet");
    handlers.get("disconnect")();
    assert.deepEqual(services, ["wallet", "wallet", "wallet"]);
    assert.equal(events.length, 3);
    for (const event of events) {
      assert.deepEqual(event, { kind: "wallet.accounts.changed", scope: "wallet", at: event.at });
    }
  });
}

function home() {
  const messages = [], windows = new Map();
  const context = vm.createContext({
    HOME_GUI_SHELL_ID: "home-gui", HOME_CLI_SHELL_ID: "home-cli", HOME_DESK_SHELL_ID: "home-desk",
    WALLET_CONNECTIONS: new Set([target]), WALLET_CONNECTOR: target, OPAQUE_FRAME_TARGET: "*",
    normalizedActiveShellName: value => value, readScreenMessage, connectorStarts: new Map(),
    launchedAppContexts: windows, postToActiveShell() {},
    openSigninConnector: async targetId => {
      windows.set("window-" + windows.size, {
        targetId, expiresAt: Infinity, source: { postMessage: data => messages.push(data) },
      });
    },
  });
  const opens = host.match(/^const opensWalletConnector = [\s\S]*?;$/m)[0];
  const functions = ["launchWalletConnectorFromTrustedSource", "handleScreenMessage", "signinConnectorWindow", "currentSigninConnector"].map(name => {
    const at = host.search(new RegExp("^(async )?function " + name + "\\(", "m"));
    return host.slice(at, host.indexOf("\n}", at) + 2);
  });
  vm.runInContext([opens, ...functions].join("\n"), context);
  return async request_id => {
    context.handleScreenMessage({ kind: "app-frame", screens: new Set(), targetId: "wallet" },
      { type: "home:screen", homeToken: "t", ask: { open_app: { app: target, start: { request_id } } } });
    await turn();
    assert.equal(windows.size, 1);
    const message = messages.shift();
    assert.equal(message?.event, "select-request");
    assert.equal(message.value, request_id);
    return message;
  };
}

// Exercise the window's own event handler and list refresh with a delayed Home reply.
function phoneWindow() {
  const window = new EventTarget(), homeOrigin = "https://home.test";
  window.top = {};
  const reads = [];
  const context = vm.createContext({
    window, homeOrigin, CONNECTOR_ID: target, frameHomeToken: "test", document: new EventTarget(), CustomEvent,
    shellHeaders: () => ({}), signableRequest, readText: value => value,
    fetchJson: path => path.endsWith("/accounts") ? {} : new Promise(resolve => reads.push(resolve)),
    draw: () => context.startIfAsked(),
  });
  const part = (start, end) => phone.slice(phone.indexOf(start), phone.indexOf(end, phone.indexOf(start)));
  vm.runInContext([
    part("let hostEffectInFlight", "const homeClipboard"),
    part("window.addEventListener('pagehide'", "function draw()"),
    part("let requestedWalletRefresh", "function copyFeedbackKey"),
    "accountsLoaded = connectionRead = true; currentView = { stage: 'request-multiple' };",
  ].join("\n"), context);
  return {
    open(data) { window.dispatchEvent(Object.assign(new Event("message"), { source: window.top, origin: homeOrigin, data })); },
    async reply(ids, index = 0) {
      assert.ok(reads.length, "opening a request reads the current list");
      reads.splice(index, 1)[0]({ approval_requests: ids.map(request_id => ({
        request_id, status: "pending", connector_id: target, proof_type: "siwe",
      })) });
      await turn();
    },
    selected: () => vm.runInContext("activeRequest?.request_id", context),
    picker: () => vm.runInContext("showPicker", context),
  };
}

test("Home selects the named phone request in a new window and on reuse", async () => {
  const open = home(), phone = phoneWindow();
  for (const id of ["second", "first"]) {
    phone.open(await open(id));
    await phone.reply(["first", "second"]);
    assert.equal(phone.selected(), id);
  }
});

test("a missing phone request returns to the list instead of keeping the previous selection", async () => {
  const open = home(), phone = phoneWindow();
  phone.open(await open("first"));
  await phone.reply(["first", "second"]);
  assert.equal(phone.selected(), "first");
  phone.open(await open("second"));
  await phone.reply(["first"]);
  assert.equal(phone.selected(), undefined);
  assert.equal(phone.picker(), true);
});

test("a missing phone request on an empty list leaves the next request out of the picker", async () => {
  const open = home(), phone = phoneWindow();
  phone.open(await open("gone"));
  await phone.reply([]);
  assert.equal(phone.selected(), undefined);
  assert.equal(phone.picker(), false);
});

for (const olderFirst of [true, false]) test("the newest phone request wins when the older read arrives " + (olderFirst ? "first" : "last"), async () => {
  const phone = phoneWindow();
  const select = value => phone.open({ type: "home:wallet-connector-event", connectorId: target, event: "select-request", value });
  select("first");
  select("second");
  if (olderFirst) {
    await phone.reply(["first"]);
    assert.equal(phone.selected(), undefined);
  }
  await phone.reply(["first", "second"], olderFirst ? 0 : 1);
  assert.equal(phone.selected(), "second");
  if (!olderFirst) await phone.reply(["first"]);
  assert.equal(phone.selected(), "second");
});

function part(text, name) {
  const at = text.search(new RegExp("^ *(async )?function " + name + "\\(", "m"));
  const indent = text.slice(at).match(/^ */)[0];
  return text.slice(at, text.indexOf("\n" + indent + "}", at) + indent.length + 2);
}

test("a phone connector that Home draws hears the request in its own run", async () => {
  const told = [], windows = new Map();
  const context = vm.createContext({
    WALLET_CONNECTOR: target, OPAQUE_FRAME_TARGET: "*", connectorStarts: new Map(), launchedAppContexts: windows,
    postToActiveShell() {}, opensWalletConnector: () => true,
    openSigninConnector: async targetId => {
      windows.set("shown", { targetId, expiresAt: Infinity, screens: {}, capsuleId: "run-1",
        source: { postMessage: () => assert.fail("a drawn screen takes no page message") } });
    },
    launchHomeTarget: async (app, query) => {
      told.push([app, { ...query }]);
      windows.set("unused", { targetId: app, screens: {} });
      return { route: "unused" };
    },
    homeLaunchTokenFromRoute: route => route,
    retireLaunchedAppContext: token => windows.delete(token),
  });
  vm.runInContext(["launchWalletConnectorFromTrustedSource", "signinConnectorWindow", "tellDrawnConnector",
    "currentSigninConnector"].map(name => part(host, name)).join("\n"), context);
  const wallet = { kind: "app-frame", targetId: "wallet" };
  await context.launchWalletConnectorFromTrustedSource(wallet, target, false, "r1");
  await context.launchWalletConnectorFromTrustedSource(wallet, target, true);
  assert.deepEqual(told, [
    [target, { start: '{"request_id":"r1"}', open_run: "run-1" }],
    [target, { start: '{"start":"1"}', open_run: "run-1" }],
  ]);
  assert.deepEqual([...windows.keys()], ["shown"]);
});

test("Home and its desktop attach the drawn phone connector and no other screen", () => {
  const homeOrigin = "https://home.test", schema = "elastos.home.authorized-target-attachment/v1";
  const route = query => `/home/screen?${query}&home_origin=${encodeURIComponent(homeOrigin)}#home_token=t`;
  const good = route(`app=${target}&run=run-1&title=WalletConnect`);
  const bad = [route("app=wallet&run=run-1&title=Wallet"), route(`app=${target}&title=WalletConnect`),
    route(`app=${target}&run=run-1&title=WalletConnect&more=1`), good.replace("/home/screen", "/apps/home-gui/screen.html")];
  const say = { english: text => text };
  const common = { URL, URLSearchParams, say, homeOrigin, isScreenRoute: route => isScreenRoute(route, homeOrigin) };
  const shell = vm.createContext({ ...common, window: { location: new URL(homeOrigin + "/home/") },
    HOME_GUI_AUTHORIZED_ATTACHMENT_SCHEMA: schema,
    walletConnectorAttachmentReceiptId: () => "one" });
  vm.runInContext(part(host, "walletConnectorAttachmentDescriptor"), shell);
  const launched = route => ({ target, attach_kind: "iframe", route });
  const descriptor = { ...shell.walletConnectorAttachmentDescriptor(target, launched(good)) };
  assert.equal(descriptor.route, good);
  for (const other of bad) assert.throws(() => shell.walletConnectorAttachmentDescriptor(target, launched(other)));

  const desk = vm.createContext({ ...common, ATTACHMENT: schema, CONNECTORS: { [target]: "WalletConnect" },
    receipts: new Set(), hasKeys, screenOf, tokenOf, openTarget: (_app, _query, opened) => opened.route });
  vm.runInContext(part(source("home/browser/gui/desk/mount.js"), "attach"), desk);
  assert.equal(desk.attach(descriptor), good);
  for (const other of bad) assert.throws(() => desk.attach({ ...descriptor, receipt_id: "two", route: other }));
});
