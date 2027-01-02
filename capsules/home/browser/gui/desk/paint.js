// Draws a scene of the desktop view (docs/HOME_DESK.md). It decides nothing:
// what is not in the scene is not there, and every word is set as text. A
// window keeps its element for as long as it is named, because the page of an
// app starts again when its frame is moved.

import "../words.js";
import { marked } from "../shell-search.js";
import { bindSheetHandle, SHEET_DRAG_DOWN, SHEET_DRAG_UP } from "../shell-sheet-handle.js?v=home-20261101d";
import { homeStartText } from "../shell-link-status.js?v=home-20261101d";
import { said, saidMenu } from "./words.js";
const RESIZES = ["n", "e", "s", "w", "ne", "nw", "se", "sw"];
const LEAVE_MS = 130;
// As long as this a new or changed window takes no press on its buttons, which
// was meant for what was there before.
const SETTLE_MS = 350;
// The panels that a phone shows as a sheet, and which way each of them goes.
const SHEETS = { search: SHEET_DRAG_UP, history: SHEET_DRAG_DOWN, status: SHEET_DRAG_DOWN };

// The menus of an app have words of the app beside those of Home.
export function deskLabel(id, label) {
  return id === "app-menu" || /^(?:bar\.)?menu\./.test(id) ? saidMenu(label) : said(label);
}

export function createPainter({ root, pictures, contents, noticeShown = () => () => {}, press = () => {}, accent = () => {}, held = () => false, doc = document, view = window, now = Date }) {
  const $ = (selector) => root.querySelector(selector);
  const parts = {
    bar: $(".toolbar"), brand: $(".toolbar-brand"), title: $(".toolbar-active-title"),
    menus: $(".toolbar-menubar"), items: $(".desk-bar-items"), desktop: $(".desktop"),
    icons: $(".desktop-shortcuts"), home: $(".desk-home"), rails: $(".desk-rails"), dock: $(".taskbar"),
    row: $(".desk-dock-row"), handle: $(".phone-dock-handle"), panels: $(".desk-panels"),
    toast: $(".desk-toast"), live: $(".desk-live"), reminder: $(".home-reminder"), line: $(".arrange-line"),
    note: $(".desktop-being-read"),
  };
  let windows = new Map();
  const names = new Map();
  let shown = null;
  let toastTimer = 0;
  let reminderTimer = 0;
  let picker = null;
  let endNotice = () => {};

  // A name of the scene can have spaces. An id in the page cannot.
  const idOf = (name) => {
    if (!names.has(name)) names.set(name, `desk-${names.size + 1}`);
    return names.get(name);
  };
  const el = (tag, className, text) => {
    const node = doc.createElement(tag);
    if (className) node.className = className;
    if (text !== undefined) node.textContent = text;
    return node;
  };
  const set = (node, name, value) => {
    if (value === null || value === undefined || value === false || value === "") {
      if (node.hasAttribute(name)) node.removeAttribute(name);
    } else {
      const text = value === true ? "true" : String(value);
      if (node.getAttribute(name) !== text) node.setAttribute(name, text);
    }
  };
  const write = (node, text) => {
    if (node.textContent !== text) node.textContent = text;
  };
  const mark = (node, id) => {
    node.dataset.id = id;
    node.id = idOf(id);
  };

  // Keeps the elements that stay, in the order of the list. `still` lists are
  // not put in order: their elements must not move.
  function reconcile(parent, list, key, make, update, still = false) {
    const have = new Map([...parent.children].map((node) => [node.dataset.key, node]));
    let before = null;
    for (const [at, item] of list.entries()) {
      const name = key(item, at);
      let node = have.get(name);
      have.delete(name);
      if (!node) {
        node = make(item);
        node.dataset.key = name;
        parent.append(node);
      }
      update(node, item, at);
      if (!still) {
        const next = before ? before.nextSibling : parent.firstChild;
        if (next !== node) parent.insertBefore(node, next);
      }
      before = node;
    }
    for (const node of have.values()) node.remove();
  }

  const coarse = () => view.matchMedia?.("(pointer: coarse)")?.matches === true;
  const calm = () => view.matchMedia?.("(prefers-reduced-motion: reduce)")?.matches === true;

  // -- words and buttons -----------------------------------------------------

  const clock = (date) => {
    const parts = new Intl.DateTimeFormat(elastosWords.locale(), {
      weekday: "short", day: "numeric", month: "short",
    }).formatToParts(date);
    const pick = (type) => parts.find((part) => part.type === type)?.value || "";
    const clean = (text) => text.replace(/\.$/, "");
    // "25" in English, "25." in German.
    const dot = parts[parts.findIndex((part) => part.type === "day") + 1]?.value.startsWith(".") ? "." : "";
    return {
      day: `${clean(pick("weekday"))} ${pick("day")}${dot} ${clean(pick("month"))}`.trim(),
      // The hour reads as the person's language writes it.
      time: new Intl.DateTimeFormat(elastosWords.locale(), { hour: "numeric", minute: "2-digit" }).format(date),
    };
  };

  function makeCell(cell) {
    if (cell.kind === "line") {
      const line = el("div", "desk-line");
      line.setAttribute("role", "separator");
      return line;
    }
    const still = cell.kind === "text" || cell.kind === "heading";
    const node = el(still ? "div" : "button", "desk-cell");
    if (!still) node.type = "button";
    const icon = el("span", "desk-cell-icon app-glyph");
    icon.setAttribute("aria-hidden", "true");
    const words = el("span", "desk-cell-words");
    words.append(el("span", "desk-cell-label"), el("span", "desk-cell-detail"));
    const minis = el("span", "desk-cell-minis");
    minis.setAttribute("aria-hidden", "true");
    node.append(icon, minis, words, el("span", "desk-cell-time"), el("kbd", "desk-cell-keys"),
      el("span", "desk-cell-badge"), el("span", "desk-cell-switch"));
    node.querySelector(".desk-cell-switch").setAttribute("aria-hidden", "true");
    return node;
  }

  const timeOf = (ms) => {
    const at = new now(ms);
    const today = new now().toDateString() === at.toDateString();
    // A weekday names one day only within the last week.
    const day = new now() - at < 6 * 86_400_000 ? { weekday: "short" } : { day: "numeric", month: "short" };
    return new Intl.DateTimeFormat(elastosWords.locale(), {
      ...(today ? {} : day), hour: "numeric", minute: "2-digit",
    }).format(at);
  };

  // The windows of a space, small, where they stand on the desktop.
  function paintMinis(holder, windows) {
    holder.hidden = false;
    const desk = parts.desktop.getBoundingClientRect();
    const [wide, high] = [Math.max(1, view.innerWidth - desk.left), Math.max(1, view.innerHeight - desk.top)];
    reconcile(holder, windows, (_mini, at) => `mini.${at}`, () => {
      const mini = el("span", "desk-mini");
      mini.append(el("span", "desk-mini-icon app-glyph"));
      return mini;
    }, (mini, { app, place: rect }) => {
      const part = (value, of) => `${Math.round(Math.max(0, Math.min(1, value / of)) * 100)}%`;
      mini.style.left = part(rect.x, wide); /* stays */
      mini.style.top = part(rect.y, high);
      mini.style.width = part(rect.w, wide);
      mini.style.height = part(rect.h, high);
      pictures.draw(mini.firstElementChild, { app });
    });
  }

  // The name of something that was found, with the letters that fit.
  function writeFound(node, text, wanted) {
    const pieces = wanted ? marked(text, wanted) : [];
    if (pieces.length < 2) return void write(node, text);
    if (node.dataset.found === `${wanted}\n${text}` && node.childElementCount > 0) return;
    node.dataset.found = `${wanted}\n${text}`;
    node.replaceChildren(...pieces.map((piece) => el(piece.fits ? "mark" : "span", "", piece.text)));
  }

  function paintCell(node, cell, { role = "", shape = "", chosen = "", wanted = "" } = {}) {
    if (cell.kind === "line") return;
    if (cell.id) mark(node, cell.id);
    node.dataset.kind = cell.kind;
    set(node, "data-main", cell.main);
    set(node, "data-danger", cell.danger);
    set(node, "data-drags", cell.drags);
    set(node, "data-on", cell.on);
    const icon = node.querySelector(".desk-cell-icon");
    icon.hidden = !cell.icon;
    if (cell.icon) pictures.draw(icon, cell.icon, cell.label);
    const minis = node.querySelector(".desk-cell-minis");
    if (shape === "spaces" && cell.id.startsWith("space.")) paintMinis(minis, cell.windows);
    else minis.hidden = true;
    const label = deskLabel(cell.id, cell.label);
    // A row that leads on says the words itself.
    const mine = wanted && !/^found\.(?:ask|more):/.test(cell.id) ? wanted : "";
    writeFound(node.querySelector(".desk-cell-label"), label, mine);
    const detail = node.querySelector(".desk-cell-detail");
    write(detail, said(cell.detail));
    detail.hidden = !cell.detail;
    const time = node.querySelector(".desk-cell-time");
    time.hidden = cell.at_ms === null;
    if (cell.at_ms !== null) write(time, timeOf(cell.at_ms));
    const keys = node.querySelector(".desk-cell-keys");
    write(keys, said(cell.keys));
    keys.hidden = !cell.keys;
    const badge = node.querySelector(".desk-cell-badge");
    write(badge, cell.badge);
    badge.hidden = !cell.badge;
    node.querySelector(".desk-cell-switch").hidden = cell.kind !== "switch";
    if (node.tagName !== "BUTTON") {
      if (cell.kind === "heading") {
        set(node, "role", "heading");
        set(node, "aria-level", 2);
      }
      return;
    }
    node.disabled = !cell.enabled;
    const kind = cell.kind === "switch" ? "switch" : cell.kind === "choice" ? "radio" : role;
    set(node, "role", kind);
    if (kind === "switch" || kind === "radio") node.setAttribute("aria-checked", String(cell.on));
    else if (kind === "option") node.setAttribute("aria-selected", String(cell.id === chosen));
    else set(node, "aria-pressed", role === "" && cell.on);
    // Coloured dots and small buttons have no words in sight.
    const bare = shape === "dots" || (shape === "line" && cell.icon && cell.id.startsWith("rail."));
    set(node, "aria-label", bare ? label : null);
    node.title = bare ? label : "";
    if (shape === "dots") {
      node.style.setProperty("--dot", cell.detail && cell.id.endsWith(".custom")
        ? cell.detail : `var(--el-accent-${cell.id.split(".").pop()}, currentColor)`);
      write(detail, "");
      detail.hidden = true;
    }
    if (role === "option") node.tabIndex = -1;
  }

  // -- the bar ---------------------------------------------------------------

  function paintBar(bar) {
    parts.bar.hidden = !bar.shown;
    mark(parts.brand, bar.home.id || "bar.home");
    parts.brand.setAttribute("aria-expanded", String(bar.home.on));
    write(parts.title, said(bar.title));
    reconcile(parts.menus, bar.menus, (menu) => menu.id, () => {
      const node = el("button", "toolbar-menu-title");
      node.type = "button";
      node.setAttribute("aria-haspopup", "menu");
      return node;
    }, (node, menu) => {
      mark(node, menu.id);
      write(node, deskLabel(menu.id, menu.label));
      node.setAttribute("aria-expanded", String(menu.on));
    });
    reconcile(parts.items, bar.items, (item) => item.id, (item) => {
      if (item.kind === "text") return el("span", "desk-bar-text");
      const node = el("button", item.kind === "clock" ? "toolbar-clock" : "toolbar-btn desk-bar-button");
      node.type = "button";
      if (item.kind === "clock") {
        node.append(el("span", "toolbar-clock-date"), " ", el("span", "toolbar-clock-time"));
      } else {
        const icon = el("span", "desk-bar-icon");
        icon.setAttribute("aria-hidden", "true");
        node.append(icon, el("span", "toolbar-inbox-count"));
      }
      return node;
    }, (node, item) => {
      mark(node, item.id);
      if (item.kind === "text") {
        node.setAttribute("role", "status");
        return write(node, item.label);
      }
      node.setAttribute("aria-expanded", String(item.on));
      if (item.kind === "clock") {
        node.setAttribute("aria-haspopup", "dialog");
        return tickClock(node, item);
      }
      pictures.draw(node.querySelector(".desk-bar-icon"), item.icon);
      const count = node.querySelector(".toolbar-inbox-count");
      write(count, item.badge);
      count.hidden = !item.badge;
      if (item.id === "bar.fullscreen") return paintFullScreen(node);
      const label = said(item.label);
      node.setAttribute("aria-label", item.detail ? `${label}. ${said(item.detail)}.` : label);
      node.title = item.keys ? `${label} (${said(item.keys)})` : label;
      return undefined;
    });
  }

  // The browser has the whole screen or gives it back by itself, also on Escape.
  function paintFullScreen(node) {
    const page = doc.documentElement;
    node.hidden = !(page.requestFullscreen || page.webkitRequestFullscreen);
    const on = Boolean(doc.fullscreenElement || doc.webkitFullscreenElement);
    const label = on ? say("home-gui.exit_full_screen") : say("home-gui.enter_full_screen");
    node.setAttribute("aria-pressed", String(on));
    node.setAttribute("aria-label", label);
    node.title = label;
  }

  function tickClock(node, item) {
    const { day, time } = clock(new now());
    write(node.querySelector(".toolbar-clock-date"), day);
    write(node.querySelector(".toolbar-clock-time"), time);
    node.setAttribute("aria-label", `${day} ${time}. ${said(item.label)}`);
  }

  // -- the desktop -----------------------------------------------------------

  function paintIcons(icons, note) {
    parts.note.hidden = !note;
    write(parts.note, said(note));
    let main = "";
    reconcile(parts.icons, icons, (icon) => icon.id, () => {
      const node = el("div", "desktop-shortcut");
      node.setAttribute("role", "option");
      node.tabIndex = -1;
      const picture = el("span", "desktop-shortcut-icon app-glyph");
      picture.setAttribute("aria-hidden", "true");
      node.append(picture, el("span", "desktop-shortcut-title"));
      return node;
    }, (node, icon) => {
      mark(node, icon.id);
      if (!held(icon.id)) {
        node.style.left = `${icon.x}px`;
        node.style.top = `${icon.y}px`;
      }
      node.classList.toggle("selected", icon.selected);
      node.setAttribute("aria-selected", String(icon.selected));
      node.title = say("home-gui.label_double_click_or_press_enter_to_open", { label: icon.label });
      if (icon.selected) main = node.id;
      pictures.draw(node.querySelector(".desktop-shortcut-icon"), icon.icon);
      const title = node.querySelector(".desktop-shortcut-title");
      const field = title.querySelector("input");
      node.classList.toggle("editing", icon.editing);
      if (icon.editing && !field) {
        const input = el("input", "desktop-shortcut-rename");
        input.type = "text";
        input.maxLength = 48;
        input.spellcheck = false;
        input.value = icon.label;
        input.setAttribute("aria-label", say("home-gui.name"));
        mark(input, `name.${icon.id.slice("icon.".length)}`);
        title.replaceChildren(input);
      } else if (!icon.editing) {
        if (field) title.replaceChildren();
        write(title, icon.label);
      }
    });
    set(parts.icons, "aria-activedescendant", main);
  }

  function makeWindow() {
    const node = el("section", "window");
    node.setAttribute("role", "dialog");
    node.setAttribute("aria-modal", "false");
    node.tabIndex = -1;
    const head = el("div", "window-head");
    const lights = el("div", "window-traffic-lights");
    for (const [what, label, picture] of [["close", say("home-gui.close"), "close"], ["away", say("home-gui.put_away"), "minimize"],
      ["grow", say("home-gui.full_screen"), "scale"]]) {
      const button = el("button", "window-action-btn");
      button.type = "button";
      button.dataset.action = { close: "close", away: "minimize", grow: "maximize" }[what];
      button.setAttribute("aria-label", label);
      const image = el("img");
      image.src = `/apps/home/gui/${picture}.svg`;
      image.alt = "";
      image.draggable = false;
      button.append(image);
      button.dataset.what = what;
      lights.append(button);
    }
    const middle = el("div", "window-head-draggable");
    const icon = el("span", "window-head-icon");
    icon.setAttribute("aria-hidden", "true");
    middle.append(icon, el("span", "window-head-title"));
    const balance = el("div", "window-head-balance");
    balance.setAttribute("aria-hidden", "true");
    head.append(lights, middle, balance);
    // Until the app is there, its icon says which one is coming. A window with a
    // sidebar has no name in its head.
    const coming = el("span", "window-opening-mark");
    coming.setAttribute("aria-hidden", "true");
    node.append(head, coming);
    for (const edge of RESIZES) {
      const handle = el("div", `window-resize-handle window-resize-handle-${edge}`);
      handle.dataset.resize = edge;
      handle.setAttribute("aria-hidden", "true");
      node.append(handle);
    }
    return node;
  }

  function paintWindows(scene) {
    // A window belongs to its app. A view that was started again calls the same
    // one by another name, and maybe another one by this name.
    const before = windows;
    windows = new Map();
    for (const window of scene.windows) {
      const node = contents.body(window.id)?.parentElement;
      if (node && !node.dataset.rail) windows.set(window.id, node);
    }
    const stay = new Set(windows.values());
    for (const node of before.values()) {
      if (!stay.has(node)) node.remove();
    }
    const overview = scene.panels.find((panel) => panel.kind === "overview");
    for (const [at, window] of scene.windows.entries()) {
      let node = windows.get(window.id);
      if (!node) {
        node = makeWindow();
        windows.set(window.id, node);
        parts.desktop.append(node);
        if (!calm()) node.classList.add("window-enter");
      }
      mark(node, window.id);
      for (const button of node.querySelectorAll(":scope > .window-head [data-what]")) {
        mark(button, `${button.dataset.what}.${window.id}`);
      }
      node.dataset.window = window.id;
      node.dataset.target = window.app;
      // A second quick press was meant for what stood here before.
      if (node.dataset.placed !== window.placed) node.dataset.settles = String(view.performance.now() + SETTLE_MS);
      node.dataset.placed = window.placed;
      // The page of an app is asked for once and stays in its window.
      const body = contents.body(window.id);
      if (body && body.parentElement !== node) {
        if (body.isConnected && node.moveBefore) node.moveBefore(body, node.children[1]);
        else contents.moves(window.id, () => node.insertBefore(body, node.children[1]));
      }
      node.style.zIndex = String(100 + at);
      node.classList.toggle("window-active", window.focused);
      const chrome = contents.drawn(window.id) ? "standard" : window.chrome;
      node.classList.toggle("window-chrome-unified-sidebar", chrome === "sidebar");
      node.classList.toggle("window-chrome-continuous", chrome === "joined");
      node.classList.toggle("hidden", !window.shown);
      node.dataset.spaceVisible = String(window.shown);
      node.inert = !window.shown;
      node.setAttribute("aria-hidden", String(!window.shown));
      node.setAttribute("aria-label", window.title);
      write(node.querySelector(".window-head-title"), window.title);
      pictures.draw(node.querySelector(".window-head-icon"), { app: window.app });
      pictures.draw(node.querySelector(":scope > .window-opening-mark"), { app: window.app });
      set(node, "data-moves", window.moves);
      if (!held(window.id)) place(node, window.place);
      if (window.tile) {
        const scale = Math.min(window.tile.w / window.place.w, window.tile.h / window.place.h);
        node.style.setProperty("--desk-scale", String(scale));
        node.style.transform = `translate(${window.tile.x - window.place.x}px, ${window.tile.y - window.place.y}px) scale(${scale})`;
      } else {
        node.style.transform = "";
      }
      node.classList.toggle("desk-tile", window.tile !== null);
      set(node, "data-chosen", window.tile !== null && overview?.chosen === window.id);
      const [close, away, grow] = ["close", "minimize", "maximize"].map((what) => node.querySelector(`[data-action='${what}']`));
      close.disabled = window.closing === "waiting";
      name(close, window.closing === "again" ? say("home-gui.close_again") : say("home-gui.close"),
        window.closing === "again" ? say("home-gui.runtime_cleanup_is_pending_activate_to_retry") : "");
      const full = window.placed === "full_screen";
      name(away, full ? say("home-gui.back_to_desktop") : say("home-gui.put_away"));
      name(grow, full ? say("home-gui.exit_fullscreen") : say("home-gui.full_screen"));
      paintNote(node, window.note, window.closing === "waiting" ? say("home-gui.closing") : "");
    }
  }

  const name = (button, label, title = "") => {
    button.setAttribute("aria-label", label);
    button.title = title || label;
  };

  function place(node, rect) {
    // A phone gives every window the whole screen, except side by side.
    for (const side of ["x", "y", "w", "h"]) node.style.setProperty(`--desk-${side}`, `${rect[side]}px`);
    node.style.left = `${rect.x}px`;
    node.style.top = `${rect.y}px`;
    node.style.width = `${rect.w}px`;
    node.style.height = `${rect.h}px`;
  }

  // Words instead of the app: it did not start, or it is still closing.
  function paintNote(node, note, waiting) {
    let area = node.querySelector(":scope > .desk-note");
    if (!note && !waiting) return void area?.remove();
    if (!area) {
      area = el("div", "desk-note");
      area.setAttribute("role", "status");
      area.append(el("h3"), el("p"), el("div", "desk-note-act"));
      node.append(area);
    }
    write(area.querySelector("h3"), note ? said(note.title) : waiting);
    write(area.querySelector("p"), note ? said(note.text) : "");
    const act = area.querySelector(".desk-note-act");
    reconcile(act, note?.again ? [note.again] : [], (cell) => cell.id, makeCell, (cell, item) => paintCell(cell, item));
    return undefined;
  }

  // -- beside the windows ----------------------------------------------------

  function paintRails(rails) {
    reconcile(parts.rails, rails, (rail) => rail.id, (rail) => {
      const node = el("aside", "desk-rail");
      node.tabIndex = -1;
      const head = el("div", "desk-rail-head");
      head.append(el("h2"), el("div", "desk-rail-buttons"));
      node.append(head);
      node.dataset.rail = rail.id;
      return node;
    }, (node, rail) => {
      mark(node, rail.id);
      node.dataset.kind = rail.kind;
      node.dataset.shown = String(rail.shown);
      node.dataset.spaceVisible = String(rail.shown);
      node.inert = !rail.shown;
      node.setAttribute("aria-hidden", String(!rail.shown));
      node.setAttribute("aria-label", said(rail.title));
      write(node.querySelector("h2"), said(rail.title));
      const body = contents.body(rail.id);
      if (body && body.parentElement !== node) contents.moves(rail.id, () => node.append(body));
      // The Wallet that Home draws has its other buttons on its own screen.
      const buttons = contents.drawn(rail.id)
        ? rail.buttons.filter((cell) => !/^rail\.wallet\.(activity|settings|privacy)$/.test(cell.id)) : rail.buttons;
      reconcile(node.querySelector(".desk-rail-buttons"), buttons, (cell) => cell.id, makeCell,
        (cell, item) => paintCell(cell, item, { shape: "line" }));
      paintNote(node, rail.note, "");
    }, true);
  }

  // -- the Dock --------------------------------------------------------------

  function paintDock(dock) {
    parts.dock.hidden = !dock.shown;
    doc.body.dataset.deskDock = dock.tucked ? "tucked" : "up";
    set(parts.dock, "data-tucked", dock.tucked);
    // A pointer finds the Dock at the edge. A finger needs something to press.
    parts.handle.hidden = !dock.tucked || (shown?.home === null && !coarse());
    reconcile(parts.row, dock.items, (item) => item.id, () => {
      const node = el("div", "taskbar-entry");
      const button = el("button", "taskbar-item");
      button.type = "button";
      const lift = el("span", "taskbar-icon");
      const icon = el("span", "taskbar-item-icon");
      icon.setAttribute("aria-hidden", "true");
      lift.append(icon);
      const dot = el("span", "active-taskbar-indicator");
      dot.setAttribute("aria-hidden", "true");
      // The button's own label says the name and the open windows.
      const title = el("span", "taskbar-item-name");
      title.setAttribute("aria-hidden", "true");
      button.append(lift, title, dot);
      lift.addEventListener("animationend", () => button.classList.remove("launching"));
      const count = el("button", "taskbar-window-count");
      count.type = "button";
      count.append(el("span", "taskbar-window-count-chip"));
      node.append(button, count);
      return node;
    }, (node, item) => {
      const button = node.querySelector(".taskbar-item");
      mark(button, item.id);
      set(button, "data-target", item.id.startsWith("dock.app.") ? item.id.slice("dock.app.".length) : "");
      set(node, "data-gap", item.gap);
      set(button, "data-drags", item.drags);
      button.classList.toggle("open", item.open > 0);
      button.classList.toggle("active", item.active);
      // An app that starts says so at once, before its window has something to show.
      if (button.dataset.open === "false" && item.open > 0) button.classList.add("launching");
      button.dataset.open = String(item.open > 0);
      button.dataset.active = String(item.active);
      const title = said(item.label);
      write(button.querySelector(".taskbar-item-name"), title);
      button.dataset.label = title;
      button.setAttribute("aria-label", said(item.says));
      pictures.draw(button.querySelector(".taskbar-item-icon"), item.icon);
      let badge = button.querySelector(".taskbar-notification-badge");
      if (!item.badge) badge?.remove();
      else {
        if (!badge) button.append(badge = el("span", "taskbar-notification-badge"));
        write(badge, item.badge);
      }
      const count = node.querySelector(".taskbar-window-count");
      count.hidden = item.open < 2;
      if (item.open > 1) {
        mark(count, item.id.replace("dock.app.", "dock.count."));
        write(count.firstElementChild, String(item.open));
        count.setAttribute("aria-label", `${title}: ${say("home-gui.windows_windows", { windows: item.open })}`);
      }
    });
  }

  // -- a phone ---------------------------------------------------------------

  function paintHome(home) {
    parts.home.hidden = !home?.shown;
    if (!home) return parts.home.replaceChildren();
    if (!parts.home.firstChild) {
      const done = el("button", "desk-home-done", say("home-gui.done"));
      done.type = "button";
      mark(done, "home.done");
      parts.home.append(el("div", "desk-home-pages"), el("div", "desk-home-dots"), done);
    }
    const [pages, dots, done] = parts.home.children;
    done.hidden = !home.editing;
    set(parts.home, "data-editing", home.editing);
    pages.style.setProperty("--columns", String(home.columns));
    pages.style.setProperty("--rows", String(home.rows));
    pages.style.transform = `translateX(${-100 * home.page}%)`;
    reconcile(pages, home.pages, (_page, at) => `page.${at}`, () => el("div", "desk-home-page"), (node, page, at) => {
      node.dataset.page = String(at);
      node.inert = at !== home.page;
      reconcile(node, page, (tile) => tile.id, () => {
        const tile = el("button", "phone-home-app");
        tile.type = "button";
        const icon = el("span", "app-glyph phone-home-icon");
        icon.setAttribute("aria-hidden", "true");
        tile.append(icon, el("span", "phone-home-title"));
        return tile;
      }, (tile, item) => {
        mark(tile, item.id);
        set(tile, "data-drags", home.editing);
        pictures.draw(tile.querySelector(".phone-home-icon"), item.icon);
        write(tile.querySelector(".phone-home-title"), item.label);
      });
    });
    reconcile(dots, home.pages.length > 1 ? home.pages : [], (_page, at) => `dot.${at}`, () => {
      const dot = el("button", "desk-home-dot");
      dot.type = "button";
      return dot;
    }, (dot, _page, at) => {
      mark(dot, `page.${at}`);
      dot.setAttribute("aria-label", say("home-gui.page_at_of_count", { at: at + 1, count: home.pages.length }));
      set(dot, "aria-current", at === home.page ? "page" : null);
    });
    return undefined;
  }

  // -- what is open over the desktop -----------------------------------------

  const ROLES = { menu: "menu", switcher: "listbox" };
  const CELL_ROLES = { menu: "menuitem", apps: "option", search: "option", switcher: "option" };

  function paintPanels(panels) {
    // The ones that are gone fade out by themselves and take no press.
    const names = new Set(panels.map((panel) => panel.id));
    for (const node of [...parts.panels.children]) {
      if (names.has(node.dataset.key) || node.dataset.leaving) continue;
      node.dataset.leaving = "true";
      node.dataset.key = "";
      node.inert = true;
      // The same panel can be asked for again meanwhile. Its names are free then.
      for (const part of node.querySelectorAll("[id], [data-id]")) {
        part.removeAttribute("id");
        delete part.dataset.id;
      }
      node.classList.add("desk-leaving");
      if (calm()) node.remove();
      else view.setTimeout(() => node.remove(), LEAVE_MS);
    }
    for (const [at, panel] of panels.entries()) {
      let node = [...parts.panels.children].find((child) => child.dataset.key === panel.id);
      if (!node) {
        node = el("div", "desk-panel-layer");
        node.dataset.key = panel.id;
        const card = el("section", "desk-panel");
        card.tabIndex = -1;
        card.append(el("h2", "desk-panel-title"), el("div", "desk-panel-field"), el("div", "desk-panel-parts"));
        if (panel.kind === "card" || panel.kind === "peek") card.append(closeButton());
        if (panel.kind === "history") card.prepend(linkNote());
        if (SHEETS[panel.kind]) card.append(sheetHandle(card, panel.kind));
        node.append(card);
        parts.panels.append(node);
      }
      paintPanel(node, panel, at);
    }
  }

  function closeButton() {
    const button = el("button", "desk-panel-close");
    button.type = "button";
    name(button, say("home-gui.close"));
    mark(button, "panel.close");
    const cross = el("span");
    pictures.draw(cross, { named: "close" });
    button.append(cross);
    return button;
  }

  // On a phone a sheet goes where it came from: by a drag or a tap.
  function sheetHandle(card, kind) {
    const handle = el("button", "sheet-handle desk-sheet-handle");
    handle.type = "button";
    handle.id = `desk-sheet-${kind}`;
    handle.setAttribute("aria-label", say("home-gui.close"));
    bindSheetHandle(handle, { sheet: card, direction: SHEETS[kind], close: () => press("panel.close"), tapCloses: true });
    return handle;
  }

  // What to do while Home does not answer. It is seen only then (style.css).
  function linkNote() {
    const note = el("div", "notification-center-link");
    const start = el("p", "notification-center-link-detail", homeStartText(doc));
    start.id = "notification-center-link-start";
    note.append(el("p", "notification-center-link-title", say("home-gui.reconnecting_to_your_home")),
      el("p", "notification-center-link-detail", say("home-gui.what_you_see_may_be_out_of_date_until_it")), start);
    return note;
  }

  function paintPanel(layer, panel, at) {
    const card = layer.firstElementChild;
    layer.dataset.kind = panel.kind;
    layer.style.zIndex = String(10 + at);
    set(layer, "data-modal", panel.modal);
    card.dataset.kind = panel.kind;
    card.dataset.panel = panel.id;
    card.id = idOf(`panel:${panel.id}`);
    const role = ROLES[panel.kind] || "dialog";
    set(card, "role", role);
    set(card, "aria-modal", role === "dialog" ? String(panel.modal) : null);
    const label = deskLabel(panel.id, panel.label);
    card.setAttribute("aria-label", label);
    const title = card.querySelector(".desk-panel-title");
    write(title, label);
    title.hidden = ["menu", "search", "switcher", "overview", "history", "peek"].includes(panel.kind);
    paintField(card.querySelector(".desk-panel-field"), panel);
    const list = panel.field && ["apps", "search"].includes(panel.kind);
    const body = card.querySelector(".desk-panel-parts");
    set(body, "role", list ? "listbox" : null);
    set(body, "aria-label", list ? label : null);
    body.id = idOf(`parts:${panel.id}`);
    reconcile(body, panel.parts, (part, index) => `${index}.${part.shape}.${part.label}`, (part) => {
      const node = el("div", "desk-part");
      node.append(el("h3", "desk-part-label"), el("div", "desk-part-cells"));
      if (part.shape === "calendar") node.lastChild.className = "desk-calendar";
      return node;
    }, (node, part) => {
      node.dataset.shape = part.shape;
      const label = node.firstElementChild;
      write(label, said(part.label));
      label.hidden = !part.label;
      const cells = node.lastElementChild;
      if (part.shape === "calendar") return paintCalendar(cells);
      const choice = part.shape === "segments" || part.shape === "dots";
      set(cells, "role", choice ? "radiogroup" : null);
      set(cells, "aria-label", choice ? said(part.label) : null);
      const cellRole = part.shape === "line" && panel.kind !== "switcher" ? "" : CELL_ROLES[panel.kind] || "";
      reconcile(cells, part.cells, (cell, index) => cell.id || `${cell.kind}.${index}`, makeCell,
        (cell, item) => paintCell(cell, item, {
          role: cellRole, shape: part.shape, chosen: panel.chosen, wanted: panel.kind === "search" ? panel.field?.text.trim() : "",
        }));
      return undefined;
    });
    anchor(card, panel);
    const chosen = panel.chosen && find(panel.chosen);
    if (chosen && card.contains(chosen) && card.dataset.chosen !== panel.chosen) {
      chosen.scrollIntoView?.({ block: "nearest" });
    }
    card.dataset.chosen = panel.chosen || "";
  }

  function paintField(holder, panel) {
    const field = panel.field;
    holder.hidden = !field;
    if (!field) {
      picker?.destroy();
      picker = null;
      return holder.replaceChildren();
    }
    let input = holder.querySelector("input");
    if (input?.dataset.id !== field.id) {
      input = el("input");
      input.type = field.id === "status.accent-hex" ? "text" : "search";
      input.autocomplete = "off";
      input.spellcheck = false;
      input.maxLength = 200;
      input.value = field.text;
      mark(input, field.id);
      holder.replaceChildren(input);
      if (field.id === "status.accent-hex") paintPicker(holder, field.text);
    } else if (doc.activeElement !== input && input.value !== field.text) {
      // What a person writes is never replaced under their hands.
      input.value = field.text;
      picker?.setHex(field.text);
    }
    input.placeholder = said(field.label);
    input.setAttribute("aria-label", said(field.label));
    const list = ["apps", "search"].includes(panel.kind);
    set(input, "role", list ? "combobox" : null);
    set(input, "aria-controls", list ? idOf(`parts:${panel.id}`) : null);
    set(input, "aria-expanded", list ? String(panel.parts.length > 0) : null);
    set(input, "aria-activedescendant", list && panel.chosen ? idOf(panel.chosen) : null);
    return undefined;
  }

  // The colour itself, beside the field with its six digits.
  function paintPicker(holder, hex) {
    picker?.destroy();
    const place = el("div", "desk-accent-picker");
    holder.prepend(place);
    picker = view.elastosAccentPicker?.mount(place, { getHex: () => hex, onChange: accent }) || null;
  }

  function paintCalendar(node) {
    const at = new now();
    const day = `${at.toDateString()} ${elastosWords.locale()}`;
    let [date, time, month] = node.children;
    if (!date) {
      date = el("div", "nc-cal-date");
      time = el("div", "nc-cal-time");
      month = el("div", "nc-cal-days");
      month.setAttribute("role", "grid");
      node.replaceChildren(date, time, month);
    }
    write(time, new Intl.DateTimeFormat(elastosWords.locale(), { hour: "numeric", minute: "2-digit" }).format(at));
    if (node.dataset.day === day) return;
    node.dataset.day = day;
    write(date, new Intl.DateTimeFormat(elastosWords.locale(), { weekday: "long", day: "numeric", month: "long" }).format(at));
    const first = new now(at.getFullYear(), at.getMonth(), 1);
    const count = new now(at.getFullYear(), at.getMonth() + 1, 0).getDate();
    // The week begins on Monday. Its names come from the person's language.
    const weekday = (width, index) => new Intl.DateTimeFormat(elastosWords.locale(), { weekday: width }).format(new now(2024, 0, 1 + index));
    const rows = [];
    const add = (cell, role) => {
      if (rows.length === 0 || rows.at(-1).childElementCount === 7) {
        rows.push(el("div", "nc-cal-row"));
        rows.at(-1).setAttribute("role", "row");
      }
      cell.setAttribute("role", role);
      rows.at(-1).append(cell);
    };
    for (let index = 0; index < 7; index += 1) {
      const cell = el("span", "nc-cal-weekday", weekday("narrow", index));
      cell.setAttribute("aria-label", weekday("long", index));
      add(cell, "columnheader");
    }
    for (let gap = (first.getDay() + 6) % 7; gap > 0; gap -= 1) add(el("span", "nc-cal-day is-empty"), "gridcell");
    for (let date = 1; date <= count; date += 1) {
      const cell = el("span", `nc-cal-day${date === at.getDate() ? " is-today" : ""}`, String(date));
      if (date === at.getDate()) cell.setAttribute("aria-current", "date");
      add(cell, "gridcell");
    }
    month.setAttribute("aria-label", new Intl.DateTimeFormat(elastosWords.locale(), { month: "long", year: "numeric" }).format(at));
    month.replaceChildren(...rows);
  }

  // A menu stands beside its element or its point, and inside the screen.
  function anchor(card, panel) {
    if (!["menu", "history", "status", "apps"].includes(panel.kind)) return;
    if (shown.home !== null && panel.kind !== "apps") {
      // On a phone everything comes from the lower edge.
      card.style.left = "";
      card.style.top = "";
      return;
    }
    const near = panel.near ? find(panel.near) : null;
    const box = near?.getBoundingClientRect?.();
    const desk = parts.desktop.getBoundingClientRect();
    const size = card.getBoundingClientRect();
    const wide = view.innerWidth;
    // A keyboard of glass takes the lower part of the screen, on a tablet too.
    const high = view.innerHeight - (parseFloat(doc.documentElement.style.getPropertyValue("--home-keyboard-inset")) || 0);
    let x = 8;
    let y = 40;
    if (panel.at) {
      x = desk.left + panel.at.x;
      y = desk.top + panel.at.y;
      if (y + size.height > high - 8) y -= size.height;
    } else if (box) {
      x = box.left;
      // Below the bar, and with a little room to it.
      y = Math.max(box.bottom + 6, desk.top - 6);
      if (panel.kind !== "menu") x = box.right - size.width;
      if (y + size.height > high - 8) y = box.top - size.height - 8;
    }
    if (panel.kind === "apps") x = (wide - size.width) / 2;
    card.style.left = `${Math.round(Math.max(8, Math.min(x, wide - size.width - 8)))}px`;
    card.style.top = `${Math.round(Math.max(8, Math.min(y, high - size.height - 8)))}px`;
  }

  // -- a notice --------------------------------------------------------------

  function paintToast(toast, passed) {
    const known = parts.toast.dataset.toast || "";
    parts.toast.hidden = !toast;
    if ((toast?.id || "") === known) return;
    view.clearTimeout(toastTimer);
    endNotice();
    endNotice = () => {};
    if (!toast) {
      delete parts.toast.dataset.toast;
      return void parts.toast.replaceChildren();
    }
    parts.toast.dataset.toast = toast.id;
    const words = el("div", "desk-toast-words");
    words.append(el("strong", "", said(toast.title)), el("p", "", said(toast.text)));
    const button = makeCell(toast.button);
    paintCell(button, toast.button);
    const close = el("button", "desk-toast-close");
    close.type = "button";
    close.setAttribute("aria-label", say("home-gui.close"));
    mark(close, toast.close);
    const cross = el("span");
    pictures.draw(cross, { named: "close" });
    close.append(cross);
    parts.toast.replaceChildren(words, button, close);
    endNotice = noticeShown(parts.toast, toast);
    // It goes by itself, but not while somebody reads or answers it.
    const wait = () => {
      toastTimer = view.setTimeout(() => {
        if (parts.toast.matches(":hover, :focus-within")) wait();
        else passed(toast.id);
      }, toast.for_ms);
    };
    wait();
  }

  // Home's own reminder has a place in the bar, and on a phone a line below it,
  // so that it lies over no icon and over no button of an app.
  function paintReminder(reminder, passed) {
    if (parts.reminder.hidden === !reminder) return;
    view.clearTimeout(reminderTimer);
    parts.reminder.hidden = !reminder;
    if (!reminder) {
      delete doc.body.dataset.homeReminder;
      return void doc.body.style.removeProperty("--home-reminder-h");
    }
    const [title, body, button, close] = parts.reminder.children;
    write(title, said(reminder.title));
    write(body, said(reminder.text));
    // In a narrow window the button alone says what it is about.
    write(button.firstElementChild, said(reminder.button.label));
    write(button.lastElementChild, said(reminder.title));
    button.title = said(reminder.title);
    mark(button, reminder.button.id);
    mark(close, reminder.close);
    doc.body.dataset.homeReminder = "shown";
    // On a phone the screen below begins where the reminder ends (style.css).
    doc.body.style.setProperty("--home-reminder-h", `${parts.reminder.offsetHeight}px`);
    const wait = () => {
      reminderTimer = view.setTimeout(() => {
        if (parts.reminder.matches(":hover, :focus-within")) wait();
        else passed(reminder.id);
      }, reminder.for_ms);
    };
    wait();
  }

  // What the arrow keys move now, with the words for where it is.
  function paintMoving(moving) {
    parts.line.hidden = !moving;
    write(parts.line, moving ? said(moving.text) : "");
    const node = moving && find(moving.id);
    for (const other of root.querySelectorAll(".arrange-held")) if (other !== node) other.classList.remove("arrange-held");
    node?.classList.add("arrange-held");
  }

  // -- everything ------------------------------------------------------------

  function find(id) {
    return names.has(id) ? doc.getElementById(names.get(id)) : null;
  }

  function moveKeyboard(id, { last = false } = {}) {
    if (id === "panel") {
      const card = parts.panels.querySelector(":scope > :not([data-leaving]):last-child > .desk-panel");
      const items = [...card?.querySelectorAll("button:not(:disabled):not([tabindex='-1']):not(.desk-panel-close, .sheet-handle), input") || []]
        .filter((node) => node.getClientRects().length > 0);
      // Lists that are gone through by the arrow keys have the keyboard as a whole.
      const whole = ["apps", "overview"].includes(card?.dataset.kind);
      return void ((whole ? null : items.at(last ? -1 : 0)) || card)?.focus({ preventScroll: true });
    }
    const content = contents.get(id);
    // Something that is moved with the arrow keys has them itself, not its app.
    if (content?.frame && !shown.moving) {
      // The page of the app, so that a person writes where they look.
      return void content.frame.focus({ preventScroll: true });
    }
    const node = find(id);
    node?.focus({ preventScroll: true });
    if (node?.tagName === "INPUT") node.select();
    return undefined;
  }

  // The keyboard has still to go where the scene wants it.
  let owes = false;
  return {
    find,
    scene: () => shown,
    /** `newer`: the person has done something since then that this scene does
        not know of. It moves no keyboard; the scene that knows it does. */
    paint(scene, { passed = () => {}, last = false, newer = false } = {}) {
      const before = shown;
      shown = scene;
      const body = doc.body;
      body.dataset.space = scene.space.kind;
      body.dataset.deskOpen = scene.panels.map((panel) => panel.kind).join(" ");
      if (before && before.space.id !== scene.space.id && !calm()) {
        const side = scene.space.at >= before.space.at ? "next" : "before";
        parts.desktop.dataset.slide = "";
        void parts.desktop.offsetWidth;
        parts.desktop.dataset.slide = side;
      }
      contents.sync(scene);
      paintBar(scene.bar);
      paintIcons(scene.icons, scene.icons_note);
      paintWindows(scene);
      paintRails(scene.rails);
      paintHome(scene.home);
      paintDock(scene.dock);
      paintPanels(scene.panels);
      paintToast(scene.toast, passed);
      paintReminder(scene.reminder, passed);
      paintMoving(scene.moving);
      if (before?.say !== scene.say) write(parts.live, said(scene.say));
      owes ||= scene.focus !== before?.focus || scene.focus_turn !== before?.focus_turn;
      if (owes && !newer) {
        owes = false;
        if (scene.focus) moveKeyboard(scene.focus, { last });
      }
    },
    /** The page of an app is there now. It has the keyboard when its window was
        meant to have it, and the person has not gone on somewhere else. */
    keyboardInto(id) {
      const active = doc.activeElement;
      const waits = !active || active === doc.body || active === find(id);
      if (waits && shown?.focus === id && !shown.moving && shown.panels.length === 0) moveKeyboard(id);
    },
    /** Words that are no part of a scene: Home could not do something. */
    tellPerson(text) {
      parts.line.hidden = false;
      write(parts.line, text);
      write(parts.live, text);
      view.setTimeout(() => {
        if (!shown?.moving) parts.line.hidden = true;
      }, 8_000);
    },
    fullScreenChanged() {
      const node = find("bar.fullscreen");
      if (node) paintFullScreen(node);
    },
    /** The keyboard of glass has come or gone: what is open finds its place again. */
    placePanels() {
      for (const panel of shown?.panels ?? []) {
        const node = [...parts.panels.children].find((child) => child.dataset.key === panel.id);
        if (node) anchor(node.firstElementChild, panel);
      }
    },
    tick() {
      const item = shown?.bar.items.find((entry) => entry.kind === "clock");
      const node = item && find(item.id);
      if (node) tickClock(node, item);
      for (const calendar of parts.panels.querySelectorAll(".desk-calendar")) paintCalendar(calendar);
    },
  };
}
