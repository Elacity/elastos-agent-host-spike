// What lib/update-hop-seen.mjs accepts as the words of the update card.
import assert from "node:assert/strict";
import { tmpdir } from "node:os";
import { basename, join } from "node:path";
import { mkdtempSync, rmSync, readFileSync, writeFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";
import { spoken } from "./words.mjs";
import { assertPlainUserSurface } from "./lib/e2e-journey-common.mjs";
import { Person, systemPage, WAIT } from "./lib/journey.mjs";
import { systemInFront } from "./lib/home-place.mjs";
import { FILES, sha256, TALK } from "./lib/update-hop-made.mjs";
import { AVAILABLE, readDone, readOffer, readUpdateDocument, reloadUpdatedHome, seenByPerson, updated, UP_TO_DATE } from "./lib/update-hop-seen.mjs";

const card = ({ heading = "Update to ElastOS 3.0.1", status = AVAILABLE, title = "WHAT'S NEW", news = "Fixture next",
  publisher = "did:key:z6MksYrZzad7EnByyws8hXBqPEvE3apwtqpj15dwebAymbZd", button = "Update and restart Home" } = {}) =>
  [heading, status, title, news, "Publisher", publisher, button].join("\n\n");
const offer = (changed) => () => readOffer(card(changed), "3.0.1", "Fixture next");

// A newer Home replaces the sealed app's frame with its own settings page.
function systemWindow(sealed, phone = false) {
  const clicks = [];
  const page = {
    url: () => "http://localhost/apps/system/?settings=about&focus=update",
    waitForURL: async matches => assert(matches(new URL(page.url()))),
  };
  const app = {
    url: () => "http://localhost/apps/home/gui/screen.html?app=system&run=1",
    waitForURL: async matches => assert(matches(new URL(app.url()))),
    getByRole: (role, { name }) => ({
      or() { return this; }, first() { return this; }, isVisible: async () => !phone,
      waitFor: async () => {}, click: async () => clicks.push([role, String(name)]),
    }),
  };
  const desktop = {
    waitForFunction: async () => {},
    locator: selector => ({
      first() { return this; }, last() { return this; }, waitFor: async () => {},
      isVisible: async () => false, evaluate: async () => {}, getAttribute: async () => page.url(),
      click: async () => clicks.push(selector),
      elementHandle: async () => ({ contentFrame: async () => sealed && !selector.includes("data-route") ? app : page }),
    }),
  };
  return { desktop, page, app, clicks };
}

test("the update smoke reopens Home's System page through either launch route", async () => {
  const source = readFileSync(new URL("home-passkey-virtual-auth-smoke.mjs", import.meta.url), "utf8");
  const open = source.slice(source.indexOf("async function openDesktopAppWindow("), source.indexOf("async function launchSystem("));
  const home = "http://localhost/home/";
  for (const sealed of [false, true]) {
    const { desktop, page, clicks } = systemWindow(sealed);
    const launch = vm.runInNewContext(`(${open})`, {
      URL, HOME_URL: home, SYSTEM_UPDATE_DIR: "updates", assert, systemPage,
      waitForSignedHome: async () => {}, homeGuiFrameForPage: async () => desktop,
      delay: () => assert.fail("still waiting after System opened"),
    });
    assert.equal(await launch({ url: () => home, mainFrame: () => null }, "system"), page);
    assert.equal(clicks.length, sealed ? 4 : 2);
  }
});

test("Update and restart Home needs a click that reaches the button", async () => {
  const source = readFileSync(new URL("home-passkey-virtual-auth-smoke.mjs", import.meta.url), "utf8");
  const start = source.indexOf("  const approve = async () => {", source.indexOf("async function checkSystemUpdate("));
  const action = source.slice(start, source.indexOf("\n  };", start) + 5);
  let covered = true, presses = 0;
  const marked = [];
  const frame = {
    evaluate: async mark => mark(),
    locator(selector) {
      assert.equal(selector, "#runtime-update-apply");
      return {
        click() {
          if (covered) throw new Error("another window covers Update");
          presses++;
        },
        evaluate: run => run({ click() { presses++; } }),
      };
    },
  };
  const save = source.slice(source.indexOf("  const desktop = () => updatedHome"), source.indexOf("  const windowProblem ="));
  const approve = vm.runInNewContext(save + action + "\napprove", { window: {}, page: {}, openSystemPage: async () => frame,
    updatedHome: false, assert, capsuleFrameForTarget: (_, name) => name,
    readWindows: async (name, mode) => { assert.equal(mode, "mark"); marked.push(name); return [{}]; } });
  await assert.rejects(approve(), /covers Update/);
  assert.equal(presses, 0);
  covered = false;
  await approve();
  assert.equal(presses, 1);
  assert.deepEqual(marked, ["home-gui", "home-gui"], "the windows of the page before the update are not marked");
});

test("an offer on the upgraded Home needs the sealed Update Home button at both sizes", async () => {
  for (const phone of [false, true]) {
    const { desktop, page, clicks } = systemWindow(true, phone);
    const maya = Object.create(Person.prototype);
    maya.size = phone ? "phone" : "desk";
    maya.desktop = async () => desktop;
    maya.close = async target => clicks.push("close " + target);
    assert.equal(await maya.system("updates"), page);
    assert.deepEqual(clicks, ["close system", "#toolbar-home", "#identity-menu-system",
      ...(phone ? [["button", "Sections"]] : []), ["option", "/^Updates/"], ["button", "/^Update Home$/"]]);
    maya.desktop = async () => systemWindow(false).desktop;
    await assert.rejects(maya.system("updates"), /sealed System/);
  }
});

test("a System button that opens connection settings does not prove the update card", async () => {
  const { desktop, app, page } = systemWindow(true);
  page.url = () => "http://localhost/apps/system/?settings=about&focus=connection";
  await assert.rejects(systemPage(desktop, app, "updates"), /did not open the update card/);
});

test("an offer names the release, says what happens, what is new, and has its button", () => {
  assert.equal(offer()()[0], "Update to ElastOS 3.0.1");
  for (const [changed, said] of [
    [{ heading: "Update to ElastOS 3.0.0" }, /offered version/],
    [{ heading: "ElastOS update" }, /offered version/],
    [{ status: UP_TO_DATE }, /that an update is available/],
    [{ status: "The downloaded update did not match what the publisher signed." }, /that an update is available/],
    [{ news: "Fixture tampered-binary" }, /what is new/],
    [{ title: "Changes" }, /what is new/],
    [{ button: "Waiting for update status" }, /no button/],
    [{ news: "Fixture next over the internet" }, /transport jargon/],
    [{ status: "Check again when Carrier is connected." }, /transport jargon/],
  ]) assert.throws(offer(changed), said, JSON.stringify(changed));
});

test("after the update the card says so and offers nothing", () => {
  readDone(`ElastOS update\n${updated("3.0.1")}`, "3.0.1");
  readDone(`ElastOS update\n${UP_TO_DATE}`, "3.0.1");
  assert.throws(() => readDone(`ElastOS update\n${updated("3.0.0")}`, "3.0.1"), /does not say that the update is done/);
  assert.throws(() => readDone("ElastOS update\nChecking for updates.", "3.0.1"), /does not say that the update is done/);
  assert.throws(() => readDone(`${updated("3.0.1")}\nUpdate and restart Home`, "3.0.1"), /still offers/);
});

test("these are the sentences that System writes", () => {
  const system = spoken(readFileSync(new URL("../capsules/home/browser/settings/system.js", import.meta.url), "utf8"));
  assert(system.includes(`"${AVAILABLE}"`));
  assert(readFileSync(new URL("update-hop-compare.py", import.meta.url), "utf8").includes(`CLI_OFFERED = "${AVAILABLE}"`));
  assert(system.includes("`Updated to ${readText(controller.new_version)}. Reload Home to finish.`"));
  assert(spoken(readFileSync(new URL("../elastos/crates/elastos-server/src/update_controller.rs", import.meta.url), "utf8")).includes(`"${UP_TO_DATE}"`));
});

const linked = "0xabcdef1234567890abcdef1234567890abcd7890";
const balance = `Balance\nSelected · Linked wallet\n${linked} · MetaMask · Elastos Smart Chain\nCopy address`;

// Only the controls of the sealed apps are present after the update.
function screenFixture(app, size, actions, contents = {}) {
  const control = label => ({
    first() { return this; }, or() { return this; },
    waitFor() {
      if (label === linked) actions.push("full address");
      if (label === TALK.question || label === TALK.answer || label === "Sam" || label === FILES.photo.split("/")[1]) {
        actions.push(label);
      }
    },
    isVisible: () => label !== linked && (label !== "Places" || size === "phone"),
    innerText: () => app === "wallet" ? balance : app,
    scrollIntoViewIfNeeded() {},
    boundingBox: () => ({ x: 0, y: 0, width: 120, height: 74 }),
    click: () => actions.push(String(label)),
    dblclick: () => { actions.push(label); return contents.opened?.(); },
    inputValue: () => label === "The text of Published before the update.md" ? contents.document : "My Home upgrade document.\n",
    getByRole(role, { name } = {}) {
      if (app === "chat-room" && role === "option") {
        assert.equal(label, "Conversations");
        assert.match(contents.room ?? "Community, 2 unread", name);
        assert.doesNotMatch("Community garden", name);
        assert.doesNotMatch("Chat with Sam", name);
      }
      if (app === "wallet" && role === "option") {
        assert.equal(label, '[data-id="addresses"] .s-rows-view');
        assert.match("Linked wallet, 0xAbCd…7890 (1)", name);
        actions.push("linked address");
        return control("select linked address");
      }
      return control(name ?? role);
    },
    getByText(text, options) {
      if (app === "chat-room") {
        assert.equal(label, "article");
        assert.equal(options.exact, true);
        assert(contents.messages.includes(text), "Chat lost a message");
        actions.push(text);
      }
      if (app === "assistant") assert.equal(label, "Messages");
      if (app === "wallet") {
        assert.equal(label, '[data-id="card.address"]');
        assert.equal(text, linked);
      }
      return control(text);
    },
    locator: selector => control(selector),
    evaluate: read => read({ complete: true, naturalWidth: 1200, naturalHeight: 740 }),
  });
  return {
    ...control(app),
    evaluate: () => ({ scrollWidth: 350, innerWidth: 350 }),
    url: () => `http://localhost/apps/home/gui/screen.html?app=${app}&run=one`,
    waitForURL: async matches => {
      assert(matches(new URL(`http://localhost/apps/home/gui/screen.html?app=${app}&run=one`)));
      actions.push(app);
    },
  };
}

test("cutover waits for Reload, presses it once and requires the new Home and its ready desktop", async () => {
  const actions = [], node = new EventTarget(), before = {};
  const button = {
    async waitFor(options) {
      await Promise.resolve();
      actions.push(["Reload", options]);
    },
    evaluate: (read, first) => read(node, first),
    hover() { actions.push("hover"); node.dispatchEvent(new Event("mousemove")); },
    click() { actions.push("click"); },
  };
  await reloadUpdatedHome({
    locator: bar => ({ getByRole(role, options) {
      assert.deepEqual([bar, role, options], ["#home-update-bar", "button", { name: "Reload", exact: true }]);
      return button;
    }, first() { return this; }, waitFor: async () => {}, count: async () => 0 }),
    evaluate(mark) {
      vm.runInNewContext(`(${mark})()`, { window: before });
      actions.push("marked");
    },
    waitForFunction(ready, _arg, options) {
      const elements = { "#home-update-bar": { hidden: true }, "#home-desktop": { hidden: false } };
      const document = { body: { dataset: { homeStatus: "ready" } }, querySelector: id => elements[id] ?? null };
      const accepts = window => vm.runInNewContext(`(${ready})()`, { window, document });
      assert(!accepts({}), "an older Home can already show a ready shell");
      elements["#home-view-frame"] = {};
      assert(!accepts(before), "the original page is still loaded");
      assert(accepts({}));
      actions.push(["page", options]);
    },
    mainFrame: () => ({ locator: selector => ({ waitFor: options => actions.push(["desktop", selector, options]) }) }),
  });
  const visible = { state: "visible", ...WAIT };
  assert.deepEqual(actions, [["Reload", visible], "marked", "hover", "click", ["page", WAIT],
    ["desktop", 'body[data-home-status="ready"] #desktop', visible]]);
});

test("the update smoke opens upgrade.txt in the sealed Library after reloading Home", async () => {
  const source = readFileSync(new URL("home-passkey-virtual-auth-smoke.mjs", import.meta.url), "utf8");
  const check = source.slice(source.indexOf("const checkData = async"), source.indexOf('await checkData("before"'));
  assert.match(check, /if \(name === "cutover"\) assert\(updatedHome.*await checkUpdateDocument\(/s);
  // The page of the release before has its desktop still, and its own line. Only then the person presses Reload there.
  const back = source.slice(source.indexOf("const reconnected = async"), source.indexOf("const reopen = async"));
  assert.match(back, /if \(!updatedHome\).*if \(!open\.line\) return open;.*kept\(open\);.*await verifyHome\(\);.*kept\(await older\(\)\);.*await loadUpdatedHome\(\);/s);
  const load = source.slice(source.indexOf("const loadUpdatedHome = async"), source.indexOf("const reconnected = async"));
  assert.match(load, /await seen\.leaves\(\);.*await reloadUpdatedHome\(page\);.*await seen\.left\(.*updatedHome = true;/s);
  assert.doesNotMatch(check, /page\.reload\(/);
  const actions = [], library = screenFixture("library", "desk", actions);
  // The new Home draws its desktop in its own page, and Library in a window there.
  const { desktop } = systemWindow(true);
  const part = (from, to) => source.slice(source.indexOf(from), source.indexOf(to, source.indexOf(from)));
  const home = "http://localhost/home/";
  const launch = vm.runInNewContext(`${part("async function openDrawnWindow(", "async function openSystemPage(")}
    (${part("async function openDesktopAppWindow(", "async function launchSystem(")})`, {
    URL, HOME_URL: home, assert, waitForSignedHome: async () => {}, homeGuiFrameForPage: async () => desktop,
    pressIcon: async (_desktop, target) => actions.push(target), screensOf: () => desktop.locator(""),
    contentOf: async () => library, isDrawn: content => content === library, screenShown: async content => content,
  });
  // The first question of a new desktop is put away also when it comes while the icon is pressed, and nobody waits for it.
  let put;
  desktop.page = () => ({
    addLocatorHandler: async (question, away, { times }) => {
      assert.equal(times, 1);
      put = away;
      actions.push("guard");
    },
    removeLocatorHandler: async () => { put = null; },
  });
  await launch({ url: () => home, mainFrame: () => desktop }, "library", null, screen => readUpdateDocument(screen, "My Home upgrade document.\n"));
  assert.deepEqual(actions.map(String), ["guard", "library", "/^Documents/", "/^upgrade\\.txt/", "Close"]);
  assert.equal(put, null, "no guard stays behind");
});

const PHOTO = Buffer.from("original photo"), PHOTO_HASH = sha256(PHOTO);

function atHome(t, size, actions, made = { photoHash: PHOTO_HASH }, contents = {}, sizes = []) {
  let shown, edge = false, there = { width: 1200, height: 740 };
  const heard = {};
  const page = { viewportSize: () => there, context: () => page,
    on(event, listener) { (heard[event] ??= []).push(listener); },
    waitForEvent(event) {
      assert.equal(event, "download");
      const path = join(folder, "Large file.bin");
      writeFileSync(path, contents.bytes);
      return { path: () => path, suggestedFilename: () => basename(path), delete: () => {
        actions.push("delete download");
        rmSync(path);
      } };
    },
    screenshot: async ({ path }) => actions.push(basename(path, `-${size}.png`)),
    locator: () => ({ innerText: () => "Sam", first() { return this; }, waitFor() {}, count: () => 0 }), evaluate: () => ({ scrollWidth: 350, innerWidth: 350 }),
    // The page asks for a small picture of the list, another window for a file, and then this window for the photo.
    async route(matches, read) {
      const picture = "http://localhost/api/apps/library/screen/picture?run=1&";
      const ask = async (query, frame, bytes) => {
        if (!matches(new URL(picture + query))) return;
        let passed = false, came;
        await read({ request: () => ({ frame: () => frame }), fallback: () => { passed = true; },
          fetch: async () => ({ ok: () => !contents.refused, body: async () => bytes }),
          fulfill: ({ body }) => { came = body; }, abort: async () => {} });
        assert.equal(passed, frame !== shown);
        if (!passed) assert.equal(came, bytes, "the window shows other bytes than were compared");
      };
      contents.opened = async () => {
        await ask("home=small", shown, Buffer.from("small"));
        await ask("file=other", {}, Buffer.from("other"));
        await ask("file=jpeg", shown, PHOTO);
      };
    },
    unroute: async () => { delete contents.opened; },
    setViewportSize({ width, height }) { there = { width, height }; size = width === 1200 ? "desk" : "phone"; sizes.push(size); },
    mouse: { move: (x, y) => sizes.push(`pointer ${x} ${y}`) },
    mainFrame: () => ({ locator: () => ({ waitFor() {}, getAttribute: () => "desktop" }) }) };
  const desktop = { evaluate: page.evaluate, locator(selector) {
    if (contents.windows && selector.startsWith("section.window")) {
      const matches = () => contents.windows.filter(target => selector.includes(`[data-target="${target}"]`));
      return {
        first() { return this; }, last() { return this; },
        count: () => selector.includes("data-target") ? matches().length : contents.windows.length,
        isVisible: () => matches()[0] === contents.windows[0], getAttribute: () => contents.windows[0],
        // On today's desk a window says until when it takes no press.
        evaluate: (read) => read({ dataset: { settles: String(contents.settles) } }),
        locator: () => ({ click() {
          assert(!(contents.settles > performance.now()), "the window does not take the press yet");
          sizes.push("close " + contents.windows.shift());
        } }),
      };
    }
    const target = ["assistant", "wallet", "library", "chat-room"].find(name => selector.includes(name));
    const frame = screenFixture(target, size, actions, contents);
    return { first() { return this; }, last() { return this; }, filter() { return this; }, waitFor() {},
      evaluateAll: (read) => read((contents.system ?? []).map((route) => ({ dataset: { route } }))),
      count: () => 0, getAttribute: () => "status." + (contents.theme || "light"),
      scrollIntoViewIfNeeded() {}, boundingBox: () => ({ x: 0, y: 0, width: 80, height: 40 }),
      click() { actions.push(selector); edge = selector === '[data-id="bar.wallet"]'; },
      isVisible: () => selector === '[data-rail="wallet"][data-shown="true"]' && edge,
      elementHandle: () => ({ contentFrame: () => (shown = frame) }) };
  } };
  const patch = (name, method) => t.mock.method(Person.prototype, name, method);
  patch("desktop", async function () { this.newDesk = contents.today; return desktop; });
  patch("press", async target => actions.push("press " + target));
  patch("still", async () => {});
  if (!contents.windows) patch("close", async target => {
    actions.push("close " + target);
    contents.closed?.(target);
  });
  patch("people", async () => screenFixture("people", size, actions));
  patch("closePeople", async () => {});
  patch("leaveRoom", async () => actions.push("leave room"));
  const folder = mkdtempSync(join(tmpdir(), "update-screens-"));
  t.after(() => rmSync(folder, { recursive: true }));
  // A question of this page to Home, and Home's answer to it.
  const asks = (path, { body, token } = {}) => {
    const request = { url: () => "http://localhost" + path, postDataJSON: () => body ?? null,
      headers: () => ({ "x-elastos-home-token": token }) };
    for (const listener of heard.request) listener(request);
    return (status = 200, answer = {}) => {
      for (const listener of heard.response) {
        listener({ url: request.url, request: () => request, status: () => status, ok: () => status < 300,
          json: async () => answer, text: async () => "" });
      }
    };
  };
  return { ...seenByPerson({ page, base: "http://localhost", folder, made, version: "3.0.0" }), folder, page, asks };
}

const closes = (token, run = "") => ({ app: "system", app_token: token, run, window: 0 });

test("whoever comes back to System has put it away first, and Home has heard it", async t => {
  const actions = [], contents = { system: ["/apps/system/?settings=about#home_token=page"] };
  const seen = atHome(t, "desk", actions, undefined, contents);
  contents.closed = () => {
    const answer = seen.asks("/api/apps/home/window-closed", { body: closes("page") });
    setTimeout(() => { actions.push("Home heard it"); answer(); }, 400);
  };
  const began = Date.now();
  await seen.away();
  assert.deepEqual(actions, ["close system", "Home heard it"]);
  assert(Date.now() - began < 10_000, "System stayed away for nothing");
});

test("System windows that went with their page of Home are told closed", async t => {
  const contents = { system: ["/apps/system/#home_token=shown"] };
  const seen = atHome(t, "desk", [], undefined, contents), told = [];
  seen.page.evaluate = async (send, given) => {
    const fetch = async (path, { method, headers, body }) => {
      told.push([path, method, headers["x-elastos-home-token"], JSON.parse(body)]);
      return { status: 200 };
    };
    return vm.runInNewContext(`(${send})(given)`, { fetch, given, AbortSignal });
  };
  const reads = (token, version, status = 200) => seen.asks("/api/apps/system/summary", { token })(status, { runtime: { version } });
  reads("before", "2.0.2");
  reads("refused", "3.0.0", 403);
  reads("old", "3.0.0");
  await new Promise((done) => setImmediate(done));
  await seen.leaves();
  contents.system = ["/apps/system/#home_token=now"];
  reads("now", "3.0.0");
  await new Promise((done) => setImmediate(done));
  await seen.left("home");
  assert.deepEqual(told, ["old", "shown"].map((token) => ["/api/apps/home/window-closed", "POST", "home", closes(token)]));
});

test("the pointer comes along to the other size and does not stay at the edge of the desk", async t => {
  const sizes = [];
  const seen = atHome(t, "desk", [], undefined, {}, sizes);
  const phone = ["pointer 234 20", "pointer 235 20", "pointer 195 422"], desk = ["pointer 720 20", "pointer 721 20", "pointer 600 370"];
  await seen.hold("phone");
  await seen.hold("desk");
  assert.deepEqual(sizes, ["phone", ...phone, "desk", ...desk]);
});

test("the pointer leaves the edge before the next window on a phone is closed", async t => {
  const sizes = [], open = { windows: ["system", "library"] }, away = ["pointer 234 20", "pointer 235 20", "pointer 195 422"];
  const seen = atHome(t, "desk", [], undefined, open, sizes);
  await seen.hold("phone");
  assert.deepEqual(open.windows, ["system", "library"], "at a desk the windows stay open");
  sizes.length = 0;
  await seen.hold("desk");
  assert.deepEqual(sizes, [...away, "close system", ...away, ...away, "close library", ...away, "desk", "pointer 720 20", "pointer 721 20", "pointer 600 370"]);
});

test("today's desk needs no hand on its bar for a resize or Close", async t => {
  const sizes = [], open = { windows: ["system"], today: true, settles: performance.now() + 350 };
  const seen = atHome(t, "desk", [], undefined, open, sizes);
  await seen.hold("phone");
  await seen.hold("desk");
  assert.deepEqual(sizes, ["phone", "close system", "desk"]);
});

test("Close reaches the front window first, after the delayed edge switch leaves", async () => {
  const moves = [], closed = [], windows = ["app", "page"];
  let comes, looks = 0;
  const blocked = () => Date.now() >= comes && moves.length < 4;
  const maya = Object.assign(Object.create(Person.prototype), {
    page: { viewportSize: () => ({ width: 390, height: 844 }), mouse: { move: async (x, y) => {
      moves.push([x, y]);
      comes ??= Date.now() + 160;
    } } },
    desktop: async () => ({ locator: selector => {
      if (selector === ".space-edge-sensor-left-keep") return { count: () => { looks++; return Number(blocked()); } };
      const control = name => ({ isVisible: () => true, locator: action => ({ click() {
        assert.equal(action, '[data-action="close"]');
        assert(comes && !blocked(), "the switch covers Close");
        assert.equal(name, windows[0], "Close is covered by the app");
        closed.push(windows.shift());
      } }) });
      return { count: () => windows.length, first: () => control(windows[0]), last: () => control(windows.at(-1)) };
    } }),
  });
  await maya.close("system");
  assert.deepEqual(closed, ["app", "page"]);
  assert.deepEqual([moves, looks], [[[234, 20], [235, 20], [234, 20], [235, 20], [195, 422],
    [234, 20], [235, 20], [195, 422]], 4]);
});

test("a System launch timeout fails even with settings already in front", async () => {
  const { desktop } = systemWindow(false);
  const locate = desktop.locator;
  desktop.locator = selector => ({
    ...locate(selector),
    waitFor: async ({ timeout }) => {
      if (selector.includes(":not")) throw new Error(`System timed out at ${timeout}`);
    },
  });
  await assert.rejects(systemInFront(desktop, { timeout: 800 }), /System timed out at 800/);
});

test("Library matches every dot in a photo name literally", async t => {
  const original = FILES.photo, actions = [];
  t.after(() => { FILES.photo = original; });
  FILES.photo = "Pictures/Photo.1.jpg";
  await atHome(t, "desk", actions).photo("next", ["desk"], false);
  const name = actions.find(action => action instanceof RegExp && action.test("Photo.1.jpg"));
  assert.doesNotMatch("Photo.1Xjpg", name);
});

test("only the selected address may appear once on the Wallet card", () => {
  const card = text => assertPlainUserSurface(text, { walletAddress: linked });
  const other = `0x${"1".repeat(40)}`;
  assert.throws(() => assertPlainUserSurface(balance), /raw 0x hex account/);
  card(balance);
  assert.throws(() => card(balance.replace(linked, other)), /raw 0x hex account/);
  assert.throws(() => card(`${balance}\n${linked}`), /raw 0x hex account/);
  assert.throws(() => card(`${balance}\nnetwork`), /transport jargon/);
});

for (const size of ["desk", "phone"]) {
  test(`the update opens the saved photo in sealed Library on a ${size}`, async t => {
    const actions = [];
    await atHome(t, size, actions).photo("next", [size], false);
    assert.deepEqual(actions.map(String), ["press library", "library", ...(size === "phone" ? ["Places"] : []),
      "/^Pictures/", "seen-photo-next", "/^Photo before the update\\.jpg/", "Photo before the update.jpg", "seen-photo-open-next", "Close", "close library"]);
  });
  test(`the update shows the old conversation, contact and linked address on a ${size}`, async t => {
    const actions = [];
    await atHome(t, size, actions).screens("next", [size], { contact: "Sam", wallet: linked, theme: "light" }, false);
    assert.deepEqual(actions, ["press assistant", "assistant", ...(size === "phone" ? ["/Conversations|Back/"] : []),
      TALK.title, TALK.question, TALK.answer, "seen-assistant-next", "leave room", "Sam", "seen-people-next",
      size === "phone" ? "press wallet" : '[data-id="bar.wallet"]',
      "wallet", "Balance", "linked address", "select linked address", "full address", "seen-wallet-next",
      size === "phone" ? "close wallet" : '[data-id="rail.wallet.close"]',
      '[data-id="bar.status"]', "seen-preference-next", '[data-id="bar.status"]']);
  });
  test(`Undo checks the selected theme at a ${size} without changing it`, async t => {
    const seen = atHome(t, size, [], undefined, { theme: "auto" });
    await assert.rejects(seen.screens("undo", [size], { contact: "Sam", wallet: linked, theme: "light" }, true), /saved theme/);
  });
}

test("Library compares the opened photo with the saved JPEG", async t => {
  const made = { photoHash: PHOTO_HASH };
  await atHome(t, "desk", [], made).photo("cutover", ["desk"], true);
  made.photoHash = sha256(Buffer.from("another"));
  await assert.rejects(atHome(t, "desk", [], made).photo("next", ["desk"], true), /photo changed/);
  await assert.rejects(atHome(t, "desk", [], made, { refused: true }).photo("next", ["desk"], true), /could not read the photo/);
});

test("the upgraded apps show both messages and the published text and return the entire download", async t => {
  const messages = ["First.", "Second 你好."], bytes = Buffer.from([0, 2, 3, 255]);
  const document = "# Published before the update\n\nWith ümläuts and 你好.\n";
  const contents = { messages, bytes, document };
  const actions = [];
  const seen = atHome(t, "desk", actions, { largeHash: sha256(bytes) }, contents);
  await seen.originals("cutover", messages);
  assert.deepEqual(actions.map(String), ["press chat-room", "chat-room", "/^(?:Community|Chat)(?:,|$)/", ...messages,
    "close chat-room", "press library", "library", "/^Documents/", "/^Published before the update\\.md/",
    "Close", "/^Downloads/", "/^Large file\\.bin/", "Download", "delete download", "close library"]);
  contents.bytes = bytes.subarray(1);
  await assert.rejects(seen.originals("next", messages), /large file/);
  assert.deepEqual(actions.slice(-2), ["delete download", "seen-originals-desk-stopped.png"]);
  contents.document = document.trim();
  await assert.rejects(seen.originals("next", messages), /different document/);
  contents.messages = messages.slice(1);
  await assert.rejects(seen.originals("next", messages), /lost a message/);
});

test("a missing original in the local Chat room records the failure and the screen", async t => {
  const actions = [];
  const seen = atHome(t, "desk", actions, {}, { room: "Chat", messages: [] });
  await assert.rejects(seen.originals("undo", ["First."]), /lost a message/);
  assert.equal(actions.at(-1), "seen-originals-desk-stopped.png");
  assert.match(JSON.parse(readFileSync(join(seen.folder, "looks.json"))).originals.desk, /lost a message/);
});
