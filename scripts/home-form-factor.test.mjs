import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";

import {
  FORM_FACTORS,
  PHONE_LANDSCAPE_MAX_HEIGHT,
  PHONE_MAX_WIDTH,
  TABLET_MAX_WIDTH,
  bindFormFactor,
  classifyFormFactor,
  formFactor,
  isCoarsePointer,
  isPhone,
  relayKeyboardInset,
  syncFormFactor,
} from "../capsules/home/browser/gui/shell-form-factor.js";
import { px, rulesOf, saysOf } from "./lib/css-lengths.mjs";
import { bindDrawer } from "../capsules/home/browser/settings/drawer.js";

function fakeView({ width = 1280, height = 800, coarse = false, hover = true, visual = null } = {}) {
  const listeners = new Map();
  const on = (target, type, listener) => {
    listeners.set(`${target}:${type}`, [...(listeners.get(`${target}:${type}`) || []), listener]);
  };
  const off = (target, type, listener) => {
    listeners.set(`${target}:${type}`, (listeners.get(`${target}:${type}`) || []).filter((entry) => entry !== listener));
  };
  const view = {
    innerWidth: width,
    innerHeight: height,
    matchMedia: (query) => ({
      matches: (query === "(pointer: coarse)" && coarse) || (query === "(hover: none)" && !hover),
    }),
    addEventListener: (type, listener) => on("window", type, listener),
    removeEventListener: (type, listener) => off("window", type, listener),
    visualViewport: visual
      ? {
          ...visual,
          addEventListener: (type, listener) => on("visual", type, listener),
          removeEventListener: (type, listener) => off("visual", type, listener),
        }
      : undefined,
    listeners,
    fire(target, type) {
      for (const listener of listeners.get(`${target}:${type}`) || []) listener();
    },
  };
  return view;
}

function fakeDocument() {
  const vars = new Map();
  return {
    body: { dataset: {} },
    documentElement: { style: { setProperty: (name, value) => vars.set(name, value) } },
    vars,
  };
}

test("size classes split at 640 and 1100 inclusive", () => {
  assert.equal(PHONE_MAX_WIDTH, 640);
  assert.equal(TABLET_MAX_WIDTH, 1100);
  const matrix = [
    [320, "phone"],
    [390, "phone"],
    [640, "phone"],
    [641, "tablet"],
    [820, "tablet"],
    [1100, "tablet"],
    [1101, "desktop"],
    [1920, "desktop"],
  ];
  for (const [width, expected] of matrix) {
    assert.equal(classifyFormFactor(width), FORM_FACTORS[expected], `width ${width}`);
  }
  assert.equal(classifyFormFactor(Number.NaN), FORM_FACTORS.desktop, "unknown width fails closed to desktop");
  assert.equal(classifyFormFactor(undefined), FORM_FACTORS.desktop);
});

test("a phone held sideways stays a phone; a short desktop window does not", () => {
  assert.equal(classifyFormFactor(844, 390, true), "phone", "coarse landscape phone");
  assert.equal(classifyFormFactor(844, 390, false), "tablet", "fine pointer, short window");
  assert.equal(classifyFormFactor(1280, 600, false), "desktop", "short laptop window with a mouse");
  assert.equal(classifyFormFactor(1180, 820, true), "desktop", "tablet landscape is not a phone");
  assert.equal(classifyFormFactor(1100, 500, true), "phone", "height at the boundary counts");
  assert.equal(classifyFormFactor(1024, 600, true), "tablet", "a 7-inch tablet or short touch-laptop window is not a phone");
  assert.equal(classifyFormFactor(932, 501, true), "tablet", "just over a landscape phone's height");
  assert.equal(classifyFormFactor(700), "tablet", "height defaults to unknown");
  assert.equal(classifyFormFactor(1440, 600, true), "desktop", "short window on a wide touch laptop");
  assert.equal(classifyFormFactor(1101, 500, true), "desktop", "coarse landscape stops at tablet width");
});

test("the CSS phone media list mirrors classifyFormFactor", () => {
  const css = readFileSync(new URL("../capsules/home/browser/gui/style.css", import.meta.url), "utf8");
  const landscape = `(max-height: ${PHONE_LANDSCAPE_MAX_HEIGHT}px) and (max-width: ${TABLET_MAX_WIDTH}px)`;
  const list = `@media (max-width: ${PHONE_MAX_WIDTH}px), (pointer: coarse) and ${landscape}, (hover: none) and ${landscape} {`;
  assert.ok(css.includes(list), `style.css keeps the phone media list ${list}`);
});

test("phone names wrap within their own column and the Dock can grow below the icons", () => {
  const css = readFileSync(new URL("../capsules/home/browser/gui/style.css", import.meta.url), "utf8");
  const phone = css.slice(css.indexOf("@media (max-width: 640px),"), css.indexOf("/* Dock under an open window"));
  const rule = (name) => phone.split(`.${name} {`).slice(1).map((part) => part.split("}")[0]).join("\n");
  const label = rule("taskbar-item-name");
  assert.match(label, /white-space: normal;/);
  assert.match(label, /overflow-wrap: anywhere;/);
  assert.match(label, /font-size: max\(12px,/);
  assert.match(label, /line-height: 1\.25;/);
  assert.match(rule("taskbar-item"), /grid-template-rows: [^;]+ auto;/);
  assert.match(rule("taskbar-entry"), /height: auto;/);
  assert.match(rule("phone-home-app"), /grid-template-columns: minmax\(0, 1fr\);/);
  assert.doesNotMatch(rule("phone-home-title"), /-webkit-line-clamp:\s*1\b/, "landscape names can wrap");
  assert.match(css, /--dock-room: calc\(var\(--phone-dock-height,/);
  assert.match(css, /--stage-bottom: max\(var\(--dock-room\),/);
});

test("a growing phone Dock sets its height before asking for new rows", () => {
  const mount = readFileSync(new URL("../capsules/home/browser/gui/desk/mount.js", import.meta.url), "utf8");
  const start = mount.indexOf('const dock = root.querySelector(".taskbar")');
  const end = mount.indexOf('window.addEventListener("resize", measure)');
  assert.ok(start >= 0 && end > start, "the desktop observes the Dock");
  const dock = { offsetHeight: 104 }, heights = [];
  const style = { setProperty(name, value) { this[name] = value; } };
  const root = { querySelector: () => dock, style };
  let resize;
  class ResizeObserver {
    constructor(callback) { this.callback = callback; }
    observe(node) { assert.equal(node, dock); resize = this.callback; }
  }
  const watch = new Function("root", "ResizeObserver", "isPhone", "painter", "measure", "life", mount.slice(start, end));
  watch(root, ResizeObserver, () => true, { scene: () => ({ home: { shown: true } }) },
    () => heights.push(style["--phone-dock-height"]), { ends() {} });
  resize();
  dock.offsetHeight = 133;
  resize();
  assert.deepEqual(heights, ["104px", "133px"]);
});

test("only a fine pointer above phone width can enlarge Dock icons and expose names", () => {
  const css = readFileSync(new URL("../capsules/home/browser/gui/desk/desk.css", import.meta.url), "utf8");
  const guard = `@media (min-width: ${PHONE_MAX_WIDTH + 1}px) and (hover: hover) and (pointer: fine) {`;
  const desktop = css.split(guard)[1]?.split("\n}")[0] || "";
  assert.match(desktop, /:hover \.taskbar-icon\s*\{[^}]*scale\(/);
  assert.match(desktop, /:is\(:hover, :focus-visible\) \.taskbar-item-name\s*\{[^}]*overflow: visible;/);
});

test("formFactor and isPhone read width, height and pointer from the view", () => {
  assert.equal(formFactor(fakeView({ width: 390, height: 844 })), "phone");
  assert.equal(formFactor(fakeView({ width: 844, height: 390 })), "tablet", "no coarse pointer: width rules");
  assert.equal(formFactor(fakeView({ width: 844, height: 390, coarse: true, hover: false })), "phone");
  assert.equal(isPhone(fakeView({ width: 640, height: 900 })), true);
  assert.equal(isPhone(fakeView({ width: 641, height: 900 })), false);
});

test("pointer class comes from media features, not width", () => {
  assert.equal(isCoarsePointer(fakeView({ width: 390, coarse: true, hover: false })), true);
  assert.equal(isCoarsePointer(fakeView({ width: 1920, coarse: true, hover: false })), true, "touch monitor is coarse");
  assert.equal(isCoarsePointer(fakeView({ width: 390, coarse: false, hover: true })), false, "narrow window with a mouse is fine");
  assert.equal(isCoarsePointer(fakeView({ width: 820, coarse: false, hover: false })), true, "hover: none alone counts");
  assert.equal(isCoarsePointer({ innerWidth: 390 }), false, "no matchMedia fails closed to fine");
});

test("syncFormFactor mirrors the facts and the host's keyboard inset onto body and :root", () => {
  const doc = fakeDocument();
  const phone = fakeView({ width: 390, height: 844, coarse: true, hover: false });
  assert.deepEqual(relayKeyboardInset(336, doc, phone), { factor: "phone", coarse: true, inset: 336 });
  assert.equal(doc.body.dataset.formFactor, "phone");
  assert.equal(doc.body.dataset.pointer, "coarse");
  assert.equal(doc.vars.get("--keyboard-inset"), "336px");
  assert.equal(relayKeyboardInset(335.6, doc, phone).inset, 336, "rounded to whole px");
  assert.equal(relayKeyboardInset(-40, doc, phone).inset, 0, "clamped at zero");
  assert.equal(relayKeyboardInset("336", doc, phone).inset, 0, "only a finite number counts");
  relayKeyboardInset(0, doc, phone);
});

test("a framed shell ignores its own visual viewport; only the relay moves the inset", () => {
  const doc = fakeDocument();
  syncFormFactor(doc, fakeView({ width: 390, height: 844, coarse: true, hover: false, visual: { height: 508, offsetTop: 0 } }));
  assert.equal(doc.vars.get("--keyboard-inset"), "0px");
});

test("desktop pinch-zoom never becomes a keyboard inset", () => {
  const doc = fakeDocument();
  relayKeyboardInset(450, doc, fakeView({ width: 1440, height: 900, coarse: false }));
  assert.equal(doc.body.dataset.formFactor, "desktop");
  assert.equal(doc.body.dataset.pointer, "fine");
  assert.equal(doc.vars.get("--keyboard-inset"), "0px");
  relayKeyboardInset(0, doc, fakeView({ width: 1440, height: 900, coarse: false }));
});

// phones-r1 #3-#5: tablet and desktop keep the desktop shell byte-for-byte,
// whatever the pointer. Every touch or narrow change keys on the phone class.
test("a coarse tablet takes no keyboard inset; the phone does", () => {
  const doc = fakeDocument();
  const tablet = fakeView({ width: 820, height: 1180, coarse: true, hover: false });
  assert.deepEqual(relayKeyboardInset(336, doc, tablet), { factor: "tablet", coarse: true, inset: 0 });
  assert.equal(doc.vars.get("--keyboard-inset"), "0px");
  relayKeyboardInset(0, doc, tablet);
});

test("bindFormFactor syncs now and on resize, and unbinds cleanly", () => {
  const doc = fakeDocument();
  const view = fakeView({ width: 390, height: 844, coarse: true, hover: false });
  const unbind = bindFormFactor(doc, view);
  assert.equal(doc.body.dataset.formFactor, "phone");
  assert.equal(doc.vars.get("--keyboard-inset"), "0px");

  view.innerWidth = 844;
  view.innerHeight = 390;
  view.fire("window", "resize");
  assert.equal(doc.body.dataset.formFactor, "phone", "rotation to landscape keeps the phone class");

  view.innerWidth = 1180;
  view.innerHeight = 820;
  view.fire("window", "resize");
  assert.equal(doc.body.dataset.formFactor, "desktop", "a landscape tablet is the desktop class");

  unbind();
  for (const [key, entries] of view.listeners) {
    assert.equal(entries.length, 0, `listener left bound: ${key}`);
  }
});

test("crossing the phone boundary is one stage reset; the form factor changes only through its commit", async () => {
  const doc = fakeDocument();
  const view = fakeView({ width: 390, height: 844 });
  const resets = [];
  const unbind = bindFormFactor(doc, view, { reset: (commit) => new Promise((resolve) => resets.push({ commit, resolve })) });
  assert.equal(formFactor(view), "phone");

  view.innerWidth = 1280;
  view.innerHeight = 800;
  view.fire("window", "resize");
  await Promise.resolve();
  assert.equal(resets.length, 1, "one reset per crossing");
  assert.equal(isPhone(view), true, "the old form factor holds until the reset commits");
  assert.equal(doc.body.dataset.formFactor, "phone");
  relayKeyboardInset(300, doc, view);
  assert.equal(isPhone(view), true, "a keyboard relay never commits a crossing");
  relayKeyboardInset(0, doc, view);
  view.fire("window", "resize");
  await Promise.resolve();
  assert.equal(resets.length, 1, "resizes during a reset wait for it");

  resets[0].commit();
  assert.equal(formFactor(view), "desktop");
  assert.equal(doc.body.dataset.formFactor, "desktop");
  resets[0].resolve();
  await new Promise((resolve) => setTimeout(resolve, 0));
  assert.equal(resets.length, 1, "a settled viewport starts no second reset");

  view.innerWidth = 1000;
  view.fire("window", "resize");
  await Promise.resolve();
  assert.equal(resets.length, 1, "tablet and desktop are one side of the boundary");
  assert.equal(doc.body.dataset.formFactor, "tablet");
  unbind();
});

test("the bar's clock writes the time as the sign-in picture does, in the person's language", () => {
  const read = (path) => readFileSync(new URL(path, import.meta.url), "utf8");
  const chrome = read("../capsules/home/browser/gui/desk/paint.js");
  const signIn = read("../capsules/home/browser/shell-auth.js");
  const between = (source, from, to) => {
    const start = source.indexOf(from);
    const end = source.indexOf(to, start);
    assert.ok(start >= 0 && end > start, `${from} is in the page`);
    return source.slice(start, end).replaceAll("export ", "");
  };
  const formats = (locale) => {
    const OwnIntl = {
      DateTimeFormat: function (_locale, options) {
        return new Intl.DateTimeFormat(locale, { ...options, timeZone: "UTC" });
      },
    };
    const make = (code, name) => new Function("Intl", "elastosWords", `${code}; return ${name};`)(OwnIntl, { locale: () => locale });
    return {
      bar: (date) => { const { day, time } = make(chrome.match(/const clock = \(date\) => \{[\s\S]*?\n  };/)[0], "clock")(date); return `${day} ${time}`; },
      signIn: make(between(signIn, "function formatUnlockTime", "function toCreationOptions"), "formatUnlockTime"),
    };
  };
  const at = (hour) => new Date(Date.UTC(2026, 6, 20, hour, 5));
  for (const locale of ["de", "fr", "vi", "en-GB", "en-US"]) {
    const clock = formats(locale);
    for (const hour of [0, 9, 12, 15]) {
      const shown = clock.bar(at(hour));
      assert.ok(shown.endsWith(` ${clock.signIn(at(hour))}`), `${locale} ${hour}:05 reads ${shown}`);
    }
    assert.notEqual(clock.bar(at(0)), clock.bar(at(12)), `${locale}: midnight does not read like noon`);
  }
  assert.match(formats("de").bar(at(15)), /^Mo 20\. Juli? 15:05$/);
  assert.match(formats("en-US").bar(at(15)), /^Mon 20 Jul 3:05\sPM$/);
});

test("System has the sizes for a finger and for a mouse of every page, without asking for the body of one", () => {
  const read = (name) => readFileSync(new URL(`../capsules/home/browser/settings/${name}`, import.meta.url), "utf8").replace(/\/\*[\s\S]*?\*\//g, "");
  const flat = (css) => css.replace(/\s+/g, " ").trim();
  // Each rule as its media, its selector and what it says.
  const rules = (css) => {
    const found = [];
    for (const [, media, own, selector, body] of css.matchAll(/(@media [^{]+)\{((?:[^{}]*\{[^{}]*\})*)\s*\}|([^{}@]+)\{([^{}]*)\}/g)) {
      if (media) for (const [, inner, says] of own.matchAll(/([^{}]+)\{([^{}]*)\}/g)) found.push([flat(media), flat(inner), flat(says)]);
      else found.push(["", flat(selector), flat(body)]);
    }
    return found;
  };
  // In the tree in which Home draws System there is no body (settings/here.js).
  const body = /^(?::where\(body:not\(\[data-home-gui\]\)\)|body:not\(\[data-home-gui\]\)) /;
  const everywhere = rules(read("elastos-ui.css")).filter(([, selector]) => body.test(selector));
  assert.equal(everywhere.length, 5);
  const system = rules(read("style.css"));
  for (const [media, selector, says] of everywhere) {
    const same = system.filter(([where, what]) => where === media && what === selector.replace(body, ""));
    for (const one of says.split(";").map((line) => line.trim()).filter(Boolean)) {
      assert.ok(same.some(([, , has]) => has.includes(one)), `${media} ${selector}: ${one}`);
    }
  }
  const fields = system.find(([media, selector]) => media === "@media (pointer: coarse)" && selector.includes(".pc2-input"));
  assert.match(fields?.[1] ?? "", /\.settings-search/);
  assert.match(fields?.[2] ?? "", /font-size: 16px/, "a smaller field enlarges the page of an iPad");
});

test("what is pressed at the edge of the desktop takes a finger, on a phone and on a tablet", () => {
  const rules = ["elastos-ui.css", "gui/style.css", "gui/desk/desk.css"]
    .flatMap((name) => rulesOf(new URL(`../capsules/home/browser/${name}`, import.meta.url)));
  const PHONE = "@media (max-width: 640px),", TABLET = 'body[data-pointer="coarse"]:not([data-form-factor="phone"]) ';
  const size = (says, side) => Math.max(...[says[side], says[`min-${side}`]].filter((one) => /^\d+px$/.test(one ?? "")).map(parseFloat), 0);
  const cell = [".desk-cell", ".desk-rail-buttons .desk-cell"], swatch = ".el-accent-picker-swatch";
  for (const [where, media, places] of [
    ["a phone", PHONE, { "a button of Wallet or Inbox": [...cell, ".desk-rail-buttons button.desk-cell"], "the own colour": [swatch, `.desk-accent-picker ${swatch}`] }],
    ["a tablet", null, { "a button of Wallet or Inbox": [...cell, `${TABLET}:is(.desk-panel, .desk-rail, .desk-toast, .desk-note) button.desk-cell.desk-cell`], "the own colour": [swatch, `${TABLET}.desk-accent-picker ${swatch}`] }],
  ]) {
    for (const [what, selectors] of Object.entries(places)) for (const side of ["width", "height"]) {
      assert.ok(size(saysOf(rules, selectors, media), side) >= 44, `${what} on ${where}: ${side}`);
    }
    const field = saysOf(rules, [".desk-panel-field input", ".desk-panel .desk-cell-label", `${TABLET}.desk-panel-field input`].slice(0, where === "a phone" ? 2 : 3), media);
    assert.ok(size(field, "height") >= 44, `the field of Search on ${where}`);
    assert.equal(field["font-size"], "16px", `the field of Search on ${where} enlarges the page`);
  }
  // Close keeps its small sign, and takes the finger around it.
  for (const close of [".desk-panel-close", ".desk-toast-close"]) {
    const says = saysOf(rules, close), reach = saysOf(rules, `${close}::after`);
    assert.match(says.position, /^(?:absolute|relative)$/, close);
    assert.deepEqual([reach.content, reach.position], ['""', "absolute"], close);
    assert.ok(size(says, "height") - 2 * parseFloat(reach.inset) >= 44, `${close}: ${says.height} and ${reach.inset} around it`);
  }
});

test("in System a label that looks like a button, a file and a choice take a finger too", () => {
  const rules = rulesOf(new URL("../capsules/home/browser/settings/style.css", import.meta.url));
  const FINGER = "@media (pointer: coarse)", screen = { width: 820, height: 1180, vars: { "--el-touch-target": "44px" } };
  const says = (selector, what) => {
    const value = saysOf(rules.filter(({ media }) => media === FINGER), selector, FINGER)[what];
    return value === undefined ? 0 : px(value, screen);
  };
  assert.ok(says(".pc2-btn", "min-height") >= 44, "Import Recovery Kit is a label");
  assert.ok(says('input[type="file"]:not(.visually-hidden)', "padding-block") >= 12, "the browser's own button for a file is about 21 px high");
  assert.ok(says("select", "height") >= 44, "Safari takes only a height for a choice");
});

// Home's own page for System goes by its own width, and by what counts as a phone everywhere in Home.
function systemPanel(view, own = {}) {
  const node = (more = {}) => ({ dataset: {}, attributes: {}, inert: false, listeners: {},
    addEventListener(type, act) { this.listeners[type] = act; },
    setAttribute(name, value) { this.attributes[name] = value; }, removeAttribute(name) { delete this.attributes[name]; },
    focus() { root.activeElement = this; }, contains: (other) => other === search, ...more });
  const search = node();
  const drawer = node({ id: "system-sidebar", querySelector: () => search });
  const toggle = node(), room = node();
  const documentElement = { dataset: {} };
  const panel = { dataset: {}, get clientWidth() { return own.width ?? view.innerWidth; }, ownerDocument: { documentElement, defaultView: view } };
  const parts = { ".home-system": panel, ".sidebar-toggle": toggle, "[data-el-drawer]": drawer, "[data-el-drawer-room]": room };
  const root = { activeElement: null, querySelector: (selector) => parts[selector] ?? null, addEventListener() {} };
  return { root, panel, drawer, toggle, documentElement };
}

test("System keeps its phone form on a large phone held sideways, and its drawer when the phone is turned", () => {
  const before = [globalThis.ResizeObserver, globalThis.MutationObserver];
  const watching = [];
  globalThis.ResizeObserver = class { constructor(act) { watching.push(act); } observe() {} disconnect() {} };
  globalThis.MutationObserver = class { observe() {} disconnect() {} };
  const open = (view, own) => {
    const place = systemPanel(view, own), end = new AbortController();
    bindDrawer(place.root, end.signal);
    return { ...place, resized: watching.pop(), end };
  };
  try {
    const view = fakeView({ width: 915, height: 412, coarse: true, hover: false });
    const place = open(view);
    assert.equal(place.panel.dataset.elFormFactor, "phone");
    assert.equal(place.drawer.inert, true, "the list is away until its button is pressed");
    place.toggle.listeners.click();
    assert.equal(place.drawer.dataset.elDrawerState, "open");
    for (const [width, height] of [[412, 915], [915, 412]]) {
      Object.assign(view, { innerWidth: width, innerHeight: height });
      place.resized();
      assert.equal(place.panel.dataset.elFormFactor, "phone", `${width}x${height}`);
      assert.equal(place.drawer.dataset.elDrawerState, "open", `${width}x${height}`);
    }
    // Chat reads this mark before the size of the screen, and Return would add a line in a small window on a computer.
    assert.deepEqual(place.documentElement.dataset, {});
    place.end.abort();
    for (const [what, size] of [["a tablet", { width: 820, height: 1180, coarse: true, hover: false }],
      ["a low window with a mouse", { width: 915, height: 412 }], ["a computer", { width: 1280, height: 800 }]]) {
      const { panel, drawer, end } = open(fakeView(size));
      assert.equal(panel.dataset.elFormFactor, undefined, what);
      assert.equal(drawer.inert, false, what);
      end.abort();
    }
    // Its own window can be narrow on a large screen, and wide again.
    const own = { width: 600 };
    const narrow = open(fakeView({ width: 1440, height: 900 }), own);
    assert.equal(narrow.panel.dataset.elFormFactor, "phone", "a narrow window on a computer");
    assert.equal(narrow.drawer.inert, true);
    own.width = 900;
    narrow.resized();
    assert.equal(narrow.panel.dataset.elFormFactor, undefined, "a window that has become wide");
    narrow.end.abort();
    // The screen can become low around a window that keeps its size.
    const screen = fakeView({ width: 1000, height: 700, coarse: true, hover: false });
    const floating = open(screen, { width: 900 });
    assert.equal(floating.panel.dataset.elFormFactor, undefined);
    screen.innerHeight = 480;
    screen.fire("window", "resize");
    assert.equal(floating.panel.dataset.elFormFactor, "phone", "the screen is that of a phone now");
    floating.end.abort();
  } finally {
    [globalThis.ResizeObserver, globalThis.MutationObserver] = before;
  }
});
