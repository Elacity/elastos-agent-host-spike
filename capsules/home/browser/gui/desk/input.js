// What a person does with mouse, finger and keyboard, in the words of the
// desktop view. A drag goes on here and is told once, when it ends: the scene
// named the limits and the places to drop on. Nothing here opens, closes or
// moves anything for good.
import { FRAMES, frameOf, letGo } from "./frames.js";

const START_PX = 6;
const HOLD_MS = 520;
const SNAP_AFTER_PX = 12;
const SWIPE_PX = 48;
// What came forward so short a time ago was behind for whoever presses now.
const JUST_CAME_MS = 250;
// These bring an app, and put it away when it is there.
const BRINGS = /^(?:dock\.(?:app\.|assistant$)|bar\.(?:wallet|inbox)$)/;
const TYPED_MS = 40;
const AHEAD_MS = 5_000;
// Two presses that are further apart than a double press rename an icon.
const RENAME_MS = 500;
const SAME_SPOT_PX = 12;
// So long a browser lets a page glide after a quick swipe, and somewhat more.
const GLIDE_MS = 700;
const CLICK_MS = 400;
// A tile that is held at the edge of a phone turns the page.
const TURN_PX = 28;
const TURN_MS = 620;

// Which keys mean what. The scene says which of them the desktop takes now.
const SMALL = { ArrowUp: "small_up", ArrowDown: "small_down", ArrowLeft: "small_left", ArrowRight: "small_right" };

export function keyOf(event, mac) {
  const more = event.metaKey || event.ctrlKey;
  const plain = !more && !event.altKey;
  if (more && !event.shiftKey && event.altKey) {
    return { ArrowLeft: "snap_left", ArrowRight: "snap_right", ArrowUp: "grow", ArrowDown: "shrink" }[event.key] || "";
  }
  if (event.ctrlKey && !event.metaKey && !event.altKey && ["ArrowLeft", "ArrowRight"].includes(event.key)) {
    return event.key === "ArrowLeft" ? "space_before" : "space_next";
  }
  if (more && !event.altKey && !event.shiftKey) {
    if (event.code === "Space") return "search";
    if (event.key === "`") return "cycle";
    if (event.key === "/") return "shortcuts";
    // On a Mac, Ctrl with these letters belongs to the text.
    if (mac && !event.metaKey) return "";
    return { w: "close", W: "close", m: "minimize", M: "minimize", a: "all", A: "all" }[event.key] || "";
  }
  if (event.altKey && !more && event.key === "Tab") return event.shiftKey ? "switch_back" : "switch";
  if (plain && event.key === "F3") return "overview";
  if (plain && event.key === "Escape") return "escape";
  if (plain && !event.shiftKey) {
    if (event.code === "Space") return "peek";
    return { Enter: "enter", ArrowUp: "up", ArrowDown: "down", ArrowLeft: "left", ArrowRight: "right" }[event.key] || "";
  }
  return plain ? SMALL[event.key] || "" : "";
}

// The keys of Home that an app's page did not use itself (elastos-keyboard.js),
// by the names that it passes on.
export const FROM_APPS = {
  search: "search", overview: "overview", windows: "switch", "next-window": "cycle", shortcuts: "shortcuts",
  "close-window": "close", "minimize-window": "minimize", "window-left": "snap_left", "window-right": "snap_right",
  "window-larger": "grow", "window-smaller": "shrink",
};

// Keys that go on meaning the same while a person writes in a field.
const IN_FIELD = new Set(["search", "escape", "switch", "switch_back", "overview", "shortcuts"]);
// In the field of a list, these choose in the list.
const IN_LIST = new Set(["up", "down", "enter"]);

const clamp = (value, least, most) => (most < least ? least : Math.min(Math.max(value, least), most));

// Where a dragged window goes for this place of the pointer.
export function movedRect(start, dx, dy, rules, area) {
  const seen = Math.min(rules.keep_w, start.w);
  return {
    x: clamp(start.x + dx, Math.min(rules.side, seen - start.w), Math.max(rules.side, area.w - seen)),
    y: clamp(start.y + dy, rules.top - rules.keep_h, Math.max(rules.top, area.h - rules.bottom - rules.keep_h)),
    w: start.w,
    h: start.h,
  };
}

export function sizedRect(start, edges, dx, dy, rules, area) {
  let [left, top, right, bottom] = [start.x, start.y, start.x + start.w, start.y + start.h];
  if (edges.includes("e")) right = clamp(right + dx, left + rules.least_w, area.w - rules.side);
  if (edges.includes("s")) bottom = clamp(bottom + dy, top + rules.least_h, area.h - rules.bottom);
  if (edges.includes("w")) left = clamp(left + dx, rules.side, right - rules.least_w);
  if (edges.includes("n")) top = clamp(top + dy, rules.top, bottom - rules.least_h);
  return { x: left, y: top, w: right - left, h: bottom - top };
}

const inside = (rect, x, y) => x >= rect.x && y >= rect.y && x <= rect.x + rect.w && y <= rect.y + rect.h;
const round = (rect) => Object.fromEntries(Object.entries(rect).map(([key, value]) => [key, Math.round(value)]));

export function createInput({ root, painter, contents, tell, panel = null, moveArea = () => false, fullScreen = () => {}, behind = () => false,
  doc = document, view = window }) {
  const mac = /Mac|iPhone|iPad/.test(view.navigator?.platform || "");
  const desktop = root.querySelector(".desktop");
  const preview = root.querySelector(".window-snap-preview");
  // Elements that a person holds, or has just let go: the scene that does not
  // know of it yet does not move them back. By turn.
  const holds = new Map();
  // Where a window was let go, by the turn that says so. Who takes it again
  // before the scene has heard it goes on from there, and not from before.
  const letAt = new Map();
  function asLeft(window) {
    const last = letAt.get(window?.id);
    if (!last) return window;
    if ((scene()?.turn ?? 0) < last.turn) return { ...window, placed: "free", place: last.place, free: { ...window.free, w: last.place.w, h: last.place.h } };
    letAt.delete(window.id);
    return window;
  }
  let drag = null;
  let holding = 0;
  let quiet = false;
  let typing = null;
  let lastOver = "";
  let renaming = 0;
  // Where the last two presses were.
  let [before, here] = [{ x: -999, y: -999 }, { x: -999, y: -999 }];
  let turning = 0;
  // When what a button brings came to the front by itself, what the person
  // brought with it, and what is pressed down.
  const came = new Map();
  const brought = new Set();
  let aimed = null;
  // The arrow key that opened a menu: with Up its last item has the keyboard.
  let last = false;

  // What a person writes while the field for it is still on its way.
  let ahead = null;

  const scene = () => painter.scene();
  const did = (what) => tell([{ did: what }]);
  const at = (event) => {
    const box = desktop.getBoundingClientRect();
    return { x: event.clientX - box.left, y: event.clientY - box.top };
  };
  const area = () => {
    const box = desktop.getBoundingClientRect();
    return { w: view.innerWidth - box.left, h: view.innerHeight - box.top };
  };
  const idAt = (node) => node?.closest?.("[data-id]")?.dataset.id || "";
  const windowOf = (id) => scene()?.windows.find((window) => window.id === id);
  const phone = () => scene()?.home !== null;
  // The Dock lies over an app that has the whole screen.
  const dockUp = () => !scene().dock.tucked
    && (scene().space.kind === "window" || (phone() && !scene().home.shown && scene().windows.some((window) => window.shown)));
  const somethingOpen = () => Boolean(scene()) && (dockUp() || scene().panels.some((panel) => panel.kind !== "welcome")
    || scene().rails.some((rail) => rail.shown && rail.kind === "side"));
  const coarse = () => view.matchMedia?.("(pointer: coarse)")?.matches === true;
  const typingIn = (node) => Boolean(node?.closest?.("input, textarea, select, [contenteditable='true']"));

  // -- letters before their field --------------------------------------------

  // Whoever asks for Search writes on at once. The view answers a moment later,
  // and until then the letters would go to an app, or nowhere.
  const OPENS_FIELD = new Set(["bar.search", "status.search", "dock.apps", "context.rename"]);
  // The turn in which the person closed what is still shown.
  let closed = 0;
  let seen = 0;
  const closing = () => closed > (scene()?.turn ?? 0);
  const hasField = () => !closing() && Boolean(scene()?.panels.some((panel) => panel.field && ["search", "apps"].includes(panel.kind)));

  function writesAhead(turn) {
    view.clearTimeout(ahead?.timer);
    ahead = { turn, text: "", enter: false, timer: view.setTimeout(() => { ahead = null; }, AHEAD_MS) };
    // The page of an app would keep the keys for itself.
    if (frameOf(doc.activeElement)) letGo(root);
  }

  function noAhead() {
    view.clearTimeout(ahead?.timer);
    ahead = null;
  }

  // Whether this key was meant for the field that is coming.
  function keepAhead(event) {
    if (!ahead) return false;
    if (event.key === "Escape") noAhead();
    if (!ahead || event.ctrlKey || event.metaKey || event.altKey) return false;
    if (event.key === "Enter") ahead.enter = true;
    else if (event.key === "Backspace") ahead.text = [...ahead.text].slice(0, -1).join("");
    else if ([...event.key].length === 1) ahead.text += event.key;
    else return false;
    return true;
  }

  function shownAhead(now) {
    // A view that was started again counts from the beginning.
    if (now.turn < seen) closed = 0;
    seen = now.turn;
    if (!ahead || now.turn < ahead.turn) return;
    const input = doc.activeElement;
    if (input?.tagName === "INPUT" && input.dataset.id && input.dataset.id !== "status.accent-hex") {
      const { text, enter } = ahead;
      noAhead();
      if (text) {
        input.value = text;
        typed(input);
      } else {
        // The same field, asked for anew, begins without the words of before.
        input.value = now.panels.find((panel) => panel.field?.id === input.dataset.id)?.field.text ?? input.value;
      }
      if (enter) send(input);
    } else if (now.turn > ahead.turn) noAhead();
  }

  // -- presses ---------------------------------------------------------------

  // The buttons that bring something, each with whether that is in front.
  const bringers = (now) => (now ? [...now.dock.items.map(({ id, active }) => [id, active]), ...now.bar.items.map(({ id, on }) => [id, on])] : [])
    .filter(([id]) => BRINGS.test(id));

  /** Whether what this button brings was behind for the person. An app can come
      forward by itself while they press, and must not go away by that. */
  function isBehind(id) {
    const button = bringers(scene()).find(([other]) => other === id);
    return Boolean(button) && (!button[1] || view.performance.now() - (came.get(id) ?? -Infinity) < JUST_CAME_MS);
  }

  function press(id, event = {}) {
    if (!id) return;
    const behind = event.detail > 0 && aimed?.id === id ? aimed.behind : isBehind(id);
    aimed = null;
    if (behind) brought.add(id);
    last = false;
    const opens = OPENS_FIELD.has(id) && !hasField();
    const turn = did({
      press: {
        id,
        with: {
          shift: event.shiftKey === true,
          more: mac ? event.metaKey === true : event.ctrlKey === true,
          // Some browsers do not say what was pressed with.
          touch: ["touch", "pen"].includes(event.pointerType) || (!event.pointerType && event.detail > 0 && coarse()),
          key: event.detail === 0,
          behind,
        },
      },
    });
    if (opens) writesAhead(turn);
  }

  // A key of Home, from this page or from inside an app.
  function pressKey(key) {
    const opens = key === "search" && !hasField();
    const turn = did({ key });
    if (key === "escape") closed = turn;
    if (opens) writesAhead(turn);
    return Boolean(turn);
  }

  root.addEventListener("click", (event) => {
    if (quiet) {
      // The end of a drag or of a held finger is not a press.
      quiet = false;
      event.preventDefault();
      event.stopPropagation();
      return;
    }
    const target = event.target.closest("[data-id]");
    if (!target || target.disabled || target.tagName === "INPUT") return;
    const id = target.dataset.id;
    // A window is no button. Its tile is, while all windows are shown.
    if (target.classList.contains("window")) {
      if (windowOf(id)?.tile) press(`window.${id}`, event);
      return;
    }
    if (target.classList.contains("desk-rail")) return;
    // The second press of two quick ones was meant for the window that is gone,
    // not for the one that now has its button in the same place. On the Dock it
    // would put away the window that the first one opens.
    if (event.detail > 1 && target.closest(".window-traffic-lights, .taskbar-item, .phone-home-app")) return;
    if (target.closest(".window-action-btn") && isEcho(event, target.closest(".window"))) return;
    // The browser gives the whole screen only for the press itself.
    if (id === "bar.fullscreen") return void fullScreen();
    renameSlowly(event, id);
    press(id, event);
  }, true);

  // A window that has just come or changed took the place of what was pressed. A
  // press in the same spot was meant for that. One after a move is a new one.
  function isEcho(event, node) {
    if (event.detail === 0 || !(Number(node?.dataset.settles) > view.performance.now())) return false;
    return Math.hypot(here.x - before.x, here.y - before.y) < SAME_SPOT_PX;
  }

  // A press on the name of an icon that is chosen already, and no second one.
  function renameSlowly(event, id) {
    view.clearTimeout(renaming);
    const icon = scene()?.icons.find((other) => other.id === id);
    if (!icon?.selected || icon.editing || event.detail !== 1 || event.pointerType !== "mouse" || id.startsWith("icon.object:")
      || !event.target.closest(".desktop-shortcut-title") || event.shiftKey || event.metaKey || event.ctrlKey) return;
    renaming = view.setTimeout(() => {
      const now = scene()?.icons.find((other) => other.id === id);
      if (now?.selected && !drag) press(`name.${id.slice("icon.".length)}`, event);
    }, RENAME_MS);
  }

  root.addEventListener("dblclick", (event) => {
    view.clearTimeout(renaming);
    if (event.target.closest("button, input")) return;
    const head = event.target.closest(".window-head");
    if (head) return void did({ double: { id: `window.${head.closest(".window").dataset.window}` } });
    const icon = event.target.closest(".desktop-shortcut");
    if (icon) did({ double: { id: icon.dataset.id } });
  });

  root.addEventListener("contextmenu", (event) => {
    if (typingIn(event.target)) return;
    const node = event.target.closest("[data-id]");
    const id = node?.dataset.id || "";
    // Over an app it is the menu of that app, which has its own page.
    if (node?.classList.contains("window") || node?.classList.contains("desk-rail")) return;
    if (event.target.closest(".desk-panels") && !id.startsWith("app.")) return void event.preventDefault();
    event.preventDefault();
    cancelHold();
    const box = node?.getBoundingClientRect();
    // The menu key has no place of its own.
    const from = event.clientX || event.clientY || !box ? at(event)
      : at({ clientX: box.left + box.width / 2, clientY: box.top + box.height / 2 });
    did({ menu: { id: id || null, x: Math.round(from.x), y: Math.round(from.y) } });
  });

  // -- writing ---------------------------------------------------------------

  function typed(input) {
    view.clearTimeout(typing?.timer);
    typing = null;
    did({ type: { id: input.dataset.id, text: input.value } });
  }

  root.addEventListener("input", (event) => {
    const input = event.target;
    if (!input.dataset?.id || input.dataset.id.startsWith("name.") || input.dataset.id === "status.accent-hex") return;
    view.clearTimeout(typing?.timer);
    // Letters that follow each other quickly are one turn.
    typing = { timer: view.setTimeout(() => typed(input), TYPED_MS), input };
  });

  function send(input) {
    view.clearTimeout(typing?.timer);
    typing = null;
    did({ send: { id: input.dataset.id, text: input.value } });
  }

  root.addEventListener("focusout", (event) => {
    const input = event.target;
    // A new name counts when the person goes on, as on every desktop. The field
    // that a scene took away was answered already.
    if (input.dataset?.id?.startsWith("name.") && input.isConnected) send(input);
    // A colour that was written counts as well. One that is none goes back.
    else if (input.dataset?.id === "status.accent-hex" && input.isConnected) {
      const text = scene()?.panels.find((panel) => panel.field?.id === input.dataset.id)?.field.text || "";
      if (/^\s*#?[0-9a-f]{6}\s*$/i.test(input.value)) {
        if (input.value.trim().toLowerCase().replace(/^#?/, "#") !== text) send(input);
      } else input.value = text;
    }
  });

  // What stands in a field that is being left goes first, before the press that
  // leaves it.
  function finishWriting(target) {
    const input = doc.activeElement;
    if (input?.dataset?.id?.startsWith("name.") && root.contains(input) && !input.contains(target)) send(input);
    else if (typing) typed(typing.input);
  }

  // -- the keyboard on the icons ---------------------------------------------

  const icons = root.querySelector(".desktop-shortcuts");
  icons.addEventListener("focusin", (event) => {
    if (!typingIn(event.target) && !icons.contains(event.relatedTarget)) did({ icons: { here: true } });
  });
  icons.addEventListener("focusout", (event) => {
    if (!icons.contains(event.relatedTarget) && icons.isConnected) did({ icons: { here: false } });
  });

  // -- keys ------------------------------------------------------------------

  // In a menu the arrows go from one item to the next without a turn.
  function stepInPanel(event) {
    const card = event.target.closest?.(".desk-panel");
    if (!card || !["ArrowUp", "ArrowDown", "Home", "End", "Tab"].includes(event.key)) return false;
    const inList = event.target.tagName === "INPUT";
    if (inList && event.key !== "Tab") return false;
    const kind = card.dataset.kind;
    // Tab stays where a person writes what they look for, and goes on through
    // the windows.
    if (event.key === "Tab" && kind === "search") return true;
    if (event.key === "Tab" && kind === "switcher") {
      did({ key: event.shiftKey ? "switch_back" : "switch" });
      return true;
    }
    // In Overview the arrows go from window to window.
    if (kind === "overview" && ["ArrowUp", "ArrowDown"].includes(event.key)) {
      card.focus({ preventScroll: true });
      return false;
    }
    const items = [...card.querySelectorAll("button:not(:disabled):not([tabindex='-1']), input")]
      .filter((node) => node.getClientRects().length > 0);
    if (items.length === 0) return false;
    const here = items.indexOf(doc.activeElement);
    const back = event.key === "ArrowUp" || (event.key === "Tab" && event.shiftKey);
    if (event.key === "Tab" && card.parentElement.dataset.modal !== "true" && !["overview", "apps"].includes(kind)) {
      const leaving = back ? here <= 0 : here === items.length - 1;
      if (!leaving) return false;
      did("away");
      return false;
    }
    const next = event.key === "Home" ? 0 : event.key === "End" ? items.length - 1
      : (here + (back ? -1 : 1) + items.length) % items.length;
    items[next].focus();
    return true;
  }

  // Down and Up on a button of the bar open its menu, on its first or last item.
  function openByArrow(event) {
    const button = event.target.closest?.(".toolbar [aria-haspopup='menu']");
    if (!button || !["ArrowDown", "ArrowUp"].includes(event.key) || (button.getAttribute("aria-expanded") === "true" && !closing())) return false;
    press(button.dataset.id, { detail: 0 });
    last = event.key === "ArrowUp";
    return true;
  }

  // In the row of spaces the arrows go from one to the next.
  function stepInSpaces(event) {
    const row = event.target.closest?.(".desk-panel[data-kind='overview'] .desk-part-cells");
    if (!row || !["ArrowLeft", "ArrowRight"].includes(event.key) || event.target.tagName !== "BUTTON") return false;
    const items = [...row.querySelectorAll("button:not(:disabled)")];
    const step = elastosWords.along(event.key === "ArrowRight" ? 1 : -1);
    items[(items.indexOf(event.target) + step + items.length) % items.length]?.focus();
    return true;
  }

  // Overview: Delete closes what has the keyboard, a window or a Desktop. In the
  // room between them it is the window that is chosen. On anything else, and as
  // long as the key is held, it does nothing.
  function closesInOverview(event) {
    if (!["Delete", "Backspace"].includes(event.key) || event.metaKey || event.ctrlKey || event.altKey || event.shiftKey) return false;
    if (typingIn(event.target) || !root.querySelector(".desk-panel[data-kind='overview']")) return false;
    if (event.repeat) return true;
    const here = event.target.closest?.("button, [role='button']");
    const space = idAt(here).match(/^space(?:-close)?\.(.+)$/)?.[1];
    const tile = event.target.closest?.(".window.desk-tile") || (here ? null : root.querySelector(".window.desk-tile[data-chosen]"));
    if (space) root.querySelector(`[data-id="${CSS.escape(`space-close.${space}`)}"]`)?.click();
    else if (tile) press(`close.${tile.dataset.window}`);
    return true;
  }

  doc.addEventListener("keydown", (event) => {
    const now = scene();
    // A key that only chooses a word of an input method. 229: Safari says so
    // without isComposing.
    if (!now || event.isComposing || event.keyCode === 229) return;
    if (keepAhead(event)) {
      event.preventDefault();
      event.stopPropagation();
      return;
    }
    if (event.key === "F6" && !event.metaKey && !event.ctrlKey && !event.altKey && !now.moving) {
      if (moveArea(event.shiftKey ? -1 : 1)) event.preventDefault();
      return;
    }
    if (now.moving) return holdKey(event, now);
    if (openByArrow(event) || stepInSpaces(event) || closesInOverview(event)) {
      event.preventDefault();
      event.stopPropagation();
      return;
    }
    if (stepInPanel(event)) {
      event.preventDefault();
      return;
    }
    const field = event.target?.tagName === "INPUT" ? event.target : null;
    const key = keyOf(event, mac);
    if (field?.dataset.id && event.key === "Enter") {
      event.preventDefault();
      return void send(field);
    }
    if (field?.dataset.id?.startsWith("name.") && event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      return void did({ key: "escape" });
    }
    // An app in Home's panel lies over this desktop, and below what is open here.
    if (key === "escape" && panel?.over() && !somethingOpen()) {
      event.preventDefault();
      event.stopPropagation();
      return void panel.close();
    }
    // A Dock that is away stands there only as long as the keyboard is in it.
    if (key === "escape" && !somethingOpen() && event.target?.closest?.(".taskbar[data-tucked]") && moveArea(-1)) {
      event.preventDefault();
      event.stopPropagation();
      return;
    }
    if (!key || !now.keys.includes(key)) return;
    if (typingIn(event.target) && !IN_FIELD.has(key) && !(IN_LIST.has(key) && field?.dataset.id)) return;
    // Enter and Space press the button that has the keyboard, here as anywhere.
    if (["enter", "peek"].includes(key) && event.target?.closest?.("button, a[href], [role='button'], [role^='menuitem']")) return;
    if (["up", "down", "left", "right"].includes(key) && event.target?.closest?.("[role='radiogroup'], .taskbar")
      && !now.panels.some((panel) => ["search", "apps", "switcher"].includes(panel.kind))) return;
    // The bar has its own too, while nothing is open. The desktop wants them for its icons, and says so a moment too long.
    if (["up", "down", "left", "right"].includes(key) && event.target?.closest?.(".toolbar")
      && now.panels.every((panel) => panel.kind === "welcome")) return;
    event.preventDefault();
    event.stopPropagation();
    if (typing) typed(typing.input);
    pressKey(key);
  }, true);

  // While something is moved every key is about it. Tab goes on from there.
  function holdKey(event, now) {
    const key = event.key === "Tab" || event.code === "Space" ? "enter" : keyOf(event, mac);
    if (!now.keys.includes(key)) return;
    if (event.key !== "Tab") event.preventDefault();
    event.stopPropagation();
    did({ key });
  }

  doc.addEventListener("keyup", (event) => {
    if (event.key === "Alt" && scene()?.keys.includes("switch_done")) did({ key: "switch_done" });
  });

  // -- places ----------------------------------------------------------------

  const cancelHold = () => {
    view.clearTimeout(holding);
    holding = 0;
  };

  root.addEventListener("pointerdown", (event) => {
    quiet = false;
    const target = event.target;
    [before, here] = [here, { x: event.clientX, y: event.clientY }];
    finishWriting(target);
    const id = idAt(target);
    aimed = { id, behind: isBehind(id) };
    // Something is moved with the keys: any press keeps it where it is.
    if (scene()?.moving) did("away");
    const inPanel = target.closest(".desk-panel");
    const button = target.closest("[data-id]");
    if (!inPanel && somethingOpen() && !target.closest(".desk-rail, .toolbar, .taskbar, .phone-dock-handle, .desk-toast, .desk-tile")) {
      did("away");
      if (target.closest(".desk-panel-layer[data-modal]")) return;
    }
    if (event.button !== 0 || target.closest("input")) return;
    const frame = target.closest(".window");
    if (frame && !inPanel) {
      const window = asLeft(windowOf(frame.dataset.window));
      if (window?.tile) return void begin(event, frame, { what: "thing", id: `window.${window.id}` });
      if (window && !window.focused) did({ into: { id: window.id } });
      if (phone() && target.closest(".window-head") && !target.closest("button")) return void begin(event, target, { what: "swipe", from: "window" });
      if (!window?.moves || target.closest("button")) return;
      const handle = target.closest(".window-resize-handle");
      if (handle && window.placed !== "maximized") {
        begin(event, frame, { what: "size", id: window.id, edges: handle.dataset.resize, start: { ...window.place } });
      } else if (target.closest(".window-head")) {
        begin(event, frame, { what: "move", id: window.id, start: { ...window.place }, window });
      }
      return;
    }
    if (button?.dataset.drags === "true" || button?.classList.contains("desktop-shortcut")) {
      begin(event, button, { what: "thing", id: button.dataset.id });
    } else if (!button && !inPanel && target.closest(".desktop-workspace, .desktop-backdrop") && !phone()) {
      if (!somethingOpen()) did("away");
      // The icons have the keyboard after a press on the desktop.
      icons.focus({ preventScroll: true });
      begin(event, desktop, { what: "sweep", id: "" });
    } else if (phone() && target.closest(".desk-home, .phone-dock-handle")) {
      begin(event, target, { what: "swipe", from: target.closest(".desk-home") ? "home" : "dock",
        id: target.closest(".phone-home-app")?.dataset.id || "", tile: target.closest(".phone-home-app") });
    }
  });

  function begin(event, node, what) {
    drag = { ...what, node, pointer: event.pointerId, x: event.clientX, y: event.clientY, began: false, touch: event.pointerType !== "mouse" };
    cancelHold();
    if (drag.touch && (drag.what === "thing" || drag.what === "sweep" || (drag.what === "swipe" && drag.from === "home"))
      && !drag.id.startsWith("window.")) {
      // A held finger asks for the menu, as the right button does. It can go on
      // from there and take the thing along.
      const now = drag;
      const from = at(event);
      holding = view.setTimeout(() => {
        holding = 0;
        if (drag !== now || now.began) return;
        now.held = true;
        quiet = true;
        did({ menu: { id: now.id || null, x: Math.round(from.x), y: Math.round(from.y) } });
      }, HOLD_MS);
    }
  }

  // The finger that asked for the menu moves on: it takes the thing along.
  function goOn() {
    did("away");
    if (drag.what === "swipe") {
      did({ press: { id: "home.edit", with: { shift: false, more: false, touch: true, key: false } } });
      Object.assign(drag, { what: "thing", node: drag.tile });
    }
  }

  function start() {
    drag.began = true;
    cancelHold();
    quiet = true;
    try { drag.node.setPointerCapture?.(drag.pointer); } catch { /* The pointer is gone already. */ }
    if (drag.what === "move" || drag.what === "size") holds.set(drag.id, Infinity);
    if (drag.what === "move" && drag.window.placed !== "free") {
      // Pulled off its edge, a window has its own size again, under the pointer.
      const { place, free } = drag.window;
      const box = desktop.getBoundingClientRect();
      const share = clamp((drag.x - box.left - place.x) / place.w, 0.16, 0.84);
      drag.start = { ...free, x: drag.x - box.left - free.w * share, y: drag.y - box.top - clamp(drag.y - box.top - place.y, 14, 30) };
    }
    if (drag.what === "thing") {
      const box = drag.node.getBoundingClientRect();
      drag.grip = { x: drag.x - box.left, y: drag.y - box.top };
      const ghost = drag.node.cloneNode(true);
      ghost.className += " desk-ghost";
      ghost.removeAttribute("id");
      delete ghost.dataset.id;
      Object.assign(ghost.style, { width: `${box.width}px`, height: `${box.height}px`, transform: "", left: "0", top: "0" });
      for (const frame of ghost.querySelectorAll(FRAMES)) frame.remove();
      root.append(ghost);
      drag.ghost = ghost;
      drag.node.classList.add("drag-source");
    }
    if (drag.what === "sweep") {
      drag.box = doc.createElement("div");
      drag.box.className = "desktop-marquee";
      desktop.append(drag.box);
    }
    doc.body.classList.add("desk-dragging");
  }

  // The place of the scene under the pointer: a space, or a gap in the Dock.
  function dropAt(event) {
    const under = (selector) => {
      const node = doc.elementFromPoint(event.clientX, event.clientY)?.closest?.(selector);
      return node && root.contains(node) ? node : null;
    };
    const space = under("[data-id^='space.'], [data-id='space-add']");
    if (space) return { on: space.dataset.id, node: space };
    if (drag.id.startsWith("window.")) {
      // Between the spaces a window gets one of its own.
      const strip = under(".desk-panel[data-kind='overview']");
      if (!strip) return null;
      const spaces = [...strip.querySelectorAll("[data-id^='space.']:not([data-id='space.agent'])")];
      return { on: `spaces.${spaces.filter((node) => middle(node) < event.clientX).length}`, node: strip };
    }
    if (drag.id.startsWith("space.")) return null;
    const row = root.querySelector(".desk-dock-row");
    const box = root.querySelector(".taskbar").getBoundingClientRect();
    if (event.clientY >= box.top - 12 && event.clientX >= box.left - 12 && event.clientX <= box.right + 12) {
      const pins = [...row.querySelectorAll("[data-id^='dock.app.']")].filter((node) => node.dataset.id !== drag.id
        && node.dataset.id !== drag.id.replace(/^[a-z]+\./, "dock.app."));
      const before = pins.filter((node) => middle(node) < event.clientX).length;
      return { on: `dock.${before}`, node: root.querySelector(".taskbar"), gap: pins[before]?.closest(".taskbar-entry") || null,
        after: before > 0 && before === pins.length ? pins[before - 1].closest(".taskbar-entry") : null };
    }
    const page = under(".desk-home-page");
    if (page) {
      const tiles = [...page.querySelectorAll("[data-id^='tile.']")].filter((node) => node.dataset.id !== drag.id);
      const before = tiles.filter((node) => {
        const place = node.getBoundingClientRect();
        return place.bottom < event.clientY || (place.top <= event.clientY && place.left + place.width / 2 < event.clientX);
      });
      const pages = scene().home.pages.length;
      // At the right edge the tile goes to the next page, or opens one.
      const next = event.clientX > view.innerWidth - 24;
      const to = Number(page.dataset.page) + (next ? 1 : 0);
      return { on: `page.${Math.min(to, pages)}.${next ? 0 : before.length}`, node: page };
    }
    // Beside the desktop it is put nowhere, and stays where it was.
    if (!under(".desktop-workspace, .desktop, .desktop-backdrop, .window, .desk-panel-layer")) return null;
    return { on: null, node: null };
  }

  // The other icons of the Dock make room for the one that is held over it.
  function showGap(drop) {
    for (const node of root.querySelectorAll(".desk-dock-gap, .desk-dock-gap-after")) {
      if (node !== drop?.gap) node.classList.remove("desk-dock-gap");
      if (node !== drop?.after) node.classList.remove("desk-dock-gap-after");
    }
    drop?.gap?.classList.add("desk-dock-gap");
    drop?.after?.classList.add("desk-dock-gap-after");
  }

  // At the edge of a phone a tile waits for the next page.
  function turnPage(event) {
    const home = scene().home;
    const side = !home?.shown ? 0 : event.clientX > view.innerWidth - TURN_PX && home.page < home.pages.length - 1 ? 1
      : event.clientX < TURN_PX && home.page > 0 ? -1 : 0;
    if (side === 0) {
      view.clearTimeout(turning);
      turning = 0;
    } else turning ||= view.setTimeout(() => {
      turning = 0;
      if (drag?.began) did({ swipe: side > 0 ? "next" : "before" });
    }, TURN_MS);
  }

  doc.addEventListener("pointermove", (event) => {
    if (!drag || event.pointerId !== drag.pointer) return void over(event);
    const [dx, dy] = [event.clientX - drag.x, event.clientY - drag.y];
    if (!drag.began) {
      if (Math.hypot(dx, dy) < (drag.held ? 2 * START_PX : START_PX)) return;
      if (drag.held) {
        if (!drag.id || (drag.what === "swipe" && !drag.tile?.isConnected)) {
          drag = null;
          return;
        }
        goOn();
      }
      // A finger that moves over the desktop scrolls or swipes. Only a held one drags.
      if (drag.what === "swipe") return;
      if (phone() && drag.what === "thing" && !drag.held && !scene().home.editing && !drag.id.startsWith("window.")) {
        cancelHold();
        drag = null;
        return;
      }
      start();
    }
    event.preventDefault();
    const rules = scene().desk;
    if (drag.what === "move") {
      drag.rect = movedRect(drag.start, dx, dy, rules, area());
      show(drag.node, drag.rect);
      const pointer = at(event);
      drag.snap = Math.hypot(dx, dy) >= SNAP_AFTER_PX
        // The very edge of the screen lies outside of the desktop, and is meant all the same.
        ? rules.snaps.find((snap) => inside(snap.edge, clamp(pointer.x, 0, area().w), Math.max(pointer.y, 0))) || null : null;
      preview.hidden = !drag.snap;
      if (drag.snap) show(preview, drag.snap.to);
    } else if (drag.what === "size") {
      drag.rect = sizedRect(drag.start, drag.edges, dx, dy, rules, area());
      show(drag.node, drag.rect);
    } else if (drag.what === "thing") {
      drag.ghost.style.translate = `${event.clientX - drag.grip.x}px ${event.clientY - drag.grip.y}px`;
      const drop = dropAt(event);
      showGap(drop);
      turnPage(event);
      if (drag.over !== drop?.node) {
        drag.over?.classList.remove("desk-drop");
        drop?.node?.classList.add("desk-drop");
        drag.over = drop?.node || null;
      }
    } else if (drag.what === "sweep") {
      const box = desktop.getBoundingClientRect();
      const [x, y] = [Math.min(drag.x, event.clientX), Math.min(drag.y, event.clientY)];
      drag.rect = { x, y, w: Math.abs(dx), h: Math.abs(dy) };
      show(drag.box, { ...drag.rect, x: x - box.left, y: y - box.top });
      for (const icon of root.querySelectorAll(".desktop-shortcut")) icon.classList.toggle("selected", covers(drag.rect, icon));
    }
  }, { passive: false });

  const middle = (node) => {
    const place = node.getBoundingClientRect();
    return place.left + place.width / 2;
  };
  const covers = (rect, node) => {
    const box = node.getBoundingClientRect();
    return box.left < rect.x + rect.w && box.right > rect.x && box.top < rect.y + rect.h && box.bottom > rect.y;
  };

  function show(node, rect) {
    node.style.left = `${rect.x}px`;
    node.style.top = `${rect.y}px`;
    node.style.width = `${rect.w}px`;
    node.style.height = `${rect.h}px`;
  }

  function finish(event, dropped) {
    cancelHold();
    if (!drag || event.pointerId !== drag.pointer) return;
    const now = drag;
    drag = null;
    preview.hidden = true;
    doc.body.classList.remove("desk-dragging");
    now.ghost?.remove();
    now.box?.remove();
    now.over?.classList.remove("desk-drop");
    now.node.classList.remove("drag-source");
    showGap(null);
    view.clearTimeout(turning);
    turning = 0;
    if (now.held && !now.began) {
      // The menu is open. The press that ends here is none.
      view.setTimeout(() => { quiet = false; }, 0);
      return;
    }
    if (now.what === "swipe") {
      if (dropped) swiped(now, event);
      return;
    }
    if (!now.began) return;
    // The click that follows is the end of this. It may also not come at all.
    view.setTimeout(() => { quiet = false; }, 0);
    const release = (turn) => holds.set(now.id, turn);
    if (now.what === "move" || now.what === "size") {
      if (!dropped) release(0);
      else if (now.snap) release(did({ drop: { id: `window.${now.id}`, on: now.snap.id, x: 0, y: 0 } }));
      else {
        const place = round(now.rect);
        const turn = did({ place: { id: now.id, to: place } });
        letAt.set(now.id, { turn, place });
        release(turn);
      }
      painter.paint(scene());
      return;
    }
    if (now.what === "sweep") {
      const covered = [...root.querySelectorAll(".desktop-shortcut")].filter((icon) => covers(now.rect, icon));
      if (dropped) did({ sweep: { ids: covered.map((icon) => icon.dataset.id) } });
      return;
    }
    if (!dropped) return;
    drag = now;
    const drop = dropAt(event);
    drag = null;
    if (!drop) return;
    const place = at(event);
    if (now.id.startsWith("icon.") && drop.on === null) {
      // Until the scene knows, the icon lies where it was let go.
      now.node.style.left = `${place.x - now.grip.x}px`;
      now.node.style.top = `${place.y - now.grip.y}px`;
    }
    release(did({
      drop: { id: now.id, on: drop.on, x: Math.round(place.x - now.grip.x), y: Math.round(place.y - now.grip.y) },
    }));
  }

  function swiped(now, event) {
    if (now.touch) glides = view.performance.now() + GLIDE_MS;
    const [dx, dy] = [event.clientX - now.x, event.clientY - now.y];
    if (now.from === "dock" && dy < -START_PX) {
      quiet = true;
      return void did({ swipe: "dock" });
    }
    if (now.from === "window" && dy > SWIPE_PX) return void did({ swipe: "overview" });
    if (now.from === "home" && Math.abs(dx) > SWIPE_PX && Math.abs(dx) > Math.abs(dy)) {
      quiet = true;
      did({ swipe: dx < 0 ? "next" : "before" });
    }
    return undefined;
  }

  // After a quick swipe the browser takes the next tap for a hand that stops the
  // gliding, and gives no click for it. Here nothing glides, so the tap counts.
  let glides = 0;
  let stops = false;
  doc.addEventListener("pointerdown", (event) => {
    stops = event.pointerType === "touch" && view.performance.now() < glides;
  }, true);
  function tapWithoutClick(event) {
    if (!stops || Math.hypot(event.clientX - here.x, event.clientY - here.y) >= START_PX) return;
    stops = false;
    const node = event.target.closest?.("[data-id]");
    if (!node || !root.contains(node)) return;
    node.dispatchEvent(new view.PointerEvent("click", { bubbles: true, cancelable: true, detail: 1, pointerType: "touch" }));
    // Should the browser give one after all, it is the same tap.
    quiet = true;
    view.setTimeout(() => { quiet = false; }, CLICK_MS);
  }

  doc.addEventListener("pointerup", (event) => {
    const { held = false, began = false } = drag || {};
    finish(event, true);
    if (!held && !began) tapWithoutClick(event);
  });
  doc.addEventListener("pointercancel", (event) => finish(event, false));

  // The cell under the pointer is the chosen one. A list that moves under a
  // resting pointer changes nothing.
  function over(event) {
    if (event.pointerType !== "mouse" || (event.movementX === 0 && event.movementY === 0)) return;
    const node = event.target.closest?.(".desk-cell[role='option'], .toolbar-menu-title");
    const id = node ? idAt(node) : "";
    if (id === lastOver) return;
    lastOver = id;
    if (!id) return;
    if (id.startsWith("bar.menu.") && !scene()?.bar.menus.some((menu) => menu.on)) return;
    did({ over: { id: id.replace(/^window\./, "switch.") } });
  }

  // -- inside an app ---------------------------------------------------------

  // The page of an app gets its own presses. That the keyboard went there is
  // all that is seen of them.
  // The scene may not know yet what the person did last. An app that got the
  // keyboard before that comes forward only if it is still there afterwards.
  let wentInto = null;
  function cameInto(from = wentInto) {
    const now = doc.activeElement;
    // What was pressed in there can be gone already, and the keyboard with it.
    const frame = frameOf(now) || (!now || now === doc.body ? from : null);
    const entry = frame && contents.bySource(frame.contentWindow);
    wentInto = entry && behind() ? frame : null;
    if (!entry || wentInto) return;
    if (somethingOpen() && !scene().rails.some((rail) => rail.id === entry.id)) did("away");
    const window = windowOf(entry.id);
    if (window?.shown && !window.focused) tell([{ content: { id: entry.id, now: "focused" } }]);
  }
  view.addEventListener("blur", () => {
    if (scene()?.keys.includes("switch_done")) did({ key: "escape" });
    view.setTimeout(() => cameInto(), 0);
  });
  // An app without a page is a part of this one, and nothing blurs. A small app
  // and the buttons of a window are drawn here too: who walks there with Tab goes
  // to that window. What takes the keyboard by itself there brings nothing forward.
  // The key may be pressed inside an app, and `doc` keeps the keys of apps back.
  let walks = false;
  view.addEventListener("keydown", (event) => {
    walks = event.key === "Tab" && !event.defaultPrevented;
    if (walks) view.setTimeout(() => { walks = false; }, 0);
  });
  root.addEventListener("focusin", (event) => {
    const frame = frameOf(event.target);
    if (frame) return void view.setTimeout(() => cameInto(frame), 0);
    const window = walks && !somethingOpen() && !scene().moving && windowOf(event.target.closest?.(".window")?.dataset.window);
    if (window?.shown && !window.focused && !window.tile) tell([{ content: { id: window.id, now: "focused" } }]);
  });
  // A press somewhere else on the desktop: that is what the person wants now.
  doc.addEventListener("pointerdown", (event) => { if (!frameOf(event.target)) wentInto = null; }, true);

  return {
    // Whether an element stays where the person has it, for this scene.
    held(id) {
      const turn = holds.get(id);
      if (turn === undefined) return false;
      if ((scene()?.turn ?? 0) >= turn) {
        holds.delete(id);
        return false;
      }
      return true;
    },
    /** A scene was drawn: what was written for its field goes in. */
    shown(now) {
      for (const [id, there] of bringers(now)) {
        if (!there) came.delete(id);
        else if (!came.has(id)) came.set(id, brought.has(id) ? -Infinity : view.performance.now());
        if (there) brought.delete(id);
      }
      shownAhead(now);
      if (wentInto) cameInto();
    },
    dragging: () => Boolean(drag?.began),
    /** Everything that a hand holds is let go: the screen has another shape. */
    letGo() {
      if (drag) finish({ pointerId: drag.pointer }, false);
    },
    press,
    lastItem: () => last,
    // A key of Home that was pressed inside an app.
    key(name) {
      if (name === "next-area" || name === "previous-area") return moveArea(name === "next-area" ? 1 : -1);
      const key = Object.hasOwn(FROM_APPS, name) ? FROM_APPS[name] : "";
      return key !== "" && scene()?.keys.includes(key) && pressKey(key);
    },
    somethingOpen,
  };
}
