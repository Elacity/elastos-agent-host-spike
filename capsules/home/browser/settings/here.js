// Home's own page for System, drawn in Home's page. system.js runs as it does in a
// page of its own, with a `document` and a `window` that are only this panel. It
// speaks to Home with messages, as a window of Home does, so it hears and may ask
// no more than one.
import "./words.js";
import "./model-management.js?v=download-progress-20261112";
import { MARKUP } from "./page.js";
import { bindDrawer } from "./drawer.js";
import { startSystem } from "./system.js?v=home-20261227b";

const STYLES = ["model-management.css", "transfer-progress.css", "elastos-ui.css", "style.css", "/apps/home/wallet-signin.css"];

// Ends with the first of the two. Older browsers have no AbortSignal.any.
function either(...signals) {
  const both = new AbortController();
  for (const signal of signals) {
    if (signal.aborted) both.abort(signal.reason);
    else signal.addEventListener("abort", () => both.abort(signal.reason), { once: true, signal: both.signal });
  }
  return both.signal;
}

// The desktop brings a window in front when something in it takes the keyboard. What
// a panel still loads can end after the person went on in another window. Then the
// place in front stays where the person is, and what wanted the keyboard gets it
// when they come back, unless they took something else.
const panels = new WeakMap();
const takeKeyboard = HTMLElement.prototype.focus;
HTMLElement.prototype.focus = function focus(options) {
  const panel = panels.get(this.getRootNode());
  if (!panel || panel.inFront()) takeKeyboard.call(this, options);
  else panel.later(this);
};

/** `home` has this launch: token, origin, query. `toHome(message, activated)` and
    `toOwner(message)` take what the page says to Home and to the one that opened it.
    `free()`: whether the keyboard may come here without a press. */
export function openPage(place, { token, origin, query, toHome, toOwner, free = () => true, view = window }) {
  const page = place.ownerDocument;
  const holder = page.createElement("div");
  const root = holder.attachShadow({ mode: "open" });
  root.innerHTML = MARKUP;
  for (const name of STYLES) {
    const link = page.createElement("link");
    link.rel = "stylesheet";
    link.href = new URL(name, import.meta.url).href;
    root.append(link);
  }
  const words = view.elastosWords;
  const said = () => {
    holder.lang = words.language();
    holder.dir = words.direction();
    words.fill(root);
  };
  said();
  place.append(holder);

  const life = new AbortController();
  const { signal } = life;
  // A press in a window behind counts before the desktop has brought it in front.
  let came = false;
  const panel = { wants: null, inFront: () => came || free(), later(node) {
    panel.wants = node;
    comesBack.observe(place.closest(".window"), { attributeFilter: ["class"] });
  } };
  // A press on a window behind brings it in front and gives the keyboard to the window.
  const comesBack = new view.MutationObserver(() => {
    if (!panel.inFront()) return;
    comesBack.disconnect();
    if ([page.body, place.closest(".window")].includes(page.activeElement)) goOn();
  });
  signal.addEventListener("abort", () => comesBack.disconnect());
  panels.set(root, panel);
  for (const type of ["pointerdown", "keydown", "focusin"]) {
    page.addEventListener(type, (event) => {
      const inside = event.composedPath().includes(holder);
      came = inside && (came || type === "pointerdown");
      if (inside && type === "focusin") panel.wants = null;
    }, { capture: true, signal });
  }
  // Home's page knows only this place. What gives it the keyboard back, after a
  // question of Home for example, gives it to where it was (home-focus.js).
  let last = null;
  root.addEventListener("focusin", ({ target }) => { last = target; }, { signal });
  holder.focus = (options) => { if (last?.isConnected) takeKeyboard.call(last, options); };
  const goOn = () => {
    if (root.activeElement || !panel.wants?.isConnected) return false;
    takeKeyboard.call(panel.wants, { preventScroll: true });
    return true;
  };
  const heard = new view.EventTarget();
  const own = new view.EventTarget();
  // Each of them ends with the panel, whatever the page thinks of itself.
  const listen = (target) => (type, act, options) => {
    const given = typeof options === "object" && options !== null ? options : { capture: options === true };
    target.addEventListener(type, act, { ...given, signal: given.signal ? either(given.signal, signal) : signal });
  };
  const forget = (target) => (type, act, options) => target.removeEventListener(type, act, options);

  const top = Object.freeze({
    postMessage(message, target) {
      const activated = target?.includeUserActivation === true && view.navigator.userActivation?.isActive === true;
      if (!signal.aborted) toHome(message, activated);
    },
  });
  const parent = Object.freeze({ postMessage: (message) => { if (!signal.aborted) toOwner(message); } });
  const address = new URL("/apps/system/", origin);
  for (const [key, value] of Object.entries({ ...query, home_origin: origin })) address.searchParams.set(key, value);
  address.hash = `home_token=${encodeURIComponent(token)}`;

  const ofPage = {
    parent, top, crypto: view.crypto, PublicKeyCredential: view.PublicKeyCredential,
    get elastosTheme() { return view.elastosTheme; },
    get ElastosModelManagement() { return view.ElastosModelManagement; },
    // The code of an update comes with Home's page.
    location: { href: address.href, hash: address.hash, reload: () => view.location.reload() },
    setTimeout: (act, ms) => view.setTimeout(() => { if (!signal.aborted) act(); }, ms),
    clearTimeout: (timer) => view.clearTimeout(timer),
    addEventListener(type, act, options) {
      if (["message", "pagehide", "beforeunload"].includes(type)) return listen(heard)(type, act, options);
      return listen(view)(type, act, options);
    },
    removeEventListener(type, act, options) {
      for (const target of [heard, view]) forget(target)(type, act, options);
    },
  };
  const document = {
    querySelector: (what) => root.querySelector(what),
    querySelectorAll: (what) => root.querySelectorAll(what),
    getElementById: (id) => root.getElementById(id),
    elementFromPoint: (x, y) => root.elementFromPoint(x, y),
    createElement: (tag) => page.createElement(tag),
    createElementNS: (space, tag) => page.createElementNS(space, tag),
    createTextNode: (text) => page.createTextNode(text),
    createDocumentFragment: () => page.createDocumentFragment(),
    execCommand: (what) => page.execCommand(what),
    readyState: "complete",
    get defaultView() { return ofPage; },
    get activeElement() { return root.activeElement || this.body; },
    get hidden() { return signal.aborted || page.hidden; },
    get visibilityState() { return this.hidden ? "hidden" : "visible"; },
    // Its drawer is the one of drawer.js, also where there is room for the list.
    documentElement: { dataset: page.documentElement.dataset,
      getAttribute: (name) => (name === "data-el-form-factor" ? "phone" : page.documentElement.getAttribute(name)) },
    body: root.querySelector("main"),
    addEventListener(type, act, options) {
      const target = type === "visibilitychange" ? page : type.startsWith("elastos-") ? own : root;
      listen(target)(type, act, options);
    },
    removeEventListener(type, act, options) {
      for (const target of [page, own, root]) forget(target)(type, act, options);
    },
    dispatchEvent: (event) => own.dispatchEvent(event),
  };
  ofPage.document = document;

  function hear(data, source, from) {
    if (signal.aborted) return;
    const event = new view.MessageEvent("message", { data, origin: from });
    Object.defineProperty(event, "source", { value: source });
    heard.dispatchEvent(event);
  }

  view.addEventListener("elastos:language", said, { signal });
  view.elastosKeyboard?.within(root, { signal, passOn: (message) => { if (!signal.aborted) toOwner(message); } });
  const drawer = bindDrawer(root, signal);
  root.addEventListener("click", ({ target }) => { if (target.closest?.("[data-el-drawer-close]")) drawer.close(); }, { signal });
  startSystem({
    document, window: ofPage, signal, setTimeout: ofPage.setTimeout, clearTimeout: ofPage.clearTimeout,
    // Without Home's cookie, as from a window of Home: the launch of this page is all it has.
    // After its end nobody waits for an answer any more, and none is a fault.
    fetch: (url, init = {}) => view.fetch(url, { ...init, credentials: "omit",
      signal: init.signal ? either(init.signal, signal) : signal })
      .catch((error) => (signal.aborted ? new Promise(() => {}) : Promise.reject(error))),
  });

  // The person closed it once and knows what they would lose. What they write
  // after that was not meant.
  let warned = false;
  root.addEventListener("input", () => { warned = false; }, { capture: true, signal });

  return {
    root,
    /** Whether it may close when the person closes it. The page says what is not saved. */
    asks() {
      if (signal.aborted || warned || heard.dispatchEvent(new view.Event("beforeunload", { cancelable: true }))) return true;
      warned = true;
      view.setTimeout(() => { warned = false; }, 20_000);
      return false;
    },
    fromHome: (message) => hear(message, top, origin),
    fromOwner: (message) => hear(message, parent, "null"),
    focus() {
      if (root.activeElement || goOn()) return;
      const start = root.querySelector(".settings-sidebar-item.active:not([inert] *)") || root.querySelector(".sidebar-toggle");
      if (start) takeKeyboard.call(start, { preventScroll: true });
    },
    /** Steps back inside the page. It says whether there was a step. */
    back() {
      const dialog = root.querySelector("dialog[open]");
      if (dialog) dialog.close();
      return Boolean(dialog) || drawer.close();
    },
    close() {
      if (signal.aborted) return;
      heard.dispatchEvent(new view.Event("pagehide"));
      for (const dialog of root.querySelectorAll("dialog[open]")) dialog.close();
      life.abort();
      holder.remove();
    },
  };
}
