// The page side of the New Desktop, without a browser: what the page tells the
// view, what an app starts with, the order of turns, and what Home's page
// passes on (docs/HOME_DESK.md).
import assert from "node:assert/strict";
import test from "node:test";
import { readFileSync } from "node:fs";
import vm from "node:vm";
import { appName, factsOf, foundOf, keptName, layoutOf, line, sessionOf } from "../capsules/home/browser/gui/desk/facts.js";
import { createSaves } from "../capsules/home/browser/gui/desk/saves.js";
import { createStarts, isFileChoice, plainQuery, restorableQuery } from "../capsules/home/browser/gui/desk/starts.js";
import { createFinder } from "../capsules/home/browser/gui/desk/finder.js";
import { createTurns } from "../capsules/home/browser/gui/desk/turns.js";
import { createInput, keyOf, movedRect, sizedRect } from "../capsules/home/browser/gui/desk/input.js";
import { createDeskRelay } from "../capsules/home/browser/home-desk-relay.js";
import { HOME_DESK_SHELL_ID, createHomeDesk } from "../capsules/home/browser/home-desk-host.js";
import { OPENS_IN_TAB } from "../capsules/home/browser/gui/shell-system.js";
import { createDeskStage, deskRoute } from "../capsules/home/browser/home-desk-stage.js";

const bytes = (text) => new TextEncoder().encode(text).length;
const settle = () => new Promise((resolve) => setImmediate(resolve));

const SUMMARY = {
  authority: { signed_in: true, principal_id: "person:ann", session_id: "session-secret" },
  runtime: { version: "3.1.0", update_available: true },
  identity: {
    profile: { display_name: "Ann" },
    profile_readiness: { schema: "elastos.profile.readiness/v1", status: "ready" },
    recovery_readiness: { schema: "elastos.recovery.readiness/v1", status: "setup_required", reason: "recovery_kit_outdated" },
  },
  targets: [
    { target: "library", title: "Library", role: "app", window_policy: "hybrid", description: "Your files",
      icon: [{ size: 128, route: "/apps/library/icon.png" }] },
    { target: "home-gui", title: "Desktop", role: "shell" },
    { target: "library", title: "Twice", role: "app" },
    { target: "object:notes", title: "Notes", role: "app", target_kind: "object" },
  ],
  desktop_objects: {
    objects: [
      { uri: "localhost://Users/ann/Desktop/plan.md", name: "plan.md", kind: "file", mime: "text/markdown",
        capabilities: ["open", "properties", "download"], viewers: [{ id: "documents", default: true }] },
      { uri: "localhost://Users/ann/.Trash", name: "Bin", kind: "directory", metadata: { empty: false },
        capabilities: ["open", "list", "empty_trash"] },
      { uri: " ", name: "nothing" },
    ],
  },
  people: { discovery: { status: "visible" } },
  notifications: {
    unread_count: 2, attention_count: 1,
    entries: [{ id: "n1", source_app: "wallet", kind: "wallet_approval_request", title: "Pay?\u0007", body: "Two\nlines",
      created_at: 1_766_000_000, read: false, action_ref: { action_id: "a1" } }],
  },
  appearance: { theme: "light", accent: "green", accent_custom: "#ABCDEF", dock_auto_hide: true, sounds: false, focus_mode: true },
};

test("an app that says nothing about its windows is opened in the window that it has", () => {
  const app = (target, more) => ({ target, title: target, role: "app", target_kind: "app", route: `/apps/${target}/`, ...more });
  const facts = factsOf({ ...SUMMARY, targets: [app("notes-demo"), app("each", { window_policy: "multiple" }),
    app("one", { window_policy: "single" }), app("strange", { window_policy: "new" }), app("photo", { target_kind: "object" })] });
  assert.deepEqual(facts.apps.map(({ id, windows }) => [id, windows]),
    [["notes-demo", "reused"], ["each", "each"], ["one", "one"], ["strange", "reused"], ["photo", "many"]]);
});

test("the view hears names and words, and never a session, an address or a start value", () => {
  const facts = factsOf(SUMMARY);
  assert.deepEqual(facts.apps.map(({ id, windows, item }) => [id, windows, item]),
    [["library", "reused", false], ["object:notes", "many", true]]);
  assert.deepEqual(facts.things.map(({ id, kind, can, opens }) => [id.split("/").pop(), kind, can, opens]), [
    ["plan.md", "file", ["open", "reveal", "download", "properties"], "documents"],
    [".Trash", "full_bin", ["open", "reveal", "empty_bin"], "library"],
  ]);
  assert.deepEqual(facts.news, [{
    id: "n1", app: "wallet", kind: "wallet", title: "Pay?", text: "Two\nlines", read: false,
    at_ms: 1_766_000_000_000, answers: true, here: false, asks: "unknown", asker: "unknown", start: 0,
  }]);
  assert.deepEqual([facts.profile, facts.recovery, facts.update, facts.linked], ["ready", "outdated", "available", "yes"]);
  for (const [status, linked] of [["relay_unavailable", "no"], ["runtime_unavailable", "no"], ["off", "off"], ["unconfigured", "off"],
    ["connecting", "unknown"], [undefined, "unknown"]]) {
    assert.equal(factsOf({ ...SUMMARY, people: { discovery: { status } } }).linked, linked, status);
  }
  assert.deepEqual([facts.approvals, facts.wallet_waits], [1, 1]);
  // The kind of a file is a word that a person can look for.
  assert.equal(facts.things[0].about, "text/markdown");
  assert.equal(facts.look.accent_custom, "#abcdef");
  const told = JSON.stringify(facts);
  for (const secret of ["session-secret", "person:ann", "/apps/library/icon.png"]) {
    assert.doesNotMatch(told, new RegExp(secret), secret);
  }
  // A Home that does not say anything yet gives a desktop all the same.
  assert.deepEqual(factsOf(null).apps, []);
});

test("the desktop knows a new version of an app and what an app puts up for sale", () => {
  const entries = [{ id: "u1", source_app: "inbox", kind: "app_update_available", title: "Notes 2 is available", action_ref: { action_id: "app-update-load:u1" } },
    { id: "s1", source_app: "marketplace", kind: "wallet_approval_request", asks: "sale", title: "Pass", action_ref: { action_id: "a2" } }];
  const { news } = factsOf({ ...SUMMARY, notifications: { unread_count: 2, attention_count: 2, entries } });
  assert.deepEqual(news.map(({ kind, asks, asker, answers }) => [kind, asks, asker, answers]),
    [["update", "unknown", "unknown", true], ["wallet", "sale", "marketplace", true]]);
});

test("a Home with thousands of long texts still gets a desktop", () => {
  const targets = Array.from({ length: 3000 }, (_, n) => ({
    target: `app-${n}`, title: `App ${n}`, description: "words ".repeat(400), role: "app",
  }));
  const objects = Array.from({ length: 3000 }, (_, n) => ({
    uri: `localhost://Users/ann/${"a/".repeat(n === 0 ? 5000 : 500)}${n}`, name: `File ${n}`, kind: "file", capabilities: ["open"],
  }));
  const facts = factsOf({ ...SUMMARY, targets, desktop_objects: { objects } });
  assert.ok(bytes(JSON.stringify(facts)) < 450 * 1024);
  assert.equal(facts.apps.length, 1000);
  assert.ok(facts.things.length > 50);
  assert.match(facts.things[0].id, /1$/, "a name that is too long is left out alone");
});

test("a long text is cut at a whole letter and inside the limit", () => {
  for (const text of ["ä".repeat(400), "👩‍👩‍👧".repeat(90), "x".repeat(299), "x".repeat(300), "x".repeat(301)]) {
    const short = line(text);
    assert.ok(bytes(short) <= 300, `${bytes(short)}`);
    assert.doesNotMatch(short, /�/);
  }
  assert.equal(line("x".repeat(300)), "x".repeat(300));
  assert.equal(line("a\u0000b\n c"), "a b  c");
});

test("the desktop of the last version is read as it was written", () => {
  const session = sessionOf({
    windows: [
      { target: "library", x: 10.6, y: -5, width: 700, height: 500, hidden: true, snap: "left", query: { uri: "u" } },
      { target: "" },
    ],
    desktops: ["desk-1", "../bad"], active_stage: "desktop", space_order: ["desktop", "desk-1"], agent: { any: 1 },
  });
  assert.equal(session.windows.length, 1);
  assert.deepEqual([session.windows[0].id, session.windows[0].x, session.windows[0].restoreWidth], [keptName(0), 11, 700]);
  assert.equal(Object.hasOwn(session.windows[0], "query"), false, "what it starts with stays on the page");
  assert.deepEqual(session.desktops, ["desk-1"]);
  assert.equal(sessionOf(undefined), null);
  const layout = layoutOf({ taskbar: ["library", 7], desktop: { library: { x: 1, y: 2 }, bad: null }, desktopLabels: { library: "Files" } });
  assert.deepEqual(layout.desktop, { library: { x: 1, y: 2 } });
  assert.deepEqual(layout.taskbar, ["library"]);
  assert.equal(layout.desktopIconsVisible, true);
  assert.equal(Object.hasOwn(layout, "homeDock"), false, "a phone that was never used has no Dock of its own");
});

test("the page alone knows what a ticket and a file stand for", () => {
  const starts = createStarts({ summary: () => SUMMARY, log: { warn() {} } });
  const ticket = starts.ticket({ url: "https://example.org", n: 5 });
  assert.deepEqual(starts.of("browser", { ticket }).query, { url: "https://example.org", n: "5" });
  assert.equal(starts.of("browser", { ticket: 999 }), null);
  const file = "localhost://Users/ann/Desktop/plan.md";
  assert.equal(starts.of("library", { thing: { id: file, use: "open" } }).target, "documents");
  assert.deepEqual(starts.of("library", { thing: { id: file, use: "download" } }).query,
    { uri: "localhost://Users/ann/Desktop", objectUri: file, action: "download" });
  assert.equal(starts.of("library", { thing: { id: "localhost://Users/bob/secret", use: "open" } }), null,
    "a file that is not on this desktop is nothing");
  assert.deepEqual(starts.of("system", { settings: "about" }).query, { settings: "about" });
  assert.equal(starts.of("system", { settings: "__proto__" }), null);
  starts.keep(keptName(0), { uri: "u" });
  assert.deepEqual(starts.of("library", { kept: keptName(0) }), { target: "library", query: { uri: "u" }, restored: true });
  assert.deepEqual([starts.kept(keptName(0)), starts.kept("w1")], [{ uri: "u" }, null]);
});

test("Download selects the desktop folder in its parent while Open enters it", () => {
  const parent = "localhost://Users/ann/Desktop";
  const id = parent + "/Drawings";
  const objects = [{ uri: id, name: "Drawings", kind: "directory", capabilities: ["open", "download"] }];
  const starts = createStarts({ summary: () => ({ desktop_objects: { objects } }) });
  const start = (use) => starts.of("library", { thing: { id, use } });
  assert.deepEqual(start("open"), { target: "library", query: { uri: id } });
  assert.deepEqual(start("download"), {
    target: "library", query: { uri: parent, objectUri: id, action: "download" },
  });
});

test("a file choice for another app does not come back the next time", () => {
  assert.equal(isFileChoice("library", { mode: "attach" }), true);
  assert.equal(restorableQuery("library", { mode: "attach", uri: "u" }, () => "b"), null);
  assert.deepEqual(restorableQuery("library", { uri: "u", action: "empty-trash" }, () => "b"), { uri: "u" });
  assert.deepEqual(restorableQuery("browser", { url: "x" }, () => "b"), { url: "x", browser_instance: "b" });
  assert.deepEqual(plainQuery({ " ": 1, a: null }), { a: "" });
});

function desktopOpen(object) {
  const summary = { desktop_objects: { objects: [object] } };
  const [file] = factsOf(summary).things;
  const start = createStarts({ summary: () => summary }).of(file.opens, { thing: { id: file.id, use: "open" } });
  assert.equal(file.opens, start.target);
  return start;
}

test("the desktop uses Library above the Documents size limit and keeps other viewers", () => {
  const file = { ...SUMMARY.desktop_objects.objects[0], size: 16 * 1024 };
  assert.equal(desktopOpen(file).target, "documents");
  for (const size of [file.size + 1, 20 * 1024]) {
    const large = { ...file, size };
    const open = { target: "library", query: { uri: "localhost://Users/ann/Desktop", objectUri: file.uri, action: "open" } };
    assert.deepEqual(desktopOpen(large), open);
    assert.deepEqual(desktopOpen({ ...large, viewers: [] }), open);
    assert.equal(desktopOpen({ ...large, viewers: [...file.viewers, { id: "other" }] }).target, "other");
  }
});

test("search uses Library above the Documents size limit just like the desktop icon", () => {
  const targets = ["library", "documents"].map((target) => ({ target, title: target, role: "app" }));
  const folder_uri = "localhost://Users/ann/Documents";
  const hit = (name, size) => ({
    uri: `${folder_uri}/${name}`, name, kind: "file", folder_uri, mime: "text/plain", opens_in: "documents", size,
  });
  const started = [];
  const { files } = foundOf({
    found: 2, waiting: 0, hits: [hit("fit.txt", 16 * 1024), hit("large.txt", 16 * 1024 + 1)],
  }, "txt", { targets }, (_key, query, app) => started.push([app, query]));
  assert.deepEqual(files.map(({ app }) => app), ["documents", "library"]);
  assert.deepEqual(started[1], [
    "library", { uri: folder_uri, objectUri: `${folder_uri}/large.txt`, action: "open" },
  ]);
});

test("the desktop asks Library to open the selected archive", () => {
  const uri = "localhost://Users/ann/Desktop/Notes.zip";
  const zip = { uri, name: "Notes.zip", kind: "file", capabilities: ["open"], viewers: [{ id: "archive-manager" }] };
  assert.deepEqual(desktopOpen(zip), {
    target: "library", query: { uri: "localhost://Users/ann/Desktop", objectUri: uri, action: "open" },
  });
});

test("turns go one after the other and nothing is told twice or lost", async () => {
  const sent = [];
  const answers = [];
  const waits = [];
  const turns = createTurns({
    send: (turn) => { sent.push(structuredClone(turn)); return new Promise((resolve) => answers.push(resolve)); },
    timers: { setTimeout: (run) => waits.push(run) }, log: { warn() {} },
  });
  turns.begin();
  assert.equal(turns.tell([{ screen: 1 }]), 1);
  turns.tell([{ facts: 1 }, { kept: 1 }]);
  await settle();
  assert.deepEqual(sent, [{ turn: 1, told: [{ screen: 1 }, { facts: 1 }, { kept: 1 }] }]);
  // While the first is under way, all that happens goes with the next.
  assert.equal(turns.tell([{ facts: 2 }]), 2);
  turns.tell([{ did: "away" }]);
  turns.tell([{ facts: 3 }]);
  await settle();
  assert.equal(sent.length, 1);
  // The view is still starting: the same turn once more.
  answers.shift()({ ok: false, again: true });
  await settle();
  waits.shift()();
  await settle();
  assert.deepEqual(sent[1], sent[0]);
  answers.shift()({ ok: true });
  await settle();
  assert.deepEqual(sent[2], { turn: 2, told: [{ did: "away" }, { facts: 3 }] }, "only the newest facts, in their place");
  // A view that begins again hears nothing of before.
  turns.tell([{ did: "back" }]);
  turns.begin();
  turns.tell([{ screen: 4 }]);
  await settle();
  assert.deepEqual(sent[3], { turn: 1, told: [{ screen: 4 }] });
  answers[0]({ ok: true });
  await settle();
  assert.equal(sent.length, 4, "the late answer belongs to the desktop of before");
});

test("what was asked for goes along to a view that starts again, until a view has shown that it heard it", async () => {
  const sent = [];
  let answer = { ok: true };
  const turns = createTurns({ send: async (turn) => { sent.push(structuredClone(turn)); return answer; }, timers: { setTimeout() {} }, log: { warn() {} } });
  const ask = (app, start = "nothing") => ({ asked: { app, start } });
  const last = async () => { for (let round = 0; round < 4; round += 1) await settle(); return sent.at(-1); };
  // Before the view knows who is here it hears nothing.
  turns.tell([ask("library")]);
  assert.equal(await last(), undefined);
  turns.begin([{ screen: 1 }]);
  assert.deepEqual(await last(), { turn: 1, told: [{ screen: 1 }, ask("library")] });
  // Home took the turn, and the view ended before it showed anything.
  turns.begin([{ screen: 2 }]);
  assert.deepEqual(await last(), { turn: 1, told: [{ screen: 2 }, ask("library")] });
  turns.heard(1);
  answer = { ok: false, again: true };
  turns.tell([ask("wallet"), ask("notes", { kept: "k1" }), { did: "back" }]);
  await last();
  turns.tell([ask("inbox")]);
  answer = { ok: true };
  turns.begin([{ screen: 3 }]);
  assert.deepEqual(await last(), { turn: 1, told: [{ screen: 3 }, ask("wallet"), ask("inbox")] });
  // What the view never took is over: it does not open much later.
  turns.heard(1);
  answer = { ok: false, again: false };
  turns.tell([ask("chat-room")]);
  await last();
  answer = { ok: true };
  turns.begin([{ screen: 4 }]);
  assert.deepEqual(await last(), { turn: 1, told: [{ screen: 4 }] });
});

test("while the view is started again nothing is tried and no ask is dropped, however long it takes", async () => {
  const sent = [], lost = [], waits = [];
  let answer = { ok: true };
  const turns = createTurns({ send: async (turn) => { sent.push(structuredClone(turn)); return answer; },
    timers: { setTimeout: (run) => waits.push(run) }, log: { warn() {} }, lost: () => lost.push(sent.length) });
  const ask = (app) => ({ asked: { app, start: "nothing" } });
  const rounds = async () => { for (let round = 0; round < 4; round += 1) await settle(); };
  turns.begin([{ screen: 1 }]);
  await rounds();
  turns.heard(1);
  // The view has ended: Home tries again, and then starts it.
  answer = { ok: false, again: true };
  turns.tell([ask("library")]);
  await rounds();
  answer = { ok: false, again: false, begins: true };
  waits.shift()();
  await rounds();
  assert.deepEqual([sent.length, waits.length, lost], [3, 0, []], "it waits for the view and does not count");
  turns.tell([ask("notes")]);
  await rounds();
  assert.equal(lost.length, 0, "an ask is not lost");
  // What a person does there reaches no view, and they hear it.
  turns.tell([{ did: { over: { id: "dock.app.library" } } }]);
  assert.equal(lost.length, 0);
  turns.tell([{ did: { press: { id: "dock.app.wallet" } } }]);
  await rounds();
  assert.deepEqual([sent.length, lost.length], [3, 1]);
  answer = { ok: true };
  turns.begin([{ screen: 2 }]);
  await rounds();
  assert.deepEqual(sent.slice(3), [{ turn: 1, told: [{ screen: 2 }, ask("library"), ask("notes")] }], "each opens once");
  turns.heard(1);
  turns.tell([{ did: { press: { id: "dock.app.wallet" } } }]);
  await rounds();
  assert.deepEqual([sent.at(-1).turn, lost.length], [2, 1], "and then it goes on as before");
  // A press that was under way when the view ended.
  answer = { ok: false, again: false, begins: true };
  turns.tell([{ did: { press: { id: "dock.app.wallet" } } }]);
  await rounds();
  assert.equal(lost.length, 2);
});

test("a press that no scene has shown is told once when the view starts again, whatever Home answered", async () => {
  const press = (id) => ({ did: { press: { id } } });
  const rounds = async () => { for (let round = 0; round < 4; round += 1) await settle(); };
  // Home answers Wallet's turn when `answers` says: later than the new start, or before it.
  for (const answers of ["late", "in time", "never the view"]) {
    const sent = [], held = [];
    let lost = 0;
    const turns = createTurns({ send: (turn) => { sent.push(turn); return new Promise((resolve) => held.push(resolve)); },
      timers: { setTimeout() {} }, log: { warn() {} }, lost: () => { lost += 1; } });
    const answer = async (says) => { held.shift()(says); await rounds(); };
    turns.begin([{ screen: 1 }]);
    await rounds();
    await answer({ ok: true });
    turns.heard(1);
    turns.tell([press("bar.wallet")]);
    await rounds();
    if (answers === "in time") await answer({ ok: true });
    if (answers === "never the view") {
      await answer({ ok: false, again: false });
      assert.equal(lost, 1);
    }
    if (answers === "late") turns.tell([press("dock.app.library")]);
    turns.begin([{ screen: 2 }]);
    await rounds();
    assert.equal(lost, 1, answers);
    if (answers === "late") await answer({ ok: true });
    assert.equal(lost, 1, `${answers}: once`);
    assert.deepEqual(sent.at(-1), { turn: 1, told: [{ screen: 2 }] });
    // What a scene has shown is done, and so is what no person did.
    await answer({ ok: true });
    turns.heard(1);
    const turn = turns.tell([press("bar.wallet")]);
    await rounds();
    await answer({ ok: true });
    turns.heard(turn);
    turns.tell([{ did: { passed: { id: "n1" } } }, { did: { over: { id: "dock.app.library" } } }]);
    turns.begin([{ screen: 3 }]);
    assert.equal(lost, 1, answers);
  }
});

test("a press counts for a moment, and only for the view that heard it", () => {
  let now = 50_000;
  const turns = createTurns({ send: async () => ({ ok: true }), timers: {}, log: {}, now: () => now });
  turns.begin();
  turns.tell([{ facts: 1 }]);
  assert.equal(turns.byPerson(1), false, "news of Home are not a person");
  assert.equal(turns.tell([{ did: { over: { id: "dock.app.library" } } }, { did: { passed: { id: "n1" } } }]), 1);
  assert.equal(turns.byPerson(1), false, "and neither is a pointer that goes by");
  const pressed = turns.tell([{ did: { press: { id: "home.lock" } } }]);
  now += 9_999;
  assert.equal(turns.byPerson(pressed), true);
  now += 1;
  assert.equal(turns.byPerson(pressed), false, "a while ago");
  assert.equal(turns.byPerson(turns.tell([{ did: "away" }])), true);
  // The next view counts from the beginning. Its first turn has the same number.
  turns.begin();
  assert.equal(turns.tell([{ screen: 1 }]), pressed);
  assert.equal(turns.byPerson(pressed), false, "nobody pressed anything for this view yet");
  assert.equal(turns.byPerson(turns.tell([{ did: "back" }])), true);
});

test("a turn is never longer than Home takes", async () => {
  const sent = [];
  const turns = createTurns({ send: async (turn) => { sent.push(turn); return { ok: true }; }, timers: {}, log: {} });
  turns.begin();
  const long = "x".repeat(300 * 1024);
  turns.tell([{ screen: 1 }, { facts: long }, { kept: long }, { did: "away" }]);
  for (let round = 0; round < 4; round += 1) await settle();
  assert.deepEqual(sent.map(({ turn, told }) => [turn, told.map((entry) => Object.keys(entry)[0])]),
    [[1, ["screen", "facts"]], [2, ["kept", "did"]]]);
  turns.tell(Array.from({ length: 600 }, () => ({ did: "away" })));
  for (let round = 0; round < 4; round += 1) await settle();
  assert.deepEqual(sent.slice(2).map(({ told }) => told.length), [256, 256, 88]);
});

test("a dragged window stays where it can be caught, and a sized one keeps its other side", () => {
  const rules = { least_w: 320, least_h: 220, side: 8, top: 8, bottom: 72, keep_w: 96, keep_h: 32, snaps: [] };
  const area = { w: 1280, h: 760 };
  const start = { x: 100, y: 100, w: 400, h: 300 };
  assert.deepEqual(movedRect(start, -9999, -9999, rules, area), { x: -304, y: -24, w: 400, h: 300 });
  assert.deepEqual(movedRect(start, 9999, 9999, rules, area), { x: 1184, y: 656, w: 400, h: 300 });
  assert.deepEqual(sizedRect(start, "nw", 9999, 9999, rules, area), { x: 180, y: 180, w: 320, h: 220 });
  assert.deepEqual(sizedRect(start, "se", 9999, 9999, rules, area), { x: 100, y: 100, w: 1172, h: 588 });
});

test("keys have the meaning that people know, on both kinds of keyboard", () => {
  const key = (name, more = {}, mac = false) => keyOf({
    key: name, code: more.code || "", metaKey: false, ctrlKey: false, altKey: false, shiftKey: false, ...more,
  }, mac);
  assert.equal(key(" ", { code: "Space", metaKey: true }, true), "search");
  assert.equal(key("w", { ctrlKey: true }), "close");
  assert.equal(key("w", { ctrlKey: true }, true), "", "on a Mac this belongs to the text");
  assert.equal(key("ArrowLeft", { ctrlKey: true, altKey: true }), "snap_left");
  assert.equal(key("ArrowLeft", { ctrlKey: true }), "space_before");
  assert.equal(key("Tab", { altKey: true, shiftKey: true }), "switch_back");
  assert.equal(key("a"), "");
});

// -- Home's page ---------------------------------------------------------------

const answer = (status, scene = null, revision = "") => ({
  status, headers: { get: (name) => (name === "x-elastos-desk-revision" ? revision : null) }, json: async () => scene,
});

test("a window that a person pressed in comes forward although the view is late and the button is gone, unless they went on", () => {
  const late = [];
  const node = (more = {}) => Object.assign(new EventTarget(), { closest: () => null, dataset: {}, style: {}, ...more });
  // Without a page around it: an app is an element that stands for its frame.
  const frame = node({ contentWindow: {} });
  frame.closest = (what) => (what.includes("data-frame") ? frame : null);
  for (const [goesOn, comes] of [["", true], ["nobody has the keyboard", true], ["presses on the desktop", false], ["writes in Search", false]]) {
    const body = node(), told = [];
    const doc = Object.assign(new EventTarget(), { activeElement: frame, body, documentElement: node() });
    const view = Object.assign(new EventTarget(), { setTimeout: (act) => late.push(act), clearTimeout() {}, performance, navigator: {}, innerWidth: 1, innerHeight: 1 });
    const root = Object.assign(new EventTarget(), { querySelector: () => node(), querySelectorAll: () => [], contains: () => true });
    const scene = { turn: 1, keys: [], panels: [], rails: [], home: null, space: { kind: "desktop" }, dock: { items: [], tucked: false }, bar: { items: [], menus: [] },
      windows: [{ id: "w1", shown: true, focused: false }] };
    let behind = true;
    const input = createInput({ root, doc, view, tell: (all) => told.push(...all), behind: () => behind,
      painter: { scene: () => scene }, contents: { bySource: (source) => (source === frame.contentWindow ? { id: "w1" } : null) } });
    const event = Object.assign(new Event("focusin"), {});
    Object.defineProperty(event, "target", { value: frame });
    root.dispatchEvent(event);
    // "Try again" takes itself away, and the keyboard with it.
    doc.activeElement = goesOn === "nobody has the keyboard" ? null : body;
    for (const act of late.splice(0)) act();
    assert.deepEqual(told, [], "the scene does not know yet what the person did before");
    if (goesOn === "presses on the desktop") {
      const press = new Event("pointerdown");
      Object.defineProperty(press, "target", { value: body });
      doc.dispatchEvent(press);
    }
    if (goesOn === "writes in Search") doc.activeElement = node();
    behind = false;
    input.shown(scene);
    doc.activeElement = body;
    input.shown(scene);
    assert.deepEqual(told, comes ? [{ content: { id: "w1", now: "focused" } }, { content: { id: "w1", now: "focused" } }].slice(0, 1) : [], goesOn);
  }
});

test("the picture behind the desktop goes with the desktop, when that leaves and Home's page stays", async (t) => {
  const { createHomeBackgroundImage } = await import("../capsules/home/browser/home-background-image.js");
  const images = [];
  const window = Object.assign(new EventTarget(), { crypto: globalThis.crypto, Image: class {
    constructor() { images.push(this); }
  } });
  const before = globalThis.window;
  globalThis.window = window;
  t.after(() => { globalThis.window = before; });
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const gone = [], shown = [], posted = [], errors = [];
  t.mock.method(URL, "revokeObjectURL", (url) => gone.push(url));
  t.mock.method(URL, "createObjectURL", () => "blob:picture");
  let heard;
  const made = createHomeBackgroundImage({ homeOrigin: "https://home.test", homeToken: "t", apply: (url) => shown.push(url),
    onError: () => errors.push(1), home: { post: (message) => posted.push(message), hear: (act) => { heard = act; } } });
  const answers = () => heard({ type: "home:background-image-result", requestId: posted.at(-1).requestId, blob: new Blob(["x"], { type: "image/png" }) });
  made.update("one");
  answers();
  assert.equal(images[0].src, "blob:picture");
  images[0].onload();
  assert.equal(shown.at(-1), "blob:picture");
  made.dispose();
  assert.deepEqual([gone, shown.at(-1)], [["blob:picture"], ""]);
  // One that was still on its way comes to nobody, and nothing waits for it.
  made.update("two");
  made.dispose();
  const then = shown.length;
  answers();
  assert.equal(images.length, 1);
  t.mock.timers.tick(60_000);
  window.dispatchEvent(new Event("pagehide"));
  assert.deepEqual([shown.length, errors.length], [then, 0]);
  const mount = readFileSync(new URL("../capsules/home/browser/gui/desk/mount.js", import.meta.url), "utf8");
  assert.match(mount, /life\.ends\(\(\) => backgroundImage\.dispose\(\)\)/);
});

test("the relay keeps the same desktop reading after Home pauses its replies", async () => {
  const waits = new Map(), posted = [], reads = [];
  const replies = [answer(401), answer(403), answer(423), answer(200, { turn: 1 }, "7"), answer(423)];
  const relay = createDeskRelay({
    fetch: async (url, init) => {
      if (init.method === "POST") return answer(204);
      reads.push(new URL(url, "http://home").search);
      return replies.shift();
    },
    token: () => "home", post: message => posted.push(message), ended: () => assert.fail("desktop ended"),
    timers: { setTimeout(fn, ms) { waits.set(fn, ms); return fn; }, clearTimeout(fn) { waits.delete(fn); } },
  });
  relay.show("desk");
  await relay.tell({ turn: 1, told: [] });
  for (let n = 1; n <= 3; n++) {
    await settle();
    assert.equal(reads.length, n);
    assert.equal(waits.size, 1);
    const [[resume, ms]] = waits;
    assert.ok(ms > 0);
    resume();
  }
  await settle();
  assert.equal(new Set(reads).size, 1);
  assert.deepEqual(posted, [{ type: "home:desk-scene", scene: { turn: 1 } }]);
  await relay.tell({ turn: 2, told: [] });
  await settle();
  assert.match(reads.at(-1), /after=7/);
  relay.hide();
  await settle();
  assert.equal(waits.size, 0);
  assert.equal(reads.length, 5);
});

test("the relay passes scenes on once and gives every turn the name of its page", async () => {
  const asked = [];
  const posted = [];
  const reads = [];
  const relay = createDeskRelay({
    fetch: (url, init) => {
      asked.push({ url: new URL(url, "http://home"), init });
      if (init.method === "POST") return Promise.resolve(answer(204));
      return new Promise((resolve) => reads.push(resolve));
    },
    token: () => "home-session", post: (message) => posted.push(message), ended: () => assert.fail("it runs"),
    timers: { setTimeout, clearTimeout },
  });
  assert.deepEqual(await relay.tell({ turn: 1, told: [] }), { ok: false, again: false }, "no view yet");
  const read = () => asked.filter(({ init }) => init.method !== "POST").map(({ url }) => url.searchParams.get("after"));
  relay.show("home-desk-1");
  await settle();
  assert.deepEqual(read(), [], "a view that heard nothing owes nothing");
  assert.deepEqual(await relay.tell({ turn: 1, told: ["x"] }), { ok: true, again: false });
  await settle();
  // The scene may take longer than one read.
  reads.shift()(answer(204));
  await settle();
  reads.shift()(answer(200, { turn: 1 }, "7"));
  await settle();
  assert.deepEqual(posted, [{ type: "home:desk-scene", scene: { turn: 1 } }]);
  assert.deepEqual([read(), reads.length], [["0", "0"], 0], "then it is left alone");
  assert.ok(asked.every(({ init }) => init.headers["x-elastos-home-token"] === "home-session"));
  const told = JSON.parse(asked.find(({ init }) => init.method === "POST").init.body).home_desk;
  assert.deepEqual([told.turn, told.told, told.page], [1, ["x"], asked.at(-1).url.searchParams.get("page")]);
  await relay.tell({ turn: 2, told: [] });
  await settle();
  assert.equal(read().at(-1), "7");
  relay.hide();
  reads.shift()(answer(200, { turn: 2 }, "8"));
  await settle();
  assert.equal(posted.length, 1, "a scene that comes after the end is not shown");
  // Another start has another name, so an old desktop is never taken for it.
  relay.show("home-desk-1");
  await relay.tell({ turn: 1, told: [] });
  assert.notEqual(asked.at(-1).url.searchParams.get("page"), told.page);
  relay.hide();
});

function desk(over = {}) {
  const calls = { launched: [], posted: [], failed: [], asked: [] };
  const views = [];
  const host = createHomeDesk({
    launch: async (target, query) => {
      calls.launched.push([target, query]);
      if (target === HOME_DESK_SHELL_ID) {
        await over.starting?.();
        return { attach_kind: "component", launch_status: "launched", capsule_id: `view-${calls.launched.length}`, ...over.view };
      }
      return { target, attach_kind: "iframe", route: "/apps/other/" };
    },
    desktop: () => { calls.places = (calls.places || 0) + 1; return { target: "home-gui", attach_kind: "iframe", route: deskRoute("http://home", "t") }; },
    fetch: (url, init) => new Promise((resolve) => views.push({ url, init, resolve })),
    token: () => "home-session", post: (message) => { calls.posted.push(message); return true; },
    read: over.read || (async (app) => { calls.asked.push(["read", app]); return { nodes: [1] }; }),
    press: over.press || (async (body, running) => { calls.asked.push(["press", body.app, running]); return { ok: true, status: 204, text: "" }; }),
    send: async (kind, body) => { calls.asked.push([kind, body.app]); return {}; },
    copy: over.copy || (async (text) => { calls.asked.push(["copy", text]); }),
    choose: (choice) => { calls.choice = choice; },
    failed: (error) => calls.failed.push(error.message),
    timers: { setTimeout: (run) => { setImmediate(run); return 0; }, clearTimeout() {} },
    now: () => over.now?.() ?? 0,
    document: over.document,
  });
  return { host, calls, views };
}

test("the Desktop is a part of Home's page with a view behind it, and without the view it is nothing", async () => {
  globalThis.location = { href: "http://home/apps/home/" };
  const { host, calls } = desk();
  const launched = await host.launch({ shell_mode: "root" });
  assert.deepEqual([calls.launched.map(([target]) => target), calls.places], [["home-desk"], 1]);
  assert.equal(launched.route, "/home/desktop?home_origin=http%3A%2F%2Fhome#home_token=t");
  host.hide();
  assert.equal(launched.shown(), false, "it was left before it was there");
  const refused = desk({ view: { launch_status: "failed", launch_detail: "no" } });
  await assert.rejects(refused.host.launch({}), /no/);
  assert.equal(refused.calls.places, undefined, "without a view nothing is drawn");
});

test("a view that ends is started again once, and then the person is told", async () => {
  globalThis.location = { href: "http://home/apps/home/" };
  const { host, calls, views } = desk();
  (await host.launch({})).shown();
  const end = async () => {
    for (let misses = 0; misses < 3; misses += 1) {
      await settle();
      views.at(-1).resolve(answer(404));
      await settle();
      await settle();
    }
    await settle();
  };
  await end();
  assert.deepEqual(calls.posted, [{ type: "home:desk-again" }]);
  assert.deepEqual(calls.failed, []);
  await end();
  assert.deepEqual(calls.failed, ["The view ended again"]);
  assert.equal(calls.launched.filter(([target]) => target === "home-desk").length, 2);
});

test("a turn that comes while the view is started again waits for its first one", async () => {
  globalThis.location = { href: "http://home/apps/home/" };
  let started = null;
  const over = {};
  const { host, calls, views } = desk(over);
  const tell = () => new Promise((resolve) => {
    host.message({ kind: "shell-frame", targetId: "home-gui" },
      { type: "home:desk-turn", requestId: "r1", homeToken: "t", turn: { turn: 7, told: [] } }, resolve);
  });
  const end = async () => {
    for (let misses = 0; misses < 3; misses += 1) {
      await settle();
      views.at(-1).resolve(answer(404));
      await settle();
      await settle();
    }
  };
  const waits = { ok: false, again: false, begins: true };
  const nobody = { ok: false, again: false };
  assert.deepEqual(await tell(), nobody, "nothing was started yet");
  (await host.launch({})).shown();
  over.starting = () => new Promise((resolve) => { started = resolve; });
  await end();
  assert.equal(typeof started, "function");
  assert.deepEqual([await tell(), await tell()], [waits, waits]);
  assert.deepEqual(calls.posted, []);
  started();
  await settle();
  assert.deepEqual(calls.posted, [{ type: "home:desk-again" }]);
  const before = views.length;
  void tell();
  await settle();
  assert.match(views.slice(before).map(({ url }) => url).join(), /app=view-2/, "the new view hears the next one");
  // It ends again at once and is not started a third time. Nothing waits then.
  views.splice(0, views.length, ...views.filter(({ url }) => url.includes("page=")));
  await end();
  assert.deepEqual(calls.failed, ["The view ended again"]);
  assert.deepEqual(await tell(), nobody);
  // A person who leaves in the middle of it takes the wait along.
  const left = desk(over);
  over.starting = undefined;
  (await left.host.launch({})).shown();
  over.starting = () => new Promise((resolve) => { started = resolve; });
  for (let misses = 0; misses < 3; misses += 1) {
    await settle();
    left.views.at(-1).resolve(answer(404));
    await settle();
    await settle();
  }
  left.host.hide();
  const said = await new Promise((resolve) => {
    left.host.message({ kind: "shell-frame", targetId: "home-gui" },
      { type: "home:desk-turn", requestId: "r1", homeToken: "t", turn: { turn: 7, told: [] } }, resolve);
  });
  assert.deepEqual(said, nobody);
  started();
  await settle();
  assert.deepEqual(left.calls.posted, []);
});

test("the page of the desktop reaches only the screens of its own windows", async () => {
  const { host, calls } = desk();
  const page = { kind: "shell-frame", targetId: "home-gui" };
  const ask = (context, data) => new Promise((resolve) => {
    assert.equal(host.message(context, { requestId: "r1", homeToken: "t", ...data }, (result, error) =>
      resolve(error ? `refused: ${error.message}` : result)), true);
  });
  const read = (app) => ({ type: "home:frame-call", kind: "read", body: { app } });
  assert.equal((await ask(page, read("documents"))).status, 403);
  host.opened({ capsule_id: "documents", opening: "documents-2" });
  assert.deepEqual(await ask(page, read("documents-2")), { ok: true, body: { nodes: [1] } });
  assert.equal((await ask(page, read("documents"))).ok, false);
  assert.match(await ask({ kind: "app-frame", targetId: "library" }, read("documents-2")), /refused/);
  assert.match(await ask(page, { ...read("documents-2"), more: 1 }), /refused/);
  assert.equal((await ask(page, { type: "home:frame-call", kind: "launch", body: { app: "documents-2" } })).status, 400);
  assert.deepEqual(await ask(page, { type: "home:desk-turn", turn: { turn: 1, told: [] } }), { ok: false, again: false });
  assert.match(await ask(page, { type: "home:desk-turn", turn: { turn: 1, told: [], page: "x" } }), /refused/,
    "the name of the page is Home's");
  assert.equal(host.message(page, { type: "home:launch-target" }, () => assert.fail("not this file's")), false);
  host.hide();
  assert.equal((await ask(page, read("documents-2"))).status, 403, "after a lock nothing is left");
  assert.deepEqual(calls.asked, [["read", "documents-2"]]);
});

test("an app in a window keeps its name, and the apps on the screen take turns with their questions", async () => {
  let at = 0;
  const { host, calls } = desk({ now: () => at, read: async () => ({ revision: 1, nodes: [{ kind: "button", action: "view.contacts" }, { kind: "code", text: "did:key:zAnn" }] }) });
  const page = { kind: "shell-frame", targetId: "home-gui" };
  const ask = (kind, body) => new Promise((resolve) => {
    host.message(page, { type: "home:frame-call", requestId: "r1", homeToken: "t", kind, body }, resolve);
  });
  host.opened({ target: "people", title: "People", capsule_id: "people", opening: "component-1" });
  host.opened({ target: "notes", title: "Notes", capsule_id: "notes", opening: "component-2" });
  await ask("press", { app: "component-1", revision: 1, action: "open.inbox" });
  assert.deepEqual(calls.asked.at(-1), ["press", "people", "component-1"]);
  assert.equal(host.asked(false), "", "nobody has seen a screen yet");
  await ask("read", { app: "component-1" });
  // The same run hears where to go: Home still knows what stands in its window.
  host.opened({ target: "people", title: "People", capsule_id: "people", opening: "component-1" });
  assert.equal((await ask("copy-id", { app: "component-1", text: "did:key:zOther" })).ok, true);
  assert.deepEqual(calls.asked.at(-1), ["copy", "did:key:zAnn"], "Home copies what stands there");
  assert.equal((await ask("copy-invite", { app: "component-1", text: "Come in\ndid:key:zOther" })).ok, false, "and nothing else");
  assert.equal(host.asked(false), "component-1");
  await ask("read", { app: "component-2" });
  assert.equal((await ask("copy-id", { app: "component-2" })).ok, false, "only People hands out an ID");
  assert.equal(host.asked(false), "component-1", "one look asks one app");
  at += 2_000;
  assert.equal(host.asked(true), "component-1", "its question is still open");
  assert.equal(host.asked(false), "component-2");
  at += 60_000;
  assert.equal(host.asked(true), "", "a window that nobody sees asks nothing");
  await ask("choose", { app: "component-1", action: "photo" });
  assert.equal(calls.choice.app, "People");
  host.hide();
  await assert.rejects(calls.choice.ask({ kind: "selected", uri: "x" }), "after a lock nothing is given away");
});

test("the desktop of a hidden page is left alone, and an app that is due is asked first", async () => {
  globalThis.location = { href: "http://home/apps/home/" };
  const heard = [];
  const document = { hidden: true, addEventListener: (type, run) => heard.push(run) };
  const { host, views } = desk({ document });
  (await host.launch({})).shown();
  for (let look = 0; look < 5; look += 1) await settle();
  assert.equal(views.length, 0);
  document.hidden = false;
  for (const run of heard) run();
  await settle();
  assert.equal(views.length, 1);
  const page = { kind: "shell-frame", targetId: "home-gui" };
  for (const id of ["one", "two"]) {
    host.opened({ capsule_id: id, opening: id });
    await new Promise((resolve) => host.message(page, { type: "home:frame-call", requestId: "r1", homeToken: "t",
      kind: "read", body: { app: id } }, resolve));
  }
  assert.equal(host.asked(false, (id) => id === "two"), "two");
  assert.equal(host.asked(false), "two", "it stays while it is looked at");
  assert.equal(host.asked(true, (id) => id === "one"), "two", "an open question holds its app");
  host.hide();

  let at = 0;
  const later = desk({ now: () => at }).host;
  for (const id of ["one", "two"]) {
    later.opened({ capsule_id: id, opening: id });
    await new Promise((resolve) => later.message(page, { type: "home:frame-call", requestId: "r1", homeToken: "t",
      kind: "read", body: { app: id } }, resolve));
  }
  assert.equal(later.asked(false, (id) => id === "two"), "two");
  at += 2_000;
  assert.equal(later.asked(false, (id) => id === "two"), "two");
  assert.equal(later.asked(false), "two", "the same app that is due again stays while it is looked at");
  later.hide();
});

test("a Home that is locked for a moment has the same desktop afterwards", async () => {
  const states = [423, 401, 200];
  const posted = [];
  const relay = createDeskRelay({
    fetch: async (_url, init) => (init.method === "POST" ? answer(423) : answer(states.shift() ?? 204, { turn: 1 }, "1")),
    token: () => "home-session", post: (message) => posted.push(message), ended: () => assert.fail("it runs"),
    timers: { setTimeout: (run) => setImmediate(run), clearTimeout: clearImmediate },
  });
  relay.show("home-desk-1");
  assert.deepEqual(await relay.tell({ turn: 1, told: [] }), { ok: false, again: true }, "the press is told again");
  for (let look = 0; look < 40 && !posted.length; look += 1) await settle();
  relay.hide();
  assert.equal(posted.length, 1);
});

/** `answer(query, launches)` gives what Home says to a launch, if not the usual, and
    `saved` whether an app saved what it had before it ended. */
async function deskContents(answer = () => undefined, saved = undefined, { home, ...others } = {}) {
  const { createContents } = await import("../capsules/home/browser/gui/desk/contents.js");
  const launches = [], closed = [], told = [], unused = [], signIns = [];
  const starts = createStarts({ summary: () => SUMMARY });
  const contents = createContents({
    home: {
      draws: () => true, placesChanged() {}, titleOf: appName,
      screenClosed: (...args) => { closed.push(args); return saved; }, launchUnused: (token) => unused.push(token), unlock: () => signIns.push(1), ...home,
    },
    homeOrigin: "https://home.test",
    starts,
    log: { error() {} },
    tell: (events) => told.push(...events),
    doc: { createElement: () => ({
      dataset: {}, setAttribute() {}, replaceChildren() {}, append() {}, classList: { add() {} }, loads: [],
      addEventListener(type, heard) { if (type === "load") this.loads.push(heard); },
    }) },
    view: { setTimeout() {}, clearTimeout() {} },
    launch: async (target, query) => {
      launches.push({ target, query });
      return await answer(query, launches) ?? drawnApp(target, "r1", "test");
    },
    ...others,
  });
  return { contents, starts, launches, closed, told, unused, signIns };
}

test("an app whose frame is put to another place goes on with its run and a launch that Home knows", async () => {
  // Safari loads such a frame anew, and Home takes nothing from the new page with the old launch.
  const { contents, launches, closed } = await deskContents((query, { length }) => drawnApp("inbox", "r1", `t${length}`));
  contents.sync({ windows: [], rails: [{ id: "inbox", kind: "side", app: "inbox", shown: true }] });
  await settle();
  const entry = contents.get("inbox");
  const order = [];
  // Its first place: nothing was there that could go.
  contents.moves("inbox", () => order.push(launches.length));
  await settle();
  assert.equal(launches.length, 1);
  entry.body.isConnected = true;
  contents.moves("inbox", () => order.push(entry.frame));
  await settle();
  assert.deepEqual(order, [1, null], "the old page is gone before");
  assert.deepEqual(launches.slice(1), [{ target: "inbox", query: { run: "r1" } }]);
  assert.match(entry.route, /home_token=t2$/);
  assert.deepEqual(closed, []);
});

test("a window that Home refused opens anew with what is asked of it next", async () => {
  let refused = true;
  const { contents, starts, launches, told } = await deskContents(() => {
    if (refused) throw Object.assign(new Error("Request failed: 502"), { status: 502 });
  });
  contents.sync({ windows: [{ id: "w1", app: "chat-room", start: "nothing" }], rails: [] });
  await settle();
  assert.deepEqual(told.at(-1).content.now.refused, { words: "The app did not start. Try again.", again: true });
  refused = false;
  assert.equal(await contents.show("w1", { ticket: starts.ticket({ conversation_id: "ann" }) }), true);
  await settle();
  assert.deepEqual(launches.map(({ query }) => query), [{}, { conversation_id: "ann" }]);
  assert.ok(contents.get("w1").frame);
});

test("an app that opens while the view starts again has its window afterwards", async () => {
  const { waiting, answer } = later();
  const { contents, launches, closed } = await deskContents(answer);
  contents.sync({ windows: [{ id: "w1", app: "library", start: "nothing" }], rails: [] });
  const [{ name }] = contents.forgotten();
  waiting[0](drawnApp("library", "r1", "test"));
  await settle();
  contents.sync({ windows: [{ id: "n1", app: "library", start: { kept: name } }], rails: [] });
  await settle();
  assert.deepEqual([launches.length, closed, contents.get("n1").run], [1, [], "r1"]);
});

const drawnApp = (target, run, token) => ({ target, attach_kind: "iframe",
  route: `/home/screen?app=${target}&run=${run}#home_token=${token}` });
/** Answers of Home that come when the test says so. */
function later() {
  const waiting = [];
  return { waiting, answer: () => new Promise((resolve) => waiting.push(resolve)) };
}

test("an app that opens after its window has gone does not run on unseen", async () => {
  const { waiting, answer } = later();
  const { contents, closed, unused } = await deskContents(answer);
  const one = { id: "w1", app: "library", start: "nothing" };
  contents.sync({ windows: [one], rails: [] });
  contents.sync({ windows: [], rails: [] });
  waiting[0](drawnApp("library", "r1", "late"));
  await settle();
  assert.deepEqual(closed, [["late", 0]], "nobody sees it, so it ends");
  // Closed and opened again at once: Home may give the same run to both.
  contents.sync({ windows: [{ ...one, id: "w2" }], rails: [] });
  contents.sync({ windows: [{ ...one, id: "w3" }], rails: [] });
  waiting[1](drawnApp("library", "r2", "first"));
  await settle();
  waiting[2](drawnApp("library", "r2", "second"));
  await settle();
  assert.equal(closed.length, 1, "the window that is there shows this run");
  assert.deepEqual(unused, ["first"]);
});

test("a late small screen can make room without taking a question or another window with it", async () => {
  const reads = [];
  const { host } = desk({ read: async (app, _signal, _after, watch, front) => {
    reads.push([app, watch, front]);
    return { revision: 1, nodes: [] };
  } });
  const { createScreens, doc, view } = await desktopScreen();
  const screens = createScreens({ doc, view, ask: (kind, body) => callWindow(host, kind, body) });
  const { waiting, answer } = later();
  const { contents, closed } = await deskContents(answer, true, { screens, home: { draws: () => false } });
  const open = (id) => contents.sync({ windows: [{ id, app: "people", start: "nothing" }], rails: [] });
  const result = (opening) => {
    const launched = { target: "people", attach_kind: "component", capsule_id: "people", opening };
    host.opened(launched);
    return launched;
  };
  open("w1");
  await contents.close("w1");
  waiting[0](result("people-1"));
  await settle();
  assert.deepEqual(reads, [["people-1", true, false]]);
  assert.equal(host.asked(false), "");
  assert.equal((await callWindow(host, "read", { app: "people-1" })).status, 403);
  assert.deepEqual(closed, []);

  open("w2");
  contents.forgotten();
  contents.sync({ windows: [], rails: [] });
  waiting[1](result("people-2"));
  result("people-2"); // Another window joined before the first reply reached the desktop.
  await settle();
  assert.equal(reads.length, 1);
  assert.equal((await callWindow(host, "read", { app: "people-2" })).ok, true);
  assert.equal(host.asked(false), "people-2");
});

test("what is asked of an open app comes one after the other, and waits until the app is there", async () => {
  const { waiting, answer } = later();
  const { contents, starts, launches, closed } = await deskContents(answer);
  const ask = (chat) => contents.show("w1", { ticket: starts.ticket({ conversation_id: chat }) });
  contents.sync({ windows: [{ id: "w1", app: "chat-room", start: "nothing" }], rails: [] });
  const answers = [ask("ann"), ask("bob")];
  await settle();
  assert.equal(launches.length, 1, "the app is still opening");
  waiting[0](drawnApp("chat-room", "r1", "test"));
  await settle();
  assert.deepEqual(launches.slice(1).map(({ query }) => query), [{ conversation_id: "ann", open_run: "r1" }]);
  waiting[1](drawnApp("chat-room", "r1", "a"));
  await settle();
  assert.deepEqual(launches.at(-1).query, { conversation_id: "bob", open_run: "r1" });
  // The window goes while the app hears it, and Home had to start another run for that.
  contents.sync({ windows: [], rails: [] });
  waiting[2](drawnApp("chat-room", "r2", "b"));
  assert.deepEqual(await Promise.all(answers), [true, false]);
  await settle();
  assert.deepEqual(closed, [["test", 0], ["b", 0]]);
});

test("a page that still loads hears afterwards what was asked of it", async () => {
  const { contents, starts, told } = await deskContents(() => ({ target: "chat-room", attach_kind: "iframe", route: "/apps/chat-room/#home_token=test" }));
  contents.sync({ windows: [{ id: "w1", app: "chat-room", start: "nothing" }], rails: [] });
  await settle();
  const entry = contents.get("w1");
  const heard = [];
  entry.frame.contentWindow = { postMessage: (message) => heard.push(message) };
  assert.equal(await contents.show("w1", { ticket: starts.ticket({ conversation_id: "ann" }) }), true);
  assert.deepEqual([heard, entry.waiting.map(({ type }) => type)], [[], ["elastos.chat.navigate/v1"]]);
  entry.loaded = true;
  await contents.show("w1", { ticket: starts.ticket({ conversation_id: "bob" }) });
  assert.deepEqual(heard.map(({ query }) => query), [{ conversation_id: "bob" }]);
  assert.ok(told.length > 0);
});

test("the page of the Assistant shows its room as long as the desktop does", async () => {
  const { contents } = await deskContents(() => ({ target: "assistant", attach_kind: "iframe", route: "/apps/assistant/#home_token=test" }));
  const room = (shown) => contents.sync({ windows: [], rails: [{ id: "room", kind: "room", app: "assistant", shown }] });
  room(true);
  await settle();
  const { frame } = contents.get("room");
  const heard = [];
  frame.contentWindow = { postMessage: (message) => { if (message.type.startsWith("home-agent:")) heard.push([message.type, message.on]); } };
  const up = [["home-agent:open", undefined], ["home-agent:shelf-handover", true]];
  // Its page has loaded now, and each time that it loads again.
  for (const load of frame.loads) load();
  assert.deepEqual(heard.splice(0), up);
  room(true);
  assert.deepEqual(heard, [], "once is enough");
  room(false);
  assert.deepEqual(heard.splice(0), [["home-agent:close", undefined]]);
  room(true);
  assert.deepEqual(heard.splice(0), up);
  for (const load of frame.loads) load();
  assert.deepEqual(heard, up);
});

test("a changed part of Home is named, and a new sign-in is asked for only when it helps", async () => {
  const sentence = "A part of Home was changed or is damaged: library. Close Home, then start it again. Home puts this part back by itself.";
  const refused = (body) => () => {
    throw Object.assign(new Error(`Request failed: 403 Forbidden ${JSON.stringify(body)}`), { status: 403 });
  };
  const opened = async (body) => {
    const { contents, told, signIns } = await deskContents(refused(body));
    contents.sync({ windows: [{ id: "w1", app: "library", start: "nothing" }], rails: [] });
    await settle();
    return [told.at(-1).content.now.refused.words, signIns.length];
  };
  assert.deepEqual(await opened({ code: "capsule_admission_refused", error: "bundle_cid_mismatch: private", message: sentence }), [sentence, 0]);
  const [words, signIns] = await opened({ error: "The sign-in ended." });
  assert.deepEqual([words, signIns], ["The sign-in ended.", 1]);
});

test("an app that Home refuses says why in its window, and only an ended sign-in asks for a new one", async () => {
  // As home-shell-host.js and desk/page.js hand a refusal on: the status, and one text with the answer at its end.
  const refused = (status, answer) => async () => {
    throw Object.assign(new Error(`request failed: ${status} Forbidden ${JSON.stringify(answer)}`), { status });
  };
  for (const [status, answer, words, asked] of [
    [403, { code: "no_screen", error: "This app has no screen." }, "This app has no screen.", 0],
    [403, { code: "capsule_admission_refused", error: "private detail", message: "A part of Home was changed." }, "A part of Home was changed.", 0],
    [403, { code: "capsule_admission_refused", error: "private detail" }, "Runtime refused to open this app.", 0],
    [403, { error: "home_page_only" }, null, 1],
    [401, { error: "signed out" }, null, 1],
  ]) {
    let unlocks = 0;
    const { contents, told } = await deskContents(undefined, undefined, { home: { unlock: () => { unlocks += 1; } }, launch: refused(status, answer) });
    contents.sync({ windows: [{ id: "w1", app: "wallet", start: "nothing" }], rails: [] });
    for (let n = 0; n < 5; n += 1) await settle();
    assert.equal(unlocks, asked, JSON.stringify(answer));
    const said = told.map(({ content }) => content.now.refused).find(Boolean);
    if (words) assert.equal(said.words, words);
  }
});

test("opening the Wallet rail as a window keeps the running screen until the window closes", async () => {
  const { contents, launches, closed } = await deskContents();
  contents.sync({ windows: [], rails: [{ id: "wallet", kind: "side", app: "wallet", shown: true }] });
  await settle();
  const frame = contents.get("wallet").frame;
  contents.sync({ windows: [{ id: "w1", app: "wallet", start: "nothing" }], rails: [] });
  await settle();
  assert.deepEqual(closed, []);
  assert.equal(launches.length, 1);
  assert.equal(contents.get("w1").frame, frame);
  assert.equal(contents.get("w1").beside, false);
  assert.deepEqual(contents.kept("w1"), { run: "r1" });
  contents.sync({ windows: [], rails: [] });
  assert.deepEqual(closed, [["test", 0]]);
});

test("a Wallet link moves the rail and delivers the item once to the same run", async () => {
  const { contents, starts, launches, closed } = await deskContents();
  contents.sync({ windows: [], rails: [{ id: "wallet", kind: "side", app: "wallet", shown: true }] });
  await settle();
  const frame = contents.get("wallet").frame;
  const item = { wallet_entry: "entry-7" };
  const scene = { windows: [{ id: "w1", app: "wallet", start: { ticket: starts.ticket(item) } }], rails: [] };
  contents.sync(scene);
  contents.sync(scene);
  await settle();
  assert.deepEqual(closed, []);
  assert.equal(contents.get("w1").frame, frame);
  assert.deepEqual(launches, [
    { target: "wallet", query: {} },
    { target: "wallet", query: { open_run: "r1", start: JSON.stringify(item) } },
  ]);
  contents.sync({ windows: [], rails: [] });
  assert.deepEqual(closed, [["test", 0]]);
});

test("reopening the Wallet rail tells the sealed screen to refresh Wallet records", async () => {
  const { contents } = await deskContents();
  contents.sync({ windows: [], rails: [{ id: "wallet", kind: "side", app: "wallet", shown: false }] });
  await settle();
  const entry = contents.get("wallet");
  const source = readFileSync(new URL("../capsules/home/browser/gui/screen/window.js", import.meta.url), "utf8");
  const updates = [];
  const openWindow = vm.runInNewContext(source.replace(/^import .*$/gm, "").replace("export function", "function") + "\nopenWindow", {
    URLSearchParams, document: {}, crypto: { randomUUID: () => "u" },
    mountScreen: () => ({ mount() {}, setActive() {}, setVisible() {}, update: (data) => updates.push(data) }),
  });
  const own = openWindow(new URL(entry.frame.src), { embedded: true, sends() {}, tells() {} });
  entry.loaded = true;
  entry.frame.contentWindow = { postMessage: (data) => own.fromDesktop(data) };
  assert.equal(contents.rail("wallet", "refresh"), true);
  assert.deepEqual(structuredClone(updates), [{ events: [{ scope: "wallet" }] }]);
});

test("the restarted view takes back visible and hidden rails with their drafts", async () => {
  const { contents, launches, closed } = await deskContents();
  const rails = [
    { id: "wallet", app: "wallet", shown: false, kind: "side" },
    { id: "inbox", app: "inbox", shown: false, kind: "side" },
    { id: "room", app: "assistant", shown: true, kind: "room" },
  ];
  contents.sync({ windows: [], rails });
  await settle();
  const frames = rails.map(({ id }) => contents.get(id).frame);
  const page = readFileSync(new URL("../capsules/home/browser/gui/desk/mount.js", import.meta.url), "utf8");
  const restart = page.match(/function beginAgain\(\) \{[\s\S]*?^  }/m)[0];
  const restored = [];
  vm.runInNewContext(restart + "\nbeginAgain()", {
    lastSession: null, contents, begin() {}, tell: (events) => restored.push(...events),
  });
  assert.deepEqual(restored.map(({ content }) => [content.id, content.now.beside]),
    [["wallet", false], ["inbox", false], ["room", true]]);
  contents.sync({ windows: [], rails });
  await settle();
  assert.deepEqual(closed, []);
  assert.equal(launches.length, 3);
  rails.forEach(({ id }, index) => assert.equal(contents.get(id).frame, frames[index]));
});

test("the person works in one window, also when the place they left was taken away", () => {
  // Some browsers say nothing when the element with the keyboard goes, and others say that nobody has it.
  const page = { activeElement: null, body: {}, hasFocus: () => true };
  const node = () => {
    const hears = {}, around = { front: true, classList: { contains: () => around.front } };
    return { dataset: {}, hears, around, closest: () => around, addEventListener: (type, heard) => { (hears[type] ||= []).push(heard); },
      contains: (other) => other?.of === hears };
  };
  const works = [], ports = [];
  let asks = false;
  const context = {
    SHELL_LAYOUT_MESSAGE: "elastos:shell-layout",
    window: { addEventListener() {} }, document: { ...page, createElement: node }, URL, Object, MessageChannel: class {
      port1 = { postMessage() {} };
      port2 = { postMessage() {}, close() {} };
      constructor() { ports.push(this.port2); }
    }, performance, queueMicrotask() {},
    openWindow: (url) => ({ fromHome() {}, fromDesktop() {}, screen: { mount() {}, setActive: (on) => { works[url.searchParams.get("app")] = on; } } }),
    writes: () => false,
  };
  const source = readFileSync(new URL("../capsules/home/browser/gui/desk/screen-here.js", import.meta.url), "utf8");
  vm.runInNewContext(source.replace(/^import .*$/gm, "").replace(/^export /gm, "") + "\nglobalThis.made = { createDrawing, createScreenFrame };", context);
  let presses = () => {};
  const drawing = context.made.createDrawing({ asks: () => asks, life: { ends: () => () => {}, listen(target, type, heard) {
    if (type === "pointerdown") presses = (...path) => heard({ composedPath: () => path });
  } } });
  const [first, second] = ["wallet", "inbox"].map((app) => {
    const frame = context.made.createScreenFrame(drawing);
    frame.src = `https://home.test/home/screen?app=${app}`;
    return frame;
  });
  const comesTo = (frame) => {
    context.document.activeElement = { of: frame.hears, matches: () => false };
    for (const heard of frame.hears.focusin) heard();
  };
  comesTo(first);
  assert.deepEqual({ ...works }, { wallet: true, inbox: false });
  comesTo(second);
  assert.deepEqual({ ...works }, { wallet: false, inbox: true });
  // The button that they pressed goes. They are still here, until they press somewhere else.
  const goes = (frame, relatedTarget) => { for (const heard of frame.hears.focusout) heard({ relatedTarget }); };
  context.document.activeElement = context.document.body;
  goes(second, null);
  presses({}, second);
  assert.deepEqual({ ...works }, { wallet: false, inbox: true });
  // Safari can go on naming the button of a box that has closed.
  context.document.activeElement = { matches: (where) => where.includes("dialog:not([open])") };
  goes(second, null);
  assert.deepEqual({ ...works }, { wallet: false, inbox: true }, "nobody has the keyboard in a closed box");
  context.document.activeElement = context.document.body;
  asks = true;
  presses({});
  assert.deepEqual({ ...works }, { wallet: false, inbox: true }, "a press on Home's own question leads nowhere else");
  asks = false;
  presses({});
  assert.deepEqual({ ...works }, { wallet: false, inbox: false });
  goes(second, null);
  assert.deepEqual({ ...works }, { wallet: false, inbox: false }, "nobody comes back by themselves");
  // What takes the keyboard elsewhere ends it as well.
  comesTo(first);
  goes(first, {});
  assert.deepEqual({ ...works }, { wallet: false, inbox: false });
  // Home's question had the keyboard, and when it is over nobody has it. The person is in their window again, unless
  // another one has come in front meanwhile.
  const hears = (at, layout) => ports[at].onmessage({ data: { to: { type: "elastos:shell-layout", layout } } });
  // The other one can lie over all of it, or beside it.
  for (const [front, visible] of [[true, true], [false, true], [false, false]]) {
    first.around.front = true;
    comesTo(first);
    asks = true;
    context.document.activeElement = { matches: () => false };
    goes(first, {});
    hears(0, { visible: false, front: false });
    asks = false;
    context.document.activeElement = context.document.body;
    first.around.front = front;
    hears(0, { visible, front });
    assert.deepEqual({ ...works }, { wallet: front, inbox: false }, `front: ${front}, seen: ${visible}`);
  }
  first.around.front = true;
  hears(0, { visible: true, front: true });
  assert.equal(works.wallet, false, "nobody comes back by themselves");
});

test("the page of System takes no launch of the app, and the app none of the page", async () => {
  const { contents } = await deskContents();
  const app = (run) => ({ target: "system", attach_kind: "iframe",
    route: `https://home.test/home/screen?app=system&run=r1#home_token=${run}` });
  const page = (run) => ({ target: "system", attach_kind: "iframe", route: `https://home.test/apps/system/#home_token=${run}` });
  contents.sync({ windows: [{ id: "w1", app: "system", start: "nothing" }], rails: [] });
  await settle();
  const entry = contents.get("w1");
  entry.frame.contentWindow = {};
  assert.equal(contents.renew("test", app("new"), false), true);
  assert.equal(contents.renew("test", page("new"), false), false);
  entry.route = page("test").route;
  assert.equal(contents.renew("test", page("new"), false), true);
  assert.equal(contents.renew("test", app("new"), false), false, "its answer would have ended the page's own right");
});

test("New Desktop opens System in the chosen language from the first draw", async (t) => {
  const { contents, launches } = await deskContents();
  const before = elastosWords.language();
  t.after(() => elastosWords.set(before));
  elastosWords.set("de");
  contents.sync({ windows: [{ id: "w1", app: "system", start: "nothing" }], rails: [] });
  await settle();
  const url = new URL(contents.get("w1").frame.src);
  assert.equal(url.searchParams.get("elastos_language"), "de");
  assert.equal(url.hash, "#home_token=test");
  assert.equal(url.pathname, "/home/screen");
  assert.equal(url.searchParams.get("app"), "system");
  assert.deepEqual(launches, [{ target: "system", query: {} }]);
});

test("New Desktop takes Browser and Chat questions to the matching Inbox entry", async () => {
  const { createQuestions } = await import("../capsules/home/browser/gui/desk/questions.js");
  const opened = [];
  const entries = { b: { app: "browser", body: {} }, c: { app: "chat-room", body: {} }, d: { app: "chat-room", body: {} } };
  const questions = createQuestions({
    // The Inbox that a release brings has no page.
    inboxHasPage: () => false, launch: () => assert.fail("no page is asked for"),
    openInbox: (request) => opened.push(["inbox", request]),
    doc: {}, view: { addEventListener() {} },
  });
  const run = async (message) => Boolean(entries[message.homeToken]) && questions.inWindow(entries[message.homeToken], message);
  const ask = { type: "home:gui-command", command: "ask-in-window", question: "browser",
    homeToken: "b", site: "example.com", place: null };
  assert.equal(await run(ask), true);
  const join = { ...ask, question: "community", site: "", homeToken: "c" };
  assert.equal(await run({ ...join, place: { left: 0, top: 10, width: 380, height: 500 } }), true);
  await run(join); // Chat left the room.
  await run({ ...ask, homeToken: "closed" });
  await run({ ...ask, homeToken: "c" });
  assert.deepEqual(opened, [["inbox", "browser-internet:permission"], ["inbox", "community-presence:permission"]]);

  const place = { left: 0, top: 10, width: 640, height: 500 };
  await run({ ...join, place });
  assert.equal(opened.length, 3, "entering again opens Inbox");
  await run({ ...join, place: { ...place, height: 540 } });
  const narrower = { ...place, width: 420, height: 540 };
  await run({ ...join, place: narrower });
  assert.equal(opened.length, 3, "changes to Chat height and width do not reopen Inbox");
  await run({ ...join, place: { ...narrower } });
  assert.equal(opened.length, 4, "Join repeats the current bounds to open Inbox again");
  await run({ ...join, homeToken: "d", place });
  assert.equal(opened.length, 5, "another Chat window has its own request");
});

test("Welcome waits for the System page to open before asking it to save", async () => {
  const opening = Promise.withResolvers();
  const sent = [];
  const source = { postMessage: (data) => sent.push(data) };
  let receive;
  const { contents } = await deskContents(undefined, undefined, {
    doc: { createElement: () => Object.assign(new EventTarget(), {
      dataset: {}, classList: { add() {} }, setAttribute() {}, replaceChildren() {}, append() {},
      contentWindow: source,
    }) },
    view: {
      setTimeout() {}, clearTimeout() {}, performance,
      addEventListener(type, fn) { if (type === "message") receive = fn; },
      removeEventListener() {},
    },
    uuid: () => "request",
    launch(target, query) {
      assert.equal(target, "system");
      assert.equal(query.settings, "security");
      return opening.promise;
    },
  });
  contents.sync({ windows: [{ id: "w1", app: "system", start: { settings: "security" } }], rails: [] });
  const saving = contents.saveRecoveryKit("w1");
  await settle();
  assert.deepEqual(sent, []);
  opening.resolve({ target: "system", attach_kind: "iframe", route: "/apps/system/#home_token=page" });
  await settle();
  receive({ source, origin: "null", data: { type: "home:app-ready", homeToken: "page", documentNonce: "doc" } });
  assert.deepEqual(sent, []);
  contents.get("w1").frame.dispatchEvent(new Event("load"));
  await settle();
  const request = sent.find(data => data.type === "elastos.system.window-ready.request/v1");
  assert.ok(request);
  const reply = { homeToken: request.homeToken, requestId: request.requestId, documentNonce: "doc" };
  receive({ source, origin: "null", data: { ...reply, type: "elastos.system.window-ready.result/v1" } });
  assert.equal(sent.at(-1).action, "save");
  const fresh = { target: "system", attach_kind: "iframe", route: "/apps/system/#home_token=fresh" };
  assert.equal(contents.renew("page", fresh, false), false, "the answer still belongs to the open request");
  receive({ source, origin: "null", data: { ...reply, type: "elastos.system.window.result/v1", ok: true } });
  assert.equal(await saving, true);
});

for (const app of ["system", "inbox"]) {
  test(`New Desktop renews the open ${app} page in place`, async () => {
    const { contents, starts } = await deskContents();
    const page = token => ({ target: app, attach_kind: "iframe", route: `/apps/${app}/#home_token=${token}` });
    const start = { ticket: starts.ticket({}, page("old")) };
    contents.sync({ windows: [{ id: "w1", app, start }], rails: [] });
    const { frame } = contents.get("w1");
    frame.contentWindow = {};
    const src = frame.src;
    const screen = { ...page("fresh"), route: `/home/screen?app=${app}&run=r#home_token=fresh` };
    assert.equal(contents.renew("old", screen, false), false);
    assert.equal(contents.renew("old", page("fresh"), false), true);
    assert.equal(frame.dataset.route, src);
    assert.equal(contents.renew("old", page("fresh"), true), true);
    assert.equal(contents.byToken("fresh").frame, frame);
    assert.equal(frame.src, src);
    assert.equal(contents.renew("old", page("later"), true), false);
  });
}

test("New Desktop says that Home's own page of System was closed", async () => {
  const { contents, starts, closed } = await deskContents();
  const page = (app) => ({ target: app, attach_kind: "iframe", route: `/apps/${app}/#home_token=${app}-page` });
  contents.sync({ windows: ["system", "inbox"].map((app) => ({ id: app, app, start: { ticket: starts.ticket({}, page(app)) } })), rails: [] });
  await settle();
  await contents.close("inbox");
  assert.deepEqual(closed, []);
  await contents.close("system");
  assert.deepEqual(closed, [["system-page", 0]]);
});

test("a Sharing fallback keeps This Home and explains where the page is", async () => {
  const { contents, starts, told } = await deskContents();
  const fallback = { target: "system", attach_kind: "iframe", route: "/apps/system/?settings=sharing" };
  const page = { id: "page", app: "system", start: { settings: { page: starts.ticket({ view: "page" }, fallback) } } };
  contents.sync({ windows: [page], rails: [] });
  await settle();
  const frame = contents.get("page").frame;
  assert.ok(frame);
  const ticket = starts.ticket({ view: "app", settings: "sharing" }, fallback);
  contents.sync({ windows: [page, { id: "app", app: "system", start: { ticket } }], rails: [] });
  await settle();
  assert.equal(contents.get("page").frame, frame);
  assert.equal(contents.get("app").frame, null);
  assert.deepEqual(told.at(-1).content.now.refused, { words: "This page is shown in another window.", again: false });
});

test("an app that did not start says so in the language of the moment", async (t) => {
  const { refusalOf } = await import("../capsules/home/browser/gui/desk/contents.js");
  const before = elastosWords.language();
  t.after(() => elastosWords.set(before));
  const why = () => refusalOf({ launchDetail: "access_not_held" }, "Notes").words;
  elastosWords.set("en");
  const english = why();
  elastosWords.set("de");
  assert.notEqual(why(), english);
  assert.match(why(), /Pass/);
});

test("the desktop explains each refusal of a paid app", async () => {
  const { refusalOf } = await import("../capsules/home/browser/gui/desk/contents.js");
  const gate = readFileSync(new URL("../elastos/crates/elastos-server/src/access_gate.rs", import.meta.url), "utf8");
  const names = [...new Set(gate.match(/"access_[a-z_]+"/g).map((name) => name.slice(1, -1)))];
  assert.ok(names.length >= 9, names.join());
  const unknown = refusalOf({ launchDetail: "access_that_nobody_knows" }, "Notes").words;
  assert.deepEqual(names.filter((name) => refusalOf({ launchDetail: name }, "Notes").words === unknown), []);
});

test("the launcher names the media apps and the game in each desktop language", (t) => {
  const before = elastosWords.language();
  t.after(() => elastosWords.set(before));
  const targets = [
    { target: "media-viewer", title: "Media Viewer", role: "viewer" },
    { target: "gba-emulator", title: "GBA Emulator", role: "viewer" },
    { target: "gba-nonogram", title: "Nonogram Advance", role: "content", target_kind: "object" },
  ];
  for (const [language, titles] of [
    ["en", ["Media Viewer", "GBA Emulator", "Nonogram Advance"]],
    ["de", ["Medienbetrachter", "GBA-Emulator", "Nonogram Advance"]],
  ]) {
    elastosWords.set(language);
    const { apps } = factsOf({ ...SUMMARY, targets });
    assert.deepEqual(apps.map(app => app.title), titles);
    assert.equal(apps[2].item, true);
  }
});

test("Home's own apps have a German name, and an app of somebody else keeps its own", (t) => {
  const before = elastosWords.language();
  t.after(() => elastosWords.set(before));
  elastosWords.set("de");
  const names = (targets) => factsOf({ ...SUMMARY, targets }).apps.map((app) => app.title);
  assert.deepEqual(names([
    { target: "library", title: "Library", role: "app" },
    { target: "marketplace", title: "My own shop", role: "app" },
    { target: "notes", title: "Library", role: "app" },
    { target: "nameless", role: "app" },
  ]), ["Bibliothek", "My own shop", "Library", "nameless"]);
});

test("desktop menus speak German while app and file names stay as given", async (t) => {
  const { deskLabel } = await import("../capsules/home/browser/gui/desk/paint.js");
  const before = elastosWords.language();
  t.after(() => elastosWords.set(before));
  elastosWords.set("de");
  assert.equal(deskLabel("bar.menu.1", "Window"), "Fenster");
  assert.equal(deskLabel("app-menu", "Window"), "Fenster");
  assert.equal(deskLabel("menu.1.0", "Left Half"), "Linke Hälfte");
  assert.equal(deskLabel("menu.1.1", "Right Half"), "Rechte Hälfte");
  // The view marks every name, so that one like a word of Home stays as it is.
  assert.equal(deskLabel("found.app:x", "\u2068Window\u2069"), "Window");
  assert.equal(deskLabel("app.other", "\u2068File\u2069"), "File");
  assert.equal(deskLabel("context.open", "Open \u2068File\u2069"), "File öffnen");
  assert.equal(deskLabel("menu.0.0.x", "A word of the app"), "A word of the app");
  assert.equal(deskLabel("home.lock", "Lock Screen"), "Bildschirm sperren");
});

test("the desktop clock shows an afternoon in German without losing twelve hours", () => {
  const paint = readFileSync(new URL("../capsules/home/browser/gui/desk/paint.js", import.meta.url), "utf8");
  const source = paint.match(/const clock = \(date\) => \{[\s\S]*?\n  };/)[0];
  const clock = vm.runInNewContext(source + "\nclock", { elastosWords: { locale: () => "de" } });
  const shown = clock(new Date(2026, 6, 1, 15, 8));
  assert.equal(shown.time, "15:08");
  assert.match(shown.day, /Juli/);
});

test("the calendar changes language on the same day", () => {
  const paint = readFileSync(new URL("../capsules/home/browser/gui/desk/paint.js", import.meta.url), "utf8");
  const source = paint.match(/function paintCalendar\(node\) \{[\s\S]*?\n  }/)[0];
  let locale = "en";
  const calendar = vm.runInNewContext(source + "\npaintCalendar", {
    elastosWords: { locale: () => locale },
    now: class extends Date { constructor(...args) { super(...(args.length ? args : [2026, 6, 1])); } },
    el: (_tag, _style, text) => ({ text, children: [], setAttribute(name, value) { this[name] = value; },
      append(...more) { this.children.push(...more); }, get childElementCount() { return this.children.length; } }),
    write: (node, text) => { node.textContent = text; },
  });
  let rows = [];
  const node = { dataset: {}, children: [{}, {}, { setAttribute() {}, replaceChildren(...more) { rows = more; } }] };
  calendar(node);
  assert.match(node.children[0].textContent, /July/);
  // A screen reader goes through it by weeks, and hears which day is today.
  assert.deepEqual([...new Set(rows.map((row) => `${row.role} ${row.children[0].role}`))], ["row columnheader", "row gridcell"]);
  assert.equal(rows[0].children[2]["aria-label"], "Wednesday");
  assert.deepEqual(rows.flatMap((row) => row.children).filter((cell) => cell["aria-current"]).map((cell) => cell.text), ["1"]);
  locale = "de";
  calendar(node);
  assert.match(node.children[0].textContent, /Juli/);
});

test("New Desktop keeps the People name apart from its opening, and a later ID opens People again", async () => {
  const { createContents } = await import("../capsules/home/browser/gui/desk/contents.js");
  const launches = [];
  const mounted = [];
  const starts = createStarts({ summary: () => SUMMARY });
  const contents = createContents({
    home: { draws: () => false, placesChanged() {}, screenClosed() {}, titleOf: appName },
    homeOrigin: "https://home.test",
    starts,
    tell() {},
    screens: {
      mount(_holder, app, opening) {
        mounted.push({ opening, target: app });
        return () => {};
      },
    },
    doc: { createElement: () => ({
      dataset: {}, setAttribute() {}, addEventListener() {}, replaceChildren() {}, append() {},
    }) },
    view: { setTimeout() {}, clearTimeout() {} },
    launch: async (target, query) => {
      launches.push({ target, query });
      return {
        target, attach_kind: "component", capsule_id: "people", opening: "people-1", title: "People",
      };
    },
  });
  contents.sync({ windows: [{ id: "w1", app: "people", start: "nothing" }], rails: [] });
  await settle();
  assert.deepEqual(mounted, [{ opening: "people-1", target: "people" }], "the screen is named People, not the opening");
  const ticket = starts.ticket({ did: "did:key:z6MkAnna" });
  assert.equal(await contents.show("w1", { ticket }), true);
  await settle();
  assert.equal(launches.length, 2, "an open People window hears a new ID by opening again");
  assert.equal(launches[1].query.did, "did:key:z6MkAnna");
});

test("a People press on New Desktop is for People, and the read stays on the opening", async () => {
  const { host, calls } = desk();
  const page = { kind: "shell-frame", targetId: "home-gui" };
  const ask = (data) => new Promise((resolve) => {
    host.message(page, { requestId: "r1", homeToken: "t", ...data }, (result, error) =>
      resolve(error ? `refused: ${error.message}` : result));
  });
  host.opened({ capsule_id: "people", opening: "people-1" });
  assert.equal((await ask({ type: "home:frame-call", kind: "read", body: { app: "people-1" } })).ok, true);
  const pressed = await ask({
    type: "home:frame-call", kind: "press", body: { app: "people-1", revision: 1, action: "open.inbox" },
  });
  assert.equal(pressed.ok, true, "Message and Inbox need the press to be for People");
  assert.deepEqual(calls.asked, [["read", "people-1"], ["press", "people", "people-1"]]);
});

test("Software Update requests the update card and a System page keeps its ticket", () => {
  const starts = createStarts({ summary: () => SUMMARY });
  assert.deepEqual(starts.of("system", { settings: "update" })?.query, { settings: "about", focus: "update" });
  const query = { view: "page", settings: "about", focus: "connection" };
  const page = starts.ticket(query);
  assert.deepEqual(starts.of("system", { settings: { page } })?.query, query);
  const restored = sessionOf({ windows: [
    { target: "system", query: { settings: "about" } },
    { target: "system", query },
  ] });
  assert.deepEqual(restored.windows.map(window => window.systemPage), [false, true]);
});

function callWindow(host, kind, body) {
  return new Promise((resolve) => host.message({ kind: "shell-frame", targetId: "home-gui" },
    { type: "home:frame-call", homeToken: "t", requestId: "r1", kind, body }, resolve));
}

test("Documents replaces the current file in one desktop window", async () => {
  const { createContents } = await import("../capsules/home/browser/gui/desk/contents.js");
  const card = JSON.parse(readFileSync(new URL("../capsules/documents/capsule.json", import.meta.url)));
  const summary = { targets: [{ ...card, target: card.name }] };
  assert.equal(factsOf(summary).apps[0].windows, "one");
  const starts = createStarts({ summary: () => summary });
  const shown = [], ended = [], reports = [];
  const contents = createContents({
    home: { draws: () => false, placesChanged() {}, titleOf: appName }, starts, tell: ([report]) => reports.push(report.content.now),
    doc: { createElement: () => ({ dataset: {}, replaceChildren() {} }) }, view: { setTimeout() {}, clearTimeout() {} },
    launch: async (app, query) => ({ target: app, attach_kind: "component", opening: query.objectUri }),
    screens: { mount: (_, _app, id, options) => {
      shown.push(id);
      ended.push(options.ended);
      return () => shown.splice(shown.indexOf(id), 1);
    } },
  });
  const file = (name) => ({ ticket: starts.ticket({ objectUri: name }) });
  contents.sync({ windows: [{ id: "w1", app: "documents", start: file("one.md") }], rails: [] });
  await settle();
  assert.deepEqual(shown, ["one.md"]);
  assert.equal(await contents.show("w1", file("two.md")), true);
  await settle();
  assert.deepEqual(shown, ["two.md"]);
  assert.deepEqual(contents.kept("w1"), { objectUri: "two.md" });
  ended[0]();
  assert.ok(reports.at(-1).open, "a late answer from the first document leaves the second open");
  ended[1]();
  assert.ok(reports.at(-1).refused, "the window still reports when the current document ends");
});

test("Chat can select another ID in a running People window", async () => {
  const { createContents } = await import("../capsules/home/browser/gui/desk/contents.js");
  const starts = createStarts({ summary: () => SUMMARY });
  const launches = [], mounts = [];
  const contents = createContents({
    home: { draws: () => false, placesChanged() {}, titleOf: appName }, starts, tell() {},
    doc: { createElement: () => ({ dataset: {}, replaceChildren() {} }) }, view: { setTimeout() {}, clearTimeout() {} },
    launch: async (app, query) => {
      launches.push([app, query]);
      return { target: app, attach_kind: "component", opening: "people-7", capsule_id: app };
    },
    screens: { mount: (_, app, id) => { mounts.push([id, app]); return () => {}; } },
  });
  const pick = (did) => ({ ticket: starts.ticket({ did }) });
  contents.sync({ windows: [{ id: "w1", app: "people", start: pick("did:key:z6MkAnn") }], rails: [] });
  await settle();
  assert.equal(await contents.show("w1", pick("did:key:z6MkBen")), true);
  assert.deepEqual(launches, [["people", { did: "did:key:z6MkAnn" }], ["people", { did: "did:key:z6MkBen" }]]);
  assert.deepEqual(contents.kept("w1"), { did: "did:key:z6MkBen" });
  assert.deepEqual(mounts, [["people-7", "people"]]);
});

test("Open Again uses the last conversation accepted by the running Chat", async () => {
  const { contents, starts, launches } = await deskContents();
  const contact = (name) => ({ ticket: starts.ticket({ conversation_id: `direct:${name}` }) });
  contents.sync({ windows: [{ id: "w1", app: "chat-room", start: contact("ann") }], rails: [] });
  await settle();
  assert.equal(await contents.show("w1", contact("ben")), true);
  assert.deepEqual(launches[1].query, { conversation_id: "direct:ben", open_run: "r1" });
  assert.equal(contents.again("w1"), true);
  await settle();
  assert.deepEqual(launches[2], { target: "chat-room", query: { conversation_id: "direct:ben" } });
  const community = { start: JSON.stringify({ conversation_id: "community" }) };
  assert.equal(await contents.show("w1", { ticket: starts.ticket(community) }), true);
  assert.deepEqual(launches.at(-1).query, { ...community, open_run: "r1" });
  assert.equal(await contents.show("w1", { ticket: starts.ticket({ start: '{"find":"lunch"}' }) }), true);
  assert.deepEqual(contents.kept("w1"), { conversation_id: "community", run: "r1" });
  assert.equal(contents.again("w1"), true);
  await settle();
  assert.deepEqual(launches.at(-1), { target: "chat-room", query: { conversation_id: "community" } });
});

test("the desktop stage puts a contact request on People even with Chat pinned", () => {
  // Take just the summary constructor. The stage also has a server and a view.
  const stage = readFileSync(new URL("./lib/home-desk-stage.mjs", import.meta.url), "utf8");
  const data = stage.slice(stage.indexOf("const target ="), stage.indexOf("export async function serve"));
  const { summary } = vm.runInNewContext(data + "\nnewHome()", {});
  const { news, apps } = factsOf(summary);
  for (const id of ["people", "chat-room"]) assert.ok(apps.some(app => app.id === id));
  assert.deepEqual(Array.from(news, item => [item.kind, item.app]), [["contact", "people"]]);
});

test("a full desktop keeps new People and Chat news ahead of older entries", () => {
  const conversation = "direct:sha256:ab";
  const old = Array.from({ length: 200 }, (_, i) => ({
    id: `old-${i}`, source_app: "library", read: i < 2, created_at: i < 2 ? 1_800_000_000_000 : 1_700_000_000_000 + i,
  }));
  const message = { id: "direct-message:" + conversation, source_app: "chat-room", kind: "direct_message",
    read: false, created_at: 1_700_000_001, action_ref: { app: "chat-room", action_id: "chat-open-direct:" + conversation } };
  const contact = { id: "contact-request:ann", source_app: "people", kind: "contact_request",
    read: false, created_at: 1_700_000_002, action_ref: { app: "inbox", action_id: "contact-accept-request:ann" } };
  const entries = Object.freeze([...old, message, contact]);
  const summary = { notifications: { entries, unread_count: 200 } };
  const starts = createStarts({ summary: () => summary });
  const { news, unread } = factsOf(summary, (key, query) => starts.named(key, query));
  assert.equal(news.length, 200);
  assert.equal(news.filter(item => !item.read).length, unread);
  const [person, chat] = news;
  assert.deepEqual([person.app, person.kind, person.start], ["people", "contact", 0]);
  assert.deepEqual([chat.app, chat.kind], ["chat-room", "friend"]);
  assert.equal(starts.of("chat-room", { ticket: chat.start }).query.conversation_id, conversation);
});

test("a direct message notice starts Chat at the conversation named by Home", () => {
  const conversation = "direct:sha256:ab";
  const entry = { kind: "direct_message", id: "direct-message:" + conversation, source_app: "chat-room",
    action_ref: { app: "chat-room", action_id: "chat-open-direct:" + conversation } };
  const summary = { notifications: { entries: [entry] } };
  const starts = createStarts({ summary: () => summary });
  const [item] = factsOf(summary, (key, query, app) => starts.named(key, query, app)).news;
  assert.equal(item.kind, "friend");
  assert.equal(item.answers, true);
  const { target, query } = starts.of("chat-room", { ticket: item.start });
  assert.deepEqual([target, query], ["chat-room", { conversation_id: conversation }]);
});

async function desktopScreen() {
  // Resolve Home's served modules to the same files on disk.
  const file = new URL("../capsules/home/browser/gui/desk/screens.js", import.meta.url);
  const source = readFileSync(file, "utf8")
    .replaceAll("/apps/home/", new URL("../capsules/home/browser/", import.meta.url).href)
    .replace("../words.js", new URL("../words.js", file).href);
  const { createScreens } = await import("data:text/javascript," + encodeURIComponent(source));
  const doc = {
    defaultView: { matchMedia: () => ({ matches: false }), navigator: {} },
    createElement: (tag) => ({
      tag, ownerDocument: doc, dataset: {}, style: {}, children: [],
      append(...children) { this.children.push(...children); },
      appendChild(child) { this.append(child); },
      replaceChildren(...children) { this.children = children; },
      setAttribute(name, value) { this[name] = value; },
      getAttribute(name) { return this[name]; },
      removeAttribute(name) { delete this[name]; },
      querySelector: () => null, querySelectorAll: () => [],
    }),
  };
  const view = { setTimeout() {}, setInterval() {}, clearTimeout() {}, clearInterval() {} };
  const holder = Object.assign(doc.createElement("div"), { isConnected: true, getClientRects: () => [{}] });
  return { createScreens, doc, view, holder };
}

test("New Desktop polls only exposed screens in a stack of 17 windows and resumes through a narrow gap", async () => {
  const { createScreens, doc, view } = await desktopScreen();
  const ticks = [], reads = [];
  view.innerWidth = view.innerHeight = 100;
  view.setInterval = (tick) => ticks.push(tick);
  const screens = createScreens({ doc, view, ask: async (kind, { app }) => {
    if (kind === "read") reads.push(app);
    return { ok: true, body: { revision: 1, nodes: [{ kind: "paragraph", spans: [{ text: app }] }] } };
  } });
  const desktop = { children: [] };
  const rect = (left, right) => ({ left, right, top: 0, bottom: 100 });
  for (let i = 0; i < 17; i++) {
    desktop.children.push({
      dataset: { window: String(i), spaceVisible: "true" }, style: { zIndex: String(100 + i) },
      parentElement: desktop, getBoundingClientRect: () => rect(0, 100),
    });
  }
  const ends = desktop.children.map((win, i) => {
    const body = Object.assign(doc.createElement("div"), {
      isConnected: true, parentElement: win, getClientRects: () => [win.getBoundingClientRect()],
      getBoundingClientRect: () => win.getBoundingClientRect(),
    });
    return screens.mount(body, "documents", String(i), { title: "Documents" });
  });
  await settle();
  assert.deepEqual(reads, ["16"]);
  const poll = async () => {
    reads.length = 0;
    await Promise.all(ticks.map((tick) => tick()));
    return reads;
  };
  const [left, right] = desktop.children.slice(-2);
  left.getBoundingClientRect = () => rect(0, 50);
  right.getBoundingClientRect = () => rect(50, 100);
  assert.deepEqual(await poll(), ["15", "16"], "two windows cover the rest together");
  right.getBoundingClientRect = () => rect(51, 100);
  assert.deepEqual(await poll(), ["14", "15", "16"]);
  desktop.children[0].style.zIndex = "117";
  assert.deepEqual(await poll(), ["0"], "raising a window changes the order without moving its element");
  desktop.children[1].getBoundingClientRect = () => rect(-25, 75);
  assert.deepEqual(await poll(), ["0"], "the uncovered part lies outside the desktop");
  desktop.children[0].dataset.spaceVisible = "false";
  assert.deepEqual(await poll(), ["14", "15", "16"], "a window on another desktop covers nothing");
  for (const end of ends) end();
});

test("New Desktop lets older screens rest with 17 exposed windows and resumes the one raised", async () => {
  const { createScreens, doc, view } = await desktopScreen();
  const ticks = [], reads = [];
  view.innerWidth = 1700;
  view.innerHeight = 300;
  view.setInterval = tick => ticks.push(tick);
  const screens = createScreens({ doc, view, ask: async (kind, { app }) => {
    if (kind === "read") reads.push(app);
    return { ok: true, body: { revision: 1, nodes: [{ kind: "paragraph", spans: [{ text: app }] }] } };
  } });
  const desktop = { children: [] };
  const ends = [];
  const add = (i, app = String(i)) => {
    // Each window has at least a 100-pixel strip, even under all later windows.
    const rect = () => ({ left: 100 * i, right: 1700, top: 0, bottom: 300 });
    const win = { dataset: { window: String(i), spaceVisible: "true" }, style: { zIndex: String(100 + i) },
      parentElement: desktop, getBoundingClientRect: rect };
    desktop.children.push(win);
    const holder = Object.assign(doc.createElement("div"), { parentElement: win, isConnected: true,
      getClientRects: () => [win.getBoundingClientRect()], getBoundingClientRect: () => win.getBoundingClientRect() });
    ends.push(screens.mount(holder, "documents", app, { title: "Documents" }));
  };
  const poll = async () => {
    reads.length = 0;
    await Promise.all(ticks.map(tick => tick()));
    return reads.slice();
  };
  for (let i = 0; i < 16; i++) add(i);
  await settle();
  const before = await poll();
  assert.ok(before.includes("15"));
  assert.ok(!before.includes("0") && !before.includes("1"), "make room before the 17th launch");
  add(16);
  await settle();
  assert.ok((await poll()).includes("16"));
  // Leave all 17 exposed when the oldest one comes forward.
  desktop.children[0].getBoundingClientRect = () => ({ left: 0, right: 100, top: 0, bottom: 300 });
  desktop.children[0].style.zIndex = "117";
  const raised = await poll();
  assert.ok(raised.includes("0") && raised.includes("16"));
  assert.ok(!raised.includes("1"));
  for (const win of desktop.children.slice(4)) win.dataset.spaceVisible = "false";
  assert.deepEqual(await poll(), ["0", "1", "2", "3"], "the other screens resume as space returns");
  for (const end of ends) end();
  desktop.children.length = ticks.length = ends.length = 0;
  for (let i = 0; i < 17; i++) add(i, i ? "shared" : "one");
  await settle();
  assert.equal((await poll()).length, 17, "many windows of two workers still get updates");
  for (const end of ends) end();
});

test("a file choice waits for the next screen even when two files give the same answer", async () => {
  const { createScreens, doc, view, holder } = await desktopScreen();
  let tick, revision = 7, reads = 0;
  view.setInterval = (run) => { tick = run; };
  const nodes = [
    { kind: "file-picker-intent", action: "choose", disabled: false, spans: [{ style: "plain", text: "Choose a file" }] },
    { kind: "paragraph", spans: [{ style: "plain", text: "Home refused: media exceeds 12288 bytes" }] },
  ];
  const { host, calls } = desk({ read: async () => { reads += 1; return { revision, nodes }; } });
  host.opened({ capsule_id: "files-demo", opening: "files-1", title: "Files Demo" });
  const screens = createScreens({ doc, view, ask: (kind, body) => callWindow(host, kind, body) });
  const end = screens.mount(holder, "files-demo", "files-1", { title: "Files Demo" });
  await settle();
  const all = (node) => [node, ...node.children.flatMap(all)];
  const button = all(holder).find(node => node["aria-haspopup"] === "dialog");
  button.focus = () => {};
  button.onclick();
  await settle();
  const first = calls.choice;
  await first.ask({ kind: "browse" });
  assert.deepEqual(calls.posted, []);
  await first.ask({ kind: "selected", uri: "Documents/large.png" });
  assert.deepEqual(calls.posted, [{ type: "home:picker-answered", app: "files-1", action: "choose", revision: 7 }]);
  screens.pickerAnswered(calls.posted[0]);
  await settle();
  assert.equal(reads, 2, "the answer asks for a screen without waiting for the timer");
  assert.equal(button.getAttribute("aria-disabled"), "true");
  button.onclick();
  await settle();
  assert.equal(calls.choice, first, "the old screen cannot open another chooser");
  revision += 1;
  await tick();
  screens.pickerAnswered(calls.posted[0]);
  assert.equal(button.getAttribute("aria-disabled"), "false", "a late answer leaves the new screen alone");
  button.onclick();
  await settle();
  assert.notEqual(calls.choice, first);
  await calls.choice.ask({ kind: "cancelled" });
  assert.equal(calls.posted.at(-1).revision, 8);
  end();
});

test("New Desktop draws the People invite and copies it through Home", async () => {
  const { createScreens, doc, view, holder } = await desktopScreen();
  const invite = JSON.parse(readFileSync(new URL("../capsules/people/tests/screens.json", import.meta.url))).invite;
  const code = invite.find((node) => node.kind === "code");
  const copied = [];
  const { host } = desk({ read: async () => ({ revision: 1, nodes: [code] }), copy: async (text) => copied.push(text) });
  host.opened({ target: "people", capsule_id: "people", opening: "people-7" });
  const screens = createScreens({ doc, view, ask: (kind, body) => callWindow(host, kind, body) });
  const end = screens.mount(holder, "people", "people-7", { title: "People" });
  await settle();
  const all = (node) => [node, ...(node.children || []).flatMap(all)];
  const image = all(holder).find((el) => el.tag === "img");
  assert.match(image?.src || "", /^data:image\/png;base64,/);
  const copy = all(holder).find((el) => el.tag === "button" && el.textContent === "Copy invite");
  await copy.onclick();
  assert.deepEqual(copied, [code.text]);
  end();
});

function screenWindow({ target = "people", loadAnswers, ended, ...options }) {
  const { host, views } = desk(options);
  const opening = `${target}-7`;
  host.opened({ target, capsule_id: target, opening });
  const ask = (kind, body) => new Promise(resolve => host.message({ kind: "shell-frame", targetId: "home-gui" },
    { type: "home:frame-call", requestId: "r", homeToken: "t", kind, body }, resolve));
  const screens = readFileSync(new URL("../capsules/home/browser/gui/desk/screens.js", import.meta.url), "utf8");
  const words = readFileSync(new URL("../capsules/home/browser/gui/words.js", import.meta.url), "utf8")
    .replace(/import\("\/apps\/home\/answers\.js[^"]*"\)/, "loadTheAnswers()");
  let panel;
  const drawn = [];
  const { createScreens, elastosWords } = vm.runInNewContext(words + "\n"
    + screens.replace(/^import .*$/gm, "").replace("export function", "function")
      .replace(/const inviteFile = .*;/, "const inviteFile = async () => ({ drawInvite: drawsInvite });")
    + "\n({ createScreens, elastosWords })", {
    drawsInvite: (parts) => drawn.push(parts.text), console,
    loadTheAnswers: loadAnswers || (async () => ({ default: {} })),
    startHomeFrame: (root, read, _interval, options) => { panel = { root, read, options }; },
  });
  const doc = { createElement: () => ({ dataset: {}, setAttribute() {} }) };
  const title = { people: "People", services: "Sharing", documents: "Documents" }[target];
  createScreens({ ask, doc, view: {} }).mount({ append() {} }, target, opening, { title, ended });
  return { panel, ask, host, views, elastosWords, drawn };
}

test("New Desktop asks Home to report the end of this opening, including on media reads", async () => {
  const source = readFileSync(new URL("../capsules/home/browser/home-shell-host.js", import.meta.url), "utf8");
  const reader = source.match(/function readHomeFrame\([\s\S]*?\n}/)[0];
  const urls = [];
  const read = vm.runInNewContext(reader + "\nreadHomeFrame", {
    fetchJson: url => { urls.push(url); return { revision: 0, nodes: [] }; },
  });
  const { panel } = screenWindow({ read });
  await panel.read();
  await panel.read(undefined, 3);
  assert.deepEqual(urls.map(url => Object.fromEntries(new URL(url, "http://home").searchParams)), [
    { app: "people-7", watch_run: "true" },
    { app: "people-7", after: "3", watch_run: "true" },
  ]);
});

test("New Desktop waits through empty frames, then shows the app until Home reports its end", async () => {
  let ends = 0;
  let frame = { revision: 0, nodes: [] };
  const { panel } = screenWindow({ read: async () => frame, ended: () => ends++ });
  for (let i = 0; i < 4; i++) await panel.read();
  assert.equal(ends, 0);
  assert.equal(panel.options.status.textContent, "People is still opening.");
  frame = { revision: 1, nodes: [1] };
  assert.deepEqual((await panel.read()).nodes, [1]);
  assert.equal(panel.options.status.textContent, "");
  frame = { revision: 0, nodes: [], ended: "Stopped" };
  await panel.read();
  await panel.read();
  assert.equal(ends, 1);
});

test("New Desktop retries German answers on the next relayed read and keeps them once loaded", async () => {
  for (const [target, english, german] of [
    ["people", "Blocked", "Blockiert"],
    ["services", "Browser Exit", "Browser-Ausgang"],
    ["documents", "Document outline", "Gliederung des Dokuments"],
  ]) {
    let attempts = 0;
    const { panel, elastosWords } = screenWindow({
      target,
      async loadAnswers() {
        if (++attempts === 1) throw new Error("answers unavailable");
        return import("../capsules/home/browser/answers.js");
      },
    });
    elastosWords.set("de");
    assert.deepEqual((await panel.read()).nodes, [1], "the screen still opens");
    assert.equal(attempts, 1, target);
    assert.equal(elastosWords.say.again(english, target), english);
    await panel.read();
    assert.equal(attempts, 2, target);
    assert.equal(elastosWords.say.again(english, target), german);
    await panel.read();
    assert.equal(attempts, 2, "the next read uses the loaded answers");
  }
});

test("New Desktop separates the inviter's initial and frames a square QR code", () => {
  const css = readFileSync(new URL("../capsules/home/browser/gui/desk/desk.css", import.meta.url), "utf8");
  const rule = (name) => css.split(`.desk-screen .home-invite-${name} {`)[1]?.split("}")[0] ?? "";
  assert.match(rule("name"), /display: flex;[\s\S]*gap: 10px;/);
  assert.match(rule("initial"), /border-radius: 50%;/);
  assert.match(rule("card"), /width: min\(300px, 100%\);[\s\S]*background: #fff;/);
  assert.match(rule("card img"), /width: clamp\(160px, 23dvh, 252px\);[\s\S]*border-radius: 0;[\s\S]*image-rendering: pixelated;/);
});

// Two branches can each bring a set of rules for one thing. The later set wins in silence, and a test that reads the
// first one stays green.
test("New Desktop says what one thing looks like in one place", () => {
  const css = readFileSync(new URL("../capsules/home/browser/gui/desk/desk.css", import.meta.url), "utf8").replace(/\/\*[\s\S]*?\*\//g, "");
  const twice = new Set(), seen = new Set();
  let depth = 0, from = 0;
  for (const [index, sign] of [...css].entries()) {
    if (sign === "{" && depth++ === 0) {
      const thing = css.slice(from, index).trim().replace(/\s+/g, " ");
      if (seen.has(thing) && !thing.startsWith("@")) twice.add(thing);
      seen.add(thing);
    } else if (sign === "}" && --depth === 0) from = index + 1;
  }
  assert.ok(seen.size > 100, "the rules were read");
  assert.deepEqual([...twice], []);
});

test("New Desktop copies the Profile ID from the People window that is open", async () => {
  const { profile } = JSON.parse(readFileSync(new URL("../capsules/people/tests/screens.json", import.meta.url)));
  const copied = [];
  const { panel } = screenWindow({ read: async () => ({ nodes: profile }), copy: async text => copied.push(text) });
  const frame = await panel.read();
  assert.deepEqual(frame.nodes, profile);
  assert.equal(panel.root.dataset.target, "people");
  await panel.options.copyFrom(panel.root.dataset.app)(frame.nodes.find(node => node.kind === "code").text);
  assert.deepEqual(copied, [profile.find(node => node.kind === "code").text]);
});

test("New Desktop draws and copies only the invitation saved in the open People window", async () => {
  const { invite, profile } = JSON.parse(readFileSync(new URL("../capsules/people/tests/screens.json", import.meta.url)));
  const copied = [];
  let nodes = invite;
  const { panel, ask, host, drawn } = screenWindow({ read: async () => ({ nodes }), copy: async text => copied.push(text) });
  const message = invite.find(node => node.kind === "code").text;
  await panel.options.drawFrom("people")({ text: message });
  assert.deepEqual(drawn, [message]);
  await panel.options.copyFrom("people")(message);
  assert.deepEqual(copied, [message]);
  nodes = profile;
  assert.equal((await ask("copy-invite", { app: "people-7", text: message })).ok, false);
  nodes = invite;
  const pending = ask("copy-invite", { app: "people-7" });
  host.hide();
  assert.equal((await pending).ok, false);
  assert.deepEqual(copied, [message]);
});

test("New Desktop identifies People to Home and keeps the opening for Runtime presses", async () => {
  const presses = [];
  const { panel } = screenWindow({ press: async (body, running) => presses.push([body.app, running, body.action]) });
  for (const action of ["open.inbox", "open.chat-room.0123456789abcdef01234567", "view.profile"]) {
    await panel.options.press({ app: "people-7", revision: 2, action });
    assert.deepEqual(presses.pop(), ["people", "people-7", action]);
  }
});

test("closing a game keeps its window until Home confirms the last save", async () => {
  let finish;
  const saving = new Promise(resolve => { finish = resolve; });
  const { contents, told, closed } = await deskContents(undefined, saving);
  const scene = { windows: [{ id: "w1", app: "gba-emulator", start: "nothing" }], rails: [] };
  contents.sync(scene);
  await settle();
  const pending = contents.close("w1");
  await settle();
  assert.ok(contents.get("w1"));
  assert.equal(closed.length, 1);
  // A second press while Home saves asks for nothing twice.
  const again = contents.close("w1");
  await settle();
  assert.equal(closed.length, 1);
  finish(true);
  await Promise.all([pending, again]);
  assert.equal(contents.get("w1"), null);
  assert.equal(closed.length, 1);
  assert.equal(told.at(-1).content.now, "gone");
});

test("Home keeps a game available for another close attempt after a failed save", async () => {
  const { contents, closed, told } = await deskContents(undefined, Promise.resolve(false));
  contents.sync({ windows: [{ id: "w1", app: "gba-emulator", start: "nothing" }], rails: [] });
  await settle();
  await contents.close("w1");
  assert.equal(told.at(-1).content.now, "stays");
  assert.ok(contents.get("w1"));
  await contents.close("w1");
  assert.equal(closed.length, 2);
});

test("the desktop reports the painted Documents opening to Home", async () => {
  const { panel, views } = screenWindow({ target: "documents" });
  assert.equal(views.length, 0);
  panel.options.onPainted(panel.root.dataset.opening);
  assert.equal(views.length, 1);
  const [request] = views;
  assert.equal(request.url, "/api/apps/home/frame/shown");
  assert.equal(request.init.method, "POST");
  assert.deepEqual(JSON.parse(request.init.body), { app: "documents-7" });
  request.resolve({ ok: true, status: 204 });
  await settle();
});

test("Library gets the desktop launch result for the original request, including a reused window", async () => {
  const host = readFileSync(new URL("../capsules/home/browser/home-shell-host.js", import.meta.url), "utf8");
  const page = readFileSync(new URL("../capsules/home/browser/gui/desk/mount.js", import.meta.url), "utf8");
  const functions = (source, names, indent = "") => names.map(name => {
    const start = source.indexOf("function " + name + "(");
    return source.slice(source.slice(start - 6, start) === "async " ? start - 6 : start, source.indexOf(`\n${indent}}`, start) + 2 + indent.length);
  }).join("\n");
  const asks = [], replies = [], launches = [];
  const { starts, contents } = await deskContents(undefined, undefined, {
    home: { draws: () => false },
    log: { error() {} },
    launch: () => new Promise(resolve => launches.push(resolve)),
  });
  const command = vm.runInNewContext(functions(page, ["openTarget", "command"], "  ") + "\ncommand", {
    starts, contents, stepInFront() {}, plainQuery, isFileChoice, CONNECTORS: {}, line, tell: ([{ asked }]) => asks.push(asked),
  });
  const shell = { postMessage(message, origin, transfer) { void command(structuredClone(message, { transfer })); } };
  const send = host.slice(host.indexOf("const acknowledgeOpenTarget ="), host.indexOf("\n});", host.indexOf("const acknowledgeOpenTarget =")));
  const run = vm.runInNewContext(functions(host, ["openTargetFromHomeGui", "postToActiveShell",
    "postOpenTargetResult", "isBoundedOpenTargetRequestId"]) + "\n(target, query, openTargetRequestId) => {" + send + "}", {
    OPENS_IN_TAB, context: { kind: "app-frame", targetId: "library" }, event: { source: { postMessage: data => replies.push(data) } },
    part: false, marketplaceViewer: false, SHELL_MESSAGE_OPEN_TARGET_SOURCES: {}, targetById: () => ({}),
    activeShellFrame: { contentWindow: shell }, shellState: { activeShellRootRoute: "/desk" },
    HOME_OPEN_TARGET_RESULT_TYPE: "home:open-target-result", OPAQUE_FRAME_TARGET: "*", requireHomeGuiActive() {},
    say: key => key, MessageChannel, window: { setTimeout, clearTimeout }, console, homeGuiActive: () => true,
  });
  for (const [i, app] of ["documents", "documents", "archive-manager"].entries()) {
    const request = "open-" + i;
    run(app, { objectUri: "file-" + i }, request);
    await settle();
    assert.equal(replies.length, i, "posting the command is not confirmation");
    const { start } = asks.shift();
    if (i === 1) void contents.show("w0", start);
    else contents.sync({ windows: [{ id: "w" + i, app, start }], rails: [] });
    await settle();
    assert.equal(replies.length, i, "the launch is still pending");
    launches.shift()({ target: app, route: "/apps/" + app + "/", attach_kind: "iframe",
      launch_status: i === 0 ? "launched" : "failed" });
    await settle();
    await settle();
    assert.deepEqual(replies.map(r => [r.requestId, r.target, r.ok]).at(-1), [request, app, i === 0]);
  }
});

// Waits for an answer that a fault may keep away.
function within(promise, what) {
  let timer;
  const late = new Promise((_, reject) => { timer = setTimeout(reject, 5_000, new Error(`${what} did not come`)); });
  return Promise.race([promise, late]).finally(() => clearTimeout(timer));
}

test("the desktop in Home's own page gets the way back that Home gives with an ask, as a frame does", async (t) => {
  const place = { dataset: {}, hidden: false, getAttribute: () => null, replaceChildren() {} };
  let heard;
  const asked = new Promise((resolve) => { heard = resolve; });
  const stage = createDeskStage(place, {
    page: {}, view: { location: { href: "https://home.test/" }, setTimeout, dispatchEvent() {} },
    load: async () => ({ openDesktop: async (_place, { home }) => {
      home.hear(heard);
      return () => {};
    } }),
  });
  const { port1, port2 } = new MessageChannel();
  // An open port keeps Node running, so all of them close whatever happens.
  t.after(() => {
    for (const port of [port1, port2]) port.close();
    stage.src = "about:blank";
  });
  const there = new Promise((resolve) => { stage.addEventListener("load", resolve); });
  stage.src = deskRoute("https://home.test", "t");
  assert.equal(place.hidden, true, "nobody has asked to see it yet");
  stage.hidden = false;
  assert.equal(place.hidden, false);
  await within(there, "the desktop");
  const answered = new Promise((resolve) => { port1.onmessage = ({ data }) => resolve(data); });
  stage.contentWindow.postMessage({ command: "open-target", reply: port2 }, "*", [port2]);
  const { reply } = await within(asked, "the ask");
  t.after(() => reply.close());
  reply.postMessage({ ok: true });
  assert.deepEqual(await within(answered, "the answer"), { ok: true });
});

test("a desktop that does not open says so, and no other address opens in its place", async () => {
  const said = [];
  const place = { dataset: {}, hidden: false, getAttribute: () => null, replaceChildren() {} };
  const make = (load) => createDeskStage(place, { page: {}, load, failed: (error) => said.push(error.message),
    view: { location: { href: "https://home.test/" }, setTimeout, dispatchEvent() {} } });
  const broken = make(async () => { throw new Error("a file is missing"); });
  broken.src = deskRoute("https://home.test", "t");
  await settle();
  const loads = [];
  const other = make(async () => { loads.push(1); return { openDesktop: async () => () => {} }; });
  other.src = "/apps/somebody/#home_token=t";
  await settle();
  assert.deepEqual([said, loads], [["a file is missing", "The view did not start"], []]);
  for (const stage of [broken, other]) stage.src = "about:blank";
});

test("an app that ended is told once in its window, with the cause that Home knows, also by a view that starts again", async () => {
  let ended, mounts = 0;
  const { contents, told } = await deskContents(undefined, undefined, {
    launch: async (app) => ({ target: app, attach_kind: "component", capsule_id: app, opening: "run-1", title: "People" }),
    home: { draws: () => false },
    screens: { mount: (_holder, _app, _opening, given) => { mounts += 1; ended = given.ended; return () => {}; } },
  });
  const nows = () => told.splice(0).map(({ content }) => content.now);
  contents.sync({ windows: [{ id: "w1", app: "people", start: "nothing" }], rails: [] });
  await settle();
  assert.deepEqual(nows(), ["opening", { open: { title: "People" } }]);
  ended("The app ended.");
  assert.deepEqual(nows(), [{ refused: { words: "", again: true } }], "the window says itself that it has ended");
  // The view is started again. The window still has no app, and says so.
  const [{ name }] = contents.forgotten();
  contents.sync({ windows: [{ id: "n1", app: "people", start: { kept: name } }], rails: [] });
  assert.deepEqual(nows(), [{ open: { title: "" } }, { refused: { words: "", again: true } }]);
  assert.equal(contents.again("n1"), true);
  await settle();
  assert.deepEqual(nows(), ["opening", { open: { title: "People" } }]);
  assert.equal(mounts, 2);
  ended("The app ended: it ran out of memory.");
  assert.deepEqual(nows(), [{ refused: { words: "The app ended: it ran out of memory.", again: true } }]);
});

test("People that has ended opens with the next person who is chosen, and the window says nothing of the end any more", async () => {
  let openings = 0, answer;
  const ends = [];
  const { contents, starts, told } = await deskContents(undefined, undefined, {
    launch: (app) => new Promise((resolve) => {
      openings += 1;
      const launched = { target: app, attach_kind: "component", capsule_id: app, opening: `run-${openings}`, title: "People" };
      answer = () => resolve(launched);
    }),
    home: { draws: () => false },
    screens: { mount: (_holder, _app, _opening, given) => { ends.push(given.ended); return () => {}; } },
  });
  const nows = () => told.splice(0).map(({ content }) => content.now);
  contents.sync({ windows: [{ id: "w1", app: "people", start: "nothing" }], rails: [] });
  answer();
  await settle();
  ends[0]("The app ended.");
  nows();
  const shown = contents.show("w1", { ticket: starts.ticket({ did: "did:key:z6MkBen" }) });
  await settle();
  assert.deepEqual(nows(), ["opening"], "the end goes when somebody is asked for, not when People is there");
  answer();
  assert.equal(await shown, true);
  assert.deepEqual(nows(), [{ open: { title: "People" } }]);
  // People ends while the next one is already on the way.
  const next = contents.show("w1", { ticket: starts.ticket({ did: "did:key:z6MkAnn" }) });
  await settle();
  ends[1]("The app ended.");
  answer();
  assert.equal(await next, true);
  assert.deepEqual(nows(), [{ refused: { words: "", again: true } }, { open: { title: "" } }]);
  // A view that starts again hears that it is open.
  const [{ name }] = contents.forgotten();
  contents.sync({ windows: [{ id: "n1", app: "people", start: { kept: name } }], rails: [] });
  assert.deepEqual(nows(), [{ open: { title: "" } }]);
  assert.deepEqual(contents.kept("n1"), { did: "did:key:z6MkAnn" });
});

test("a Documents window closed before its turn answers Library immediately", async () => {
  const { contents, starts } = await deskContents();
  contents.sync({ windows: [{ id: "w1", app: "documents", start: "nothing" }], rails: [] });
  await settle();
  const replies = [];
  const ticket = starts.ticket({ objectUri: "Notes.md" }, null, null, ok => replies.push(ok));
  void contents.close("w1");
  assert.equal(await contents.show("w1", { ticket }), false);
  assert.deepEqual(replies, [false]);
});

test("New Desktop remembers a conversation from the initial Inbox start", async () => {
  const { contents, starts } = await deskContents();
  const start = JSON.stringify({ conversation_id: "community", words: "hello" });
  const ticket = starts.ticket({ start });
  contents.sync({ windows: [{ id: "w1", app: "chat-room", start: { ticket } }], rails: [] });
  await settle();
  assert.deepEqual(contents.kept("w1"), { conversation_id: "community", run: "r1" });
  const back = await deskContents();
  back.starts.keep("saved", { start, run: "r1" });
  back.contents.sync({ windows: [{ id: "back", app: "chat-room", start: { kept: "saved" } }], rails: [] });
  await settle();
  assert.deepEqual(back.launches, [{ target: "chat-room", query: contents.kept("w1") }]);
});

// Chat with a second window, and People beside them. `launch` can hold an answer back.
async function twoChatWindows(others) {
  const waits = [];
  const made = await deskContents(undefined, undefined, {
    view: {
      setTimeout(fn, ms) { const item = { fn, ms, cleared: false }; waits.push(item); return item; },
      clearTimeout(item) { if (item) item.cleared = true; },
    },
    ...others,
  });
  const { contents, starts, told } = made;
  const windows = [{ id: "w1", app: "chat-room", start: "nothing" }];
  const scene = (front) => contents.sync({ windows: windows.map((item) => ({ ...item, focused: item.id === front })), rails: [] });
  scene("w1");
  await settle();
  const parent = contents.get("w1");
  windows.push({ id: "w2", app: "chat-room", start: { ticket: starts.ticket({}, null, { first: parent, number: 1 }) } },
    { id: "w3", app: "people", start: "nothing" });
  scene("w1");
  await settle();
  assert.equal(contents.get("w2").first, parent);
  waits.length = 0;
  return {
    ...made, parent, waits, scene,
    open: (query, id = "w1") => contents.show(id, { ticket: starts.ticket(query) }),
    brought: () => told.map((item) => item.did?.into?.id).filter(Boolean),
  };
}

test("New Desktop brings the Chat window selected by the running app to the front", async () => {
  const { contents, parent, open, brought } = await twoChatWindows();
  await open({ conversation_id: "direct:ben" });
  // The page of the desktop hands on both: the window, and what it shows.
  const page = readFileSync(new URL("../capsules/home/browser/gui/desk/mount.js", import.meta.url), "utf8");
  const hands = page.match(/if \(entry\?\.app === "chat-room"[^]*?\n    \}/)[0];
  const says = (window, talk) => vm.runInNewContext(hands, { contents, entry: parent, message: { type: "home-chat:window", window, talk } });
  says(0, "direct:ann");
  assert.deepEqual(brought(), []);
  says(1, "direct:ben");
  assert.deepEqual(brought(), ["w2"]);
});

test("Go to that window in an older window of Chat leads to the newer one, and nobody else there", async () => {
  const page = readFileSync(new URL("../capsules/home/browser/gui/desk/mount.js", import.meta.url), "utf8");
  const hands = page.match(/if \(entry\?\.app === "chat-room"[^]*?\n    \} else if \(entry\?\.app === "wallet"/)[0].replace(/ else if \([^(]*$/, "");
  const { contents, parent, brought, scene, told } = await twoChatWindows();
  const says = (entry, message) => vm.runInNewContext(hands, { contents, entry, message });
  const goes = (id, talk = "direct:ben") => says(contents.get(id), { type: "home-chat:go", talk });
  const chose = (window, talk = "direct:ben") => says(parent, { type: "home-chat:window", window, talk });
  const next = () => { const all = brought(); told.length = 0; return all; };
  // The older window was behind: the press brings it forward, and then the newer one comes.
  scene("w3");
  goes("w1");
  scene("w1");
  assert.deepEqual(next(), []);
  chose(1);
  assert.deepEqual(next(), ["w2"]);
  chose(1);
  assert.deepEqual(next(), [], "one press leads there once");
  // Each window can be the older one, and while a search hides the list Chat names no conversation.
  scene("w2");
  goes("w2", "");
  chose(0);
  assert.deepEqual(next(), ["w1"]);
  // An answer about another conversation is none, and whoever went on stays there.
  scene("w1");
  goes("w1");
  chose(1, "direct:ann");
  assert.deepEqual(next(), []);
  scene("w3");
  chose(1);
  assert.deepEqual(next(), []);
});

test("New Desktop brings no Chat forward for a conversation whose turn comes after the person went on", async () => {
  const asked = [];
  const { contents, parent, open, brought, scene } = await twoChatWindows({
    launch: (target, query) => new Promise((resolve) => {
      const end = () => resolve({ target, attach_kind: "iframe", route: `/home/screen?app=${target}&run=r1#home_token=test` });
      if (query.conversation_id) asked.push(end);
      else end();
    }),
  });
  const [ann, ben] = ["direct:ann", "direct:ben"].map((talk) => open({ conversation_id: talk }));
  await settle();
  scene("w3");
  asked[0]();
  await ann;
  await settle();
  asked[1]();
  await ben;
  contents.chatWindowChosen(parent, 1, "direct:ben");
  assert.deepEqual(brought(), []);
  assert.deepEqual(contents.kept("w1"), { conversation_id: "direct:ben", run: "r1" }, "Chat shows it all the same");
});

test("New Desktop disarms a waiting Chat handoff on a non-conversation open or a focus change", async () => {
  const { contents, parent, open, brought, waits, scene } = await twoChatWindows();
  const arm = async () => {
    const before = waits.length;
    await open({ conversation_id: "direct:ben" });
    assert.equal(waits.length, before + 1);
    return waits.at(-1);
  };
  // The desktop hands a plain opening on as "nothing" (capsules/home-desk/src/tests.rs).
  for (const next of [() => open({ find: "invoice" }), () => open({}), () => contents.show("w1", "nothing"),
    () => scene("w3"), () => scene("w2"), () => scene(null)]) {
    scene("w1");
    const wait = await arm();
    await next();
    assert.equal(wait.cleared, true, String(next));
    contents.chatWindowChosen(parent, 1, "direct:ben");
    assert.deepEqual(brought(), [], String(next));
  }
  // The same scene once more is no step of the person.
  scene("w1");
  await arm();
  scene("w1");
  contents.chatWindowChosen(parent, 1, "direct:ben");
  assert.deepEqual(brought(), ["w2"]);
});

test("New Desktop still follows an answer of Chat that comes after the wait", async () => {
  const { contents, parent, open, brought, waits } = await twoChatWindows();
  await open({ conversation_id: "direct:ben" });
  assert.equal(waits[0].ms, 2_000);
  waits[0].fn();
  assert.deepEqual(brought(), []);
  contents.chatWindowChosen(parent, 1, "direct:ben");
  assert.deepEqual(brought(), ["w2"]);
});

test("New Desktop keeps an earlier conversation neither in front nor for the next time", async () => {
  const asked = [];
  const { contents, parent, open, brought } = await twoChatWindows({
    launch: (target, query) => new Promise((resolve) => {
      const end = () => resolve({ target, attach_kind: "iframe", route: `/home/screen?app=${target}&run=r1#home_token=test` });
      if (query.conversation_id) asked.push({ talk: query.conversation_id, end });
      else end();
    }),
  });
  const ann = open({ conversation_id: "direct:ann" });
  // The windows of one run are one app, so the second window waits for the first.
  const ben = open({ conversation_id: "direct:ben" }, "w2");
  await settle();
  // Home sends them one after the other: Chat then ends with the latest too.
  assert.deepEqual(asked.map(({ talk }) => talk), ["direct:ann"]);
  contents.chatWindowChosen(parent, 1, "direct:ben"); // Ben is still queued.
  asked[0].end();
  await ann;
  await settle();
  asked[1].end();
  await ben;
  assert.deepEqual(brought(), [], "a reply before Ben's launch cannot choose his window");
  contents.chatWindowChosen(parent, 0, "direct:ann");
  assert.deepEqual(brought(), []);
  contents.chatWindowChosen(parent, 1, "direct:ben");
  assert.deepEqual(brought(), ["w2"]);
  assert.deepEqual(contents.kept("w1"), { conversation_id: "direct:ben", run: "r1" });
});

test("New Desktop brings no window forward for a conversation that waited behind a later one", async () => {
  const asked = [];
  const { contents, parent, open, brought } = await twoChatWindows({
    launch: (target, query) => new Promise((resolve) => {
      const end = () => resolve({ target, attach_kind: "iframe", route: `/home/screen?app=${target}&run=r1#home_token=test` });
      if (query.conversation_id) asked.push(end);
      else end();
    }),
  });
  const all = ["direct:eva", "direct:ann", "direct:ben"].map((talk) => open({ conversation_id: talk }));
  await settle();
  asked[0]();
  await all[0];
  await settle();
  // Chat chooses for the second one while Home still answers it.
  contents.chatWindowChosen(parent, 1, "direct:ann");
  asked[1]();
  await all[1];
  assert.deepEqual(brought(), []);
  await settle();
  asked[2]();
  await all[2];
  contents.chatWindowChosen(parent, 1, "direct:ben");
  assert.deepEqual(brought(), ["w2"]);
});

test("New Desktop goes on with the next conversation when Home refuses the one before", async () => {
  const { contents, parent, open, brought } = await twoChatWindows({
    launch: async (target, query) => {
      if (query.conversation_id === "direct:ann") throw new Error("closed");
      return { target, attach_kind: "iframe", route: `/home/screen?app=${target}&run=r1#home_token=test` };
    },
  });
  const ann = open({ conversation_id: "direct:ann" });
  const ben = open({ conversation_id: "direct:ben" });
  await assert.rejects(ann, /closed/);
  assert.equal(await ben, true);
  assert.deepEqual(contents.kept("w1"), { conversation_id: "direct:ben", run: "r1" });
  // Reverse the order. Even a queued refusal preserves the preceding success.
  const earlier = open({ start: '{"conversation_id":"community","words":"hello"}' });
  const refused = open({ conversation_id: "direct:ann" });
  await earlier;
  await assert.rejects(refused, /closed/);
  contents.chatWindowChosen(parent, 1, "direct:ann");
  assert.deepEqual(brought(), []);
  assert.deepEqual(contents.kept("w1"), { conversation_id: "community", run: "r1" });
});

test("a conversation that is chosen while Chat still starts reaches Chat", async () => {
  const { contents, starts, launches } = await deskContents();
  contents.sync({ windows: [{ id: "w1", app: "chat-room", start: { ticket: starts.ticket({ conversation_id: "direct:ann" }) } }], rails: [] });
  assert.equal(await contents.show("w1", { ticket: starts.ticket({ conversation_id: "direct:ben" }) }), true);
  assert.deepEqual(launches.map(({ query }) => query.conversation_id), ["direct:ann", "direct:ben"]);
  assert.deepEqual(contents.kept("w1"), { conversation_id: "direct:ben", run: "r1" });
});

test("a Chat that still opens is there again when the page is closed meanwhile", async () => {
  let answer;
  const { contents, starts } = await deskContents(undefined, undefined, { launch: () => new Promise((resolve) => { answer = resolve; }) });
  contents.sync({ windows: [{ id: "w", app: "chat-room", start: { ticket: starts.ticket({ conversation_id: "direct:ann" }) } }], rails: [] });
  await settle();
  assert.deepEqual(contents.kept("w"), { conversation_id: "direct:ann" });
  answer(drawnApp("chat-room", "r1", "test"));
  await settle();
  assert.deepEqual(contents.kept("w"), { conversation_id: "direct:ann", run: "r1" });
});

test("a refused first Chat launch leaves nothing to restore and the next notice can open", async () => {
  const launch = async (target, query) => query.conversation_id === "direct:ann"
    ? { launch_status: "failed", attach_kind: "iframe" }
    : { target, attach_kind: "iframe", route: "/home/screen?app=chat-room&run=r2" };
  const { contents, starts } = await deskContents(undefined, undefined, { launch });
  const start = { ticket: starts.ticket({ conversation_id: "direct:ann" }) };
  contents.sync({ windows: [{ id: "w", app: "chat-room", start }], rails: [] });
  await settle();
  assert.equal(contents.kept("w"), null);
  assert.equal(await contents.show("w", { ticket: starts.ticket({ conversation_id: "direct:ben" }) }), true);
  assert.deepEqual(contents.kept("w"), { conversation_id: "direct:ben", run: "r2" });
});

test("two notices waiting on a refused Chat launch share the retry's run", async () => {
  const first = Promise.withResolvers(), retry = Promise.withResolvers();
  const asked = [];
  const { contents, starts } = await deskContents(undefined, undefined, {
    launch(target, query) {
      asked.push(query);
      return asked.length === 1 ? first.promise : retry.promise;
    },
  });
  contents.sync({ windows: [{ id: "w", app: "chat-room", start: "nothing" }], rails: [] });
  const ann = contents.show("w", { ticket: starts.ticket({ conversation_id: "direct:ann" }) });
  const ben = contents.show("w", { ticket: starts.ticket({ conversation_id: "direct:ben" }) });
  first.resolve({ launch_status: "failed", attach_kind: "iframe" });
  await settle();
  assert.deepEqual(asked, [{}, { conversation_id: "direct:ann" }]);
  retry.resolve({ attach_kind: "iframe", route: "/home/screen?app=chat-room&run=r2" });
  assert.deepEqual(await Promise.all([ann, ben]), [true, true]);
  assert.deepEqual(asked.slice(2), [{ conversation_id: "direct:ben", open_run: "r2" }]);
  assert.deepEqual(contents.kept("w"), { conversation_id: "direct:ben", run: "r2" });
});

test("what a search finds opens in the app for its kind, and the words go on in the app that is asked", () => {
  const started = [];
  const targets = ["library", "documents", "chat-room"].map((target) => ({ target, title: target, role: "app" }));
  const folder_uri = "localhost://Users/ann/Documents";
  const hit = (name, more) => ({ uri: `${folder_uri}/${name}`, name, kind: "file", folder_uri, mime: "text/plain", ...more });
  const { files, total, reading } = foundOf({ found: 30, waiting: 2, hits: [
    hit("Rent.txt", { opens_in: "documents", found_in: "text" }), hit("Letters", { kind: "directory" }),
    hit("Trip.zip", { opens_in: "archive-manager" }), hit("film.mkv"), { name: "no address" },
  ] }, "rent", { targets }, (key, query, app) => started.push([app, query]));
  assert.deepEqual(files.map(({ kind, app }) => [kind, app]),
    [["text", "documents"], ["file", "library"], ["file", "library"], ["file", "library"]]);
  assert.deepEqual([total, reading], [30, true], "the list says how many there are, and that Home still reads");
  assert.deepEqual(started.map(([, query]) => query), [
    { objectUri: `${folder_uri}/Rent.txt`, uri: `${folder_uri}/Rent.txt`, name: "Rent.txt", mime: "text/plain" },
    { uri: `${folder_uri}/Letters` },
    // An app that this Home does not have, and a kind that nobody named: Library knows what to do.
    { uri: folder_uri, objectUri: `${folder_uri}/Trip.zip`, action: "open" },
    { uri: folder_uri, objectUri: `${folder_uri}/film.mkv`, action: "open" },
  ]);
  const starts = createStarts({ thing: () => null });
  for (const [app, name] of [["library", "find"], ["chat-room", "find"], ["assistant", "ask"]]) {
    assert.deepEqual(starts.of(app, { words: "rent" }), { target: app, query: { [name]: "rent" } });
  }
});

test("a search goes on while Home still reads the files, and a look that failed is not an empty one", async (t) => {
  t.mock.method(console, "warn", () => {});
  const asked = [], told = [], timers = [];
  const answers = [];
  const finder = createFinder({ summary: () => ({}), named: () => 0, tell: ([what]) => told.push(what.found),
    timers: { setTimeout: (act, ms) => timers.push({ act, ms }), clearTimeout() {} },
    ask: (what) => new Promise((resolve, reject) => { asked.push(what); answers.push({ resolve, reject }); }) });
  const typed = () => timers.filter(({ ms }) => ms < 1000).at(-1).act();
  finder.find("");
  assert.deepEqual([asked[0].text, asked[0].fresh], ["", true], "the folders are read before the first letter");
  finder.find("re");
  finder.find("rent");
  typed();
  assert.deepEqual([asked.length, asked[1].text, asked[1].wait], [2, "rent", false], "letters that follow each other are one question");
  answers[1].resolve({ hits: [{ uri: "localhost://a", name: "Rent" }], found: 1, waiting: 3 });
  await settle();
  assert.deepEqual([told.at(-1).files.length, told.at(-1).reading], [1, true]);
  assert.deepEqual([asked[2].text, asked[2].wait], ["rent", true], "it waits for the files that are still read");
  finder.find("boat");
  answers[2].resolve({ hits: [], found: 0, waiting: 0 });
  await settle();
  assert.equal(told.length, 1, "an answer for the words before says nothing");
  typed();
  answers[3].reject(new Error("no answer"));
  await settle();
  assert.deepEqual([told.at(-1).text, told.at(-1).failed, told.at(-1).files], ["boat", true, []]);
});

test("Home keeps the last change of a person: one save at a time, each later than the one before, and none for another person", async () => {
  const sent = [], timers = [];
  let who = "ann", clock = 1_000;
  const saves = createSaves({ person: () => who, browser: () => "browser:one", now: () => clock, log: { warn() {} },
    timers: { setTimeout: (act, ms) => timers.push({ act, ms }), clearTimeout() {} },
    send: (body, options) => new Promise((resolve, reject) => sent.push({ ...JSON.parse(body), options, resolve, reject })) });
  // What Home keeps may be later than this computer's clock, which was put back.
  saves.follow({ layout: { saved: { by: "browser:two", at: 5_000 } } });
  saves.save({ layout: { taskbar: ["a"] } });
  saves.save({ session: { windows: [1] } });
  saves.save({ layout: { taskbar: ["b"] }, recent_targets: ["library"] });
  assert.equal(sent.length, 1, "the next one waits");
  assert.deepEqual(sent[0].layout, { taskbar: ["a"], saved: { by: "browser:one", at: 5_001 } });
  sent[0].resolve({});
  await settle();
  assert.equal(sent.length, 2, "what waited follows in one save");
  assert.deepEqual([sent[1].layout.taskbar, sent[1].session.windows], [["b"], [1]]);
  assert.ok(sent[1].layout.saved.at > sent[1].session.saved.at && sent[1].session.saved.at > 5_001);
  assert.deepEqual(sent[1].recent_targets, ["library", JSON.stringify({ saved: sent[1].layout.saved })]);
  // No answer: what changed since then is newer and stays as it is.
  saves.save({ layout: { taskbar: ["c"] } });
  sent[1].reject(new Error("no answer"));
  await settle();
  assert.deepEqual([sent.length, timers.at(-1).ms], [2, 1_000], "it is sent again a moment later");
  saves.now();
  assert.deepEqual([sent[2].layout.taskbar, sent[2].session.windows], [["c"], [1]]);
  // Home said no. That holds nothing back.
  sent[2].reject(Object.assign(new Error("no"), { status: 403 }));
  await settle();
  assert.equal(saves.waits(), false);
  // A page that closes sends what waits beside the one that travels.
  saves.save({ layout: { taskbar: ["d"] } });
  saves.save({ layout: { taskbar: ["e"] } });
  saves.now({ closing: true });
  assert.deepEqual(sent.slice(3).map(({ layout, options }) => [layout.taskbar, options.keepalive]), [[["d"], true], [["e"], true]]);
  assert.ok(sent[4].layout.saved.at > sent[3].layout.saved.at, "Home puts no earlier one over it");
  // Somebody else is signed in now.
  saves.save({ layout: { taskbar: ["ann's"] } });
  who = "bob";
  sent[3].resolve({});
  sent[4].resolve({});
  await settle();
  assert.equal(sent.length, 5);
  assert.equal(saves.waits(), false);
});

test("typing in a checked Chat window while another saves keeps both open", async () => {
  const save = later();
  const { contents, parent, told, closed } = await twoChatWindows({
    frameFor: () => Object.assign(new EventTarget(), {
      dataset: {}, classList: { add() {} }, close() {}, asks: async () => true,
    }),
  });
  const other = contents.get("w2");
  other.frame.asks = save.answer;
  told.length = 0;
  const closing = contents.close("w1");
  await settle();
  parent.frame.dispatchEvent(new Event("input"));
  save.waiting[0](true);
  await closing;
  assert.equal(contents.get("w1"), parent);
  assert.equal(contents.get("w2"), other);
  assert.deepEqual(closed, []);
  assert.deepEqual(told.map(item => item.content), [{ id: "w1", now: "unsaved" }]);
  other.frame.asks = async () => true;
  await contents.close("w1");
  assert.equal(contents.get("w1"), null);
  assert.equal(contents.get("w2"), null);
});

test("closing the first Chat window asks the other Chat window and keeps both when it refuses", async () => {
  const asked = [];
  const frames = [];
  let refuseSecond = true;
  const { contents, starts, told } = await deskContents(undefined, undefined, {
    view: { setTimeout() {}, clearTimeout() {}, crypto: { randomUUID: () => "id" } },
    frameFor: () => {
      const frame = {
        asks: async () => {
          const id = ["w1", "w2", "w3"].find((name) => contents.get(name)?.frame === frame);
          asked.push(id);
          return !(refuseSecond && id === "w2");
        },
        close() {},
        classList: { add() {} },
        dataset: {},
        contentWindow: { postMessage() {} },
        addEventListener(type, heard) { if (type === "load") queueMicrotask(heard); },
        set src(value) { this.route = value; },
        get src() { return this.route; },
      };
      frames.push(frame);
      return frame;
    },
  });
  contents.sync({ windows: [{ id: "w1", app: "chat-room", start: "nothing" }], rails: [] });
  await settle();
  const parent = contents.get("w1");
  contents.sync({ windows: [
    { id: "w1", app: "chat-room", start: "nothing" },
    { id: "w2", app: "chat-room", start: { ticket: starts.ticket({}, null, { first: parent, number: 1 }) } },
    { id: "w3", app: "people", start: "nothing" },
  ], rails: [] });
  await settle();
  asked.length = 0;
  told.length = 0;
  await contents.close("w1");
  assert.deepEqual(asked, ["w1", "w2"]);
  assert.deepEqual(
    told.filter((item) => item.content?.now === "unsaved").map((item) => item.content.id),
    ["w1", "w2"],
    "the closing window leaves Closing::Waiting and the unsaved window comes forward",
  );
  assert.ok(contents.get("w1"), "the first window stays");
  assert.ok(contents.get("w2"), "the second window stays");
  assert.ok(contents.get("w3"), "People stays");
  assert.equal(told.some((item) => item.content?.id === "w2" && item.content.now === "gone"), false);
  asked.length = 0;
  refuseSecond = false;
  await contents.close("w2");
  assert.deepEqual(asked, ["w2"], "closing the second window asks only that window");
  assert.equal(contents.get("w2"), null);
  assert.ok(contents.get("w1"));
  contents.sync({ windows: [
    { id: "w1", app: "chat-room", start: "nothing" },
    { id: "w3", app: "people", start: "nothing" },
  ], rails: [] });
  contents.sync({ windows: [
    { id: "w1", app: "chat-room", start: "nothing" },
    { id: "w2", app: "chat-room", start: { ticket: starts.ticket({}, null, { first: parent, number: 1 }) } },
    { id: "w3", app: "people", start: "nothing" },
  ], rails: [] });
  await settle();
  asked.length = 0;
  await contents.close("w1");
  assert.deepEqual(asked, ["w1", "w2"]);
  assert.equal(contents.get("w1"), null);
});

test("a delayed scene for a closing Library window does not repeat its download launch", async () => {
  const { contents, launches } = await deskContents();
  const file = SUMMARY.desktop_objects.objects[0].uri;
  const start = { thing: { id: file, use: "download" } };
  contents.sync({ windows: [{ id: "w1", app: "library", start, closing: "no" }], rails: [] });
  await settle();
  assert.equal(launches.length, 1);
  assert.equal(launches[0].query.action, "download");
  await contents.close("w1");
  assert.equal(contents.get("w1"), null);
  // Delayed scenes that still show the window closing must not launch it again.
  contents.sync({ windows: [{ id: "w1", app: "library", start, closing: "waiting" }], rails: [] });
  contents.sync({ windows: [{ id: "w1", app: "library", start, closing: "no" }], rails: [] });
  await settle();
  assert.equal(launches.length, 1);
  assert.equal(contents.get("w1"), null);
  // Once the view removes w1, the closed marker is cleared.
  contents.sync({ windows: [], rails: [] });
});

test("a lost Library close lets the person retry Close without repeating the download", async () => {
  const sent = [];
  const received = [];
  let online = true;
  const turns = createTurns({
    timers: { setTimeout: run => queueMicrotask(run) }, log: { warn() {} },
    send: async turn => {
      sent.push(turn);
      if (online) received.push(...turn.told);
      return online ? { ok: true } : { ok: false, again: true };
    },
  });
  turns.begin([{ screen: 1 }]);
  const { contents, launches } = await deskContents(undefined, undefined, { tell: turns.tell });
  const start = { thing: { id: SUMMARY.desktop_objects.objects[0].uri, use: "download" } };
  const scene = { windows: [{ id: "w1", app: "library", start, closing: "waiting" }], rails: [] };
  contents.sync(scene);
  await settle();
  online = false;
  await contents.close("w1");
  await settle();
  const messages = () => sent.flatMap(turn => turn.told).filter(item => item.content?.id === "w1");
  assert.equal(messages().filter(item => item.content.now === "gone").length, 121);
  assert.equal(messages().filter(item => item.content.now === "stays").length, 1, "no second retry period");
  contents.sync(scene);
  online = true;
  turns.tell([{ screen: 2 }]);
  await settle();
  assert.deepEqual(received.at(-1).content, { id: "w1", now: "stays" });
  contents.sync({ windows: [{ ...scene.windows[0], closing: "again" }], rails: [] });
  await contents.close("w1");
  await settle();
  assert.deepEqual(received.at(-1).content, { id: "w1", now: "gone" });
  assert.equal(launches.length, 1);
  contents.sync({ windows: [], rails: [] });
});

test("lost stays and unsaved results reach the desktop once Home answers again", async () => {
  const results = [{ content: { id: "w1", now: "stays" } }, { content: { id: "w2", now: "unsaved" } }];
  const sent = [];
  let online = false;
  const turns = createTurns({
    timers: { setTimeout: run => queueMicrotask(run) }, log: { warn() {} },
    send: async ({ told }) => {
      sent.push(told);
      return online ? { ok: true } : { again: true };
    },
  });
  turns.begin([{ screen: 1 }, ...results]);
  await settle();
  assert.equal(sent.length, 122, "121 attempts and one recovery notice");
  assert.deepEqual(sent.at(-1), results);
  online = true;
  turns.tell([{ screen: 2 }]);
  await settle();
  turns.tell([{ screen: 3 }]);
  await settle();
  assert.deepEqual(sent.slice(122), [[{ screen: 2 }], results, [{ screen: 3 }]]);
});

for (const again of [false, true]) test(`duplicate close results get one recovery attempt (again=${again})`, async () => {
  const unsaved = () => ({ content: { id: "w2", now: "unsaved" } });
  const attempts = again ? 121 : 1;
  const sent = [];
  let online = false;
  const turns = createTurns({
    timers: { setTimeout: run => queueMicrotask(run) }, log: { warn() {} },
    send: async ({ told }) => {
      sent.push(told);
      // Stop a runaway sender so the extra attempt fails the assertion below.
      if (online || sent.length > attempts + 1) return { ok: true };
      return { ok: false, again };
    },
  });
  turns.begin([unsaved(), unsaved()]);
  await settle();
  assert.equal(sent.length, attempts + 1);
  assert.deepEqual(sent.at(-1), [unsaved()]);
  online = true;
  turns.tell([{ screen: 2 }]);
  await settle();
  turns.tell([{ screen: 3 }]);
  await settle();
  assert.deepEqual(sent.slice(attempts + 1), [[{ screen: 2 }], [unsaved()], [{ screen: 3 }]]);
});

test("a fresh close result takes precedence over a replay in the same failed turn", async () => {
  const stays = { content: { id: "w2", now: "stays" } };
  const unsaved = { content: { id: "w2", now: "unsaved" } };
  const sent = [];
  const turns = createTurns({
    timers: {}, log: { warn() {} },
    send: async ({ told }) => {
      sent.push(told);
      if (told[0].screen) turns.tell([unsaved]);
      return { ok: Boolean(told[0].screen) || sent.length > 5, again: false };
    },
  });
  turns.begin([stays]);
  await settle();
  turns.tell([{ screen: 2 }]);
  await settle();
  assert.deepEqual(sent, [[stays], [stays], [{ screen: 2 }], [unsaved, stays], [unsaved]]);
});

test("five consecutive HTTP 503 save failures keep the pending change for recovery", async () => {
  const sent = [], timers = [];
  const saves = createSaves({
    person: () => "ann", browser: () => "browser:one", now: () => 1_000, log: { warn() {} },
    timers: { setTimeout: (act, ms) => { timers.push({ act, ms }); return timers.length; }, clearTimeout() {} },
    send: (body) => new Promise((resolve, reject) => sent.push({ body: JSON.parse(body), resolve, reject })),
  });
  saves.save({ layout: { taskbar: ["library"] } });
  for (let attempt = 0; attempt < 5; attempt += 1) {
    assert.equal(sent.length, attempt + 1);
    sent[attempt].reject(Object.assign(new Error("unavailable"), { status: 503 }));
    await settle();
    if (attempt < 4) timers.at(-1).act();
  }
  assert.equal(saves.waits(), true, "the pin is not dropped after five 503 replies");
  // Service recovers and Home signals reachability.
  saves.now();
  assert.equal(sent.length, 6);
  assert.deepEqual(sent[5].body.layout.taskbar, ["library"]);
  sent[5].resolve({});
  await settle();
  assert.equal(saves.waits(), false);
});

test("when Home supplies its own page for an unavailable app, the view and the next session know it", async () => {
  const { contents, told } = await deskContents(() => ({
    target: "system", title: "System", attach_kind: "iframe", route: "/apps/system/#home_token=page",
  }));
  contents.sync({ windows: [{ id: "w1", app: "system", start: "nothing" }], rails: [] });
  await settle();
  assert.equal(told.at(-1).content.now, "home_page");
  const query = contents.kept("w1");
  assert.equal(sessionOf({ windows: [{ target: "system", query }] }).windows[0].systemPage, true);
});

test("Search for System cannot create a second This Home when the app is unavailable", async (t) => {
  const before = elastosWords.language();
  t.after(() => elastosWords.set(before));
  const { contents, told } = await deskContents(() => ({
    target: "system", title: "System", attach_kind: "iframe", route: "/apps/system/#home_token=page",
  }));
  const page = { id: "w1", app: "system", start: { settings: "home" } };
  contents.sync({ windows: [page], rails: [] });
  await settle();
  const frame = contents.get("w1").frame;
  assert.ok(frame);
  elastosWords.set("de");
  contents.sync({ windows: [page, { id: "w2", app: "system", start: "nothing" }], rails: [] });
  await settle();
  assert.equal(contents.get("w1").frame, frame);
  assert.deepEqual(told.at(-1).content.now.refused, { words: "Diese Seite wird in einem anderen Fenster gezeigt.", again: false });
  assert.equal(contents.get("w2").frame, null);
});
