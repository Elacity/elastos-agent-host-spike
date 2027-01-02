import assert from "node:assert/strict";
import test from "node:test";

import { readFileSync } from "node:fs";

import { px, rulesOf as read, saysOf } from "./lib/css-lengths.mjs";
import {
  KEYBOARD_INSET_MESSAGE,
  applyPhoneViewport,
  bindKeyboardInsetRelay,
  keyboardInset,
  phoneViewportContent,
  showField,
} from "../capsules/home/browser/home-keyboard-inset.js";

const BASE_VIEWPORT = "width=device-width, initial-scale=1";

test("the viewport tag ships as the base tag and takes the phone variant only through the phone check", () => {
  for (const page of ["../capsules/home/browser/index.html"]) {
    const html = readFileSync(new URL(page, import.meta.url), "utf8");
    assert.match(html, new RegExp(`<meta name="viewport" content="${BASE_VIEWPORT}" />`), page);
  }
  const phone = phoneViewportContent(BASE_VIEWPORT, true);
  assert.equal(phone, `${BASE_VIEWPORT}, viewport-fit=cover, interactive-widget=resizes-visual`);
  assert.equal(phoneViewportContent(phone, true), phone, "idempotent");
  assert.equal(phoneViewportContent(phone, false), BASE_VIEWPORT, "off a phone the base tag returns byte for byte");
  let content = BASE_VIEWPORT;
  let writes = 0;
  const meta = {
    getAttribute: () => content,
    setAttribute: (_name, value) => {
      writes += 1;
      content = value;
    },
  };
  const doc = { querySelector: () => meta };
  applyPhoneViewport(false, doc);
  assert.equal(writes, 0, "a desktop never touches the tag");
  applyPhoneViewport(true, doc);
  assert.equal(content, phone);
  applyPhoneViewport(false, doc);
  assert.equal(content, BASE_VIEWPORT);
});

test("phone source keeps dynamic heights and the blur budget", () => {
  const css = ["style.css", "desk/desk.css"]
    .map((name) => readFileSync(new URL(`../capsules/home/browser/gui/${name}`, import.meta.url), "utf8")).join("\n");
  for (const line of css.split("\n").filter(line => line.includes("100vh"))) {
    assert.ok(css.includes(line.replace("100vh", "100dvh").trim()), `dynamic viewport twin: ${line}`);
  }
  assert.ok((css.match(/backdrop-filter\s*:/g) || []).length <= 12, "shell backdrop-filter budget");
});

function listenerTarget() {
  const listeners = new Map();
  return {
    listeners,
    addEventListener: (type, listener) => listeners.set(type, [...(listeners.get(type) || []), listener]),
    removeEventListener: (type, listener) => listeners.set(type, (listeners.get(type) || []).filter((entry) => entry !== listener)),
    fire(type) {
      for (const listener of listeners.get(type) || []) listener();
    },
  };
}

function fakeView({ height = 844, visual = null } = {}) {
  return {
    ...listenerTarget(),
    innerHeight: height,
    visualViewport: visual ? { ...visual, ...listenerTarget() } : undefined,
  };
}

function recordingPost(accepts = () => true) {
  const sent = [];
  const post = (message) => {
    if (!accepts()) {
      return false;
    }
    sent.push(message);
    return true;
  };
  return { sent, post };
}

test("keyboard inset is the visual-viewport shortfall, never negative", () => {
  assert.equal(keyboardInset(fakeView({ height: 844 })), 0, "no visualViewport");
  assert.equal(keyboardInset(fakeView({ height: 844, visual: { height: 844, offsetTop: 0 } })), 0);
  assert.equal(keyboardInset(fakeView({ height: 844, visual: { height: 508, offsetTop: 0 } })), 336, "iOS keyboard");
  assert.equal(keyboardInset(fakeView({ height: 844, visual: { height: 508, offsetTop: 100 } })), 236, "scrolled visual viewport");
  assert.equal(keyboardInset(fakeView({ height: 844, visual: { height: 900, offsetTop: 0 } })), 0, "clamped at zero");
  assert.equal(keyboardInset(fakeView({ height: 844, visual: { height: 507.6, offsetTop: 0 } })), 336, "rounded to whole px");
  assert.equal(keyboardInset(fakeView({ height: 900, visual: { height: 450, offsetTop: 0, scale: 2 } })), 0, "pinch zoom covers nothing");
  assert.equal(keyboardInset(fakeView({ height: 844, visual: { height: 508, offsetTop: 0, scale: 1 } })), 336, "unzoomed keyboard");
});

test("a keyboard that is open stays counted while a person enlarges the page", () => {
  const zoomed = (scale, { offsetTop = 0, keyboard = 336, inner = 844 } = {}) => {
    const view = fakeView({ height: inner, visual: { height: (844 - keyboard) / scale, offsetTop, scale } });
    return Object.assign(view, { document: { documentElement: { clientHeight: 844, style: { setProperty() {} } } } });
  };
  assert.equal(keyboardInset(zoomed(2)), 336, "390 x 844, twice as large: 254 px of the page are left");
  for (const scale of [1.2, 2, 3.3, 5]) {
    for (const offsetTop of [0, 90, 844 - 508 / scale]) assert.equal(keyboardInset(zoomed(scale, { offsetTop })), 336, `${scale}, looked at ${offsetTop}`);
    // The whole height goes away with the zoom in some browsers.
    assert.equal(keyboardInset(zoomed(scale, { inner: 844 / scale })), 336, `${scale}, and innerHeight is zoomed`);
    // Zoom alone covers nothing, also where the browser rounds.
    const alone = zoomed(scale, { keyboard: 0 });
    assert.equal(keyboardInset(alone), 0, `${scale} alone`);
    alone.visualViewport.height = Math.floor(alone.visualViewport.height);
    assert.equal(keyboardInset(alone), 0, `${scale} alone, rounded`);
  }
  // The desktop hears nothing new when the person zooms in and out again.
  const view = zoomed(1);
  const { sent, post } = recordingPost();
  const unbind = bindKeyboardInsetRelay({ post, view });
  for (const scale of [1.5, 2, 1]) {
    Object.assign(view.visualViewport, { scale, height: 508 / scale });
    view.visualViewport.fire("resize");
  }
  assert.deepEqual(sent.map((message) => message.inset), [336]);
  unbind();
});

test("the relay posts the inset now and on each change, once per value", () => {
  const view = fakeView({ height: 844, visual: { height: 844, offsetTop: 0 } });
  const { sent, post } = recordingPost();
  const unbind = bindKeyboardInsetRelay({ post, view });
  assert.deepEqual(sent, [{ type: KEYBOARD_INSET_MESSAGE, inset: 0 }]);

  view.visualViewport.height = 508;
  view.visualViewport.fire("resize");
  view.visualViewport.fire("scroll");
  assert.deepEqual(sent.map((message) => message.inset), [0, 336], "an unchanged inset is not re-sent");

  view.visualViewport.height = 844;
  view.fire("resize");
  assert.deepEqual(sent.map((message) => message.inset), [0, 336, 0]);
  unbind();
});

test("the relay retries while no shell takes it and re-sends when the shell reloads", () => {
  const view = fakeView({ height: 844, visual: { height: 508, offsetTop: 0 } });
  const frame = listenerTarget();
  let shellReady = false;
  const { sent, post } = recordingPost(() => shellReady);
  const unbind = bindKeyboardInsetRelay({ post, frame, view });
  assert.equal(sent.length, 0, "no shell yet");

  shellReady = true;
  view.visualViewport.fire("scroll");
  assert.deepEqual(sent.map((message) => message.inset), [336], "delivered once a shell takes it");

  frame.fire("load");
  assert.deepEqual(sent.map((message) => message.inset), [336, 336], "a reloaded shell starts from 0, so it hears the inset again");
  unbind();
});

test("the page itself knows the inset and keeps the app panel's field in sight", () => {
  const view = fakeView({ height: 844, visual: { height: 844, offsetTop: 0 } });
  const set = [];
  let scrolled = 0;
  const field = { closest: (where) => where === "#home-v2-frame", scrollIntoView: () => { scrolled += 1; } };
  view.document = {
    activeElement: field,
    documentElement: { style: { setProperty: (name, value) => set.push([name, value]) } },
  };
  // No shell takes the message; the page is told all the same.
  const unbind = bindKeyboardInsetRelay({ post: () => false, view });
  view.visualViewport.height = 508;
  view.visualViewport.fire("resize");
  view.visualViewport.fire("scroll");
  assert.deepEqual(set, [["--home-keyboard-inset", "0px"], ["--home-keyboard-inset", "336px"]]);
  assert.equal(scrolled, 1);
  unbind();
});

// A field in the tree of This Home or of an app's screen, `deep` trees down, in a place of the page.
function writtenIn(place, deep = 1) {
  const seen = [];
  let at = { scrollIntoView: (how) => seen.push(["the field", how]) };
  for (let tree = 0; tree < deep; tree += 1) {
    at = { shadowRoot: { activeElement: at }, scrollIntoView: () => seen.push(["what is around it"]), closest: (where) => where === place };
  }
  return { page: { body: {}, activeElement: at }, seen };
}
const SEEN = [["the field", { block: "nearest" }]];

test("the field that a person writes in is found in every tree that Home draws", () => {
  for (const deep of [1, 2]) {
    const { page, seen } = writtenIn("", deep);
    showField(page);
    assert.deepEqual(seen, SEEN, `${deep}`);
  }
  // Nobody writes: nothing moves.
  const body = { scrollIntoView: () => assert.fail("the page itself moves") };
  for (const page of [{ body, activeElement: body }, { body, activeElement: null }, undefined]) showField(page);
});

test("Home's own page looks after its own fields, and leaves those of the desktop to the desktop", () => {
  for (const [place, wanted] of [["#home-settings", SEEN], ["#home-desktop", []]]) {
    const view = fakeView({ height: 844, visual: { height: 844, offsetTop: 0 } });
    const { page, seen } = writtenIn(place);
    view.document = { ...page, documentElement: { style: { setProperty() {} } } };
    const unbind = bindKeyboardInsetRelay({ post: () => true, view });
    assert.deepEqual(seen, [], `${place}: no keyboard yet`);
    view.visualViewport.height = 508;
    view.visualViewport.fire("resize");
    // The desktop's windows are as high as before until it has heard of the keyboard.
    assert.deepEqual(seen, wanted, place);
    unbind();
  }
});

test("the desktop shows the field again once its windows have become lower, and not when the keyboard goes", () => {
  const mount = readFileSync(new URL("../capsules/home/browser/gui/desk/mount.js", import.meta.url), "utf8");
  const [, act] = mount.match(/case "home:keyboard-inset":([\s\S]*?)\n      case /);
  const told = [];
  const { page, seen } = writtenIn("#home-desktop");
  const hear = new Function("message", "document", "relayKeyboardInset", "showField", "painter", act);
  const relay = (inset) => told.push([inset, seen.length]);
  const painter = { placePanels: () => told.push(["what is open", seen.length]) };
  hear({ inset: 200 }, page, relay, showField, painter);
  assert.deepEqual([told, seen], [[[200, 0], ["what is open", 0]], SEEN], "first lower, then the field");
  hear({ inset: 0 }, page, relay, showField, painter);
  assert.deepEqual([told.length, seen.length], [4, 1]);
});

test("the relay unbinds every listener", () => {
  const view = fakeView({ height: 844, visual: { height: 844, offsetTop: 0 } });
  const frame = listenerTarget();
  const unbind = bindKeyboardInsetRelay({ post: () => true, frame, view });
  unbind();
  for (const target of [view, view.visualViewport, frame]) {
    for (const [type, entries] of target.listeners) {
      assert.equal(entries.length, 0, `listener left bound: ${type}`);
    }
  }
});

const GUI = "../capsules/home/browser/gui/";
const source = (name) => readFileSync(new URL(name, import.meta.url), "utf8");
const rulesOf = (name) => source(`${GUI}${name}`).replace(/\/\*[\s\S]*?\*\//g, "");

test("no rule of the desktop gives a value to what a script writes on the page's root", () => {
  // Its `:root` is the desktop's own element (gui/desk/here.js). A value there would hide the one of the root.
  const written = new Set([`${GUI}shell-form-factor.js`, "../capsules/home/browser/elastos-theme.js", "../capsules/home/browser/home-keyboard-inset.js"]
    .flatMap((name) => [...source(name).matchAll(/documentElement\.style\.setProperty\("(--[\w-]+)"/g)].map(([, name]) => name)));
  assert.ok(written.has("--keyboard-inset") && written.has("--el-accent") && written.has("--home-keyboard-inset"), [...written].join());
  for (const sheet of ["style.css", "desk/desk.css"]) {
    const given = new Set([...rulesOf(sheet).matchAll(/(?<![\w-])(--[\w-]+)\s*:/g)].map(([, name]) => name));
    assert.ok(given.size > 0, sheet);
    assert.deepEqual([...written].filter((name) => given.has(name)), [], sheet);
  }
});

const PHONE = "@media (max-width: 640px),";
const GUI_RULES = ["style.css", "desk/desk.css"].flatMap((name) => read(new URL(`${GUI}${name}`, import.meta.url)));
const SCREENS = [["a phone", 390, 844, 336, { top: 47, bottom: 34 }], ["a phone held sideways", 844, 390, 200, { bottom: 21 }],
  ["a small phone held sideways", 568, 320, 194, {}], ["a phone with everything twice as large", 195, 422, 168, { bottom: 17 }]];

// What a phone says of the desktop's own values, with the Dock on the screen or put away below an app.
const phoneVars = (keyboard, tucked) => ({ ...saysOf(GUI_RULES, [":root", ...(tucked ? ['body[data-desk-dock="tucked"]'] : [])], PHONE),
  "--phone-dock-height": "104px", "--keyboard-inset": `${keyboard}px`, "--home-keyboard-inset": `${keyboard}px` });

test("on a phone each place with a field ends above the keyboard, and the start screen stays as it is", () => {
  const says = (...selectors) => saysOf(GUI_RULES, selectors, PHONE);
  const sheet = '.desk-panel:is([data-kind="menu"], [data-kind="history"], [data-kind="status"])';
  for (const [where, width, height, keyboard, safe] of SCREENS) for (const tucked of [true, false]) {
    const at = (glass) => {
      const screen = { width, height, safe, vars: phoneVars(glass, tucked) };
      const length = (text) => px(text, screen);
      const [top, , bottom] = says(".window").inset.split(/ (?![^(]*\))/);
      const search = says('.desk-panel[data-kind="search"]'), low = says(".desk-panel", sheet);
      const edge = height - length(low.bottom);
      // A window that was full screen before the phone was folded, or on a larger one, still is.
      const [fullTop, , fullBottom] = saysOf(GUI_RULES, '.window[data-placed="full_screen"]:not(.desk-tile)', "@media (pointer: coarse)").inset.split(/ (?![^(]*\))/);
      return { bar: length("var(--stage-top)"), window: [length(top), height - length(bottom)],
        full: [length(fullTop), height - length(fullBottom)],
        room: [length(says('.desk-rail[data-kind="room"]').top), height - length(says('.desk-rail[data-kind="room"]').bottom)],
        rail: [length(says('.desk-rail:not([data-kind="room"])').top), height - length(says('.desk-rail:not([data-kind="room"])').bottom)],
        sheet: [edge - length(low["max-height"]), edge],
        search: [length(search.top), length(search.top) + length(search["max-height"])],
        start: height - length(says(".desk-home:not([hidden])").bottom) };
    };
    const what = `${where}${tucked ? "" : ", with the Dock"}`;
    const without = at(0), up = at(keyboard);
    const free = height - keyboard;
    for (const place of ["window", "full", "room", "rail", "sheet", "search"]) {
      const [top, end] = up[place];
      assert.ok(end <= free, `${what}: ${place} ends at ${end}, and the keyboard begins at ${free}`);
      // It lies over the Dock and over the line at the lower edge: room for these is not taken a second time.
      assert.ok(end >= free - 8, `${what}: ${place} ends at ${end}, and there is room down to ${free}`);
      assert.ok(top >= up.bar, `${what}: ${place} begins at ${top}, over the bar, which ends at ${up.bar}`);
      assert.ok(without[place][0] >= without.bar && without[place][1] <= height, `${what}: ${place} without a keyboard`);
    }
    assert.ok(without.sheet[1] <= height - (safe.bottom ?? 0) - 8, `${what}: a sheet stands above the line at the lower edge`);
    assert.equal(up.start, without.start, `${what}: the start screen keeps its rows`);
    assert.ok(without.start <= height - 24, `${what}: and leaves the Dock its room`);
  }
  // A place with a least height goes on below the keyboard, or cuts off what an app has at its lower edge.
  for (const [place, ...selectors] of [["a window", ".window"], ["the app in it", ".window-body", ".window .window-body"],
    ["the app in Wallet, Inbox or the Assistant", ".window-body", ".desk-rail > .window-body"]]) {
    assert.equal(says(...selectors)["min-height"], "0", place);
  }
  assert.equal(says(".window")["min-width"], "0", "large text leaves a phone less than 320 px");
});

// A tablet: what opens over the windows, with the bar and the Dock of a computer.
const TABLETS = [[820, 600, 300], [820, 1180, 420], [1180, 820, 400], [1024, 600, 340]];
const tabletVars = (keyboard) => ({ ...saysOf(GUI_RULES, [":root", 'body[data-pointer="coarse"]:not([data-form-factor="phone"])']),
  "--keyboard-inset": "0px", "--home-keyboard-inset": `${keyboard}px` });

test("on a tablet what opens over the windows ends above the keyboard, and the windows stay as they are", () => {
  const says = (...selectors) => saysOf(GUI_RULES, selectors);
  for (const [width, height, keyboard] of TABLETS) {
    const at = (glass) => {
      const length = (text) => px(text, { width, height, vars: tabletVars(glass) });
      const search = says('.desk-panel[data-kind="search"]');
      return { search: length(search.top) + length(search["max-height"]), bar: length("var(--stage-top)"),
        apps: length(says('.desk-panel[data-kind="apps"]')["max-height"]),
        status: length(says('.desk-panel:is([data-kind="history"], [data-kind="status"])')["max-height"]),
        window: length(says('.window[data-maximized="true"]').inset.split(/ (?![^(]*\))/)[2]), dock: length("var(--dock-room)") };
    };
    const what = `${width} x ${height}`, without = at(0), up = at(keyboard), free = height - keyboard;
    assert.ok(without.search > free, `${what} proves nothing: Search ends at ${without.search}`);
    assert.equal(up.search, free, `${what}: Search ends above the keyboard`);
    for (const place of ["apps", "status"]) assert.ok(up[place] > 0 && up[place] <= free - up.bar - 16, `${what}: ${place} is ${up[place]} px high at most`);
    assert.deepEqual([up.window, up.dock], [without.window, without.dock], `${what}: the windows stay as they are`);
    assert.equal(without.search, height - without.dock, `${what}: without a keyboard Search ends above the Dock`);
  }
});

test("on a tablet the list of all apps moves above the keyboard, and back over the Dock", () => {
  const paint = readFileSync(new URL("../capsules/home/browser/gui/desk/paint.js", import.meta.url), "utf8");
  const [anchor] = paint.match(/  function anchor\(card, panel\) \{[\s\S]*?\n  \}\n/);
  const [again] = paint.match(/placePanels\(\) \{[\s\S]*?\n    \}/);
  let keyboard = "0px";
  const card = { style: {}, getBoundingClientRect: () => ({ width: 680, height: keyboard === "0px" ? 430 : 240 }) };
  const parts = { desktop: { getBoundingClientRect: () => ({ left: 0, top: 44 }) },
    panels: { children: [{ dataset: { key: "gone" } }, { dataset: { key: "apps" }, firstElementChild: card }] } };
  const doc = { documentElement: { style: { getPropertyValue: (name) => (name === "--home-keyboard-inset" ? keyboard : "") } } };
  const find = () => ({ getBoundingClientRect: () => ({ left: 20, right: 78, top: 507, bottom: 581 }) });
  const place = new Function("parts", "doc", "view", "find", "shown", `${anchor}; return ({ ${again} }).placePanels;`)(
    parts, doc, { innerWidth: 820, innerHeight: 600 }, find, { home: null, panels: [{ id: "apps", kind: "apps", near: "dock.apps" }] });
  place();
  assert.equal(card.style.top, "69px", "over the Dock");
  keyboard = "300px";
  place();
  assert.equal(card.style.top, "52px", "it ends 8 px above the keyboard");
  keyboard = "0px";
  place();
  assert.equal(card.style.top, "69px");
});

test("what finds something keeps its field in place, and its list moves below it", () => {
  const says = (...selectors) => saysOf(GUI_RULES, selectors, PHONE);
  const card = '.desk-panel:is([data-kind="apps"], [data-kind="search"])';
  // `clip` cannot be scrolled by a program either, as `hidden` can.
  assert.equal(says(".desk-panel", card).overflow, "clip");
  const list = says(".desk-panel-parts", `${card} > .desk-panel-parts`);
  assert.deepEqual([list["overflow-y"], list["min-height"]], ["auto", "0"]);
  // Held sideways, with the keyboard: the field, and below it a whole line of what was found.
  const screen = { width: 844, height: 390, safe: { bottom: 21 }, vars: phoneVars(200, false) };
  const length = (text) => px(text, screen);
  const field = length(says(".desk-panel-field input")["min-height"]);
  const room = length(says('.desk-panel[data-kind="search"]')["max-height"]) - 2 - 2 * length("var(--desk-pad)") - field
    - length(says(".desk-panel-field:not([hidden]) + .desk-panel-parts")["margin-top"]);
  const low = `${PHONE.slice(0, -1)}`;
  const close = GUI_RULES.filter(({ media, selector }) => media.startsWith(low) && media.endsWith("@media (max-height: 500px)")
    && selector.startsWith('.desk-panel[data-kind="search"] > ')).map(({ selector, says: what }) => [selector.split("> ")[1], what]);
  const { ".desk-sheet-handle": handle, ".desk-panel-field": beside } = Object.fromEntries(close);
  assert.equal(handle?.position, "absolute", "Close takes no line of its own");
  assert.ok(length(handle.width) >= 44 && length(beside["margin-inline-end"]) >= length(handle.width), "and it lies on no part of the field");
  assert.ok(room >= length("var(--desk-row-h)"), `${room} px for what was found`);
});

test("This Home without a desktop ends above the keyboard too", () => {
  const rules = read(new URL("../capsules/home/browser/style.css", import.meta.url));
  const [, , bottom] = saysOf(rules, ".home-settings").padding.split(/ (?![^(]*\))/);
  const end = (glass) => px(bottom, { width: 390, height: 844, vars: { "--home-keyboard-inset": glass } });
  assert.deepEqual([end("0px"), end("336px")], [0, 336]);
});
