// The parts of Home's page for the larger screen of an app that need no
// browser: capsules/home/browser/gui/screen and what the desktop takes from it.
import assert from "node:assert/strict";
import vm from "node:vm";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { chatTalks, GO_TO_NEWER } from "../capsules/home/browser/gui/chat-place.js";
import { createHome, element } from "./lib/app-screen-fixture.mjs";

const at = (path) => new URL(`../${path}`, import.meta.url);
const screen = (name) => import(at(`capsules/home/browser/gui/screen/${name}.js`));
const { createEditor, difference, lettersAt, moved } = await screen("editor");
const icons = readFileSync(at("capsules/home/browser/gui/screen/icons.js"), "utf8");
const ICON_NAMES = [...icons.match(/const PATHS = \{([^]*?)\n\};/)[1].matchAll(/^  "?([a-z-]+)"?: "/gm)].map(([, name]) => name);
const { createLink, createSayer, isPress, Refused } = await screen("link");
const { Heights } = await screen("rows");
const { chooseBrowserFile, chooseFiles, kindFits } = await screen("sheet");
const { createReader, fromRgb565, readPicture } = await screen("surface");
const { beginsRight, bytesIn, cutToBytes, isWebAddress, moment, widthClass } = await screen("words");
const { createScreenFrames, fileTarget, isScreenRoute, pageQuery, readScreenMessage } =
  await import(at("capsules/home/browser/home-screen-frames.js"));

const rules = readFileSync(at("elastos/crates/elastos-frame-rules/src/v3.rs"), "utf8");

const server = (file) => readFileSync(at("elastos/crates/elastos-server/src/" + file), "utf8");

test("the catalogue forwards the start value to both new and running apps", () => {
  const gateway = server("api/gateway_home_runtime.rs").split("if let Some(cid) = active_cid {")[1].split("let opened =")[0];
  assert.ok(gateway.includes('request["launch_selector"]'), "Home omitted the selector from the bundle request");
  const launch = server("api/routes.rs").split("if let Some(cid) = req.bundle_cid {")[1].split("let (started, launch)")[0];
  assert.match(launch, /start_\w+\([^;]*req\.launch_selector\)/);
  const start = server("runtime.rs").split("async fn start_resident_by_bundle_observed(")[1].split("let started =")[0];
  assert.match(start, /LaunchSelector::Start\(start\)\s*\|\s*LaunchSelector::OpenRun \{ start, \.\. \}/);
  assert.match(start, /recheck_active_app[\s\S]*?deliver_launch_selector[\s\S]*?return Ok/);
  assert.match(start, /bind_component_context[\s\S]*?deliver_launch_selector/);
});

test("screen requests count as looks only while a window of that run is shown", () => {
  const route = server("api/screen_routes.rs").split("async fn shown_to(")[1].split("struct ViewQuery")[0];
  assert.match(route, /if screen\.has_visible_window\(\) \{\s*runtime\.look_now\(run\);/);
  const app = readFileSync(at("elastos/crates/elastos-compute/src/providers/screen.rs"), "utf8");
  assert.match(app, /fn has_visible_window\(&self\) -> bool \{[^}]*windows\.values\(\)\.any\([^}]*\.shown\.is_some\(\)/);
});

test("Home has a picture for each icon of the contract, and no other", () => {
  const list = rules.match(/pub const ICONS[^=]*= &\[([^\]]*)\]/)[1];
  const names = [...list.matchAll(/"([a-z-]+)"/g)].map(([, name]) => name);
  assert.ok(names.length > 60, String(names.length));
  assert.deepEqual([...ICON_NAMES].sort(), [...names].sort());
});

test("a list of 200,000 lines finds a place in a few steps", () => {
  const heights = new Heights(200_000, 40);
  assert.equal(heights.whole, 8_000_000);
  assert.equal(heights.at(4_000_000), 100_000);
  assert.equal(heights.set(10, 100), 60);
  assert.equal(heights.top(10), 400);
  assert.equal(heights.top(11), 500);
  assert.equal(heights.at(499), 10);
  assert.equal(heights.at(500), 11);
  assert.equal(heights.whole, 8_000_060);
  heights.resize(11);
  assert.equal(heights.whole, 500, "what was measured stays");
  heights.resize(0);
  assert.equal(heights.at(50), 0);
});

test("three pictures move at a time, and the window in front is one of them", async () => {
  const { createMoving, MOST_MOVING } = await screen("moving");
  assert.equal(MOST_MOVING, 3);
  const moving = createMoving();
  const now = new Set();
  const turns = [];
  const all = [0, 1, 2, 3, 4].map((at) => moving.join((on) => {
    turns.push([at, on]);
    if (on) now.add(at);
    else now.delete(at);
    assert.ok(now.size <= 3, "never a fourth one, not for a moment");
  }));
  for (const one of all) one.rank(1);
  assert.deepEqual([...now].sort(), [2, 3, 4], "the ones that came last");
  all[0].rank(3);
  assert.ok(now.has(0) && now.size === 3);
  all[1].rank(2);
  assert.ok(now.has(1) && now.has(0));
  turns.length = 0;
  all[0].rank(3);
  assert.deepEqual(turns, [], "nobody is moved for nothing");
  for (const one of [0, 1, 4]) all[one].rank(0);
  assert.deepEqual([...now].sort(), [2, 3]);
  all[2].leave();
  all[2].leave();
  all[2].rank(3);
  assert.ok(all[3].on() && !all[2].on(), "who left does not come back");
});

test("one question brings the news of all windows, and the one in front looks first", async () => {
  const { createNews } = await screen("news");
  const asked = [];
  const news = createNews({ ask: (waits, signal) => new Promise((resolve, reject) => {
    asked.push({ waits, resolve, reject, signal });
    signal.addEventListener("abort", () => reject(signal.reason), { once: true });
  }) });
  const settle = () => new Promise((resolve) => setTimeout(resolve, 0));
  const looks = [];
  const free = {};
  const life = Object.fromEntries(["a", "b", "c"].map((run) => [run, new AbortController()]));
  const window = (run, after, front = false) => news.look(
    { app: "kit", run, token: `t-${run}`, after, front: () => front, signal: life[run].signal },
    () => { looks.push(run); return new Promise((resolve) => { free[run] = () => resolve(`view of ${run}`); }); },
  );
  const all = [window("a", 3), window("b", 5), window("c", 7, true)];
  await settle();
  assert.equal(asked.length, 1, "one question for three windows");
  assert.deepEqual(asked[0].waits.map(({ run, after, token }) => [run, after, token]), [["a", 3, "t-a"], ["b", 5, "t-b"], ["c", 7, "t-c"]]);
  asked[0].resolve([0, 1, 2]);
  await settle();
  assert.deepEqual(looks, ["c", "a"], "the one in front does not stand in the line of the others");
  free.a();
  assert.equal(await all[0], "view of a");
  await settle();
  assert.deepEqual(looks, ["c", "a", "b"]);
  free.b();
  free.c();
  assert.deepEqual(await Promise.all(all), ["view of a", "view of b", "view of c"]);
  // One that comes goes along at once; one that closes is not asked for again.
  const more = [window("a", 4), window("b", 6)];
  await settle();
  const late = window("c", 8);
  await settle();
  assert.ok(asked.at(-2).signal.aborted && asked.at(-1).waits.length === 3);
  const gone = assert.rejects(more[1], { name: "AbortError" });
  life.b.abort();
  await gone;
  await settle();
  assert.deepEqual(asked.at(-1).waits.map(({ run }) => run), ["a", "c"]);
  // A question that does not come through leaves nobody waiting.
  asked.at(-1).reject(new Error("503"));
  await settle();
  free.a();
  assert.equal(await more[0], "view of a");
  await settle();
  free.c();
  assert.equal(await late, "view of c");
  // Whoever comes to a window that waits in the line sees its news now.
  let front = "";
  const three = ["a", "c", "d"].map((run) => news.look({ app: "kit", run, token: "t", after: 0, front: () => run === front },
    () => { looks.push(run); return new Promise((resolve) => { free[run] = () => resolve(run); }); }));
  looks.length = 0;
  await settle();
  assert.deepEqual(looks, ["a"]);
  front = "d";
  news.came();
  await settle();
  assert.deepEqual(looks, ["a", "d"], "before the one that stood there first");
  for (const run of ["d", "a"]) free[run]();
  await settle();
  free.c();
  assert.deepEqual([await Promise.all(three), looks], [["a", "c", "d"], ["a", "d", "c"]]);
});

test("the question for news says which windows the person can see, and is asked again when that changes", async () => {
  const { createNews } = await screen("news");
  const asked = [];
  const news = createNews({ ask: (waits, signal) => new Promise((resolve, reject) => {
    asked.push(waits.map(({ run, looks, inFront }) => [run, looks, inFront]));
    signal.addEventListener("abort", () => reject(signal.reason), { once: true });
  }) });
  const settle = () => new Promise((resolve) => setTimeout(resolve, 0));
  const life = new AbortController();
  let shown = "a";
  const ends = ["a", "b"].map((run) => assert.rejects(news.look(
    { app: "kit", run, token: "t", after: 1, front: () => false, looks: () => run === shown, inFront: () => run === "b", signal: life.signal }, () => {},
  ), { name: "AbortError" }));
  await settle();
  assert.deepEqual(asked, [[["a", true, false], ["b", false, true]]]);
  shown = "b";
  news.changed();
  await settle();
  assert.deepEqual(asked.at(-1), [["a", false, false], ["b", true, true]]);
  life.abort();
  await Promise.all(ends);
});

/** What a person's words and the app's words become, as the editor joins them. */
const joined = (old, now, other) => {
  const mine = difference(old, now);
  const theirs = difference(old, other);
  const [from, to] = [mine.from, mine.to].map((place) => moved(place, theirs));
  return other.slice(0, from) + mine.text + other.slice(to);
};

test("a change is one place, on whole characters", () => {
  assert.deepEqual(difference("abc", "abXc"), { from: 2, to: 2, text: "X" });
  assert.deepEqual(difference("abc", "abc"), { from: 3, to: 3, text: "" });
  assert.deepEqual(difference("aaa", "aa"), { from: 2, to: 3, text: "" });
  // Two pictures that share their first half are changed as a whole.
  assert.deepEqual(difference("a😀b", "a😁b"), { from: 1, to: 3, text: "😁" });
  for (const [old, now] of [["", "x"], ["x", ""], ["😀", "😀😀"], ["one two", "two one"]]) {
    const { from, to, text } = difference(old, now);
    assert.equal(old.slice(0, from) + text + old.slice(to), now);
  }
});

test("the person's words and the app's words both stay", () => {
  assert.equal(joined("one two", "one X two", "ZERO one two"), "ZERO one X two");
  assert.equal(joined("one two", "one two!", "one"), "one!");
  assert.equal(joined("a", "ab", "ca"), "cab");
});

test("places in bytes are places in letters", () => {
  assert.deepEqual(lettersAt("aé😀z", [0, 1, 3, 7, 8]), [0, 1, 2, 4, 5]);
  assert.deepEqual(lettersAt("ab", [9]), [2]);
});

test("pictures come whole, however the bytes arrive", () => {
  const read = createReader();
  const message = [0, 0, 0, 3, 1, 2, 3, 0, 0, 0, 0, 0, 0, 0, 1, 9];
  const found = message.flatMap((byte) => read(Uint8Array.of(byte)));
  assert.deepEqual(found.map((one) => [...one]), [[1, 2, 3], [9]]);
  assert.deepEqual(read(Uint8Array.from(message)).map((one) => [...one]), [[1, 2, 3], [9]]);
});

test("colours of two bytes reach their full range", () => {
  const colours = Uint8Array.of(0xff, 0xff, 0x00, 0xf8, 0xe0, 0x07, 0x1f, 0x00, 0, 0);
  assert.deepEqual([...fromRgb565(colours, 5)], [
    255, 255, 255, 255, 255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 0, 0, 0, 255,
  ]);
  const picture = readPicture(Uint8Array.of(1, 1, 0, 2, 0, 3, 0, 4, 0, 5, 7, 8));
  assert.deepEqual({ ...picture, data: [...picture.data] },
    { kind: "rgb565", x: 2, y: 3, width: 4, height: 5, data: [7, 8] });
});

test("a time reads as this person writes it", () => {
  const now = Date.UTC(2026, 11, 24, 12);
  const ago = (ms) => moment({ at_ms: now - ms, look: "ago" }, now, "en");
  assert.equal(ago(5_000), "now");
  assert.equal(ago(180_000), "3 minutes ago");
  assert.equal(ago(2 * 3_600_000), "2 hours ago");
  assert.equal(ago(86_400_000), "yesterday");
  assert.match(ago(90 * 86_400_000), /September/);
  assert.match(moment({ at_ms: 0, look: "day" }, now, "en"), /19(69|70)/);
  assert.equal(moment({ at_ms: Number.MAX_SAFE_INTEGER, look: "day" }, now, "en"), "");
});

test("a text is cut to its bytes on a whole character", () => {
  assert.equal(cutToBytes("aé😀", 3), "aé");
  assert.equal(cutToBytes("aé😀", 6), "aé");
  assert.equal(cutToBytes("aé😀", 7), "aé😀");
  assert.equal(bytesIn("aé😀"), 7);
});

test("a text begins at the side of its first letter", () => {
  assert.ok(beginsRight("שלום world") && beginsRight("12. مرحبا"));
  assert.ok(!beginsRight("hello שלום") && !beginsRight("12:30") && !beginsRight(""));
});

test("a link is an address in the web and nothing else", () => {
  for (const link of ["https://example.org", "http://a.example:80/b?c#d", "https://b\u00fccher.example/\u00e4"]) assert.ok(isWebAddress(link), link);
  for (const link of ["javascript:alert(1)", " https://a.example", "data:text/html,x", "https://", "https://me@a.example",
    "//a.example", "blob:https://a.example/1", "elastos://x", "https://a.example/a b", "HTTPS:a", ""]) assert.ok(!isWebAddress(link), link);
});

test("the three widths are those of the contract", () => {
  assert.deepEqual([639, 640, 1007, 1008].map(widthClass), ["compact", "medium", "medium", "wide"]);
});

test("a file button takes the kinds it names", () => {
  assert.ok(kindFits([], "a", ""));
  assert.ok(kindFits(["image/*"], "a", "image/png"));
  assert.ok(kindFits([".TXT"], "a.txt", ""));
  assert.ok(!kindFits(["image/*", ".txt"], "a.pdf", "application/pdf"));
});

const move = (x) => ({ did: { window: 0, what: { pointer: ["s", { kind: "move", x }] } } });
const press = (id) => ({ did: { window: 0, what: { pressed: id } } });

test("what a person does goes in order, and only a move is replaced by the next", async () => {
  const sent = [];
  const refused = [];
  const link = {
    say: async (says) => {
      sent.push(says);
      return says.map((said) => said.did.what.pressed === "busy"
        ? { refused: { why: "unavailable", said: "The app is busy. Try again." } }
        : said.did.what.pressed === "gone" ? { refused: { why: "conflict", said: "gone" } } : { ok: {} });
    },
  };
  const sayer = createSayer(link, { refused: (error) => refused.push(error.message) });
  const all = [press("a"), move(1), move(2), press("b"), move(3)].map((said) => sayer.say(said));
  await Promise.all(all);
  assert.deepEqual(sent, [[press("a"), move(2), press("b"), move(3)]]);
  await assert.rejects(sayer.say(press("busy")), Refused);
  await assert.rejects(sayer.say(press("gone")), Refused);
  assert.deepEqual(refused, ["The app is busy. Try again."], "a control that left is no news");
  await Promise.all(Array.from({ length: 65 }, (_, at) => sayer.say(press(`p${at}`))));
  assert.deepEqual(sent.slice(-2).map((batch) => batch.length), [64, 1]);
});

const LATE = "That changed just now. Please press again.";
const choose = (key) => ({ did: { window: 0, what: { rows_chosen: ["files", [key]] } } });

for (const [name, fails] of [
  ["breaks off", () => { throw new TypeError("Failed to fetch"); }],
  ["is refused", (says) => says.map(() => ({ refused: { why: "unavailable", said: "The app is busy. Try again." } }))],
]) test(`a press does not go to what was chosen before, when the choice ${name}`, async () => {
  const sent = [], refused = [];
  let works = false;
  const sayer = createSayer({ say: async (says) => {
    sent.push(...says);
    return works ? says.map(() => ({ ok: {} })) : fails(says);
  } }, { refused: (error) => refused.push(error.message) });
  const chosen = sayer.say(choose("b.txt")), open = sayer.say(press("open")), other = sayer.say(move(1)), remove = sayer.say(press("delete"));
  const moved = other.catch(() => {});
  await assert.rejects(chosen);
  for (const lost of [open, remove]) await assert.rejects(lost, (error) => error instanceof Refused && error.why === "conflict" && error.message === LATE);
  await moved;
  assert.deepEqual(sent, [choose("b.txt"), move(1)], "no press has reached Home");
  assert.equal(refused.filter((said) => said === LATE).length, 2, "each press is told");
  // The person has read it. What they do now goes as always, and a press waits for the choice before it.
  works = true;
  sent.length = 0;
  let batches = 0;
  const link = { say: async (says) => { batches += 1; sent.push(...says); return says.map(() => ({ ok: {} })); } };
  const next = createSayer(link);
  await Promise.all([press("a"), choose("b.txt"), move(1), press("open"), press("delete")].map((said) => next.say(said)));
  assert.deepEqual([sent, batches], [[press("a"), choose("b.txt"), move(1), press("open"), press("delete")], 2]);
  await sayer.say(press("open"));
});

test("a press goes to the choice that Home took, though it refused the one before it", async () => {
  const check = (on) => ({ did: { window: 0, what: { toggled: ["all", on] } } });
  // The second choice waits behind the first one, or goes in the same request.
  for (const together of [false, true]) for (const [later, goes] of [[choose("b.txt"), true], [check(true), false]]) {
    const sent = [];
    const sayer = createSayer({ say: async (says) => {
      sent.push(...says);
      return says.map((said) => said.did.what.rows_chosen?.[1][0] === "a.txt" ? { refused: { why: "conflict", said: "" } } : { ok: 1 });
    } });
    const first = sayer.say(choose("a.txt"));
    if (!together) await Promise.resolve();
    const second = sayer.say(later), open = sayer.say(press("open"));
    await assert.rejects(first);
    assert.equal(await second, 1);
    if (goes) assert.equal(await open, 1);
    else await assert.rejects(open, { message: LATE });
    assert.deepEqual(sent, [choose("a.txt"), later, ...(goes ? [press("open")] : [])], `${together} ${goes}`);
  }
});

test("whoever leaves while a choice has no answer still leaves, and the press before that does not go", async (t) => {
  let now = 0;
  t.mock.method(performance, "now", () => now);
  const sent = [];
  const sayer = createSayer({ say: (says, signal) => {
    sent.push(...says);
    return sent.length > 1 ? Promise.resolve(says.map(() => ({ ok: 1 })))
      : new Promise((_, reject) => signal.addEventListener("abort", () => reject(new Error("aborted"))));
  } });
  const chosen = sayer.say(choose("b.txt")), open = sayer.say(press("open"));
  await Promise.resolve();
  now = 8_000;
  sayer.letGo();
  const back = sayer.say(press("back"));
  await assert.rejects(chosen);
  await assert.rejects(open, Refused);
  assert.equal(await back, 1);
  assert.deepEqual(sent, [choose("b.txt"), press("back")]);
});

test("a lost connection refuses what was on its way and goes on after", async () => {
  let there = false;
  const sayer = createSayer({ say: async (says) => {
    if (!there) throw new Refused("unavailable", "");
    return says.map(() => ({ ok: 1 }));
  } });
  await assert.rejects(sayer.say(press("a")), /could not do this/);
  there = true;
  assert.equal(await sayer.say(press("a")), 1);
});

test("whoever leaves passes a request that Home never answers", async (t) => {
  let now = 0;
  t.mock.method(performance, "now", () => now);
  const sent = [];
  const refused = [];
  const sayer = createSayer({ say: (says, signal) => {
    sent.push(says);
    return sent.length > 1 ? Promise.resolve(says.map(() => ({ ok: 1 })))
      : new Promise((_, reject) => signal.addEventListener("abort", () => reject(new Error("aborted"))));
  } }, { refused: (error) => refused.push(error) });
  sayer.letGo();
  const lost = sayer.say(press("a"));
  await Promise.resolve();
  const next = sayer.say(press("b"));
  // Home may still answer the first one.
  now = 7_000;
  sayer.letGo();
  await new Promise((done) => setImmediate(done));
  assert.deepEqual(sent, [[press("a")]]);
  now = 8_000;
  sayer.letGo();
  // It may have arrived, so it is not called refused, and no page says it.
  await assert.rejects(lost, (error) => !(error instanceof Refused) && error.status === 410 && /could not do this/.test(error.message));
  assert.equal(refused.length, 1);
  assert.equal(await next, 1);
  assert.deepEqual(sent, [[press("a")], [press("b")]]);
  let asked;
  const link = createLink({ app: "a", run: "r", fetch: async (_, options) => { asked = options; return { ok: true, json: () => [] }; } });
  const over = new AbortController();
  await link.say([], over.signal);
  assert.equal(asked.signal, over.signal, "the request itself ends too");
});

// -- what the desktop takes from such a page ---------------------------------

const said = (ask) => readScreenMessage({ type: "home:screen", homeToken: "t", ask });

test("a page of Home gets only the names it has from a start value, and only short texts", () => {
  const { query } = said({ open_app: { app: "chat-room", start: { conversation_id: "direct:1", n: 1, deep: {}, "": "x\n" } } }).ask;
  assert.deepEqual(pageQuery("chat-room", query), { conversation_id: "direct:1" });
  assert.deepEqual(pageQuery("library", query), {});
  assert.deepEqual(pageQuery("chat-room", {}), {});
});

test("the desktop takes nothing from a screen but what is on its list", () => {
  assert.deepEqual(said({ open_app: { app: "library", start: null } }),
    { kind: "open_app", ask: { app: "library", query: {} } });
  assert.deepEqual(said({ open_app: { app: "notes", start: { file: "a" } } }).ask.query,
    { start: '{"file":"a"}' });
  assert.deepEqual(said({ window: { window: 1, title: "Two" } }).ask, { window: 1, title: "Two" });
  assert.ok(said({ badge: { count: 3 } }) && said({ front: {} }) && said({ settings: { page: "security" } }));
  assert.ok(said({ renew: {} }) && !said({ renew: { window: 1 } }));
  const agent = "agent:v2:0123456789abcdef0123456789abcdef";
  assert.deepEqual(said({ settings: { page: "agents", agent } }).ask, { page: "agents", agent });
  for (const wrong of [
    { open_app: { app: "../x", start: null } }, { open_app: { app: "x", start: [] } },
    { open_app: { app: "x", start: { long: "x".repeat(4096) } } }, { open_app: { app: "x" } },
    { open_app: { app: "x", start: null, query: {} } },
    { window: { window: -1, title: "x" } }, { window: { window: 1, title: "" } },
    { window: { window: 1.5, title: "x" } }, { window: { window: 1, title: "a\nb" } },
    { close: { window: 0 } }, { ready: { window: 0 } },
    { badge: { count: 10_000 } }, { badge: { count: -1 } },
    { settings: { page: "Security?x" } }, { settings: { page: "security", agent } },
    { settings: { page: "agents", agent: "person:1" } }, { settings: { page: "agents", agent: `${agent}&x=1` } }, { constructor: {} }, { front: {}, again: {} },
    { file: { library: "https://x", viewer: null, name: "", media_type: "", start: null } }, {}, null,
    { file: { library: "localhost://x", viewer: null, name: "", media_type: "", start: { uri: "x" } } },
    { file: { library: "localhost://x", viewer: "library", name: "", media_type: "", start: { uri: 1 } } },
    { file: { library: "localhost://x", viewer: "library", name: "", media_type: "", start: { uri: "x".repeat(16384) } } },
  ]) assert.equal(said(wrong), null, JSON.stringify(wrong));
  assert.equal(readScreenMessage({ type: "home:screen", homeToken: "t", ask: { front: {} }, more: 1 }), null);
});

test("the limits here are those of the contract", () => {
  const limit = (name) => Number(Function(`return ${rules.match(new RegExp(`${name}: \\w+ = ([^;]+);`))[1]}`)());
  const page = (name) => readFileSync(at(`capsules/home/browser/gui/screen/${name}.js`), "utf8");
  assert.equal(limit("MAX_WINDOWS"), 8);
  assert.equal(limit("MAX_BADGE"), 9_999);
  assert.equal(limit("MAX_START"), 4096);
  assert.equal(limit("MAX_TEXT"), 1024 * 1024);
  assert.match(page("editor"), /const MOST = 1024 \* 1024;/);
  assert.equal(limit("MAX_FILE"), 100 * 1024 * 1024);
  assert.match(page("sheet"), /const MOST = 100 \* 1024 \* 1024;/);
  assert.equal(limit("MAX_PART"), 1024 * 1024);
  assert.match(page("sheet"), /const PART = 1024 \* 1024;/);
  assert.equal(limit("MAX_PICTURES_BYTES"), 64 * 1024 * 1024);
  assert.match(page("pictures"), /const MOST = 64 \* 1024 \* 1024;/);
  assert.equal(limit("MAX_PART_ROWS"), 200);
  assert.match(page("rows"), /const PART = 200;/);
});

test("a file of Library opens in its app, or shows where it lies", () => {
  const file = {
    library: "localhost://Users/me/Documents/a.txt", name: "a.txt", media_type: "text/plain", start: null,
  };
  assert.deepEqual(fileTarget({ ...file, viewer: null }),
    { target: "library", query: { uri: "localhost://Users/me/Documents/" } });
  assert.deepEqual(fileTarget({ ...file, viewer: "documents" }).query,
    { objectUri: file.library, uri: file.library, name: "a.txt", mime: "text/plain" });
  // Protected content opens by its number, and not by the address of the file.
  const start = { mint_id: "ab" };
  assert.deepEqual(said({ file: { ...file, viewer: "elacity-player", start } }).ask.start, start);
  assert.deepEqual(fileTarget({ ...file, viewer: "elacity-player", start }),
    { target: "elacity-player", query: start });
});

test("only the address that Home gives a screen is one", () => {
  const home = "http://localhost:3000/";
  assert.ok(isScreenRoute("/home/screen?app=x&run=1#home_token=t", home));
  for (const other of ["/apps/x/screen.html", "/apps/home/gui/", "", ["/home/screen", "x"].join("/")]) {
    assert.ok(!isScreenRoute(other, home), other);
  }
});

test("a further window joins once, and only one that Home opened", () => {
  const [first, second, other] = [{}, {}, {}];
  const frames = createScreenFrames(first);
  assert.ok(!frames.join(1, second), "nobody asked for it");
  assert.ok(frames.await(1));
  assert.ok(!frames.await(1), "it is on its way");
  assert.ok(!frames.join(1, first), "a window is one page");
  assert.ok(frames.join(1, second) && frames.join(1, second), "a page may load again");
  assert.ok(!frames.join(1, other) && !frames.knows(other) && frames.knows(second));
  for (let window = 2; window < 8; window += 1) assert.ok(frames.await(window));
  assert.ok(!frames.await(8), "an app has eight windows");
  frames.leave(1);
  assert.ok(!frames.knows(second) && frames.await(8));
  frames.leave(0);
  assert.ok(frames.knows(first), "the first window is the app");
});

// Run the screen page. Each look waits until the test answers it, and the
// painter stands in for the DOM.
function screenPage(app, number = 0, more = "", said = [], { looksEnd = false, hidden = false } = {}) {
  const messages = [], events = {}, painted = [];
  const root = { classList: { toggle() {} }, dataset: {}, removeAttribute() {}, setAttribute() {}, append() {}, addEventListener() {} };
  const parent = { postMessage: (message) => messages.push(message) };
  let answer, revision = 0;
  const context = {
    window: { parent, top: parent, addEventListener: (name, handle) => { events[name] = handle; } },
    document: Object.assign(new EventTarget(), { hidden, getElementById: () => root, documentElement: root,
      body: root, hasFocus: () => false, querySelector: () => null }),
    location: { href: 'https://home.test/screen.html?app=' + app + '&run=r&window=' + number + more }, console,
    URL, URLSearchParams, crypto, AbortController, setTimeout, clearTimeout,
    ResizeObserver: class { observe() {} disconnect() {} }, setInterval() {}, clearInterval() {}, refreshTimes() {},
    widthClass: () => "wide", createLink: () => ({
      setToken() {},
      view: (_, options) => {
        context.viewOptions = options;
        return new Promise((resolve, reject) => {
          answer = resolve;
          context.failLook = reject;
          if (looksEnd) options.signal.addEventListener("abort", () => reject(options.signal.reason), { once: true });
        });
      },
    }),
    createSayer: () => ({ say: async (value) => { said.push(value); return {}; } }), isPress, createMoving: () => ({}), createPictures: () => ({ changed() {} }), createMenus: () => ({}), createLayers: () => ({ seen() {} }),
    createPainter: (_, tools) => ({ tools: context.tools = tools, apply: (view) => painted.push(view),
      arrives() {}, seen() {}, hold() {}, retryRows() { context.retriedRows = true; } }),
    inTheirLanguage: (_, view) => view, titleAgain: (_, title) => title, isSaidAgain: () => false, questionAgain: (question) => question, chatTalks, GO_TO_NEWER,
  };
  const script = ["capsules/home/browser/drawing-mount", ...["mount", "home-keys", "window"].map((name) => `capsules/home/browser/gui/screen/${name}`),
    "scripts/fixtures/screen-page/main"].map((name) => readFileSync(at(`${name}.js`), "utf8")).join("\n");
  vm.runInNewContext(script.replace(/^import .*$/gm, "").replace(/^export /gm, "").replaceAll("import.meta.url", "'https://home.test/screen/mount.js'"), context);
  return { messages, events, painted, context, show: async (order, notices = [], elements = undefined, shown) => {
    answer({ revision: revision += 1, windows: [{ id: number, order, elements, shown }], pictures: [], notices });
    await new Promise((resolve) => setTimeout(resolve, 0));
  } };
}

test("a fresh page of a still visible System run requests settings once", async () => {
  for (const app of ["system", "library"]) {
    const said = [];
    const { show } = screenPage(app, 0, "", said);
    await show([], [], [], true);
    await show([], [], [], true);
    assert.deepEqual(said.flatMap(item => item.changed ? [item.changed.service] : []), app === "system" ? ["settings"] : []);
  }
});

test("a first draw in a hidden tab refreshes an already shown System run once", async () => {
  for (const app of ["system", "library"]) {
    const said = [];
    const { context, show } = screenPage(app, 0, "", said, { hidden: true });
    await show([], [], [], true);
    assert.ok(said.every(item => !item.did));
    context.document.hidden = false;
    context.document.dispatchEvent(new Event("visibilitychange"));
    await show([], [], [], true);
    assert.deepEqual(said.flatMap(item => item.did ? [item.did.what.window_shown] : []), ["wide"]);
    assert.deepEqual(said.flatMap(item => item.changed ? [item.changed.service] : []), app === "system" ? ["settings"] : []);
  }
});

test("only a visible System window repeats its width and asks for settings on resume", async () => {
  const cases = [
    ["system", false, ["wide", "wide"], ["settings"]],
    ["system", true, [], []],
    ["library", false, ["wide"], []],
  ];
  for (const status of [401, 403]) for (const [app, hidden, widths, changes] of cases) {
    const said = [];
    const { context, events, show } = screenPage(app, 0, "", said, { hidden });
    context.Refused = Refused;
    context.say = globalThis.say;
    context.make = () => ({ append() {}, addEventListener() {} });
    context.document.body.querySelector = () => null;
    context.tools.layers.give = () => {};
    context.tools.menus.close = () => {};
    await show([]);
    assert.deepEqual(said.map(item => item.did.what.window_shown), hidden ? [] : ["wide"]);
    context.failLook(new Refused("denied", "Paused", status));
    await new Promise(setImmediate);
    assert.equal(context.document.documentElement.dataset.screen, "stands");
    events.message({ source: context.window.top, origin: "", data: { type: "home:screen-token", homeToken: "next" } });
    await show([]);
    await show([]);
    assert.deepEqual(said.flatMap(item => item.did ? [item.did.what.window_shown] : []), widths);
    assert.deepEqual(said.flatMap(item => item.changed ? [item.changed.service] : []), changes);
  }
});

test("only Browser needs the picture stylesheet, in either order of opening windows", async () => {
  for (const first of ["library", "browser"]) {
    const { context } = screenPage("library");
    const asked = [];
    context.fetch = async url => {
      asked.push(url.pathname);
      return new Response(url.pathname);
    };
    context.CSSStyleSheet = class { replace(text) { return text; } };
    const picture = "/screen/service-display.css";
    let opened = false;
    for (const app of [first, "chat-room", "browser", "library"]) {
      opened ||= app === "browser";
      const sheets = await context.styles(app);
      assert.ok(sheets.includes("/screen/screen.css"));
      assert.equal(sheets.includes(picture), app === "browser", app);
      assert.equal(asked.includes(picture), opened);
    }
    assert.equal(asked.filter(path => path === picture).length, 1);
    assert.equal(new Set(asked).size, asked.length, "windows share the common styles");
  }
});

test("sealed Library sends the chosen bytes to Browser and closes only after acceptance", async () => {
  const origin = "https://home.test";
  const { context, messages, events } = screenPage("library", 0, "&home_origin=" + origin);
  const fromHome = data => events.message({ source: context.window.top, origin, data });
  context.say = globalThis.say;
  const blob = new Blob(["notes"], { type: "text/plain" });
  let body = blob;
  let ok = true;
  const headers = new Headers({ "content-length": String(16 * 1024 * 1024 + 1) });
  let reads = 0;
  let choose;
  context.chooseBrowserFile = (_link, _layers, send) => { choose = send; };
  context.fetch = async (url, options) => {
    assert.equal(url, "/api/provider/object/download/raw?uri=" + encodeURIComponent("localhost://Users/Alice/Documents/my notes.txt"));
    assert.equal(options.headers["x-elastos-home-token"], "library-token");
    // In Home's own page the browser would send the sign-in of the person along.
    assert.equal(options.credentials, "omit");
    return { ok, headers, blob: async () => { reads++; return body; } };
  };
  const request = { type: "home:library-picker", root: "localhost://Users/Alice", pickerId: "picker-1" };
  events.message({ source: {}, origin, data: request });
  assert.equal(choose, undefined);
  fromHome({ type: "home:screen-token", homeToken: "library-token" });
  assert.equal(context.retriedRows, true);
  fromHome(request);
  assert.equal(typeof choose, "function");
  await assert.rejects(choose("Documents/my notes.txt"), /16 MiB/);
  assert.equal(reads, 0);
  headers.set("content-length", String(blob.size));
  ok = false;
  await assert.rejects(choose("Documents/my notes.txt"), /could not read/);
  assert.equal(reads, 0);
  ok = true;
  body = new Blob();
  await assert.rejects(choose("Documents/my notes.txt"), /16 MiB/);
  assert.ok(!messages.some(m => m.type === "home:deliver-to-target"));
  body = blob;
  const pending = choose("Documents/my notes.txt");
  await new Promise(setImmediate);
  const delivery = messages.at(-1);
  assert.equal(delivery.type, "home:deliver-to-target");
  assert.equal(delivery.target, "browser");
  assert.equal(delivery.pickerId, "picker-1");
  assert.equal(delivery.payload.type, "browser:file-picker-selection");
  assert.equal(delivery.payload.fileName, "my notes.txt");
  assert.equal(delivery.payload.blob, blob);
  assert.ok(!messages.some(m => m.type === "home:close-self"));
  fromHome({ type: "home:shell-response", requestId: delivery.requestId, result: { accepted: true } });
  await pending;
  assert.equal(messages.at(-1).type, "home:close-self");
});

test("restoring a Library picker keeps one sheet for its request", () => {
  const origin = "https://home.test";
  const { context, events, messages } = screenPage("library", 0, "&home_origin=" + origin);
  let opened = 0;
  context.chooseBrowserFile = () => { opened++; };
  const open = pickerId => events.message({ source: context.window.top, origin,
    data: { type: "home:library-picker", pickerId } });
  open("one");
  events.pageshow({ persisted: true });
  assert.equal(messages.at(-1).type, "home:app-ready");
  open("one");
  assert.equal(opened, 1);
  open("two");
  assert.equal(opened, 2);
});

for (const outcome of ["rejection", "timeout"]) {
  test(`Library keeps the picker open for Cancel after delivery ${outcome}`, async t => {
    const origin = "https://home.test";
    const { context, messages, events } = screenPage("library", 0, "&home_origin=" + origin);
    const fromHome = data => events.message({ source: context.window.top, origin, data });
    const nodes = [];
    const make = tag => {
      const node = { tag, style: {}, children: [], append(...items) { this.children.push(...items); },
        setAttribute(key, value) { this[key] = value; }, addEventListener(key, handler) { this[key] = handler; },
        replaceChildren() {}, querySelectorAll: () => [], remove() {} };
      nodes.push(node);
      return node;
    };
    const previous = globalThis.document;
    globalThis.document = { createElement: make, createElementNS: (_, tag) => make(tag) };
    t.after(() => {
      if (previous === undefined) delete globalThis.document;
      else globalThis.document = previous;
    });
    let focus, timeout;
    context.say = globalThis.say;
    context.setTimeout = callback => { timeout = callback; };
    context.chooseBrowserFile = (link, layers, ...callbacks) => {
      link.browse = async () => ({ entries: [{ name: "a", uri: "a" }, { name: "b", uri: "b" }] });
      Object.assign(layers, { open() {}, close() {}, ends: () => () => {}, give(node) { focus = node; } });
      chooseBrowserFile(link, layers, ...callbacks);
    };
    fromHome({ type: "home:library-picker", root: "localhost://Users/Alice", pickerId: "one" });
    await new Promise(setImmediate);
    const [a, b] = nodes.filter(node => node.className === "s-browse-entry");
    const choose = nodes.find(node => node.textContent === "Choose");
    const cancel = nodes.find(node => node.textContent === "Cancel");
    const problem = nodes.find(node => node.role === "alert");
    assert.equal(choose.disabled, true);
    a.click();
    context.fetch = async () => new Response("");
    await choose.click();
    assert.match(problem.textContent, /16 MiB/);
    assert.equal(choose.disabled, false);
    assert.equal(focus, choose);
    context.fetch = async () => new Response("a");
    const pending = choose.click();
    await new Promise(setImmediate);
    const delivery = messages.at(-1);
    assert.equal(delivery.type, "home:deliver-to-target");
    assert.equal(delivery.payload.fileName, "a");
    if (outcome === "timeout") timeout();
    else fromHome({ type: "home:shell-response", requestId: delivery.requestId, result: { accepted: false } });
    await pending;
    assert.ok(!messages.some(m => m.type === "home:close-self"));
    assert.equal(nodes.find(node => node.tag === "dialog").inert, false);
    assert.equal(choose.disabled, true);
    assert.equal(focus, cancel);
    assert.match(problem.textContent, /Browser did not confirm/);
    b.click();
    assert.equal(choose.disabled, true);
    assert.match(problem.textContent, /Cancel.*page/);
    cancel.click();
    await new Promise(setImmediate);
    assert.equal(messages.filter(m => m.type === "home:close-self").length, 1);
  });
}

const deepFolder = "localhost://Users/me/" + ("x".repeat(112) + "/").repeat(36);

test("Library opens a book, comic or model directly in Media Viewer", async () => {
  for (const name of ["My Book.epub", "Comic.cbz", "Triangle.glb"]) {
    const library = "localhost://Users/me/Documents/" + name;
    const { context, messages, show } = screenPage("library", 0, "&home_origin=https://home.test");
    context.bytesIn = bytesIn;
    const start = { uri: library, objectUri: library, name, mime: "application/octet-stream" };
    await show(undefined, [{ home_opens: { library, viewer: "media-viewer", start } }]);
    const files = messages.filter(message => message.ask?.file);
    assert.equal(files.length, 1);
    const file = readScreenMessage(files[0]);
    assert.equal(file?.kind, "file");
    assert.deepEqual(fileTarget(file.ask), { target: "media-viewer", query: start });
  }
});

test("Library passes a 4096-byte file address intact to either viewer", async () => {
  for (const [viewer, name] of [["documents", "a.txt"], ["archive-manager", "a.zip"]]) {
    const library = deepFolder + "é" + name;
    assert.equal(bytesIn(library), 4096);
    const { context, messages, show } = screenPage("library", 0, "&home_origin=https://home.test");
    context.bytesIn = bytesIn;
    await show(undefined, [{ home_opens: { library, viewer, name, start: { uri: library, objectUri: library } } }]);
    const file = readScreenMessage(messages.find(message => message.ask?.file));
    assert.equal(file?.kind, "file");
    assert.deepEqual(fileTarget(file.ask), { target: viewer, query: { uri: library, objectUri: library } });
  }
});

test("Library shows the error for a file address one byte over the limit", async () => {
  const library = deepFolder + "éab.txt";
  assert.equal(bytesIn(library), 4097);
  const file = { library, viewer: "documents", name: "a.txt", media_type: "", start: null };
  const { context, messages, show } = screenPage("library", 0, "&home_origin=https://home.test");
  Object.assign(context, { bytesIn, say: globalThis.say, requestAnimationFrame: fn => fn(), setTimeout: () => 1 });
  await show(undefined, [{ home_opens: file }]);
  assert.equal(context.document.getElementById("screen-said").textContent, "This address is too long.");
  assert.equal(messages.some(message => message.ask?.file), false);
  assert.equal(said({ file }), null);
});

test("a file that Chat opens goes to the desktop with the app that shows it", async () => {
  const library = "localhost://Users/me/Documents/tone.wav";
  const start = { objectUri: library, action: "open" };
  const shown = { objectUri: library, uri: library, name: "tone.wav", mime: "audio/wav" };
  const { messages, show } = screenPage("chat-room", 0, "&home_origin=https://home.test");
  await show(undefined, [{ open_app: { app: "library", start }, home_opens: { library, viewer: "file-viewer", start: shown } },
    { open_app: { app: "library", start } }]);
  const asks = messages.filter(message => message.type === "home:screen").map(message => readScreenMessage(message)?.ask);
  assert.deepEqual(asks, [
    { app: "library", query: { start: JSON.stringify(start) },
      file: { library, viewer: "file-viewer", name: "", media_type: "", start: shown } },
    { app: "library", query: { start: JSON.stringify(start) } },
  ]);
  const file = { library, viewer: "file-viewer", name: "", media_type: "", start: shown };
  const sound = { library, viewer: null, name: "tone.wav", media_type: "audio/wav", start: null };
  assert.deepEqual(said({ open_app: { app: "library", start, file: sound } }).ask.file, sound);
  for (const wrong of [
    { app: "notes", start, file }, { app: "library", start: { uri: library }, file },
    { app: "library", start: { ...start, action: "download" }, file }, { app: "library", start: null, file },
    { app: "library", start, file: { ...file, library: "localhost://Users/me/other.wav" } },
    { app: "library", start, file: { ...file, start: { ...shown, objectUri: "localhost://Users/me/other.wav" } } },
    { app: "library", start, file: { ...file, viewer: "elacity-player", start: { mint_id: "a".repeat(64) } } },
    { app: "library", start, file: { ...file, viewer: "library" } },
    { app: "library", start, file: { ...sound, media_type: "text/plain" } },
    { app: "library", start, file: null },
  ]) assert.equal(said({ open_app: wrong }), null, JSON.stringify(wrong));
});

test("System sends a separate task choice for the same agent", async () => {
  const agent = "agent:v2:0123456789abcdef0123456789abcdef";
  const { messages, show } = screenPage("system", 0, "&home_origin=https://home.test");
  await show(undefined, [{ home_opens: { system: "agents", agent } },
    { home_opens: { system: "agents", agent, task: true } }]);
  assert.deepEqual(messages.filter(message => message.type === "home:screen").map(message => readScreenMessage(message)?.ask),
    [{ page: "agents", agent }, { page: "agents", agent, task: true }]);
});

// The page of a window cannot see what stands around it. Home's page says it.
test("a page of its own says that it is in front only when Home has said so", async () => {
  const { context, events } = screenPage("chat-room", 0, "&home_origin=https://home.test", [], { looksEnd: true });
  const { window } = context;
  const settle = () => new Promise((resolve) => setTimeout(resolve, 0));
  await settle();
  assert.deepEqual([context.viewOptions.looks, context.viewOptions.inFront], [true, false]);
  const layout = (visible, front) => {
    events.message({ source: window.parent, origin: "null", data: { type: "elastos:shell-layout", layout: { visible, front } } });
  };
  let known = false;
  for (const [visible, front] of [[true, true], [true, undefined], [true, false], [true, undefined], [false, true]]) {
    known = front ?? known;
    const before = context.viewOptions;
    layout(visible, front);
    assert.equal(before.signal.aborted, before.looks !== visible || before.inFront !== known, "the question is asked again");
    await settle();
    assert.deepEqual([context.viewOptions.looks, context.viewOptions.inFront], [visible, visible && known]);
  }
});

test("the second screen asks for and handles its own file notices", async () => {
  const { context, show } = screenPage("chat-room", 1);
  let asked;
  const link = createLink({ app: "chat-room", run: "r", fetch: async url => {
    asked = new URL(url, "https://home.test");
    return { ok: true, json: () => ({}) };
  } });
  await link.view(3, context.viewOptions);
  assert.equal(asked.searchParams.get("window"), "1");
  const saves = [];
  context.takeFile = (_, file) => saves.push(file.save);
  await show(undefined, [{ download: { save: 5 } }]);
  assert.deepEqual(saves, [5]);
});

test("each window of Chat tells the desktop that its person goes to the newer one, before Chat hears it", async () => {
  // The name of the button stands in Chat's own code.
  assert.match(readFileSync(at("capsules/chat-room/app/src/chat/hears.rs"), "utf8"), new RegExp(`\\("${GO_TO_NEWER}", _\\) =>`));
  for (const number of [0, 1]) {
    const order = [];
    const { context, messages, show } = screenPage("chat-room", number, "&home_origin=https://home.test", { push: () => order.push("chat") });
    context.window.parent.postMessage = (message) => { messages.push(message); order.push("desktop"); };
    await show(["chats"], [], [{ id: "chats", body: { rows: { chosen: ["direct:ben"] } } }]);
    const went = () => messages.filter(({ type }) => type === "home-chat:go").map(({ talk }) => talk);
    await context.tools.did({ pressed: "search-open" });
    assert.deepEqual(went(), []);
    order.length = 0;
    await context.tools.did({ pressed: GO_TO_NEWER });
    assert.deepEqual([went(), order], [["direct:ben"], ["desktop", "chat"]]);
  }
});

test("an app closes its own first window through the desktop", async () => {
  const { messages, show } = screenPage("inbox", 0, "&home_origin=https://home.test");
  await show(undefined, [{ close: true }]);
  assert.equal(messages.filter(({ type }) => type === "home:close-self").length, 1);
});

test("Assistant reports readiness only when its own screen has content", async () => {
  const { messages, show, painted } = screenPage("assistant");
  await show([]);
  assert.deepEqual(messages.map(m => m.type), ["home-agent:hello"]);
  await show(["question"]);
  await show(undefined);
  assert.equal(painted.length, 3);
  assert.deepEqual(messages.map(m => m.type), ["home-agent:hello", "home-agent:ready"]);
  assert.match(messages[0].docId, /^[0-9a-f]{32}$/);
  assert.equal(messages[1].docId, messages[0].docId);
  const chat = screenPage("chat-room");
  await chat.show(["messages"]);
  assert.deepEqual(chat.messages, []);
});

test("both open Assistant screens hear a workspace change once per batch", async () => {
  const origin = "https://home.test";
  const windows = [[], []].map(said => ({
    ...screenPage("assistant", 0, "&home_origin=" + origin, said), said,
  }));
  for (const screen of windows) await screen.show(["question"]);
  const host = readFileSync(at("capsules/home/browser/home-shell-host.js"), "utf8");
  const broadcast = host.match(/^function broadcastHomeRuntimeEvents\([^]*?^}/m)[0];
  const launchedAppContexts = windows.map(({ events, context }) => ({
    source: { postMessage: data => events.message({ source: context.window.top, origin, data }) },
  }));
  const change = { scope: "assistant", kind: "assistant.workspace.changed" };
  vm.runInNewContext(broadcast + "\nbroadcastHomeRuntimeEvents([change, change]);", {
    launchedAppContexts, change, OPAQUE_FRAME_TARGET: "*", postToActiveShell() {},
  });
  for (const { said } of windows) {
    assert.deepEqual(said.flatMap(value => value.changed?.service || []), ["assistant"]);
  }
});

test("Escape leaves Assistant only when the current control has finished with it", () => {
  const { messages, events, context } = screenPage("assistant");
  const escape = { key: "Escape", preventDefault() {}, composedPath: () => [null] };
  events.keydown({ ...escape, isComposing: true });
  events.keydown({ ...escape, defaultPrevented: true });
  context.document.querySelector = () => ({ open: true });
  events.keydown(escape);
  assert.equal(messages.some(m => m.type === "home-agent:close"), false);
  context.document.querySelector = () => null;
  events.keydown(escape);
  assert.equal(messages.at(-1).type, "home-agent:close");
});

test("only a person's press can take the picture back from a newer window", async (t) => {
  const { attachServiceDisplay } = await screen("service-display");
  const nodes = [];
  const doc = {
    head: { append() {} }, querySelectorAll: () => [],
    createElement() {
      const node = { append() {}, setAttribute() {}, addEventListener() {}, remove() {} };
      nodes.push(node);
      return node;
    },
  };
  const requests = [];
  let parts;
  const display = attachServiceDisplay({
    host: { ownerDocument: doc, append() {} }, label: "Website", retryMs: [0],
    bindInput() {}, observeStage: () => ({ opened() {}, stop() {} }),
    createDisplay(options) {
      parts = options;
      return { close() {}, connect: async () => parts.setActiveBrowserPage(), isTrackReady: () => true };
    },
    async ask(message) {
      requests.push(message);
      if (requests.length === 2) throw new Refused("conflict", "Another window");
      return { display: { display_generation: "first", width: 800, height: 600 } };
    },
  });
  t.after(() => display.detach());
  const settle = () => new Promise((resolve) => setTimeout(resolve, 0));
  await settle();
  await parts.onRecoveryRequired("Disconnected");
  await settle();
  assert.deepEqual(requests, [{ type: "connect" }, { type: "connect", display_generation: "first" }]);
  const again = nodes.find((node) => node.className === "service-display-again");
  assert.equal(again.hidden, false);
  again.onclick();
  await settle();
  assert.deepEqual(requests[2], { type: "connect" });
  await parts.onRecoveryRequired("Already taken", { error: new Refused("conflict", "Another window") });
  await settle();
  assert.equal(requests.length, 3);
  assert.equal(again.hidden, false);
});

test("a website's sound that breaks alone is told, and comes back when the person wants it", async (t) => {
  const { attachServiceDisplay } = await screen("service-display");
  const nodes = [];
  const doc = {
    head: { append() {} }, querySelectorAll: () => [],
    createElement() {
      const node = { heard: {}, append() {}, setAttribute() {}, addEventListener(type, act) { node.heard[type] = act; }, remove() {} };
      nodes.push(node);
      return node;
    },
  };
  const requests = [];
  let parts;
  const display = attachServiceDisplay({
    host: { ownerDocument: doc, append() {} }, label: "Website",
    bindInput() {}, observeStage: () => ({ opened() {}, stop() {} }),
    createDisplay(options) {
      parts = options;
      return { close() {}, connect: async () => parts.setActiveBrowserPage(), isTrackReady: () => true };
    },
    async ask(message) {
      requests.push(message);
      return { display: { display_generation: "one", width: 800, height: 600 } };
    },
  });
  t.after(() => display.detach());
  const settle = () => new Promise((resolve) => setTimeout(resolve, 0));
  const named = (name) => nodes.find((node) => node.className?.split(" ").includes(name));
  const again = named("service-display-again"), note = named("service-display-note"), video = named("service-display-picture");
  await settle();
  parts.onSoundLost();
  await settle();
  assert.deepEqual(requests, [{ type: "connect" }], "the picture stays, and what is typed arrives");
  assert.deepEqual([note.textContent, note.hidden], ["There is no sound for this page.", false]);
  assert.deepEqual([again.textContent, again.hidden], ["Try the sound again", false]);
  assert.match(again.className, /service-display-aside/, "it does not stand in the middle of the page");
  again.onclick();
  await settle();
  assert.deepEqual(requests.slice(1), [{ type: "connect", display_generation: "one" }]);
  assert.equal(again.hidden, true);

  // Who goes on with the page has read it.
  parts.onSoundLost();
  assert.equal(again.hidden, false);
  video.heard.pointerdown();
  assert.equal(again.hidden, true);

  // A text that waits for a press to be copied keeps its button.
  Object.assign(again, { hidden: false, textContent: "Copy the marked text" });
  parts.onSoundLost();
  assert.equal(again.textContent, "Copy the marked text");
  again.hidden = true;

  // A picture that ends asks in its own place, and a press on the page does not take that away.
  await parts.onRecoveryRequired("Taken", { error: new Refused("conflict", "Another window") });
  assert.equal(again.className, "service-display-again");
  video.heard.pointerdown();
  assert.equal(again.hidden, false);
  const why = note.textContent;
  parts.onSoundLost();
  await settle();
  assert.equal(note.textContent, why);
  assert.deepEqual([requests.length, again.textContent], [2, "Show it here"], "without a picture there is no word about its sound");
});

test("no window of an app is given the keyboard by the browser itself", () => {
  // `autofocus` moves it as soon as such an element is there, also in a window
  // behind the one in which the person writes. drawing-layers.js does it.
  for (const name of ["home/browser/gui/screen/sheet", "home/browser/gui/screen/request-question", "home/browser/gui/screen/paint",
    "home/browser/home-app-question", "home/browser/home-frame", "home/browser/drawing/small"]) {
    assert.doesNotMatch(readFileSync(at(`capsules/${name}.js`), "utf8"), /\bautofocus\s*=|"autofocus"/, name);
  }
});

test("a shrinking phone window reveals the field being edited even at the same width", () => {
  const mount = readFileSync(at("capsules/home/browser/gui/screen/mount.js"), "utf8");
  const box = { clientHeight: 670 };
  const calls = [];
  const input = { matches: selector => selector.includes("textarea"), scrollIntoView: options => calls.push(options.block) };
  const root = { classList: { toggle() {} }, contains: node => node === input };
  let resized;
  vm.runInNewContext(mount.slice(mount.indexOf("let was = width()"), mount.indexOf("life.ends(() => watch.disconnect()")), {
    box, root, width: () => "compact", focusedBy: () => input, active: true, visible: true,
    ResizeObserver: class { constructor(fn) { resized = fn; } observe() {} },
  });
  resized();
  assert.deepEqual(calls, []);
  box.clientHeight = 280;
  resized();
  assert.deepEqual(calls, ["nearest"]);
  box.clientHeight = 670;
  resized();
  assert.deepEqual(calls, ["nearest"]);
});

test("Assistant receives pending edits before WindowHidden asks it to save", () => {
  const mount = readFileSync(at("capsules/home/browser/gui/screen/mount.js"), "utf8");
  const order = [];
  const window = vm.runInNewContext("({" + mount.slice(mount.indexOf("setVisible(on) {"), mount.indexOf("setActive(on) {")) + "})", {
    visible: true, looksChanged() {}, showOrHide: () => order.push("hide"),
    painter: { seen: () => order.push("fields") }, layers: { seen() {} },
  });
  window.setVisible(false);
  assert.deepEqual(order, ["fields", "hide"]);
});

for (const refused of [false, true]) test("an editor retry after a lost reply does not double the edit"
  + (refused ? " after an intervening 401" : ""), async (t) => {
  class FakeEl extends EventTarget {
    constructor(tag) { super(); this.tag = tag; }
    children = [];
    style = {};
    value = "";
    selectionStart = 0;
    selectionEnd = 0;
    scrollTop = 0;
    classList = { toggle() {} };
    setAttribute(k, v) { this[k] = String(v); }
    append(...items) { this.children.push(...items); }
    replaceChildren(...items) { this.children = items; }
    getRootNode() { return document; }
    setSelectionRange(from, to) { this.selectionStart = from; this.selectionEnd = to; }
  }
  const previous = globalThis.document;
  globalThis.document = Object.assign(new EventTarget(), {
    activeElement: null,
    createElement: (tag) => new FakeEl(tag),
    createTextNode: (text) => text,
  });
  t.after(() => {
    editor.gone();
    if (previous === undefined) delete globalThis.document;
    else globalThis.document = previous;
  });
  const home = createHome();
  home.present([element("draft", "editor", { label: "Draft", read_only: false, wraps: true, fixed_width: false })]);
  home.texts.set("draft", { revision: 1, text: "Hi", marks: [], byApp: 1 });
  const steps = [];
  const editor = createEditor({
    did: async () => ({}),
    tell() {},
    async wrote(step) {
      steps.push(step);
      if (refused && steps.length === 2) throw new Refused("unauthorized", "Sign in", 401);
      const { ok } = home.hear({ wrote: step });
      if (steps.length === 1) throw new Error("reply lost");
      return ok;
    },
  });
  editor.set({ id: "draft" }, { label: "Draft", read_only: false, wraps: true, fixed_width: false });
  editor.bring({ revision: 1, text: "Hi", marks: [] });
  const area = editor.root.children[1].children[1];
  area.value = "Hi!";
  area.dispatchEvent(new Event("input"));
  await new Promise(setImmediate);
  assert.equal(home.texts.get("draft").text, "Hi!");
  assert.equal(area.value, "Hi!");
  if (refused) assert.equal(await editor.settled(), false);
  assert.equal(await editor.settled(), true);
  assert.equal(steps.length, refused ? 3 : 2);
  assert.ok(steps[0].edit);
  for (const step of steps.slice(1)) assert.deepEqual(step, steps[0]);
  assert.equal(home.texts.get("draft").text, "Hi!");
  assert.equal(area.value, "Hi!");
});

test("changing folders in a file chooser clears the previous selection", async (t) => {
  const nodes = [];
  const make = (tag) => {
    const node = {
      tag, style: {}, dataset: {}, children: [], listeners: {},
      append(...items) { this.children.push(...items); },
      appendChild(item) { this.children.push(item); },
      replaceChildren(...items) { this.children = items; },
      setAttribute(k, v) { this[k] = String(v); },
      addEventListener(k, fn) { (this.listeners[k] ||= []).push(fn); },
      dispatchEvent(ev) { for (const fn of this.listeners[ev.type] || []) fn(ev); },
      click() { this.dispatchEvent({ type: "click" }); },
      querySelectorAll(sel) {
        const out = [];
        const walk = (n) => {
          for (const c of n.children || []) {
            if (sel === "[aria-pressed]" && c["aria-pressed"] !== undefined) out.push(c);
            walk(c);
          }
        };
        walk(this);
        return out;
      },
      remove() {},
    };
    nodes.push(node);
    return node;
  };
  const previous = globalThis.document;
  globalThis.document = {
    createElement: make,
    createElementNS: (_, tag) => make(tag),
    createTextNode: (text) => text,
  };
  t.after(() => {
    if (previous === undefined) delete globalThis.document;
    else globalThis.document = previous;
  });
  const link = {
    browse: async (folder) => (folder === "" ? {
      entries: [
        { name: "secret.txt", uri: "secret.txt", directory: false },
        { name: "Empty", uri: "Empty", directory: true },
      ],
    } : { entries: [] }),
  };
  const layers = { open() {}, close() {}, ends: () => () => {}, give() {} };
  const picking = chooseFiles(link, { label: "Attach", many: false, kinds: [], layers });
  await new Promise(setImmediate);
  const [fileBtn, folderBtn] = nodes.filter((node) => node.className === "s-browse-entry");
  const chooseBtn = nodes.find((node) => node.textContent === "Choose");
  const cancelBtn = nodes.find((node) => node.textContent === "Cancel");
  assert.equal(chooseBtn.disabled, true);
  fileBtn.click();
  assert.equal(chooseBtn.disabled, false);
  folderBtn.click();
  await new Promise(setImmediate);
  assert.equal(chooseBtn.disabled, true, "entering another folder clears the previous file choice");
  cancelBtn.click();
  assert.equal(await picking, null);

  // Browser single-file chooser clears its selection across folders too.
  nodes.length = 0;
  let sent = null;
  let cancelled = false;
  chooseBrowserFile(link, layers, async (path) => { sent = path; }, () => { cancelled = true; });
  await new Promise(setImmediate);
  const [bFile, bFolder] = nodes.filter((node) => node.className === "s-browse-entry");
  const bChoose = nodes.find((node) => node.textContent === "Choose");
  const bCancel = nodes.find((node) => node.textContent === "Cancel");
  bFile.click();
  assert.equal(bChoose.disabled, false);
  bFolder.click();
  await new Promise(setImmediate);
  assert.equal(bChoose.disabled, true);
  bCancel.click();
  await new Promise(setImmediate);
  assert.equal(sent, null);
  assert.equal(cancelled, true);
});

test("the small Home publishes inputs and gives one receipt per form, including unchanged values", () => {
  const home = createHome();
  const elements = [element("name", "field", { value: "old" }), element("back", "toggle", { on: false })];
  home.present(elements);
  const first = home.revision;
  const send = what => home.hear({ did: { window: 0, seen: first, what } });
  const form = { form_sent: ["form", [
    { id: "name", value: { text: "new" } }, { id: "back", value: { on: true } },
  ]] };
  for (let i = 0; i < 2; ++i) assert.deepEqual(send(form), { ok: { revision: first + 1 } });
  const changed = home.view(first).windows[0].elements;
  assert.deepEqual(changed.map(it => it.body), [{ field: { value: "new" } }, { toggle: { on: true } }]);
  assert.equal(elements[0].body.field.value, "old");
  const refused = { why: "conflict" };
  home.refuse = () => refused;
  assert.deepEqual(send({ typed: ["name", "refused"] }), { refused });
  assert.equal(home.revision, first + 1);
  assert.equal(home.elements[0].body.field.value, "new");
});

test("the small Home publishes an editor change once and catches a second cursor up", () => {
  const home = createHome();
  home.present([element("draft", "editor", { label: "Draft" })]);
  const first = home.revision;
  const wrote = { id: "draft", from: 11, to: 11, text: "!", seen: 1, edit: "one" };
  for (let i = 0; i < 2; ++i) assert.deepEqual(home.hear({ wrote }), { ok: { revision: 2 } });
  assert.equal(home.revision, first + 1);
  assert.deepEqual(home.view(first).windows[0].texts, [{ id: "draft", revision: 2, text: "Hello world!", marks: [] }]);
  assert.deepEqual(home.view(home.revision).windows[0].texts, []);
});

test("editor views carry the changed text once per cursor", t => {
  for (const size of [64 * 1024, 1024 * 1024]) {
    const home = createHome();
    home.present([element("draft", "editor", { label: "Draft" })]);
    home.write("draft", "a".repeat(size - 1));
    const before = home.revision;
    const wrote = { id: "draft", from: size - 1, to: size - 1, text: "!", seen: 2, edit: "last" };
    assert.deepEqual(home.hear({ wrote }), { ok: { revision: 3 } });
    const view = home.view(before);
    assert.equal(view.windows[0].texts[0].text, "a".repeat(size - 1) + "!");
    assert.deepEqual(home.view(view.revision).windows[0].texts, []);
    t.diagnostic(`${size} ASCII bytes, ${Buffer.byteLength(JSON.stringify(view))} bytes per JSON view`);
  }
});

test("the small Home publishes each secondary window control only to its own window", () => {
  const home = createHome();
  const controls = [
    element("back", "toggle", { on: false }),
    element("day", "choice", { chosen: [] }),
    element("seat", "slider", { value: 1 }),
    element("tabs", "tabs", { chosen: "a" }),
    element("files", "rows", { chosen: [], sort: null }),
    element("split", "split", { main_shown: true }),
  ];
  home.present(controls);
  home.openWindow(1, "Trip", controls);
  for (const [what, expected] of [
    [{ toggled: ["back", true] }, { toggle: { on: true } }],
    [{ chosen: ["day", ["b"]] }, { choice: { chosen: ["b"] } }],
    [{ slid: ["seat", 4] }, { slider: { value: 4 } }],
    [{ page_shown: ["tabs", "b"] }, { tabs: { chosen: "b" } }],
    [{ rows_chosen: ["files", ["f"]] }, { rows: { chosen: ["f"], sort: null } }],
    [{ sorted: ["files", "name", true] }, { rows: { chosen: ["f"], sort: { column: "name", down: true } } }],
    [{ left: "split" }, { split: { main_shown: false } }],
  ]) {
    const seen = home.revision;
    const { ok } = home.hear({ did: { window: 1, seen, what } });
    assert.equal(home.revision, seen + 1);
    assert.deepEqual(ok, what.sorted || what.left ? {} : { revision: seen + 1 });
    const [main, other] = home.view(seen).windows;
    assert.deepEqual(main.elements, []);
    assert.deepEqual(other.elements.map(it => it.body), [expected]);
  }
});
