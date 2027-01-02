import assert from "node:assert/strict";
import test from "node:test";
import { bindAppRights } from "../capsules/home/browser/settings/app-rights-section.js";

function element(tag, page) {
  const children = [];
  return {
    children, dataset: {}, focus() { page.activeElement = this; }, append: (...nodes) => children.push(...nodes),
    replaceChildren: (...nodes) => { children.splice(0, children.length, ...nodes); },
    setAttribute(name, value) { this[name] = value; },
  };
}

function panel(replies) {
  const document = { querySelector: () => section, createElement: tag => element(tag, document) };
  const list = element("div", document), status = element("p", document);
  list.querySelectorAll = () => buttons(list);
  const section = { hidden: true, querySelector: key => key === "[role=status]" ? status : list };
  const calls = [];
  const load = bindAppRights(document, async (path, init) => {
    assert.equal(init.headers["x-elastos-home-token"], "system");
    calls.push([path, init.method ?? "GET", init.body && JSON.parse(init.body)]);
    const reply = await replies.shift();
    if (reply.status) throw Object.assign(new Error(), reply);
    return reply;
  }, extra => ({ ...extra, "x-elastos-home-token": "system" }));
  const words = node => [node.textContent, ...(node.children ?? []).flatMap(words)].filter(Boolean);
  const buttons = node => node.onclick ? [node] : (node.children ?? []).flatMap(buttons);
  return { document, section, list, status, calls, load, words: () => words(list), buttons: () => buttons(list) };
}

const does = "send messages to your contacts as you";
const open = (rights, more) => ({ apps: [{ launch: "l-1", app: "\"Chat\"", opened_by_another: false, rights }], ...more });
const right = { id: "r-1", does, unfinished: false };
const file = { id: "r-2", does: "read \"note.txt\" in its own folder", unfinished: false };
const NOTHING = "You allowed this app nothing, or took it back.";

test("each app is shown with its rights, and one press takes one right back", async () => {
  const view = panel([open([right, file]), open([file])]);
  await view.load(true);
  assert.equal(view.section.hidden, false);
  assert.deepEqual(view.words(), ["\"Chat\"", `It can ${does}.`, "Take back", `It can ${file.does}.`, "Take back"]);
  const [send] = view.buttons();
  assert.equal(send["aria-label"], `Take back: "Chat" can ${does}`);
  send.focus();
  await send.onclick();
  assert.deepEqual(view.calls[1], ["/api/apps/system/app-rights/withdraw", "POST", { launch: "l-1", right: "r-1" }]);
  assert.deepEqual(view.words(), ["\"Chat\"", `It can ${file.does}.`, "Take back"]);
  // It says what is gone, what no longer works, and how it could come back.
  assert.equal(view.status.textContent, `"Chat" can no longer ${does}. If it needs this again, it asks you in Inbox.`);
  assert.equal(view.document.activeElement, view.status, "the keyboard goes to what became of it");
});

test("no open app, an app without rights, another person's app, and a name with markup", async () => {
  const theirs = open([{ ...right, does: "<b>x</b>" }]);
  theirs.apps[0].opened_by_another = true;
  const view = panel([{ apps: [] }, open([]), theirs]);
  await view.load(true);
  assert.deepEqual(view.words(), ["No app is open."]);
  await view.load();
  assert.deepEqual(view.words(), ["\"Chat\"", NOTHING]);
  await view.load();
  assert.deepEqual(view.words(), ["\"Chat\"", "Another person on this Home opened it.", "It can <b>x</b>.", "Take back"]);
});

test("a change that did not fully work says so and shows what is true now", async () => {
  const unfinished = { ...right, unfinished: true };
  for (const [status, words, left] of [
    [502, /^Home could not finish\. "Chat" may still send messages .* Try again\.$/, [unfinished]],
    [404, /^"Chat" had already lost this right/, []],
    [500, /may still send messages/, [right]],
  ]) {
    const view = panel([open([right]), { status }, open(left)]);
    await view.load(true);
    await view.buttons()[0].onclick();
    assert.match(view.status.textContent, words);
    assert.equal(view.calls.length, 3);
    assert.equal(view.buttons().length, left.length);
  }
});

test("a Home without such a list shows none, and a failed look keeps what was known", async () => {
  for (const status of [501, 403]) {
    const view = panel([{ status }]);
    await view.load(true);
    assert.equal(view.section.hidden, true);
  }
  const view = panel([{ status: 503 }, open([right]), { status: 503 }, open([right])]);
  await view.load(true);
  assert.equal(view.section.hidden, false);
  assert.match(view.status.textContent, /could not say/);
  assert.deepEqual(view.words(), [], "unknown is not called empty");
  await view.load();
  assert.equal(view.status.textContent, "");
  await view.load();
  assert.match(view.status.textContent, /could not say/);
  assert.equal(view.buttons().length, 1);
  await view.load();
  assert.equal(view.status.textContent, "");
});

test("an answer that comes late does not bring a right back", async () => {
  const waiting = [];
  const view = panel({ shift: () => new Promise(done => waiting.push(done)) });
  const first = view.load(true);
  waiting.shift()(open([right]));
  await first;
  const before = view.load();
  const change = view.buttons()[0].onclick();
  await view.load();
  await view.buttons()[0].onclick();
  assert.equal(view.calls.length, 3);
  const [late, done] = waiting;
  done(open([]));
  await change;
  late(open([right]));
  await before;
  assert.equal(view.buttons().length, 0);
  assert.match(view.status.textContent, /^"Chat" can no longer send messages/);
});

test("what Home could not finish stays on screen until it is confirmed", async () => {
  const unfinished = open([{ ...right, unfinished: true }]);
  const view = panel([unfinished, unfinished, open([])]);
  for (let visit = 0; visit < 2; visit++) {
    await view.load(true);
    assert.match(view.words().join(" "), /could not confirm that this right is gone/);
    assert.equal(view.buttons()[0].textContent, "Try again");
  }
  await view.buttons()[0].onclick();
  assert.deepEqual(view.words(), ["\"Chat\"", NOTHING]);
});

test("an app that can go on through another right is not called stopped", async () => {
  const newer = { ...right, id: "r-3" };
  const view = panel([open([{ ...right, unfinished: true }, newer]), open([newer], { still: does })]);
  await view.load(true);
  await view.buttons()[0].onclick();
  assert.deepEqual(view.words(), ["\"Chat\"", `It can ${does}.`, "Take back"]);
  assert.match(view.status.textContent, /can still send messages .*it was also allowed to send messages .*Take that back too/);
});

test("an app that keeps a part of what is gone is not called stopped", async () => {
  const folder = { id: "r-5", does: 'read "Photos/*"', unfinished: false };
  const photos = ["a", "b"].map(name => ({ id: name, does: `read "Photos/${name}.png"`, unfinished: false }));
  const view = panel([open([folder, ...photos]), open(photos, { parts: photos.map(photo => photo.does) })]);
  await view.load(true);
  await view.buttons()[0].onclick();
  assert.equal(view.buttons().length, 2);
  assert.equal(view.status.textContent, 'You took this back, but "Chat" can still read "Photos/a.png" and read "Photos/b.png". Take that back too to stop it.');
});

test("news from Home leaves the last words and the keyboard, until the list is another one", async () => {
  const view = panel([open([right, file]), open([file]), open([file]), open([{ ...right, id: "r-4" }, file])]);
  await view.load(true);
  await view.buttons()[0].onclick();
  const said = view.status.textContent;
  view.buttons()[0].focus();
  const held = view.document.activeElement;
  await view.load();
  assert.equal(view.document.activeElement, held, "the same list is not drawn again");
  assert.equal(view.status.textContent, said);
  // The person allowed it again in Inbox, so it is no longer true.
  await view.load();
  assert.equal(view.status.textContent, "");
  assert.equal(view.buttons().length, 2);
  assert.equal(view.document.activeElement, view.buttons()[1]);
});

test("what is said of an older press does not cover what a newer one says", async () => {
  const waiting = [];
  const view = panel({ shift: () => new Promise(done => waiting.push(done)) });
  const list = [{ ...right, id: "r-3" }, file];
  const opened = view.load(true);
  waiting.shift()(open([right, ...list]));
  await opened;
  const first = view.buttons()[0].onclick();
  waiting.shift()({ status: 502 });
  await new Promise(setImmediate);
  // Home is asked for the list anew. Meanwhile the person takes another right back.
  const [look] = waiting.splice(0);
  const second = view.buttons()[2].onclick();
  waiting.shift()(open([right, list[0]], { still: file.does }));
  await second;
  look(open([right, ...list]));
  await first;
  assert.match(view.status.textContent, /^You took this back, but "Chat" can still read "note\.txt".*Take that back too/);
  assert.equal(view.buttons().length, 2);
});

test("a list that could not be read again says so beside what became of the press", async () => {
  const view = panel([open([right]), { status: 404 }, { status: 503 }, open([right])]);
  await view.load(true);
  await view.buttons()[0].onclick();
  assert.match(view.status.textContent, /^"Chat" had already lost this right.*could not say/);
  assert.equal(view.buttons().length, 1, "what was known stays");
  // Now it is known again, so only the end of the press is left.
  await view.load();
  assert.match(view.status.textContent, /^"Chat" had already lost this right/);
  assert.doesNotMatch(view.status.textContent, /could not say/);
});
