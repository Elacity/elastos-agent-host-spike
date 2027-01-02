// A sealed Library window keeps its run when Home restores the desktop.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";
import { hasKeys, validPlace } from "../capsules/home/browser/gui/desk/contents.js";

function libraryScreen() {
  const sent = [];
  let home;
  const source = readFileSync(new URL("../capsules/home/browser/gui/screen/window.js", import.meta.url), "utf8");
  const openWindow = vm.runInNewContext(`${source.replace(/^import .*$/gm, "").replace("export function", "function")};openWindow`, {
    URL, URLSearchParams, crypto, setTimeout, clearTimeout, say: Object.assign((id) => id, { english: (id) => id }),
    document: { hidden: false },
    mountScreen(_, options) {
      home = options.home;
      return { setActive() {}, setVisible() {}, mount() {}, update() {} };
    },
  });
  const own = openWindow(new URL("https://home.test/home/screen?app=library&run=one&home_origin=https://home.test#home_token=launch"),
    { embedded: true, sends: (data) => sent.push(data), tells() {}, named() {}, state() {} });
  const probe = (homeToken, requestId) =>
    own.fromDesktop({ type: "elastos.home.navigation.request/v1", requestId, homeToken });
  const reply = token => own.fromHome({ type: "home:shell-response",
    requestId: sent.findLast(it => it.type === "home:launch-target").requestId,
    result: { route: "/home/screen?app=library&run=one#home_token=" + token } });
  return { home, sent, own, probe, reply };
}

for (const early of [true, false]) {
  test(`Library keeps reporting when the new probe arrives ${early ? "before" : "after"} the renewal reply`, async () => {
    const { home, sent, probe, reply } = libraryScreen();
    home.folder("localhost://Users/me/Documents");
    probe("launch", "old");
    const renewal = home.renew();
    probe("other", "wrong");
    if (early) probe("fresh", "new");
    assert.equal(sent.filter(it => it.type === "home:navigation-hint").length, 1);
    reply("fresh");
    await renewal;
    if (!early) {
      home.folder("localhost://Users/me/Downloads");
      probe("fresh", "new");
    }
    home.folder("localhost://Users/me/Music");
    assert.deepEqual(sent.filter(it => it.type === "home:navigation-hint")
      .map(it => [it.homeToken, it.requestId, it.sequence, it.query.uri]), [
      ["launch", "old", 1, "localhost://Users/me/Documents"],
      ["fresh", "new", 1, early ? "localhost://Users/me/Documents" : "localhost://Users/me/Downloads"],
      ["fresh", "new", 2, "localhost://Users/me/Music"],
    ]);
  });
}

test("the sealed screen answers a later desktop probe and names the folder that is restored", () => {
  const { home, sent, probe } = libraryScreen();
  const screens = JSON.parse(readFileSync(new URL("../capsules/library/sealed/src/tests/screens.json", import.meta.url)));
  const mount = readFileSync(new URL("../capsules/home/browser/gui/screen/mount.js", import.meta.url), "utf8");
  const show = mount.match(/  function show\(view\) \{[\s\S]*?\n  \}/)[0];
  const draw = vm.runInNewContext(`(${show})`, {
    drawAgain: null, called: null, nameIt() {},
    app: "library", home, first: true, number: 0,
    begun: false, visible: true, changed() { assert.fail("only System looks again here"); },
    root: { setAttribute() {}, removeAttribute() {}, dataset: {} },
    pictures: { changed() {} }, painter: { apply() {} }, inTheirLanguage: (_, view) => view, titleAgain: (_, title) => title,
    notices() {}, lookAfterWindows() {}, title: () => "Library",
  });
  const open = name => draw({ windows: [{ ...screens[name], id: 0, shown: true }], pictures: [] });
  open("folder");
  probe("launch", "probe");
  open("not-there");
  open("empty");
  open("trash");
  const host = readFileSync(new URL("../capsules/home/browser/home-shell-host.js", import.meta.url), "utf8");
  // Home passes each of them on to the desktop, which writes it down (contents.js, navigated).
  const passed = [];
  const relay = vm.runInNewContext(`(${host.match(/function relayHomeNavigation\(context, data\) \{[\s\S]*?\n\}/)[0]})`, {
    hasExactMessageKeys: hasKeys,
    postToActiveShell(message) {
      assert.equal(message.command, "navigation-hint");
      passed.push(message.navigation);
      return true;
    },
  });
  const hints = sent.filter(it => it.type === "home:navigation-hint");
  for (const hint of hints) {
    assert.equal(relay({ kind: "app-frame", targetId: "library", homeToken: "launch" }, hint), true);
  }
  assert.deepEqual(passed.map(({ requestId, phase, query }) => [requestId, phase, query.uri, validPlace("library", query)]), [
    ["probe", "state", "localhost://Users/me/Documents", true],
    ["probe", "state", "localhost://Users/me/.Trash", true],
  ]);
});
