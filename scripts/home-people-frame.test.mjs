// People draws in Home's panel. Two of its buttons are for Home's page: they
// open Chat with a contact, and Inbox. The page's own functions are tried here.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";
import { copyShownText } from "../capsules/home/browser/home-clipboard-host.js";
import { fileTarget, isScreenRoute, pageQuery, pageStart, readScreenMessage } from "../capsules/home/browser/home-screen-frames.js";
import { wantsHomesOwnPage } from "../capsules/home/browser/gui/shell-system.js";
import { spoken } from "./words.mjs";

const read = (path) => spoken(readFileSync(new URL(`../${path}`, import.meta.url), "utf8"));
const host = read("capsules/home/browser/home-shell-host.js");

function sourceFunction(name) {
  const start = host.search(new RegExp(`^(async )?function ${name}\\(`, "m"));
  assert.ok(start >= 0, name);
  return host.slice(start, host.indexOf("\n}", start) + 2);
}

const KEY = "0123456789abcdef01234567";
const contact = (more = {}) => ({ contact_id: `contact:${KEY}`, display_name: "Anna", can_message: true,
  conversation_id: "direct:sha256:ab", ...more });

function page(contacts, fresh = contacts, opening = "") {
  const opened = [];
  const posts = [];
  let steppedBack = 0;
  let refreshed = 0;
  const shellState = { currentSummary: { people: { contacts } } };
  const context = vm.createContext({
    shellState, console: { warn() {} }, homeAuthorityToken: "home-token", shownV2App: "people",
    homeV2Frame: { dataset: { opening } },
    openTargetFromHomeGui: async (target, options) => { opened.push([target, { ...options.query }]); },
    stepHomeV2FrameBack: () => { steppedBack += 1; },
    refreshShellSummary: async () => { refreshed += 1; shellState.currentSummary = { people: { contacts: fresh } }; },
    fetch: async (path, options) => {
      posts.push([path, JSON.parse(options.body)]);
      return { ok: true, status: 204, text: async () => "" };
    },
  });
  const sources = host.match(/^const SHELL_MESSAGE_OPEN_TARGET_SOURCES = [\s\S]*?^\}\);/m)[0];
  vm.runInContext([sources, ...["peopleOpens", "openForHomeV2Frame", "shownHomeV2App", "pressHomeV2Frame"].map(sourceFunction)].join("\n"), context);
  return { press: (action, app = "people") => context.pressHomeV2Frame({ app, revision: 3, action }),
    opened, posts, steppedBack: () => steppedBack, refreshed: () => refreshed };
}

test("Message opens Chat with that contact, and Home shows it in front", async () => {
  const f = page([contact({ contact_id: "contact:ffffffffffffffffffffffff", conversation_id: "other" }), contact()]);
  assert.equal((await f.press(`open.chat-room.${KEY}`)).status, 204);
  assert.deepEqual(f.opened, [["chat-room", { conversation_id: "direct:sha256:ab" }]]);
  assert.equal(f.steppedBack(), 1);
  assert.deepEqual(f.posts, [], "the app is not asked");
  assert.equal(f.refreshed(), 0);
});

test("Open Inbox opens Inbox", async () => {
  const f = page([]);
  await f.press("open.inbox");
  assert.deepEqual(f.opened, [["inbox", {}]]);
});

test("a contact of a moment ago is found after one look", async () => {
  const f = page([], [contact()]);
  await f.press(`open.chat-room.${KEY}`);
  assert.equal(f.refreshed(), 1);
  assert.equal(f.opened.length, 1);
});

test("nobody else and nothing else is opened", async () => {
  for (const [contacts, action] of [
    [[contact({ can_message: false })], `open.chat-room.${KEY}`],
    [[contact({ conversation_id: undefined })], `open.chat-room.${KEY}`],
    [[contact()], "open.chat-room.ffffffffffffffffffffffff"],
    [[contact()], `open.chat-room.${KEY}00`],
    [[contact()], "open.wallet"],
    [[contact()], "open."],
  ]) {
    const f = page(contacts);
    const answer = await f.press(action);
    assert.equal(answer.ok, false, action);
    assert.equal(answer.text, "You cannot write to this person yet.");
    assert.deepEqual([f.opened, f.posts, f.steppedBack()], [[], [], 0], action);
  }
});

test("every other press goes to the app, and another app has no such buttons", async () => {
  const f = page([contact()]);
  await f.press(`person.${KEY}`);
  await f.press("open.inbox", "someone-elses-app");
  assert.deepEqual(f.opened, []);
  assert.deepEqual(f.posts, [
    ["/api/apps/home/press", { app: "people", revision: 3, action: `person.${KEY}` }],
    ["/api/apps/home/press", { app: "someone-elses-app", revision: 3, action: "open.inbox" }],
  ]);
  // The press goes to the running app that the panel shows.
  const running = page([contact()], undefined, "wasm-people-7");
  await running.press(`person.${KEY}`);
  await running.press("open.inbox");
  assert.deepEqual(running.posts.map(([, body]) => [body.app, body.action]), [["wasm-people-7", `person.${KEY}`]]);
  assert.deepEqual(running.opened, [["inbox", {}]]);
});

test("the app and the page mean the same buttons", () => {
  const view = read("capsules/people/src/view.rs");
  assert.match(view, /"open\.inbox"/);
  assert.match(view, /format!\("open\.chat-room\.\{key\}"\)/);
  assert.match(read("capsules/people/src/summary.rs"), /hex\.get\(\.\.24\)/);
  assert.match(host, /copyFrom: \(app\) => \(app === "people" \? copyShownText : undefined\)/);
});

test("Home copies its own text from its own page only", async () => {
  const written = [];
  const clipboard = { writeText: async (text) => { written.push(text); } };
  const top = {}; top.top = top;
  await copyShownText("did:key:z6MkOwner", { windowRef: top, clipboard });
  assert.deepEqual(written, ["did:key:z6MkOwner"]);
  for (const [text, options] of [
    ["", { windowRef: top, clipboard }], [null, { windowRef: top, clipboard }],
    ["x".repeat(20 * 1024 * 1024), { windowRef: top, clipboard }],
    ["x", { windowRef: { top: {} }, clipboard }], ["x", { windowRef: top, clipboard: undefined }],
  ]) await assert.rejects(copyShownText(text, options), /cannot copy/);
  assert.equal(written.length, 1);
});

function screenLaunches() {
  const opened = [];
  const routes = { "chat-room": "/apps/chat-room/", inbox: "/apps/inbox/", system: "/apps/system/",
    wallet: "/apps/wallet/", notes: "/home/screen?app=notes" };
  const context = vm.createContext({
    shellState: { currentSummary: {} }, console,
    HOME_GUI_SHELL_ID: "home-gui", HOME_CLI_SHELL_ID: "home-cli", HOME_DESK_SHELL_ID: "home-desk",
    normalizedActiveShellName: (name) => name,
    WALLET_CONNECTIONS: new Set(["wallet-metamask"]),
    openHomeGuiTargetWithPayload: () => { throw new Error("People begins no wallet connection"); },
    readScreenMessage, pageQuery, isScreenRoute: (route) => isScreenRoute(route, "http://home.test/"),
    targetById: (_, app) => (routes[app] ? { route: routes[app] } : null),
    postToActiveShell: () => { throw new Error("nothing for the desktop"); },
    openTargetFromHomeGui: async (target, { query }) => { opened.push([target, { ...query }]); },
  });
  const leads = host.match(/^const SHELL_MESSAGE_OPEN_TARGET_SOURCES = [\s\S]*?^\}\);/m)[0];
  vm.runInContext(`${leads}\n${sourceFunction("handleScreenMessage")}`, context);
  const ask = (app, start, targetId = "people") => context.handleScreenMessage(
    { targetId, homeToken: "t", screens: new Set() }, { type: "home:screen", homeToken: "t", ask: { open_app: { app, start } } });
  return { ask, opened, routes };
}

test("Open in Chat shows the file in front of the sealed Library", async () => {
  const opened = [];
  const routes = { library: "/home/screen?app=library" };
  let there;
  const context = vm.createContext({
    shellState: { currentSummary: {} }, console,
    HOME_GUI_SHELL_ID: "home-gui", HOME_CLI_SHELL_ID: "home-cli", HOME_DESK_SHELL_ID: "home-desk",
    normalizedActiveShellName: (name) => name, WALLET_CONNECTIONS: new Set(),
    readScreenMessage, pageQuery, pageStart, fileTarget, isScreenRoute: (route) => isScreenRoute(route, "http://home.test/"),
    targetById: (_, app) => (routes[app] ? { route: routes[app] } : null),
    grantOwnerLaunch: (target) => opened.push(["grant", target]),
    playFile: async ({ library }) => { opened.push(["play", library]); },
    openTargetFromHomeGui: async (target, { query, requestId }) => {
      opened.push([target, { ...query }]);
      if (requestId) await new Promise((resolve) => { there = resolve; });
      return true;
    },
  });
  const leads = host.match(/^const SHELL_MESSAGE_OPEN_TARGET_SOURCES = [\s\S]*?^\}\);/m)[0];
  vm.runInContext(`${leads}\n${sourceFunction("handleScreenMessage")}`, context);
  const library = "localhost://Users/me/Documents/tone.wav";
  const start = { objectUri: library, action: "open" };
  const shown = { objectUri: library, uri: library, name: "tone.wav", mime: "audio/wav" };
  const file = { library, viewer: "file-viewer", name: "", media_type: "", start: shown };
  const ask = async (file, targetId = "chat-room") => {
    context.handleScreenMessage({ targetId, homeToken: "t", screens: new Set() },
      { type: "home:screen", homeToken: "t", ask: { open_app: { app: "library", start, file } } });
    await new Promise((resolve) => setImmediate(resolve));
  };
  const settle = async () => { there(); await new Promise((resolve) => setImmediate(resolve)); };
  const behind = ["library", { start: JSON.stringify({ objectUri: library }) }];
  await ask(file);
  assert.deepEqual(opened, [behind], "the viewer waits for Library's window");
  await settle();
  assert.deepEqual(opened.splice(0), [behind, ["file-viewer", shown]]);
  await ask({ library, viewer: null, name: "tone.wav", media_type: "audio/wav", start: null });
  await settle();
  assert.deepEqual(opened.splice(0), [behind, ["play", library]]);
  await ask({ ...file, viewer: "archive-manager" });
  await settle();
  assert.deepEqual(opened.splice(0), [behind, ["grant", "archive-manager"], ["archive-manager", shown]]);
  // Only Chat does this, and a Library that is still a page opens the file itself.
  await ask(file, "kit");
  assert.deepEqual(opened.splice(0), [["library", { start: JSON.stringify(start) }]]);
  routes.library = "/apps/library/";
  await ask(file);
  assert.deepEqual(opened.splice(0), [["library", start]]);
});

test("Open System in Inbox takes the desktop to Web access even when System starts as an app", () => {
  const { ask, opened, routes } = screenLaunches();
  const place = { settings: "models", focus: "www" };
  for (const route of ["/home/screen?app=system", "/apps/system/"]) {
    routes.system = route;
    ask("system", place, "inbox");
    assert.deepEqual(opened, [["system", place]]);
    const [, query] = opened.pop();
    assert.equal(wantsHomesOwnPage(query, route), true);
  }
});

// The People with the larger screen asks for another app through its own page.
test("People with the larger screen opens Chat with that contact, Inbox and Recovery", async () => {
  const { ask, opened } = screenLaunches();
  ask("chat-room", { conversation_id: "direct:sha256:ab" });
  ask("inbox", {});
  ask("system", { settings: "security" });
  assert.deepEqual(opened.splice(0), [["chat-room", { conversation_id: "direct:sha256:ab" }],
    ["inbox", {}], ["system", { settings: "security" }]]);
  // An app that does not lead there opens the page and says nothing more, and
  // an app with the larger screen takes the whole start value.
  ask("wallet", { send: "x" });
  ask("chat-room", { conversation_id: "direct:sha256:ab" }, "kit");
  ask("notes", { file: 1 });
  assert.deepEqual(opened, [["wallet", {}], ["chat-room", {}], ["notes", { start: '{"file":1}' }]]);
});

// The Wallet with the larger screen asks for the window of a phone's wallet.
test("one press on Connect in the sealed Wallet begins the connection, and nothing else does", async () => {
  const windows = [];
  const started = [];
  const context = vm.createContext({
    shellState: { currentSummary: {} }, console: { error() {}, warn() {} }, OPAQUE_FRAME_TARGET: "*",
    HOME_GUI_SHELL_ID: "home-gui", HOME_CLI_SHELL_ID: "home-cli", HOME_DESK_SHELL_ID: "home-desk",
    normalizedActiveShellName: (name) => name, connectorStarts: new Map(),
    WALLET_CONNECTIONS: new Set(["wallet-metamask", "wallet-walletconnect"]), WALLET_CONNECTOR: "wallet-walletconnect",
    readScreenMessage, postToActiveShell() {}, currentSigninConnector: () => true,
    openSigninConnector: async (target) => { windows.push(target); },
    signinConnectorWindow: async () => {
      windows.push("wallet-walletconnect");
      return { source: { postMessage: (message) => started.push([message.connectorId, message.event]) } };
    },
  });
  const opens = host.match(/^const opensWalletConnector = [\s\S]*?;$/m)[0];
  vm.runInContext([opens, sourceFunction("launchWalletConnectorFromTrustedSource"), sourceFunction("handleScreenMessage")].join("\n"), context);
  const ask = async (start, targetId = "wallet") => {
    context.handleScreenMessage({ kind: "app-frame", targetId, homeToken: "t", screens: new Set() },
      { type: "home:screen", homeToken: "t", ask: { open_app: { app: "wallet-walletconnect", start } } });
    await new Promise((resolve) => setImmediate(resolve));
    return [windows.splice(0), started.splice(0)];
  };
  assert.deepEqual(await ask({ start: "1" }), [["wallet-walletconnect"], [["wallet-walletconnect", "start"]]]);
  // A request leads there without a start, and so does Inbox. No other app opens it.
  for (const [start, from] of [[{}, "wallet"], [null, "wallet"], [{ start: "2" }, "wallet"], [{ start: "1", more: "x" }, "wallet"], [{ start: "1" }, "inbox"]]) {
    assert.deepEqual(await ask(start, from), [["wallet-walletconnect"], []], JSON.stringify([start, from]));
  }
  assert.deepEqual(await ask({ start: "1" }, "people"), [[], []]);
});

test("the sealed Wallet goes back only to an app that Home has", () => {
  const { ask, opened, routes } = screenLaunches();
  routes.marketplace = "/home/screen?app=marketplace";
  // Home itself asked for the signature that opens paid content: there is no app to go back to.
  ask("runtime", {}, "wallet");
  ask("runtime", null, "wallet");
  assert.deepEqual(opened, []);
  ask("marketplace", {}, "wallet");
  ask("chat-room", {}, "wallet");
  assert.deepEqual(opened.splice(0), [["marketplace", {}], ["chat-room", {}]]);
  // An app that was installed a moment ago still opens from another app.
  ask("fresh", {}, "people");
  assert.deepEqual(opened, [["fresh", {}]]);
});

for (const owner of ["library", "marketplace"]) {
  for (const viewer of ["elacity-player", "elacity-reader"]) {
    test(`${owner} opens ${viewer} with the selected mint, and the desktop gets no right to it`, () => {
      const opened = [];
      const context = vm.createContext({
        shellState: { currentSummary: {} }, HOME_GUI_SHELL_ID: "home-gui", HOME_CLI_SHELL_ID: "home-cli",
        HOME_DESK_SHELL_ID: "home-desk", normalizedActiveShellName: name => name, WALLET_CONNECTIONS: new Set(),
        targetById: () => null, readScreenMessage, fileTarget, pageQuery, ownerLaunchGrants: [],
        OWNER_LAUNCH_GRANT_MS: 15000, OWNER_LAUNCH_GRANT_LIMIT: 32,
        openTargetFromHomeGui: async (target, { query }) => { opened.push([target, { ...query }]); },
      });
      vm.runInContext(["ownerLaunchGrantKey", "grantOwnerLaunch", "consumeOwnerLaunchGrant", "handleScreenMessage"]
        .map(sourceFunction).join("\n"), context);
      const start = { mint_id: "a".repeat(64) };
      const ask = owner === "library"
        ? { file: { library: "localhost://Users/me/item", name: "", media_type: "", viewer, start } }
        : { open_app: { app: viewer, start } };
      context.handleScreenMessage({ targetId: owner, screens: new Set() }, { type: "home:screen", homeToken: "t", ask });
      assert.deepEqual(opened, [[viewer, start]]);
      assert.equal(context.consumeOwnerLaunchGrant(viewer, start), false);
    });
  }
}
