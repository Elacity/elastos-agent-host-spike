// The desktop in Home's own page, without a frame around it (docs/HOME_DESK.md).
// A frame kept three things apart that lie side by side here: its styles, its
// keys and presses, and all that has to end with it.
import "../words.js";
import "../../elastos-accent-picker.js";
import { createSettingsFrame, isSettingsRoute } from "/apps/home/settings/frame.js";
import { createLife } from "../../drawing-mount.js";
import { writes } from "../screen/home-keys.js";
import { askForNews, createNews } from "../screen/news.js";
import { createMoving } from "../screen/moving.js";
import { FRAMES, frameOf } from "./frames.js";
import { MARKUP } from "./markup.js";
import { startDesktop } from "./mount.js";
import { createDrawing, createScreenFrame } from "./screen-here.js";

const STYLES = ["../style.css", "./desk.css"];
const SHELL = ".home-gui-shell";
// What the desktop notes on the page for its own styles.
const MARKS = ["space", "deskOpen", "deskDock", "covered", "homePanel", "homeLink", "homeReminder", "formFactor", "pointer"];

// -- styles --------------------------------------------------------------------

const splitAt = (text, stop) => {
  const parts = [""];
  let depth = 0;
  for (const letter of text) {
    if ("([".includes(letter)) depth += 1;
    if (")]".includes(letter)) depth -= 1;
    if (depth === 0 && stop.test(letter)) parts.push("");
    else parts[parts.length - 1] += letter;
  }
  return parts;
};

/** The same rule for the desktop alone. What a style says of the whole page it
    says of the desktop, and it asks the page for nothing but its marks. */
export function ownSelector(selector) {
  return splitAt(selector, /,/).map((one) => {
    const words = splitAt(one.trim(), /\s/).filter(Boolean);
    const page = words.findIndex((word) => !/^(?:html|body|:root)(?![\w-])|^:where\((?:html|body|:root)(?![\w-])/.test(word));
    const marks = page < 0 ? words : words.slice(0, page);
    const rest = page < 0 ? [] : words.slice(page);
    if (rest.length === 0) return [...marks.filter((word) => /[[:.#]/.test(word.replace(/^:root/, ""))), SHELL].join(" ");
    return [...marks, ...(rest[0].includes(SHELL) ? [] : [`:where(${SHELL})`]), ...rest].join(" ");
  }).join(", ");
}

function ownRules(rules) {
  for (const rule of rules) {
    if (rule.selectorText) rule.selectorText = ownSelector(rule.selectorText);
    else if (rule.cssRules && !(rule instanceof CSSKeyframesRule)) ownRules(rule.cssRules);
  }
}

// Home's own surfaces are dark in both looks, and so is its mark of the keyboard.
// The desktop has the one of the look: it is all that it takes of this sheet,
// which Home's page has already.
const LOOK = "../../elastos-ui.css";
const MARK = "--el-focus";
function onlyMark(sheet) {
  for (let at = sheet.cssRules.length - 1; at >= 0; at -= 1) {
    const rule = sheet.cssRules[at];
    const own = rule.selectorText?.startsWith(":root") && rule.style.getPropertyValue(MARK) !== "";
    if (own) for (const name of [...rule.style]) if (!name.startsWith(MARK)) rule.style.removeProperty(name);
    if (rule instanceof CSSMediaRule) onlyMark(rule);
    if (!own && !(rule instanceof CSSMediaRule && rule.cssRules.length > 0)) sheet.deleteRule(at);
  }
}

let sheets = null;
function styles() {
  sheets ??= Promise.all([LOOK, ...STYLES].map(async (name) => {
    const address = new URL(name, import.meta.url);
    const answer = await fetch(address);
    if (!answer.ok) throw Object.assign(new Error(say.english("home-gui.the_app_did_not_start")), { status: answer.status });
    const text = (await answer.text()).replace(/url\("(\.{1,2}\/[^"]+)"\)/g, (_, at) => `url("${new URL(at, address).href}")`);
    const sheet = await new CSSStyleSheet().replace(text);
    if (name === LOOK) onlyMark(sheet);
    ownRules(sheet.cssRules);
    return sheet;
  }));
  // The next one asks again.
  sheets.catch(() => { sheets = null; });
  return sheets;
}

// Home's page takes its font only when that is there at once, and keeps another
// one else. The desktop brings the same font along, and waits for it.
let letters = null;
function font() {
  letters ??= new FontFace("Inter", `url("${new URL("../../assets/fonts/Inter-latin-var.woff2", import.meta.url).href}")`, { weight: "400 700" })
    .load().then((face) => { document.fonts.add(face); }, (error) => {
      letters = null;
      console.warn("the desktop has no font of its own", error?.message);
    });
  return letters;
}

const NAMED = "data-say-aria-label";
function emptyDesktop() {
  const root = document.importNode(new DOMParser().parseFromString(MARKUP, "text/html").querySelector(SHELL), true);
  for (const part of root.querySelectorAll(`[${NAMED}]`)) part.setAttribute("aria-label", say(part.getAttribute(NAMED)));
  return root;
}

// -- keys and presses ------------------------------------------------------------

// These a person means for what they press or write in. The others also tell of
// something that began on the desktop and ends elsewhere.
const MEANT = new Set(["keydown", "pointerdown", "pointermove", "focusin", "click", "contextmenu"]);
// And these an app keeps for itself, wherever it is drawn: its keys, of which it
// passes on what it does not use (screen-here.js), and a pointer that only moves.
// One that is held down may drag a window that began to move.
const appsOwn = (event) => (event.type === "keydown" || (event.type === "pointermove" && event.buttons === 0))
  && frameOf(event.target) !== null;

// What Home's own page for System says to the desktop (settings/frame.js) counts as
// told by its frame. Home itself never takes it for a message to Home.
const toldThrough = new WeakMap();
function fromApps(act) {
  if (!toldThrough.has(act)) toldThrough.set(act, (event) => {
    if (event.data?.type === "desk:of-app") return act({ data: event.data.data, source: event.source, origin: event.origin });
    return act(event);
  });
  return toldThrough.get(act);
}

/** The page or the window as the desktop may use it: it finds only its own
    elements, hears only what is meant for it, and hears nothing after its end. */
function part(target, { life, own = {}, hears = () => true }) {
  const now = {
    ...own,
    addEventListener: (type, act, options) => life.listen(target, type, type === "message" ? fromApps(act)
      : MEANT.has(type) ? (event) => (hears(event) ? act(event) : undefined) : act,
    typeof options === "boolean" ? { capture: options } : options),
    removeEventListener: (type, act, options) => target.removeEventListener(type, toldThrough.get(act) || act, options),
    setTimeout: (act, ms) => window.setTimeout(() => { if (life.live()) act(); }, ms),
    setInterval(act, ms) {
      const timer = window.setInterval(act, ms);
      life.ends(() => window.clearInterval(timer));
      return timer;
    },
    requestAnimationFrame: (act) => window.requestAnimationFrame((time) => { if (life.live()) act(time); }),
  };
  return new Proxy(target, {
    get(_, name) {
      if (Object.hasOwn(now, name)) return now[name];
      const value = Reflect.get(target, name, target);
      return typeof value === "function" && !/^[A-Z]/.test(value.name) ? value.bind(target) : value;
    },
    set: (_, name, value) => Reflect.set(target, name, value, target),
  });
}

// -- the desktop -----------------------------------------------------------------

/** Puts the desktop into `place`. The apps that Home draws stand in it without
    a frame, each in a tree of its own. `asks()` says whether Home itself has a
    question open. Gives what takes it away again. */
export async function openDesktop(place, { homeToken, homeOrigin, authority, home, asks, live = () => true }) {
  const [own] = await Promise.all([styles(), font()]);
  if (!live()) return () => {};
  const root = emptyDesktop();
  const life = createLife();
  document.adoptedStyleSheets = [...document.adoptedStyleSheets, ...own];
  life.ends(() => {
    root.remove();
    document.adoptedStyleSheets = document.adoptedStyleSheets.filter((sheet) => !own.includes(sheet));
    for (const mark of MARKS) delete document.body.dataset[mark];
    document.body.classList.remove("desk-dragging");
    document.body.style.removeProperty("--home-reminder-h");
  });
  document.body.dataset.deskOpen = "";
  place.append(root);
  const nobody = (node) => [document.body, document.documentElement, document].includes(node);
  const hears = (event) => (root.contains(event.target) ? !appsOwn(event)
    : nobody(event.target) && !asks());
  const page = part(document, { life, hears, own: {
    querySelector: (selector) => root.querySelector(selector),
    querySelectorAll: (selector) => root.querySelectorAll(selector === "iframe" ? FRAMES : selector),
  } });
  const drawing = createDrawing({ life, asks, moving: createMoving(), news: createNews({ ask: askForNews({ token: authority,
    fetch: (address, options) => fetch(address, { ...options, credentials: "omit" }) }) }) });
  // Home's own page for System. Who writes there is not disturbed by another app either.
  const settingsFrame = () => {
    const frame = createSettingsFrame();
    frame.addEventListener("keydown", (event) => {
      if (writes(event.composedPath()[0])) drawing.wrote = { frame, at: performance.now() };
    });
    return frame;
  };
  try {
    startDesktop({ root, document: page, window: part(window, { life }), home, homeToken, homeOrigin, authority, life,
      frameFor: (route) => (isSettingsRoute(route) ? settingsFrame() : createScreenFrame(drawing)), writesIn: drawing.writesIn });
  } catch (error) {
    // Half a desktop leaves nothing behind either.
    life.end();
    throw error;
  }
  return () => life.end();
}
