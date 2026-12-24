import assert from "node:assert/strict";
import test from "node:test";

// shell-core queries the document at import time; a tiny DOM stub stands in.
globalThis.document = {
  body: { classList: { toggle() {}, add() {}, remove() {}, contains: () => false }, dataset: {} },
  documentElement: { style: { setProperty() {} } },
  querySelector: () => null,
  querySelectorAll: () => [],
  addEventListener() {},
};
globalThis.window = { innerWidth: 1440, innerHeight: 900, addEventListener() {}, matchMedia: () => ({ matches: false }) };
// The same address as in shell-windows.js, so both hold one shell state.
const { desktopPositionForTarget, initializeRecentTargets, rememberRecentTarget, sendWaitingHomeState, setDesktopIconsVisible,
  shellState } = await import("../capsules/home-gui/browser/shell-core.js?v=home-20261101d");
const { cleanupBeforeUnload } = await import("../capsules/home-gui/browser/shell-windows.js");
shellState.browserContextId = `browser:${"a".repeat(32)}`;

const turn = () => new Promise(resolve => setImmediate(resolve));

// Home as the page meets it: each save is kept when the test lets it arrive, a
// part not over a later one of the same browser. That Home itself does so:
// test_home_browser_state_keeps_the_later_change_of_a_browser.
function keep(kept, body) {
  for (const [part, value] of Object.entries(body)) {
    const recent = part === "recent_targets";
    const change = recent ? value.filter(entry => entry.startsWith("{")).map(entry => JSON.parse(entry))[0] : value;
    const [sent, last] = [change?.saved, (recent ? kept.recent_change : kept[part])?.saved];
    if (sent && last && sent.by === last.by && sent.at < last.at) continue;
    kept[part] = recent ? value.filter(entry => !entry.startsWith("{")) : value;
    if (recent) kept.recent_change = change;
  }
}

function home(t, principalId = "person:one") {
  const targets = ["library", "wallet", "documents", "system"].map(target => ({ target, title: target, role: "app" }));
  shellState.currentSummary = { targets };
  shellState.homeBrowserState = { principalId, layout: null, session: null, recentTargets: [] };
  shellState.shellLayoutState = { taskbar: ["library"], desktop: {}, desktopLabels: {}, desktopHidden: [], desktopIconsVisible: true };
  shellState.recentTargetIds = [];
  const kept = {}, underway = [];
  let sent = 0;
  t.mock.method(console, "warn", () => {});
  t.mock.method(globalThis, "fetch", (url, init) => new Promise((resolve, reject) => {
    assert.equal(url, "/api/apps/home/state");
    assert.equal(init.method, "POST");
    sent += 1;
    underway.push({
      body: JSON.parse(init.body),
      arrive() { keep(kept, this.body); resolve(new Response(JSON.stringify(kept), { status: 200 })); },
      fail() { reject(new TypeError("Home did not answer")); },
    });
    init.signal.addEventListener("abort", () => reject(init.signal.reason));
  }));
  return { kept, underway, sent: () => sent };
}

async function settle(underway, take) {
  for (let step = 0; step < 50 && underway.length; step += 1) {
    take(underway).arrive();
    await turn();
  }
  assert.equal(underway.length, 0, "the saves come to an end");
}

test("Home keeps a person's last change, in whatever order saves under way arrive", async t => {
  for (const [name, take] of [["oldest first", list => list.shift()], ["newest first", list => list.pop()]]) {
    await t.test(name, async t => {
      const { kept, underway, sent } = home(t);
      // One resize gives every app a place, one after the other; then the
      // person hides the icons.
      for (const [index, { target }] of shellState.currentSummary.targets.entries()) desktopPositionForTarget(target, index);
      setDesktopIconsVisible(false);
      rememberRecentTarget("wallet");
      await settle(underway, take);
      assert.equal(kept.layout.desktopIconsVisible, false, "the icons stay hidden");
      const { saved, ...layout } = kept.layout;
      assert.deepEqual(layout, JSON.parse(JSON.stringify(shellState.shellLayoutState)));
      assert.equal(saved.by, shellState.browserContextId);
      assert.deepEqual(kept.recent_targets, ["wallet"], "another part of the state is not lost");
      assert.equal(sent(), 2, "one save travels at a time, and the changes made meanwhile follow together");
    });
  }
});

test("a save that fails does not hold back the next one", async t => {
  const { kept, underway } = home(t);
  desktopPositionForTarget("library", 0);
  setDesktopIconsVisible(false);
  underway.shift().fail();
  await turn();
  assert.equal(underway.length, 1);
  await settle(underway, list => list.shift());
  assert.equal(kept.layout.desktopIconsVisible, false);
});

test("a waiting change leaves with a page that closes, and an earlier save that arrives later does not replace it", async t => {
  for (const [name, take] of [["oldest first", list => list.shift()], ["newest first", list => list.pop()]]) {
    await t.test(name, async t => {
      const { kept, underway } = home(t);
      shellState.extraDesktops = ["desk-2"];
      desktopPositionForTarget("library", 0);
      setDesktopIconsVisible(false);
      assert.equal(underway.length, 1);
      cleanupBeforeUnload();
      assert.equal(underway.length, 2);
      assert.equal(underway[1].body.layout.desktopIconsVisible, false);
      assert.deepEqual(underway[1].body.session.desktops, ["desk-2"]);
      sendWaitingHomeState();
      assert.equal(underway.length, 2, "nothing waits any more");
      await settle(underway, take);
      assert.equal(kept.layout.desktopIconsVisible, false, "the icons stay hidden");
    });
  }
});

test("the last used apps stay as the later save has them when the earlier one arrives after it", async t => {
  const { kept, underway } = home(t);
  rememberRecentTarget("library");
  rememberRecentTarget("wallet");
  cleanupBeforeUnload();
  assert.equal(underway.length, 2);
  await settle(underway, list => list.pop());
  assert.deepEqual(kept.recent_targets, ["wallet", "library"]);
  // The next page continues after them, also when the clock was set back.
  kept.recent_change.saved.at += 3_600_000;
  initializeRecentTargets({ ...shellState.currentSummary, browser_state: { principal_id: "person:one", ...kept } });
  assert.deepEqual(shellState.recentTargetIds, ["wallet", "library"]);
  rememberRecentTarget("documents");
  await settle(underway, list => list.shift());
  assert.deepEqual(kept.recent_targets, ["documents", "wallet", "library"]);
});

test("a save that got no answer in time does not replace the next one when it still arrives", async t => {
  const { kept, underway } = home(t);
  const limits = [];
  t.mock.method(AbortSignal, "timeout", limit => {
    assert.equal(limit, 30_000);
    limits.push(new AbortController());
    return limits.at(-1).signal;
  });
  desktopPositionForTarget("library", 0);
  setDesktopIconsVisible(false);
  assert.equal(underway.length, 1);
  limits[0].abort(new DOMException("no answer in time", "TimeoutError"));
  await turn();
  assert.equal(underway.length, 2);
  await settle(underway, list => list.pop());
  assert.equal(kept.layout.desktopIconsVisible, false, "the icons stay hidden");
});

test("a change is later than what Home keeps, also after the clock was set back", async t => {
  const { kept, underway } = home(t);
  const saved = at => ({ by: shellState.browserContextId, at });
  const later = Date.now() + 86_400_000;
  // What Home keeps when the page opens...
  const layout = { desktopIconsVisible: true, saved: saved(later) };
  Object.assign(kept, { layout });
  initializeRecentTargets({ ...shellState.currentSummary, browser_state: { principal_id: "person:one", layout } });
  setDesktopIconsVisible(false);
  await settle(underway, list => list.shift());
  assert.equal(kept.layout.desktopIconsVisible, false);
  // ...and what another tab of this browser saved since, once Home answered.
  kept.layout.saved = saved(later + 1000);
  rememberRecentTarget("wallet");
  await settle(underway, list => list.shift());
  setDesktopIconsVisible(true);
  await settle(underway, list => list.shift());
  assert.equal(kept.layout.desktopIconsVisible, true);
});

test("a waiting change is never saved for another person", async t => {
  const { kept, underway, sent } = home(t);
  desktopPositionForTarget("library", 0);
  setDesktopIconsVisible(false);
  shellState.homeBrowserState = { ...shellState.homeBrowserState, principalId: "person:two" };
  await settle(underway, list => list.shift());
  assert.equal(sent(), 1);
  assert.equal(kept.layout.desktopIconsVisible, true);
  // The other person's own change goes out as usual.
  rememberRecentTarget("wallet");
  const { saved } = JSON.parse(underway[0].body.recent_targets.at(-1));
  assert.equal(saved.by, shellState.browserContextId);
  assert.deepEqual(underway[0].body, { recent_targets: ["wallet", JSON.stringify({ saved })] });
  await settle(underway, list => list.shift());
});
