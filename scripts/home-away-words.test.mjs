// What the page for a silent Home says, and when the open page shows it.
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import {
  CARD_AFTER_MS,
  LATE_AFTER_MS,
  LEAVING_REASONS,
  LOOK_EVERY_MS,
  awayWords,
  clearOlderWorkers,
  createHomeAway,
  deviceKind,
  homeIsOnThisComputer,
  keepAwayPage,
  lookForHome,
  readLastSeen,
  whenWords,
} from "../capsules/home/browser/home-link-status.js";

const NOON = new Date(2026, 11, 24, 12, 0).getTime();
const at = (day, hour, minute) => new Date(2026, 11, day, hour, minute).getTime();
const time = (ms) => new Date(ms).toLocaleTimeString([], { hour: "numeric", minute: "2-digit" });

const everyCase = () => {
  const all = [];
  for (const device of ["phone", "tablet", "computer"]) {
    for (const onThisComputer of [false, true]) {
      for (const connected of [false, true]) {
        for (const leaving of ["", ...LEAVING_REASONS]) {
          for (const open of [false, true]) {
            for (const silentSince of [NOON - 1_000, NOON - LATE_AFTER_MS - 1]) {
              for (const lastSeen of [0, at(24, 9, 12)]) {
                all.push({ device, onThisComputer, connected, leaving, open, silentSince, lastSeen, now: NOON });
              }
            }
          }
        }
      }
    }
  }
  return all;
};

test("in every case the page names both sides, blames one, and says that nothing is lost", () => {
  for (const facts of everyCase()) {
    const words = awayWords(facts);
    const said = [words.title, words.lead, words.device.name, words.device.state, words.home.name, words.home.state, words.looking, words.stays];
    const label = JSON.stringify(facts);
    assert.ok(said.every((sentence) => typeof sentence === "string" && sentence.length > 3), label);
    assert.doesNotMatch(said.join(" "), /internet|network|carrier|\bdid\b|undefined|NaN/i, label);
    assert.equal(words.device.fine, facts.onThisComputer || facts.connected, label);
    assert.equal(words.home.silent, words.device.fine, `${label}: one side is silent, not both`);
    assert.match(words.stays, facts.open ? /still here/ : /^Your files stay where they are/, label);
    // A page on Home's own computer proves that the computer is awake.
    if (facts.onThisComputer) assert.doesNotMatch(said.join(" "), /asleep|switched off|at home/, label);
    // The reason is a guess unless Home said it.
    if (!facts.leaving && words.device.fine) assert.match(words.lead, /^Most often /, label);
  }
});

test("Home's last word replaces the guess, and an update that takes too long is not called short", () => {
  const facts = { device: "phone", lastSeen: at(24, 9, 12), silentSince: NOON - 1_000, now: NOON };
  assert.deepEqual(awayWords({ ...facts, leaving: "stop" }).home,
    { name: "Your computer at home", state: `Closed today at ${time(facts.lastSeen)}`, silent: true });
  assert.equal(awayWords({ ...facts, leaving: "stop" }).title, "Your Home is closed");
  assert.equal(awayWords({ ...facts, leaving: "stop", open: true }).lead,
    "It was closed on the computer, or the computer was switched off. Open it there, and Home goes on by itself.");
  assert.equal(awayWords({ ...facts, leaving: "update" }).title, "Home will be right back");
  assert.equal(awayWords({ ...facts, leaving: "restart" }).home.state, "Starting again");
  const late = awayWords({ ...facts, leaving: "update", silentSince: NOON - LATE_AFTER_MS - 1 });
  assert.equal(late.title, "Your Home is not answering");
  assert.equal(late.lead, "It was putting in an update and is not back yet. Have a look at the computer at home.");
  assert.match(late.home.state, /^Last seen today/);
});

test("the time last seen reads like a person says it", () => {
  assert.equal(whenWords(at(24, 9, 12), NOON), `today at ${time(at(24, 9, 12))}`);
  assert.equal(whenWords(at(23, 23, 59), NOON), `yesterday at ${time(at(23, 23, 59))}`);
  assert.equal(whenWords(at(20, 8, 0), NOON), `on Sunday at ${time(at(20, 8, 0))}`);
  assert.equal(whenWords(at(3, 8, 0), NOON), `on 3 December at ${time(at(3, 8, 0))}`);
  assert.match(whenWords(new Date(2025, 11, 3, 8).getTime(), NOON), /^on 3 December 2025 at /);
});

test("last seen uses the chosen language for the time, weekday and month", () => {
  const before = elastosWords.language();
  try {
    elastosWords.set("de");
    const clock = time => new Date(time).toLocaleTimeString("de", { hour: "numeric", minute: "2-digit" });
    assert.equal(whenWords(at(23, 23, 59), NOON), `gestern um ${clock(at(23, 23, 59))}`);
    assert.equal(whenWords(at(20, 8, 0), NOON), `am Sonntag um ${clock(at(20, 8, 0))}`);
    assert.equal(whenWords(at(3, 8, 0), NOON), `am 3. Dezember um ${clock(at(3, 8, 0))}`);
  } finally {
    elastosWords.set(before);
  }
});

test("a device is named by its screen and its pointer, Home's own computer by its address", () => {
  const view = (coarse, width, height) => ({ matchMedia: () => ({ matches: coarse }), screen: { width, height } });
  assert.equal(deviceKind(view(true, 390, 844)), "phone");
  assert.equal(deviceKind(view(true, 844, 390)), "phone");
  assert.equal(deviceKind(view(true, 820, 1180)), "tablet");
  assert.equal(deviceKind(view(false, 390, 844)), "computer");
  for (const here of ["localhost", "127.0.0.1", "[::1]"]) assert.equal(homeIsOnThisComputer(here), true, here);
  for (const away of ["home.example.com", "localhost.example.com", "192.168.42.20", "127.example.com"]) {
    assert.equal(homeIsOnThisComputer(away), false, away);
  }
});

test("only Home's own page counts as Home", async () => {
  const page = (body, status = 200) => async () => new Response(body, { status });
  const look = (ask) => lookForHome({ path: "/home/", ask, deadlineMs: 50 });
  assert.equal(await look(page('<html data-home-shell-host="boot">')), "home");
  assert.equal(await look(page("<h1>Welcome to the hotel</h1>")), "");
  assert.equal(await look(page('<html data-home-shell-host="boot">', 500)), "");
  assert.equal(await look(page("Bad Gateway", 502)), "between");
  assert.equal(await look(async () => { throw new TypeError("Failed to fetch"); }), "");
  const never = (_path, { signal }) => new Promise((_done, fail) => signal.addEventListener("abort", () => fail(signal.reason)));
  assert.equal(await look(never), "", "a look has an end");
  // The page a device keeps must not take itself for Home.
  assert.doesNotMatch(await readFile(new URL("../capsules/home/browser/away.html", import.meta.url), "utf8"), /data-home-shell-host=/);
  assert.match(await readFile(new URL("../capsules/home/browser/index.html", import.meta.url), "utf8"), /data-home-shell-host=/);
});

// Just enough of a page for the card.
class Part {
  constructor(tag) { Object.assign(this, { tag, className: "", hidden: false, dataset: {}, parts: [], attributes: {}, text: "", presses: [] }); }
  append(...parts) { this.parts.push(...parts); }
  replaceChildren(...parts) { this.parts = parts; }
  get firstChild() { return this.parts[0]; }
  setAttribute(name, value) { this.attributes[name] = value; }
  addEventListener(type, press) { if (type === "click") this.presses.push(press); }
  set textContent(text) { this.text = text; }
  get textContent() { return this.text; }
  all() { return [this, ...this.parts.flatMap((part) => part instanceof Part ? part.all() : [])]; }
  querySelector(name) { return this.all().find((part) => ` ${part.className} `.includes(` ${name.slice(1)} `)) ?? null; }
}

function openPage({ storage = new Map(), look = async () => "" } = {}) {
  const document = { createElement: (tag) => new Part(tag), createElementNS: (_space, tag) => new Part(tag) };
  const root = new Part("body");
  const timers = new Map();
  let clock = NOON;
  let next = 0;
  let reopened = 0;
  const away = createHomeAway({
    view: { document, matchMedia: () => ({ matches: true }), screen: { width: 390, height: 844 },
      location: { hostname: "home.example.com", pathname: "/home/" }, navigator: { onLine: true } },
    root: () => root,
    storage: () => ({ getItem: (key) => storage.get(key) ?? null, setItem: (key, value) => storage.set(key, value) }),
    look, reopen: () => { reopened += 1; }, now: () => clock,
    setTimer: (callback, ms) => { timers.set(++next, { callback, due: clock + ms }); return next; },
    clearTimer: (timer) => timers.delete(timer),
  });
  return {
    away, storage, timers, reopened: () => reopened,
    layer: () => root.querySelector(".home-away"),
    async pass(ms) {
      const end = clock + ms;
      for (;;) {
        const due = [...timers].filter(([, timer]) => timer.due <= end).sort((a, b) => a[1].due - b[1].due)[0];
        if (!due) break;
        timers.delete(due[0]);
        clock = due[1].due;
        await due[1].callback();
      }
      clock = end;
    },
  };
}

test("a short restart shows no card, a long silence does, and Home's return takes it away", async () => {
  const page = openPage({ look: async () => "home" });
  page.away.linkChanged(false);
  await page.pass(CARD_AFTER_MS - 1);
  assert.equal(page.layer(), null);
  page.away.linkChanged(true);
  await page.pass(CARD_AFTER_MS * 4);
  assert.equal(page.layer(), null);
  assert.equal(page.timers.size, 0);
  page.away.linkChanged(false);
  await page.pass(CARD_AFTER_MS);
  assert.equal(page.away.shown(), true);
  await page.pass(LOOK_EVERY_MS * 3);
  assert.equal(page.reopened(), 0, "an open page is never loaded again");
  page.away.linkChanged(true);
  assert.equal(page.away.shown(), false);
  assert.equal(page.timers.size, 0);
});

test("the reason of a stop that nobody noticed is not the reason of a later one", async () => {
  const page = openPage();
  page.away.leaves("update");
  // Home is back before anything asked for it, and its news reach the page again.
  page.away.listens();
  await page.pass(CARD_AFTER_MS * 100);
  page.away.linkChanged(false);
  await page.pass(CARD_AFTER_MS - 1);
  assert.equal(page.layer(), null, "nothing is known about this silence");
  page.away.linkChanged(true);
  // The word that is about this silence still counts.
  page.away.leaves("update");
  page.away.linkChanged(false);
  await page.pass(0);
  assert.equal(page.away.shown(), true);
});

test("the card set aside stays aside until the next silence", async () => {
  const page = openPage();
  page.away.linkChanged(false);
  await page.pass(CARD_AFTER_MS);
  for (const press of page.layer().querySelector(".home-away-aside").presses) press();
  await page.pass(LOOK_EVERY_MS * 5);
  assert.equal(page.away.shown(), false);
  page.away.linkChanged(true);
  page.away.linkChanged(false);
  await page.pass(CARD_AFTER_MS);
  assert.equal(page.away.shown(), true);
});

test("a known reason shows the card at once, and is forgotten when Home is back", async () => {
  const page = openPage();
  page.away.leaves("moon");
  page.away.leaves("update");
  page.away.linkChanged(false);
  await page.pass(0);
  assert.equal(page.layer().querySelector(".home-away-title").textContent, "Home will be right back");
  await page.pass(LATE_AFTER_MS + LOOK_EVERY_MS);
  assert.equal(page.layer().querySelector(".home-away-title").textContent, "Your Home is not answering");
  page.away.linkChanged(true);
  page.away.linkChanged(false);
  await page.pass(CARD_AFTER_MS);
  assert.match(page.layer().querySelector(".home-away-lead").textContent, /^Most often /);
});

test("a page that never filled asks for Home with a pause between, and opens it", async () => {
  const answers = ["", "between", "home"];
  let looks = 0;
  const page = openPage({ look: async () => { looks += 1; return answers.shift(); } });
  page.away.notOpened();
  await page.pass(0);
  assert.equal(page.away.shown(), true);
  assert.equal(looks, 0, "the first look waits: Home was silent just now");
  await page.pass(LOOK_EVERY_MS * 2);
  assert.deepEqual([looks, page.reopened()], [2, 0]);
  await page.pass(LOOK_EVERY_MS);
  assert.deepEqual([looks, page.reopened()], [3, 1]);
  assert.equal(page.timers.size, 0);
});

test("the time is written now and then, and a broken note is no time", async () => {
  const page = openPage();
  page.away.seen();
  assert.equal(page.storage.get("elastos.home.last-seen"), String(NOON));
  await page.pass(5_000);
  page.away.seen();
  assert.equal(page.storage.get("elastos.home.last-seen"), String(NOON), "not at every answer");
  await page.pass(15_000);
  page.away.seen();
  assert.equal(page.storage.get("elastos.home.last-seen"), String(NOON + 20_000));
  for (const note of ["", "soon", "-5", String(Date.now() + 86_400_000)]) {
    assert.equal(readLastSeen(() => ({ getItem: () => note })), 0, note);
  }
  assert.equal(readLastSeen(() => { throw new Error("no storage"); }), 0);
});

test("a device keeps the page only at Home's own safe address, and older workers go", async () => {
  const registered = [];
  const view = (pathname, isSecureContext = true) => ({ isSecureContext, location: { pathname },
    navigator: { serviceWorker: { register: async (...all) => registered.push(all) } } });
  assert.equal(await keepAwayPage("3.1.0", view("/apps/home/")), false);
  assert.equal(await keepAwayPage("3.1.0", view("/home/", false)), false);
  assert.deepEqual(registered, []);
  assert.equal(await keepAwayPage("3.1.0", view("/home/")), true);
  assert.deepEqual(registered, [["/home/away-worker.js?v=3.1.0", { scope: "/home/", updateViaCache: "none" }]]);
  const gone = [];
  const registration = (path) => ({ active: { scriptURL: `https://home.example.com${path}` }, unregister: async () => gone.push(path) });
  await clearOlderWorkers({ getRegistrations: async () => ["/apps/home/service-worker.js", "/home/away-worker.js?v=3.0.0"].map(registration) });
  assert.deepEqual(gone, ["/apps/home/service-worker.js"]);
  await clearOlderWorkers(undefined);
});

test("the worker and the page agree on who answers in Home's place", async () => {
  const worker = await readFile(new URL("../capsules/home/browser/away-worker.js", import.meta.url), "utf8");
  const codes = worker.match(/const GONE = new Set\(\[([\d, ]+)\]\)/)[1].split(",").map(Number);
  for (let status = 200; status < 600; status += 1) {
    const found = await lookForHome({ path: "/home/", ask: async () => ({ status, ok: status < 300, text: async () => "" }) });
    assert.equal(found === "between", codes.includes(status), String(status));
  }
});
