// What Home's page asks while an app is open and nobody does anything, and
// what the desktop asks while its page is hidden. Counted on a clock of the test.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";
import { createAppQuestion } from "../capsules/home/browser/home-app-question.js";
import { createDeskRelay } from "../capsules/home/browser/home-desk-relay.js";
import { createHomeDesk } from "../capsules/home/browser/home-desk-host.js";
import { lateFile } from "../capsules/home/browser/home-later-part.js";

const HOUR = 60 * 60 * 1000;
const settle = async () => { for (let turn = 0; turn < 8; turn += 1) await new Promise((resolve) => setImmediate(resolve)); };

function fakeClock() {
  let now = 0, next = 1;
  const timers = new Map();
  const later = (run, ms, every) => { timers.set(next, { run, at: now + ms, every }); return next++; };
  return {
    now: () => now,
    timers,
    setTimeout: (run, ms) => later(run, ms, 0),
    setInterval: (run, ms) => later(run, ms, ms),
    clearTimeout: (id) => timers.delete(id),
    clearInterval: (id) => timers.delete(id),
    async pass(ms) {
      const end = now + ms;
      await settle();
      for (;;) {
        const [id, timer] = [...timers].filter(([, one]) => one.at <= end).sort((a, b) => a[1].at - b[1].at)[0] || [];
        if (!timer) break;
        now = timer.at;
        if (timer.every) timer.at = now + timer.every;
        else timers.delete(id);
        timer.run();
        await settle();
      }
      now = end;
    },
  };
}

function fakeDocument() {
  const listeners = new Map();
  const node = () => ({
    children: [], style: {}, open: false,
    setAttribute() {}, addEventListener() {}, focus() {},
    append(...all) { this.children.push(...all); },
    appendChild(child) { this.children.push(child); return child; },
    replaceChildren() { this.children = []; },
    showModal() { this.open = true; },
    close() { this.open = false; },
  });
  const document = {
    hidden: false, body: node(), activeElement: null,
    createElement: node, createElementNS: node,
    addEventListener: (type, run) => listeners.set(type, [...(listeners.get(type) || []), run]),
    removeEventListener: (type, run) => listeners.set(type, (listeners.get(type) || []).filter((one) => one !== run)),
    hide(hidden) {
      document.hidden = hidden;
      for (const run of listeners.get("visibilitychange") || []) run();
    },
  };
  return document;
}

const QUESTION = { id: "q-1", app: "recipes", title: ["An app asks you"], note: "It asks.", exactly: "read x",
  answers: [{ answer: "no", label: "No" }] };

function questions({ withNews = true, apps = ["run-1"] } = {}) {
  const clock = fakeClock();
  const document = fakeDocument();
  const state = { line: {}, asks: {}, reads: [], fails: false, hold: null, gone: new Set() };
  const host = createHomeDesk({ now: clock.now, store: () => ({ setItem() {} }), read: async () => ({ revision: 1 }) });
  const see = (app) => host.message({ kind: "shell-frame", targetId: "home-gui" },
    { type: "home:frame-call", requestId: "r1", homeToken: "t", kind: "read", body: { app } }, () => {});
  for (const app of apps) {
    host.opened({ capsule_id: app, opening: app });
    see(app);
  }
  const open = () => document.body.children.some((child) => child.open);
  // The desktop reads the windows of its apps all the time.
  const shown = (due) => {
    for (const app of apps) if (!state.gone.has(app)) see(app);
    return host.asked(open(), due);
  };
  const sheet = createAppQuestion({
    document, shown, clock,
    read: async (app) => {
      state.reads.push(app);
      const question = state.asks[app] || null;
      if (state.hold) await state.hold;
      if (state.fails === true || state.fails === app) throw new Error("away");
      return { question };
    },
    answer: async () => {}, openInbox() {},
    news: withNews ? { live: () => state.line, now: clock.now } : null,
  });
  sheet.start();
  return { clock, document, state, sheet, open };
}

test("an open app that asks nothing is looked at twice a minute while Home tells of questions", async () => {
  const before = questions({ withNews: false });
  await before.clock.pass(HOUR);
  assert.equal(before.state.reads.length, 1801);
  before.sheet.stop();

  const after = questions();
  await after.clock.pass(HOUR);
  assert.equal(after.state.reads.length, 121);
  after.sheet.stop();
});

test("a new question is looked at as soon as Home tells of it, and followed while it is open", async () => {
  const { clock, state, sheet, open } = questions();
  await clock.pass(4000);
  assert.equal(state.reads.length, 1);
  state.asks["run-1"] = QUESTION;
  sheet.told();
  await settle();
  assert.equal(state.reads.length, 2);
  assert.equal(open(), true);
  await clock.pass(10_000);
  assert.equal(state.reads.length, 7, "an open question is followed every two seconds");
  delete state.asks["run-1"];
  await clock.pass(2000);
  assert.equal(open(), false);
  await clock.pass(20_000);
  assert.equal(state.reads.length, 8);
  sheet.stop();
});

test("news that come during a look bring another look", async () => {
  const { clock, state, sheet, open } = questions();
  await clock.pass(2000);
  let release;
  state.hold = new Promise((resolve) => { release = resolve; });
  sheet.told();
  await settle();
  state.asks["run-1"] = QUESTION;
  sheet.told();
  state.hold = null;
  release();
  await settle();
  assert.equal(state.reads.length, 3);
  assert.equal(open(), true);
  sheet.stop();
});

test("every app on the screen is looked at after Home's news", async () => {
  const { clock, state, sheet, open } = questions({ apps: ["a", "b", "c"] });
  await clock.pass(2000);
  assert.deepEqual(state.reads, ["a", "b", "c"]);
  state.reads.length = 0;
  state.asks.c = QUESTION;
  sheet.told();
  await settle();
  assert.deepEqual(state.reads, ["a", "b", "c"]);
  assert.equal(open(), true);
  sheet.stop();

  const failing = questions({ apps: ["a", "b"] });
  await failing.clock.pass(2000);
  failing.state.reads.length = 0;
  failing.state.fails = "a";
  failing.state.asks.b = QUESTION;
  failing.sheet.told();
  await settle();
  assert.deepEqual(failing.state.reads, ["a", "b"], "a look that failed does not hold back the next app");
  assert.equal(failing.open(), true);
  failing.sheet.stop();
});

test("an app whose turn is over keeps what its next look finds", async () => {
  const { clock, state, sheet, open } = questions({ apps: ["a", "b"] });
  await clock.pass(2000);
  assert.deepEqual(state.reads, ["a", "b"]);
  state.reads.length = 0;
  sheet.told();
  await clock.pass(4000);
  assert.deepEqual([...state.reads].sort(), ["a", "b"], "a quiet app is looked at once");
  state.reads.length = 0;
  await clock.pass(30_000);
  assert.deepEqual([...state.reads].sort(), ["a", "b"], "and once when its half minute is over");
  // Between two ticks, after the turn of the last app is over.
  await clock.pass(1600);
  state.reads.length = 0;
  state.asks.a = QUESTION;
  state.asks.b = QUESTION;
  sheet.told();
  await settle();
  assert.equal(state.reads.length, 1);
  assert.equal(open(), true, "its question is shown at once");
  sheet.stop();
});

test("a slow answer about an app on the screen is kept", async () => {
  const { clock, state, sheet, open } = questions({ apps: ["a", "b"] });
  await clock.pass(2000);
  const slowly = async (ms) => {
    let release;
    state.hold = new Promise((resolve) => { release = resolve; });
    sheet.told();
    await settle();
    await clock.pass(ms);
    state.hold = null;
    release();
    await settle();
  };
  state.reads.length = 0;
  await slowly(2000);
  await clock.pass(4000);
  assert.deepEqual([...state.reads].sort(), ["a", "b"], "a quiet app is looked at once");
  state.reads.length = 0;
  state.asks.a = QUESTION;
  state.asks.b = QUESTION;
  await slowly(2000);
  assert.equal(state.reads.length, 1);
  assert.equal(open(), true, "its question is shown");
  sheet.stop();

  const left = questions({ apps: ["a", "b"] });
  await left.clock.pass(2000);
  let release;
  left.state.hold = new Promise((resolve) => { release = resolve; });
  left.state.asks.a = QUESTION;
  left.state.asks.b = QUESTION;
  left.sheet.told();
  await settle();
  const gone = left.state.reads.at(-1);
  left.state.gone.add(gone);
  delete left.state.asks[gone === "a" ? "b" : "a"];
  await left.clock.pass(8000);
  left.state.hold = null;
  release();
  await settle();
  assert.equal(left.open(), false, "an app that left the screen asks nothing");
  left.sheet.stop();
});

test("without Home's news, after a failed look and on a new line the app is looked at again", async () => {
  const { clock, document, state, sheet } = questions();
  await clock.pass(2000);
  state.line = {};
  await clock.pass(2000);
  assert.equal(state.reads.length, 2, "a new line of news");
  state.line = null;
  await clock.pass(10_000);
  assert.equal(state.reads.length, 7, "every two seconds without news");
  state.line = {};
  state.fails = true;
  await clock.pass(6000);
  assert.equal(state.reads.length, 10, "a failed look is tried again");
  state.fails = false;
  await clock.pass(2000);
  assert.equal(state.reads.length, 11);
  document.hide(true);
  await clock.pass(10_000);
  assert.equal(state.reads.length, 11, "nobody sees a hidden page");
  document.hide(false);
  await settle();
  assert.equal(state.reads.length, 12, "shown again, it looks at once");
  sheet.stop();
  assert.equal(clock.timers.size, 0);
});

test("a watcher without news that is told looks at once", async () => {
  const { clock, state, sheet, open } = questions({ withNews: false });
  await settle();
  assert.equal(state.reads.length, 1);
  state.asks["run-1"] = QUESTION;
  sheet.told();
  await settle();
  assert.equal(state.reads.length, 2);
  assert.equal(open(), true);
  sheet.stop();
  sheet.told();
  await settle();
  assert.equal(state.reads.length, 2, "a stopped watcher looks at nothing");
  await clock.pass(2000);
  assert.equal(clock.timers.size, 0);
});

function relay(document) {
  const clock = fakeClock();
  const reads = [];
  let told = 0;
  const desk = createDeskRelay({
    fetch: async (url, init) => {
      if (init.method === "POST") { told = JSON.parse(init.body).home_desk.turn; return { status: 204 }; }
      reads.push(url);
      if (told) return { status: 200, headers: { get: () => String(reads.length) }, json: async () => ({ turn: told }) };
      return { status: 204, headers: { get: () => null } };
    },
    token: () => "home", post() {}, ended: () => assert.fail("it runs"), timers: clock, document,
  });
  desk.show("desk");
  return { clock, reads, desk };
}

test("a hidden page leaves its desktop alone until it is shown or a turn is told", async () => {
  const before = relay(null);
  await before.clock.pass(HOUR);
  assert.equal(before.reads.length, 360);
  before.desk.hide();

  const document = fakeDocument();
  document.hidden = true;
  const after = relay(document);
  await after.clock.pass(HOUR);
  assert.equal(after.reads.length, 0);
  assert.equal(after.clock.timers.size, 0);
  document.hide(false);
  await settle();
  assert.equal(after.reads.length, 1, "shown again, it looks at once");
  document.hide(true);
  await after.clock.pass(HOUR);
  assert.equal(after.reads.length, 1);
  await after.desk.tell({ turn: 1, told: [] });
  await settle();
  assert.equal(after.reads.length, 2, "a turn is waited for");
  await after.clock.pass(HOUR);
  assert.equal(after.reads.length, 2);
  after.desk.hide();
  await settle();
  assert.equal(after.clock.timers.size, 0);
});

function owedRelay(reply) {
  const clock = fakeClock();
  const document = fakeDocument();
  const state = { reads: 0, ended: 0, reply };
  const desk = createDeskRelay({
    fetch: async (url, init) => {
      if (init.method === "POST") return { status: 204 };
      state.reads += 1;
      return state.reply();
    },
    token: () => "home", post() {}, ended: () => { state.ended += 1; }, timers: clock, document,
  });
  desk.show("desk");
  return { clock, document, state, desk };
}

test("a hidden page whose desktop gives no scene for a turn looks again when it is shown", async () => {
  const replies = {
    ended: () => ({ status: 404 }),
    empty: () => ({ status: 200, headers: { get: () => "1" }, json: async () => null }),
    away: () => { throw new Error("away"); },
    locked: () => ({ status: 423 }),
  };
  for (const [name, reply] of Object.entries(replies)) {
    const { clock, document, state, desk } = owedRelay(reply);
    document.hide(true);
    await desk.tell({ turn: 1, told: [] });
    await clock.pass(60_000);
    assert.deepEqual([state.reads, state.ended], [1, 0], name);
    assert.equal(clock.timers.size, 0, name);
    await desk.tell({ turn: 2, told: [] });
    await clock.pass(60_000);
    assert.deepEqual([state.reads, state.ended], [2, 0], `${name}: a new turn is looked for once`);
    state.reply = () => ({ status: 200, headers: { get: () => "2" }, json: async () => ({ turn: 2 }) });
    document.hide(false);
    await settle();
    assert.equal(state.reads, 3, `${name}: shown again, it looks at once`);
    desk.hide();
    await settle();
    assert.equal(clock.timers.size, 0, name);
  }
});

// A view that runs and has no new scene: Home answers each look after 900 ms.
function lateRelay() {
  const relay = owedRelay(null);
  relay.state.reply = () => new Promise((resolve) => {
    relay.clock.setTimeout(() => resolve({ status: 204 }), 900);
  });
  return relay;
}

test("a hidden page follows a late scene for a while and then leaves its desktop alone", async () => {
  const { clock, document, state, desk } = lateRelay();
  document.hide(true);
  await desk.tell({ turn: 1, told: [] });
  await clock.pass(9000);
  assert.equal(state.reads, 11, "a late scene is still looked for");
  await clock.pass(5000);
  const followed = state.reads;
  assert.ok(followed <= 14, `${followed} looks`);
  await clock.pass(HOUR);
  assert.deepEqual([state.reads, state.ended], [followed, 0]);
  assert.equal(clock.timers.size, 0);
  await desk.tell({ turn: 1, told: [] });
  await clock.pass(60_000);
  assert.equal(state.reads, followed + 1, "the same turn told again is looked for once");
  await desk.tell({ turn: 2, told: [] });
  await clock.pass(9000);
  assert.equal(state.reads, followed + 12, "a new turn is followed again");
  await clock.pass(60_000);
  const again = state.reads;
  await clock.pass(HOUR);
  assert.equal(state.reads, again);
  document.hide(false);
  await settle();
  assert.equal(state.reads, again + 1, "shown again, it looks at once");
  await clock.pass(90_000);
  assert.equal(state.reads, again + 101, "a shown page goes on looking");
  desk.hide();
  await clock.pass(900);
  assert.equal(clock.timers.size, 0);

  const slow = lateRelay();
  slow.document.hide(true);
  await slow.desk.tell({ turn: 1, told: [] });
  await slow.clock.pass(4500);
  slow.state.reply = () => ({ status: 200, headers: { get: () => "1" }, json: async () => ({ turn: 1 }) });
  await slow.clock.pass(900);
  assert.equal(slow.state.reads, 7, "a slow scene is taken while the page is hidden");
  assert.equal(slow.clock.timers.size, 0);
  const late = () => new Promise((resolve) => {
    slow.clock.setTimeout(() => resolve({ status: 204 }), 900);
  });
  slow.state.reply = late;
  await slow.desk.tell({ turn: 2, told: [] });
  await slow.clock.pass(60_000);
  slow.state.reply = () => ({ status: 200, headers: { get: () => "2" }, json: async () => ({ turn: 2 }) });
  await slow.desk.tell({ turn: 2, told: [] });
  await settle();
  // The view counts its turns from the beginning again.
  slow.state.reply = () => ({ status: 200, headers: { get: () => "3" }, json: async () => ({ turn: 1 }) });
  await slow.desk.tell({ turn: 1, told: [] });
  await settle();
  const before = slow.state.reads;
  slow.state.reply = late;
  await slow.desk.tell({ turn: 2, told: [] });
  await slow.clock.pass(9000);
  assert.equal(slow.state.reads, before + 11, "a turn with a number used before is followed");
  slow.desk.hide();
  await slow.clock.pass(900);
  assert.equal(slow.clock.timers.size, 0);
});

test("a turn told while a hidden page looks is looked for at once", async () => {
  const replies = {
    ended: () => ({ status: 404 }),
    empty: () => ({ status: 200, headers: { get: () => "1" }, json: async () => null }),
    away: () => { throw new Error("away"); },
    locked: () => ({ status: 423 }),
  };
  for (const [name, reply] of Object.entries(replies)) {
    let answer;
    const { clock, document, state, desk } = owedRelay(() => new Promise((resolve) => { answer = resolve; }));
    document.hide(true);
    await desk.tell({ turn: 1, told: [] });
    await settle();
    assert.equal(state.reads, 1, name);
    await desk.tell({ turn: 2, told: [] });
    state.reply = reply;
    answer(Promise.resolve().then(reply));
    await settle();
    assert.equal(state.reads, 2, name);
    desk.hide();
    await settle();
    assert.equal(clock.timers.size, 0, name);
  }

  const late = lateRelay();
  late.document.hide(true);
  await late.desk.tell({ turn: 1, told: [] });
  await late.clock.pass(60_000);
  const followed = late.state.reads;
  let answer;
  late.state.reply = () => new Promise((resolve) => { answer = resolve; });
  await late.desk.tell({ turn: 1, told: [] });
  await settle();
  assert.equal(late.state.reads, followed + 1);
  await late.desk.tell({ turn: 2, told: [] });
  answer({ status: 204 });
  await settle();
  assert.equal(late.state.reads, followed + 2, "late");
  late.desk.hide();
  await settle();
  assert.equal(late.clock.timers.size, 0);
});

test("a desktop whose last look fails while its page is hidden ends after the page is shown", async () => {
  const { clock, document, state, desk } = owedRelay(() => ({ status: 404 }));
  await desk.tell({ turn: 1, told: [] });
  await clock.pass(2000);
  assert.equal(state.reads, 2);
  document.hide(true);
  await clock.pass(60_000);
  assert.deepEqual([state.reads, state.ended], [2, 0]);
  document.hide(false);
  await settle();
  assert.deepEqual([state.reads, state.ended], [3, 1]);

  let answer;
  const late = owedRelay(() => ({ status: 404 }));
  await late.desk.tell({ turn: 1, told: [] });
  await settle();
  await late.clock.pass(2000);
  late.state.reply = () => new Promise((resolve) => { answer = resolve; });
  await late.clock.pass(2000);
  assert.equal(late.state.reads, 3);
  late.document.hide(true);
  answer({ status: 404 });
  await late.clock.pass(60_000);
  assert.deepEqual([late.state.reads, late.state.ended], [3, 0]);
  late.state.reply = () => ({ status: 404 });
  late.document.hide(false);
  await settle();
  assert.deepEqual([late.state.reads, late.state.ended], [4, 1]);
});

test("Home's page tells the questions of open apps of its news and gives the desktop its page", async () => {
  const source = readFileSync(new URL("../capsules/home/browser/home-shell-host.js", import.meta.url), "utf8");
  const part = (from, to) => {
    const start = source.indexOf(from);
    const end = source.indexOf(to, start);
    assert.ok(start >= 0 && end > start, from);
    return source.slice(start, end);
  };
  assert.match(part("const homeDesk = createHomeDesk({", "\n});"), /\n  document,\n/);
  const document = fakeDocument();
  document.body.dataset = { homeEvents: "live" };
  document.querySelector = () => null;
  const line = {};
  const shellState = { homeEventsCursor: "", homeEventsSource: line };
  const reads = [];
  const clock = fakeClock();
  const context = vm.createContext({
    document, shellState, window: clock, console, AbortSignal, Event,
    v2FrameInFront: () => true, shownHomeV2App: () => "run-1", homeDesk: { asked: () => "" },
    homeV2Frame: { dataset: { frameEpoch: "1" } },
    fetchJson: async (path) => { reads.push(path); return { question: null }; },
    getHomeAuthorityToken: () => "home", answerAppQuestion() {}, openTargetFromHomeGui() {}, refreshV2Frame: null,
    broadcastHomeRuntimeEvents() {}, requestShellSummaryRefresh() {}, say: { english: (word) => word },
    createAppQuestion, lateFile,
  });
  const watch = part("let appQuestions = null;", "\n}\n") + "\n}";
  const handle = part("function handleHomeEventsPayload(", "function scheduleHomeEventPoll(");
  vm.runInContext(handle + watch.replace(/import\(`[^`]+`\)/, "Promise.resolve({ createAppQuestion })"), context);
  context.watchAppQuestions();
  await clock.pass(10_000);
  assert.equal(reads.length, 1);
  const tell = (kind) => context.handleHomeEventsPayload({ schema: "elastos.home.events/v1", cursor: "c", events: [{ kind }] });
  tell("library.changed");
  await settle();
  assert.equal(reads.length, 1);
  tell("inbox.changed");
  await settle();
  assert.equal(reads.length, 2);
  tell("home.summary.changed");
  await settle();
  assert.equal(reads.length, 3);
  context.homeV2Frame.dataset.frameEpoch = "2";
  await clock.pass(2000);
  assert.equal(reads.length, 4, "the app was opened again");
  delete document.body.dataset.homeEvents;
  await clock.pass(4000);
  assert.equal(reads.length, 6);
});
