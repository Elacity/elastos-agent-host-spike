import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { createHomeView, homeViewFacts, homeViewWish } from "./home-view-frame.js";

const page = (name) => readFileSync(new URL(name, import.meta.url), "utf8");

function element(tag, doc) {
  const listeners = [];
  return {
    tag, ownerDocument: doc, children: [], dataset: {}, style: {}, textContent: "", disabled: false,
    appendChild(child) { this.children.push(child); return child; },
    removeChild(child) { this.children.splice(this.children.indexOf(child), 1); return child; },
    insertBefore(child, next) { this.children.splice(this.children.indexOf(next), 0, child); return child; },
    replaceChildren() { this.children.length = 0; },
    contains(other) { return this === other || this.children.some((child) => child.contains(other)); },
    setAttribute(name, value) { this[name] = value; },
    getAttribute(name) { return this[name] ?? null; },
    removeAttribute(name) { delete this[name]; },
    addEventListener(_type, listener) { listeners.push(listener); },
    querySelector() { return null; },
    focus() {},
    click() { return Promise.all(listeners.map((listener) => listener({ target: this }))); },
  };
}

function mounted(answers, press = () => ({ ok: true, status: 204, text: "" })) {
  const doc = { activeElement: null, createElement: (tag) => element(tag, doc), getElementById: () => null };
  const root = element("section", doc);
  const status = element("p", doc);
  const seen = { acts: [], again: 0, failed: [], presses: [] };
  let tick;
  const view = createHomeView(root, status, {
    read: async (app) => {
      assert.equal(app, "home-cli");
      const answer = answers.length > 1 ? answers.shift() : answers[0];
      if (answer instanceof Error) throw answer;
      return answer;
    },
    press: async (sent) => { seen.presses.push(sent.action); return press(sent); },
    submit: async () => ({}),
    change: async () => ({}),
    act: async (wish) => { seen.acts.push(wish); },
    again: () => { seen.again += 1; },
    failed: (target) => seen.failed.push(target),
    timers: { setInterval: (callback) => { tick = callback; return 1; }, setTimeout: () => 0, clearTimeout: () => {} },
  });
  const settle = async () => { for (let turn = 0; turn < 20; turn += 1) await null; };
  const poll = async () => { tick(); await settle(); };
  const button = (action, node = root) => node.dataset.action === action
    ? node : node.children.map((child) => button(action, child)).find(Boolean);
  return { view, root, status, seen, poll, settle, button };
}

const button = (action) => ({ kind: "button", action, disabled: false, spans: [{ text: action }] });
const screen = (revision, ...actions) => ({ revision, nodes: actions.map(button) });
const start = { target: "home-cli", app: "home-cli", title: "Terminal", facts: "one" };

test("only Home's own names ask Home's page for something", () => {
  assert.deepEqual(homeViewWish("home.open.library"), { kind: "open", target: "library" });
  assert.deepEqual(homeViewWish("home.view.home-gui"), { kind: "desktop" });
  assert.deepEqual(homeViewWish("home.sign-out"), { kind: "sign-out" });
  for (const own of ["apps.more", "home.open.", "home.open.A", "home.open.a/b", "xhome.open.a", "home.view.other",
    `home.open.${"a".repeat(55)}`]) assert.equal(homeViewWish(own), null, own);
});

test("current and older Terminal Desktop buttons ask Home for the same desktop", async () => {
  for (const action of ["home.view.home-desk", "home.view.home-gui"]) {
    const desktop = { ...button(action), spans: [{ text: "Desktop" }] };
    const { view, seen, settle, button: find } = mounted([{ revision: 1, nodes: [desktop] }]);
    view.show(start);
    await settle();
    const control = find(action);
    assert.equal(control.children[0].textContent, "Desktop");
    assert.deepEqual(seen.acts, []);
    await control.click();
    assert.deepEqual(seen.presses, [action]);
    assert.deepEqual(seen.acts, [{ kind: "desktop" }], action);
  }
});

test("what a view shows changes the facts, and nothing else does", () => {
  const summary = () => ({
    authority: { principal_id: "p" }, runtime: { version: "3.0.0", pid: 4 },
    identity: { profile: null, profile_setup_display_name: "An" },
    targets: [{ target: "library", title: "Library", description: "Files" }],
    notifications: { unread_count: 1, entries: [{ id: "a", read: false, created_at: 5, title: "Bo asks", body: "To join" }] },
    people: { contacts: [{ contact_id: "c", display_name: "Bo" }] },
  });
  const before = homeViewFacts(summary());
  assert.equal(homeViewFacts({ ...summary(), runtime: { version: "3.0.0", pid: 9 }, browser_state: { x: 1 } }), before);
  // Each word that Terminal shows, also when it changes under the same id.
  for (const [what, change] of Object.entries({
    "the version": (now) => { now.runtime.version = "3.0.1"; },
    "the person": (now) => { now.identity.profile = { display_name: "Ann" }; },
    "the person before the Profile": (now) => { now.identity.profile_setup_display_name = "Ann"; },
    "the name of an app": (now) => { now.targets[0].title = "Files"; },
    "what an app is about": (now) => { now.targets[0].description = "All files"; },
    "how many are new": (now) => { now.notifications.unread_count = 2; },
    "whether it was read": (now) => { now.notifications.entries[0].read = true; },
    "the order in Inbox": (now) => { now.notifications.entries[0].created_at = 6; },
    "the title in Inbox": (now) => { now.notifications.entries[0].title = "Bea asks"; },
    "the text in Inbox": (now) => { now.notifications.entries[0].body = "To join Garden"; },
    "the name of a contact": (now) => { now.people.contacts[0].display_name = "Bea"; },
  })) {
    const now = summary();
    change(now);
    assert.notEqual(homeViewFacts(now), before, what);
  }
  assert.doesNotThrow(() => homeViewFacts(null));
});

test("each word that Home tells a view changes the facts, also under the same id", () => {
  const summary = () => ({
    authority: { principal_id: "p" }, runtime: { version: "3.0.0" },
    identity: { profile: { display_name: "Ada" }, profile_setup_display_name: "Ada" },
    targets: [{ target: "library", title: "Library", description: "Files" }],
    notifications: { unread_count: 11, entries: [{ id: "a", read: false, title: "Alice", body: "Hello", created_at: 1 }] },
    people: { contacts: [{ contact_id: "c", display_name: "Bob" }] },
  });
  const before = homeViewFacts(summary());
  const words = {
    "the version": (now) => { now.runtime.version = "3.0.1"; },
    "the person": (now) => { now.identity.profile.display_name = "Eve"; },
    "the person before a Profile": (now) => { now.identity.profile_setup_display_name = "Eve"; },
    "the unread count": (now) => { now.notifications.unread_count = 12; },
    "an app": (now) => { now.targets[0].target = "chat"; },
    "an app's title": (now) => { now.targets[0].title = "Files"; },
    "an app's description": (now) => { now.targets[0].description = "Your files"; },
    "a notice's title": (now) => { now.notifications.entries[0].title = "Alice B"; },
    "a notice's text": (now) => { now.notifications.entries[0].body = "Hello again"; },
    "a notice's time": (now) => { now.notifications.entries[0].created_at = 2; },
    "a contact's name": (now) => { now.people.contacts[0].display_name = "Rob"; },
  };
  const kept = Object.keys(words).filter((word) => {
    const now = summary();
    words[word](now);
    return homeViewFacts(now) === before;
  });
  assert.deepEqual(kept, []);
});

test("the notes of the next release do not say that Terminal stays closed", () => {
  const next = page("../../../elastos/CHANGELOG.md").split(/^## \[/m)[1];
  assert.doesNotMatch(next, /\bterminal\b[^.\n]*\bdoes not start\b/i);
});

test("Home acts on a button of the view only after the Runtime took the press", async () => {
  let ok = true;
  const { view, root, seen, poll, settle, button: find } = mounted(
    [screen(1, "home.open.library", "apps.more")],
    () => (ok ? { ok: true, status: 204, text: "" } : { ok: false, status: 409, text: "revision" }),
  );
  view.show(start);
  await settle();
  assert.equal(root.dataset.title, "Terminal");
  assert.equal(view.shows("home-cli"), true);
  ok = false;
  await find("home.open.library").click();
  assert.deepEqual([seen.presses, seen.acts], [["home.open.library"], []]);
  ok = true;
  view.hide();
  view.show(start);
  await poll();
  await find("apps.more").click();
  assert.deepEqual(seen.acts, []);
  await find("home.open.library").click();
  assert.deepEqual(seen.acts, [{ kind: "open", target: "library" }]);
});

test("a view that ended is started once more, and then the person hears it", async () => {
  const { view, seen, poll, settle } = mounted([screen(1, "a"), { revision: 0, nodes: [] }]);
  view.show(start);
  await settle();
  for (let turn = 0; turn < 3; turn += 1) await poll();
  assert.deepEqual([seen.again, seen.failed, view.facts], [1, [], ""]);
  for (let turn = 0; turn < 3; turn += 1) await poll();
  assert.deepEqual([seen.again, seen.failed], [1, ["home-cli"]]);
});

test("Terminal retries once and offers recovery after repeated 503 responses", async () => {
  const down = Object.assign(new Error("unavailable"), { status: 503 });
  const { view, seen, poll, settle, button } = mounted([screen(1, "a"), down, down, screen(2, "b"), down]);
  view.show(start);
  await settle();
  await poll();
  assert.ok(button("a"), "one missed poll keeps the current screen");
  for (let turn = 0; turn < 4; turn += 1) await poll();
  assert.equal(seen.again, 0);
  await poll();
  assert.deepEqual([seen.again, seen.failed, view.facts], [1, [], ""]);
  for (let turn = 0; turn < 3; turn += 1) await poll();
  assert.deepEqual([seen.again, seen.failed], [1, ["home-cli"]]);
});

test("a hidden view asks for nothing, and an answer that does not come is said", async () => {
  const { view, root, status, poll, settle } = mounted([new Error("offline"), screen(1, "a")]);
  await poll();
  view.show(start);
  await settle();
  assert.match(status.textContent, /does not answer/);
  await poll();
  assert.equal(status.textContent, "");
  view.hide();
  assert.equal(view.shows("home-cli"), false);
  assert.equal(root.dataset.app, undefined);
  await poll();
});

test("one answer that is lost in between is said only until the next one comes", async () => {
  const { view, status, poll, settle } = mounted([screen(1, "a"), new Error("offline"), screen(2, "a")]);
  view.show(start);
  await settle();
  assert.equal(status.textContent, "");
  await poll();
  assert.match(status.textContent, /does not answer/);
  await poll();
  assert.equal(status.textContent, "");
});

test("Home's page draws a view beside the frame of a page view, never as an app window", () => {
  const host = page("./home-shell-host.js");
  assert.match(page("./index.html"), /id="active-shell-root"[\s\S]*id="home-view-frame"[\s\S]*id="shell-host-recovery"/);
  assert.match(host, /launched\.role !== "shell" &&\n\s+capsuleId/);
  assert.match(host, /function clearActiveShellFrameSource\(\) \{\n  homeView\.hide\(\);/);
});
