import assert from "node:assert/strict";
import test from "node:test";
import { bindAppRights } from "../capsules/system/browser/app-rights-section.js";

function element() {
  const children = [];
  return {
    children, append: (...nodes) => children.push(...nodes),
    replaceChildren: (...nodes) => { children.splice(0, children.length, ...nodes); },
    setAttribute(name, value) { this[name] = value; },
  };
}

function panel(replies) {
  const list = element(), status = {};
  const section = { hidden: true, querySelector: key => key === "[role=status]" ? status : list };
  const document = { querySelector: () => section, createElement: element };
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
  return { section, list, status, calls, load, words: () => words(list), buttons: () => buttons(list) };
}

const sentence = "Chat wants to send messages to your contacts as you.";
const open = rights => ({ apps: [{ launch: "l-1", app: "Chat", rights }] });
const right = { id: "r-1", sentence };

test("each open app is shown with its rights, and one press takes a right back", async () => {
  const view = panel([open([right]), open([])]);
  await view.load();
  assert.equal(view.section.hidden, false);
  assert.deepEqual(view.words(), ["Chat", sentence, "Withdraw"]);
  const [withdraw] = view.buttons();
  assert.equal(withdraw["aria-label"], `Withdraw: ${sentence}`);
  await withdraw.onclick();
  assert.deepEqual(view.calls[1], ["/api/apps/system/app-rights/withdraw", "POST", { launch: "l-1", right: "r-1" }]);
  assert.deepEqual(view.words(), ["Chat", "This app has no rights that you approved."]);
  assert.equal(view.status.textContent, "Chat no longer has that right.");
});

test("no open app, and a name with markup stays text", async () => {
  const view = panel([{ apps: [] }, open([{ id: "r-1", sentence: "<b>x</b>" }])]);
  await view.load();
  assert.deepEqual(view.words(), ["No app is open."]);
  await view.load();
  assert.deepEqual(view.words(), ["Chat", "<b>x</b>", "Withdraw"]);
});

test("a withdrawal that did not fully work says so and shows what is true now", async () => {
  const unfinished = { ...right, unfinished: true };
  for (const [status, words] of [[502, /Try again/], [404, /no longer has that right/], [500, /Try again/]]) {
    const view = panel([open([right]), { status }, open(status === 502 ? [unfinished] : status === 500 ? [right] : [])]);
    await view.load();
    await view.buttons()[0].onclick();
    assert.match(view.status.textContent, words);
    assert.equal(view.calls.length, 3);
    assert.equal(view.buttons().length, status === 404 ? 0 : 1);
  }
});

test("the part stays hidden when Home cannot answer", async () => {
  const view = panel([{ status: 501 }]);
  await view.load();
  assert.equal(view.section.hidden, true);
});

test("an answer that comes late does not bring a withdrawn right back", async () => {
  const waiting = [];
  const view = panel({ shift: () => new Promise(done => waiting.push(done)) });
  const first = view.load();
  waiting.shift()(open([right]));
  await first;
  const before = view.load();
  const withdrawal = view.buttons()[0].onclick();
  await view.load();
  await view.buttons()[0].onclick();
  assert.equal(view.calls.length, 3);
  const [late, done] = waiting;
  done(open([]));
  await withdrawal;
  late(open([right]));
  await before;
  assert.equal(view.buttons().length, 0);
  assert.equal(view.status.textContent, "Chat no longer has that right.");
});

test("a withdrawal that Home could not finish stays on screen until it is confirmed", async () => {
  const unfinished = open([{ ...right, unfinished: true }]);
  const view = panel([unfinished, unfinished, open([])]);
  for (let visit = 0; visit < 2; visit++) {
    await view.load();
    assert.match(view.words().join(" "), /took this back, and Home could not finish/);
    assert.equal(view.buttons()[0].textContent, "Try again");
  }
  await view.buttons()[0].onclick();
  assert.deepEqual(view.words(), ["Chat", "This app has no rights that you approved."]);
});

test("a newer approval of the same right is not called gone", async () => {
  const newer = { id: "r-2", sentence };
  const view = panel([open([{ ...right, unfinished: true }, newer]), open([newer])]);
  await view.load();
  await view.buttons()[0].onclick();
  assert.deepEqual(view.words(), ["Chat", sentence, "Withdraw"]);
  assert.match(view.status.textContent, /still has this right, because you approved it again/);
});
