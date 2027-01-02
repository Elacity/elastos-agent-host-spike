import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";
import { CONTENT, contentOf, isSettings } from "./lib/home-place.mjs";
import { readWindows, windowsOfToday, restored } from "./lib/update-hop-windows.mjs";
import { fixtureWindows } from "./lib/update-hop-window-fixture.mjs";

const source = readFileSync(new URL("home-passkey-virtual-auth-smoke.mjs", import.meta.url), "utf8");
const part = (from, to) => {
  const begin = source.indexOf(from), end = source.indexOf(to, begin);
  assert(begin >= 0 && end > begin, `the journey has no part from ${from} to ${to}`);
  return source.slice(begin, end);
};
const system = (desktop, behind) => vm.runInNewContext(`
  ${part("async function openSystemPage(", "async function openDesktopAppWindow(")}
  ${part("async function showAbout(", "async function checkSystemUpdate(")}
  ({ openSystemPage, showAbout })`, {
  CONTENT, contentOf, isSettings, assert, URL, HOME_URL: "http://localhost/home/",
  capsuleFrameForTarget: (_page, name) => name === "home-gui" ? desktop : behind,
});

test("only the active, visible System frame gets the About press, even on the current page", async () => {
  const pressed = [];
  const front = {
    waitForFunction: async (ready, arg, { timeout }) => {
      assert.equal(timeout, 5000);
      pressed.push(`complete: ${vm.runInNewContext(`(${ready})()`, { document: { readyState: "complete" } })
        && !vm.runInNewContext(`(${ready})()`, { document: { readyState: "interactive" } })}`);
    },
    url: () => "http://localhost/apps/system/",
    waitForURL: async matches => assert(matches(new URL(front.url()))),
    locator: what => ({
      getAttribute: () => "page", waitFor() {}, isVisible: () => false, click: () => pressed.push(what),
    }),
  };
  const desk = { locator(selector) {
    assert.match(selector, /window-active.*data-target="system".*:visible/);
    return { count: () => 1, isVisible: () => true, evaluate: read => read({ tagName: "IFRAME", dataset: {} }),
      elementHandle: () => ({ contentFrame: () => front }) };
  } };
  for (const older of [true, false]) {
    const { openSystemPage, showAbout } = system(older ? desk : null, {});
    const frame = await openSystemPage({ mainFrame: () => desk, locator: () => ({ isVisible: () => true }) });
    assert.equal(frame, front);
    await showAbout(frame);
  }
  assert.deepEqual(pressed, Array(2).fill(['complete: true', '[data-el-drawer-toggle="system-sidebar"]', 'button[data-settings="about"]']).flat());
});

test("sections that slide shut are opened once more, and never twice", async () => {
  // `seen`: whether About is seen at first. `stays`: whether the sections stay open when the person opens them.
  const reach = async (seen, stays, first = "shut") => {
    let now = 0, open = seen, toggles = 0, pressed = 0;
    const about = { waitFor() {}, isVisible: async () => open, click: async ({ timeout }) => {
      if (open && (toggles || first === "takes")) return void pressed++;
      now += timeout;
      open = first === "dead";
      throw Object.assign(new Error("locator.click: Timeout"), { name: "TimeoutError" });
    } };
    const page = { kind: "settings", locator: what => what.startsWith("button") ? about
      : { click: async () => { toggles++; open = stays; } } };
    const showAbout = vm.runInNewContext(`${part("async function showAbout(", "async function checkSystemUpdate(")}\nshowAbout`, { Date: { now: () => now } });
    const how = await showAbout(page).then(() => "pressed", error => error.name);
    return [how, toggles, pressed, now];
  };
  assert.deepEqual(await reach(true, true, "takes"), ["pressed", 0, 1, 0]);
  assert.deepEqual(await reach(false, true), ["pressed", 1, 1, 0]);
  // They slide shut under the hand: one press more on the button that opens them.
  assert.deepEqual(await reach(true, true), ["pressed", 1, 1, 1000]);
  // A first press on that button that is lost, or sections that close by themselves, with no more time than before.
  assert.deepEqual(await reach(false, false), ["TimeoutError", 1, 0, 5000]);
  assert.deepEqual(await reach(true, false), ["TimeoutError", 1, 0, 5000]);
  // About stands there and takes no press: it has the same time, and nobody opens anything.
  assert.deepEqual(await reach(true, true, "dead"), ["TimeoutError", 0, 0, 5000]);
});

test("System mounting for more than five seconds is pending, never an invitation to open another one", async () => {
  const { openSystemPage } = system(null, null);
  const node = { dataset: { frame: "settings", route: "/apps/system/" }, firstElementChild: {} };
  const page = { mainFrame: () => page, locator: () => holder,
    waitForFunction: async read => { if (!read(node)) throw new Error("mount timed out"); } };
  const holder = {
    page: () => page, first() { return this; }, count: () => 1, isVisible: () => true, evaluate: read => read(node),
    elementHandle: () => ({ contentFrame: () => null, evaluate: (read, arg) => read(node, arg) }),
  };
  for (let second = 0; second <= 6; second++) assert.equal(await openSystemPage(page), undefined);
  node.firstElementChild.shadowRoot = {};
  assert.equal((await openSystemPage(page)).kind, "settings");
});

for (const step of ["evaluate", "elementHandle"]) {
  test(`System disappearing during holder.${step} is pending`, async () => {
    const { openSystemPage } = system(null, null);
    const holder = {
      count: () => 1, isVisible: () => false, evaluate: () => false,
      [step]() { throw Object.assign(new Error("waiting for holder"), { name: "TimeoutError" }); },
    };
    const page = { mainFrame: () => page, locator: () => holder };
    assert.equal(await openSystemPage(page), undefined);
    holder.isVisible = () => true;
    await assert.rejects(openSystemPage(page), /waiting for holder/);
  });
}

test("Undo saves the resting bounds even when System starts at zero opacity", async () => {
  const windows = fixtureWindows(), system = windows[1];
  const document = { querySelectorAll: () => windows };
  let frame = 0;
  system.checkVisibility = options => !options.opacityProperty || frame > 0;
  system.getBoundingClientRect = () => ({ x: 20, y: frame < 2 ? 12.25 : 12, width: 500, height: 300 });
  const motion = endTime => ({ effect: { getComputedTiming: () => ({ endTime }) } });
  windows[0].getAnimations = () => [motion(Infinity)];
  system.getAnimations = () => frame < 2 ? [motion(200)] : [];
  const page = {
    evaluate: (ask, mode) => vm.runInNewContext(`(${ask})(mode)`, { document, mode, URL }),
    waitForFunction: async (ready, arg, { timeout }) => {
      assert(timeout > 0 && Number.isFinite(timeout));
      while (!page.evaluate(ready, arg)) assert(++frame <= 2, "waited for an endless animation");
    },
  };
  const save = vm.runInNewContext(part("  const desktop = () => updatedHome", "  const windowProblem =")
    + "\nasync () => { await saveWindows(); return openWindows; }", { page, updatedHome: true, readWindows, assert });
  const before = await save();
  assert.equal(before[1].y, 12);
  assert.equal(frame, 2);
});

test("a window needs its content, position and focus on both sides of Reload", () => {
  let windows = fixtureWindows();
  const document = { querySelectorAll: () => windows };
  const read = vm.runInNewContext(`(${windowsOfToday})`, { document, URL });
  const before = read("mark");
  assert(before?.length === 2);
  assert(restored(before, read("same")));
  assert.equal(read("restore"), null, "the marked document cannot prove a reload");
  windows[1].holder = fixtureWindows()[1].holder;
  assert.equal(read("same"), null);
  delete document.windowsBefore;
  assert(restored(before, read("restore")));
  for (const change of [
    () => { windows = []; },
    ([one]) => { one.holder = null; },
    ([one]) => { one.failure = ".desk-note"; },
    ([one]) => { one.holder.dataset.app = "other"; },
    ([one]) => { one.x++; },
    ([one]) => { one.holder.hidden = true; },
    ([, two]) => { two.holder.firstElementChild = null; },
    ([, two]) => { two.failure = ".home-settings-failed"; },
    ([, two]) => { two.holder.firstElementChild.shadowRoot.querySelector = () => null; },
    both => both.forEach(one => { one.active = !one.active; }),
  ]) {
    windows = fixtureWindows();
    change(windows);
    assert(!restored(before, read("restore")), String(change));
  }
});

test("the published apps must return as their own loaded screens on the first Reload", () => {
  let windows = fixtureWindows(true);
  const read = () => vm.runInNewContext(`(${windowsOfToday})("restore")`, {
    URL, document: { querySelectorAll: () => windows },
  });
  const saved = read();
  windows = fixtureWindows(false, true);
  assert(restored(saved, read(), true));
  for (const change of [
    holder => { holder.dataset.route = "/home/screen?app=other"; },
    holder => { holder.firstElementChild.shadowRoot.querySelector = () => null; },
    holder => { holder.firstElementChild.shadowRoot.querySelector(".s-screen:not([aria-busy])").innerText = ""; },
    holder => { holder.firstElementChild.shadowRoot.querySelector = () => ({ checkVisibility: () => true, innerText: "Failed" }); },
  ]) {
    windows = fixtureWindows(false, true);
    change(windows[0].holder);
    assert(!restored(saved, read(), true), String(change));
  }
});

test("Undo rejects a moved window before the journey can open an app", async () => {
  let windows = fixtureWindows(), document = { querySelectorAll: () => windows };
  const page = {
    reload: async () => {
      delete document.windowsBefore;
      windows = fixtureWindows();
      windows[0].x++;
    },
    evaluate: (ask, mode) => vm.runInNewContext(`(${ask})(mode)`, { document, mode, URL }),
  };
  const saved = await readWindows(page, "mark");
  let now = 0;
  const reopen = vm.runInNewContext(part("  const desktop = () => updatedHome", "  // What a locked Home answers")
    + "\n" + part("  const reopen = async", "  // The accounts made") + "\nreopen", {
    readWindows, restored, unlessLoading: ask => ask(),
    Date: { now: () => now }, delay: async ms => { now += ms; }, page, openWindows: saved, updatedHome: true,
    join: () => "", SYSTEM_UPDATE_DIR: "", existsSync: () => true, assert,
    unlockAfterRestart: async () => false, waitForSignedHome: async () => {}, sameAccount: async () => "home",
  });
  await assert.rejects(reopen("undo", "signed out"), /restore.*windows.*undo/);
});

test("a journey that is late says what it saw, and never what it did not look at", async () => {
  let now = 0, looks = 0, problem = null;
  const wait = vm.runInNewContext(part("  const waitForWindows = async", "  // What a locked Home answers") + "\nwaitForWindows", {
    Date: { now: () => now }, delay: async ms => { now += ms; }, windowProblem: async () => { looks++; return problem; },
    assert: (ok, message, details) => { if (!ok) throw Object.assign(new Error(message), { details }); },
  });
  await wait("undo", 1000);
  assert.equal(looks, 1);
  now = 2000;
  await assert.rejects(wait("undo", 1000), /restored the windows at undo, but only after its time was over/);
  assert.equal(looks, 2);
  problem = { windows: null };
  await assert.rejects(wait("undo", 1000), error => error.details === problem && /did not restore the windows at undo in time/.test(error.message));
  await assert.rejects(wait("undo", 2500), /did not restore the windows at undo in time/);
  assert.equal(now, 2500);
});

// The page of System with what the journey notes in it. `load` puts a fresh page into the same frame, and one that only
// moves within itself keeps its notes.
function observer(context) {
  const readSystemUpdateState = () => {};
  const sandbox = vm.createContext({
    page: { screenshot: async () => {} }, assert, SYSTEM_UPDATE_DIR: ".", join: () => "", randomUUID,
    window: {}, readSystemUpdateState, ...context,
  });
  const observe = vm.runInContext([
    part("  let shownFrame = null;", "  const record ="),
    part("  const unlessLoading = async", "  const desktop = () => updatedHome"),
    part("  const observe = async (name, predicate", "  const reach = async"),
    "observe",
  ].join("\n"), sandbox);
  const front = (state, card = () => true) => ({
    locator: () => ({ isVisible: async () => card() }),
    evaluate: async (ask, given) => ask === readSystemUpdateState ? state() : ask(given),
  });
  return { observe, front, load: () => { sandbox.window = {}; } };
}

test("reconnect samples a slow page on its original clock and reports the deadline", async () => {
  let now = 0, ready = 6100, presses = 0;
  const { observe, front } = observer({
    performance: { now: () => now }, delay: async ms => { now += ms; },
    openSystemPage: async () => {
      if (!now) throw new Error("Execution context was destroyed");
      return now < ready ? undefined : system;
    },
    showAbout: async () => { presses++; },
  });
  const system = front(() => ({ shown: true }));
  const sample = () => observe("restart", state => state.shown, "System stayed empty", 8);
  await sample();
  assert.deepEqual([now, presses], [7000, 1]);
  ready = 15000;
  await assert.rejects(sample(), /System stayed empty within 8s.*"frame":false/);
  assert.deepEqual([now, presses], [15000, 1]);
});

for (const message of ["nothing stands in this window any more", "Frame was detached"]) {
  test(`System retries a lost window and propagates assertions after ${message}`, async () => {
    let now = 0, failure = new Error(message);
    const { observe, front } = observer({
      performance: { now: () => now }, delay: async ms => { now += ms; failure = null; },
      openSystemPage: async () => system, showAbout: async () => {},
    });
    const system = front(() => { if (failure) throw failure; return { shown: true }; });
    const sample = () => observe("restart", state => state.shown, "System stayed empty", 2);
    await sample();
    assert.equal(now, 1000);
    failure = new assert.AssertionError({ message });
    await assert.rejects(sample(), failure);
  });
}

test("About is selected once in each page of System, and again only in a fresh one", async () => {
  let now = 0, presses = 0, about = false;
  const { observe, front, load } = observer({
    performance: { now: () => now }, delay: async ms => { now += ms; },
    openSystemPage: async () => system, showAbout: async () => { presses++; about = true; },
  });
  const system = front(() => ({ shown: true }), () => about);
  const sample = () => observe("card", state => state.shown, "System lost the update", 3);
  await sample();
  // The same page: System leaves About by itself. Nobody presses for it.
  about = false;
  await assert.rejects(sample(), /System lost the update within 3s.*"frame":false/);
  assert.equal(presses, 1);
  load();
  await sample();
  assert.equal(presses, 2);
});

test("what the page before said is no answer of the page that took its place", async () => {
  let now = 0, presses = 0;
  const { observe, front, load } = observer({
    performance: { now: () => now }, delay: async ms => { now += ms; },
    openSystemPage: async () => system, showAbout: async () => { presses++; },
  });
  // The first answer is on its way when the frame gets another page.
  const system = front(() => {
    if (presses > 1) return { shown: true, page: "today" };
    load();
    return { shown: true, page: "before" };
  });
  assert.equal((await observe("card", state => state.shown, "System stayed empty", 3)).page, "today");
  assert.equal(presses, 2);
});
