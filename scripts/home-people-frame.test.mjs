// People draws in Home's panel. Two of its buttons are for Home's page: they
// open Chat with a contact, and Inbox. The page's own functions are tried here.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";
import { copyShownText } from "../capsules/home/browser/home-clipboard-host.js";

const read = (path) => readFileSync(new URL(`../${path}`, import.meta.url), "utf8");
const host = read("capsules/home/browser/home-shell-host.js");

function sourceFunction(name) {
  const start = host.search(new RegExp(`^(async )?function ${name}\\(`, "m"));
  assert.ok(start >= 0, name);
  return host.slice(start, host.indexOf("\n}", start) + 2);
}

const KEY = "0123456789abcdef01234567";
const contact = (more = {}) => ({ contact_id: `contact:${KEY}`, display_name: "Anna", can_message: true,
  conversation_id: "direct:sha256:ab", ...more });

function page(contacts, fresh = contacts) {
  const opened = [];
  const posts = [];
  let dismissed = 0;
  let refreshed = 0;
  const shellState = { currentSummary: { people: { contacts } } };
  const context = vm.createContext({
    shellState, console: { warn() {} }, homeAuthorityToken: "home-token", shownV2App: "people", homeV2Frame: null,
    openTargetFromHomeGui: async (target, options) => { opened.push([target, { ...options.query }]); },
    dismissHomeV2Frame: () => { dismissed += 1; },
    refreshShellSummary: async () => { refreshed += 1; shellState.currentSummary = { people: { contacts: fresh } }; },
    fetch: async (path, options) => {
      posts.push([path, JSON.parse(options.body)]);
      return { ok: true, status: 204, text: async () => "" };
    },
  });
  const sources = host.match(/^const SHELL_MESSAGE_OPEN_TARGET_SOURCES = [\s\S]*?^\}\);/m)[0];
  vm.runInContext([sources, ...["peopleOpens", "openForHomeV2Frame", "shownHomeV2App", "pressHomeV2Frame"].map(sourceFunction)].join("\n"), context);
  return { press: (action, app = "people") => context.pressHomeV2Frame({ app, revision: 3, action }),
    opened, posts, dismissed: () => dismissed, refreshed: () => refreshed };
}

test("Message opens Chat with that contact, and Home shows it in front", async () => {
  const f = page([contact({ contact_id: "contact:ffffffffffffffffffffffff", conversation_id: "other" }), contact()]);
  assert.equal((await f.press(`open.chat-room.${KEY}`)).status, 204);
  assert.deepEqual(f.opened, [["chat-room", { conversation_id: "direct:sha256:ab" }]]);
  assert.equal(f.dismissed(), 1);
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
    assert.deepEqual([f.opened, f.posts, f.dismissed()], [[], [], 0], action);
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
