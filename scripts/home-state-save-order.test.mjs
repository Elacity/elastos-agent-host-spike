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
const { desktopPositionForTarget, rememberRecentTarget, sendWaitingHomeState, setDesktopIconsVisible, shellState } =
  await import("../capsules/home-gui/browser/shell-core.js");

const turn = () => new Promise(resolve => setImmediate(resolve));

// Home as the page meets it: each save is kept when the test lets it arrive.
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
      arrive() { Object.assign(kept, this.body); resolve(new Response("{}", { status: 200 })); },
      fail() { reject(new TypeError("Home did not answer")); },
    });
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
      assert.deepEqual(kept.layout, JSON.parse(JSON.stringify(shellState.shellLayoutState)));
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

test("a waiting change leaves with a page that closes", async t => {
  const { underway } = home(t);
  desktopPositionForTarget("library", 0);
  setDesktopIconsVisible(false);
  assert.equal(underway.length, 1);
  sendWaitingHomeState();
  assert.equal(underway.length, 2);
  assert.equal(underway[1].body.layout.desktopIconsVisible, false);
  sendWaitingHomeState();
  assert.equal(underway.length, 2, "nothing waits any more");
  await settle(underway, list => list.shift());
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
  assert.deepEqual(underway[0].body, { recent_targets: ["wallet"] });
  await settle(underway, list => list.shift());
});
