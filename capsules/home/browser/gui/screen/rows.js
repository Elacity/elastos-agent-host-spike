// Long lists: a list, a table, tiles or messages. Only what is in view stands
// on the page. The rest comes from Home in parts when a person gets there.
import "../words.js";
import { icon } from "./icons.js";
import { alongKey, command, focusedBy, foldWord, keeps, make, plainText, writeSpans } from "./words.js";

const GUESS = { list: 56, table: 40, tiles: 196, messages: 72 };
const TILE = 168;
// With a button that has words under the name, for a finger.
const TILE_WITH_WORDS = 236;
const AROUND = 600;
const PART = 200;
const MAX_ATTEMPTS = 3;

/** Heights of up to 200,000 lines: the guess for each, and what was measured
    beside it, summed in a tree so that a place is found in a few steps. */
export class Heights {
  constructor(count, guess) {
    this.guess = guess;
    this.resize(count);
  }

  resize(count) {
    const known = this.known || new Map();
    this.count = count;
    this.known = new Map();
    this.tree = new Float64Array(count + 1);
    for (const [place, height] of known) if (place < count) this.set(place, height);
  }

  set(place, height) {
    const change = height - (this.known.get(place) ?? this.guess);
    if (Math.abs(change) < 0.5) return 0;
    this.known.set(place, height);
    for (let at = place + 1; at <= this.count; at += at & -at) this.tree[at] += change;
    return change;
  }

  forget() {
    this.known.clear();
    this.tree.fill(0);
  }

  top(place) {
    let sum = place * this.guess;
    for (let at = place; at > 0; at -= at & -at) sum += this.tree[at];
    return sum;
  }

  get whole() {
    return this.top(this.count);
  }

  /** The line at this height from the top. */
  at(height) {
    let low = 0;
    let high = this.count;
    while (low < high) {
      const middle = (low + high) >> 1;
      if (this.top(middle + 1) <= height) low = middle + 1;
      else high = middle;
    }
    return Math.min(low, Math.max(0, this.count - 1));
  }
}

/** Rows in the hand of a person who moves them: with the mouse, with keys or on
    a phone. Each window has a hand of its own, so what was taken in one app never
    lands in another one. */
export function createHand() {
  const hand = {
    list: null, keys: [], ended: null,
    take(list, keys, ended = null) {
      hand.letGo();
      Object.assign(hand, { list, keys, ended });
    },
    letGo() {
      const { ended } = hand;
      Object.assign(hand, { list: null, keys: [], ended: null });
      ended?.();
    },
  };
  return hand;
}

/** The row that a person pressed or went to last, until its list says where it
    is, and one press about it. One for each window. That press goes with its row
    within a second, or Home asks for it again. So it does when the person
    scrolls, when another row or list comes and when this one goes. */
export function createWait(tooLate) {
  let now, press, timer, over;
  const second = () => {
    clearTimeout(timer);
    timer = setTimeout(() => {
      over = false;
      wait.late();
    }, 1_000);
  };
  /** For a second nobody has read the sentence yet. */
  const drop = () => {
    if (!press) return;
    press = null;
    over = true;
    tooLate();
    second();
  };
  const wait = {
    of: (view) => now?.view === view && now,
    begin(next) {
      drop();
      clearTimeout(timer);
      now = next;
      over = false;
    },
    /** A row that is still to be chosen stays. */
    late() {
      drop();
      if (!now?.act) now = null;
    },
    fail() {
      press = true;
      now = {};
      drop();
    },
    follow(act, view = now?.view) {
      if (!now || (now.view && now.view !== view)) return false;
      if (over) tooLate();
      else if (press) drop();
      else {
        press = act;
        second();
      }
      return true;
    },
    take(place) {
      const { act } = now, then = press;
      press = null;
      wait.begin();
      if (!act || act(place) !== false) then?.(place);
      else if (then) wait.fail();
    },
  };
  return wait;
}

export function createRows(tools) {
  const { hand, wait } = tools;
  const root = make("div", "s-rows");
  const head = make("div", "s-row s-head", { role: "row", "aria-rowindex": "1" });
  const view = make("div", "s-rows-view", { tabindex: "0" });
  const space = make("div", "s-rows-space", { role: "presentation" });
  const empty = make("p", "s-rows-empty");
  // Only what is new in a chat is spoken, not what a person scrolls past.
  const news = make("div", "s-said", { "aria-live": "polite" });
  const retryBar = make("div", "s-rows-retry", { role: "status" });
  const retryNote = make("span");
  retryNote.textContent = say("home-gui.home_did_not_answer_try_again");
  const retryButton = make("button", "s-button", { type: "button" });
  retryButton.textContent = say("home-gui.try_again");
  retryButton.addEventListener("click", () => {
    retryBar.hidden = true;
    forgetRequests();
    paint();
  });
  retryBar.append(retryNote, retryButton);
  retryBar.hidden = true;
  view.append(space);
  root.append(head, view, empty, news, retryBar);
  const shown = new Map();
  let list = null;
  let look = "";
  let rows = new Map();
  // What stood there before, until the new rows are here.
  let before = new Map();
  let heard = null;
  let version = -1;
  let heights = new Heights(0, 1);
  let across = 1;
  let active = 0;
  let anchor = 0;
  const asked = new Map();
  let paused = false;
  let atEnd = true;
  // Where the view stood when it was last seen or put.
  let stood = 0;
  // The lowest place of the view, and the sizes that it had there.
  let lowest = { top: 0, sizes: "" };
  let showed = "";
  let chosen = new Set();
  let paintNext = 0;
  let tail = 0;
  let worded = false;
  let id = "";

  // The row at the top and how far it is scrolled. A number of points means
  // another row as soon as the rows have other heights.
  let stays = { place: 0, by: 0 };
  let wide = 0;
  // A window that is put away has no height, and says nothing of its place.
  const away = () => view.clientHeight === 0;

  const lines = () => Math.ceil((list?.total || 0) / across);
  const role = { list: "option", table: "row", tiles: "option", messages: "article" };
  /** The row that a person reads there. */
  const standing = (place) => rows.get(place) || before.get(place);

  // A person pressed a row while its list was moving on. It is done to that row
  // once the new ones are here. To choose it, its name is enough: a replaced file.
  const said = (row, cells) => JSON.stringify(row.cells.slice(0, cells));
  const sameRow = (row, now, cells) => row === now
    || (row && now && row.key === now.key && said(row, cells) === said(now, cells));
  const find = (there, row, cells) => [...there].find(([, now]) => sameRow(row, now, cells))?.[0] ?? -1;
  // The open menu, with the row that it belongs to.
  let menu = null;
  // Where Home last put the view.
  let seen = 0;
  function onRow(row, act, press, cells = 1, at = find(before, row)) {
    wait.begin((row || at >= 0) && { view, row, act, cells, at });
    if (press) wait.follow(press);
    seen = view.scrollTop;
    arrived();
  }
  function arrived() {
    const now = wait.of(view);
    if (!now) return;
    const { row, cells, at } = now;
    const place = row ? find(rows, row, cells) : rows.has(at) ? at : -1;
    const grey = row?.enabled && rows.get(place)?.enabled === false;
    if (place >= 0 && !grey) wait.take(place);
    else if (grey || paused || !retryBar.hidden || !shown.has(at) || (row && find(before, row) < 0)) wait.fail();
  }
  const noWait = () => wait.of(view) && wait.begin();
  const fail = () => wait.of(view) && wait.fail();
  /** The person scrolled. */
  const moved = () => away() || Math.abs(view.scrollTop - seen) < 1 || fail();
  const picks = () => [...chosen].sort().join();
  function newRowsAreHere() {
    if (rows.size === 0 && list.total > 0) return;
    if (menu) {
      const place = find(rows, menu.row);
      const same = menu.picks === picks();
      if (same && place >= 0) menu.row = rows.get(place);
      else if (!same || find(before, menu.row) < 0) tools.closeMenu?.();
    }
    arrived();
  }
  const isPhone = () => tools.width() === "compact";
  const finger = matchMedia("(hover: none)");

  function columns() {
    return isPhone()
      ? list.columns.map((column, place) => [column, place]).filter(([column, place]) => place === 0 || column.on_phone)
      : list.columns.map((column, place) => [column, place]);
  }

  function paintHead() {
    head.hidden = look !== "table";
    if (head.hidden) return;
    const widths = { narrow: "minmax(72px, .6fr)", medium: "minmax(112px, 1fr)", wide: "minmax(168px, 2.400fr)" };
    // A narrow window leaves room for the size and the row menu. The name can shorten.
    const template = columns().map(([column], at) =>
      isPhone() && at === 0 && column.width === "wide" ? "minmax(0, 2.400fr)" : widths[column.width]);
    tail = tailOf();
    if (tail > 0) template.push(`${tail}px`);
    root.style.setProperty("--s-columns", template.join(" "));
    const has = focusedBy(head);
    const held = head.contains(has) ? has.dataset.column : "";
    head.replaceChildren(...columns().map(([column, place]) => {
      const cell = make("div", `s-cell${column.at_end ? " s-end" : ""}`, { role: "columnheader", "aria-colindex": String(place + 1) });
      const sorted = list.sort?.column === column.key;
      if (!column.sorts) {
        cell.textContent = column.label;
        return cell;
      }
      cell.setAttribute("aria-sort", sorted ? (list.sort.down ? "descending" : "ascending") : "none");
      const button = make("button", "s-sort", { type: "button", "data-column": column.key });
      button.append(column.label);
      if (sorted) button.append(icon(list.sort.down ? "down" : "up"));
      button.addEventListener("click", () =>
        tools.did({ sorted: [id, column.key, sorted ? !list.sort.down : false] }));
      cell.append(button);
      return cell;
    }));
    if (held) [...head.querySelectorAll("button")].find((button) => button.dataset.column === held)?.focus();
  }

  /** How much room the buttons of a row need at its end. Every row leaves the
      same, so the columns stand below their headings. */
  function tailOf() {
    const wide = isPhone() ? 44 : 34;
    const widths = [...rows.values()].map((row) =>
      row.buttons.reduce((sum, button) => sum + (button.icon ? wide : 88), 0));
    return widths.reduce((most, width) => Math.max(most, width), 0) + (list.menu ? wide : 0);
  }

  function rowNode(place) {
    const row = standing(place);
    const node = make("div", `s-row s-${look}-row`, {
      role: role[look], id: `r-${id}-${place}`, "data-place": String(place),
    });
    if (look === "table") node.setAttribute("aria-rowindex", String(place + 2));
    else {
      node.setAttribute("aria-setsize", String(list.total));
      node.setAttribute("aria-posinset", String(place + 1));
    }
    if (!row) {
      node.classList.add("s-waits");
      node.setAttribute("aria-busy", "true");
      node.append(make("span", "s-waits-bar"));
      return node;
    }
    const stale = !rows.has(place);
    node.dataset.key = row.key;
    if (stale) node.setAttribute("aria-busy", "true");
    if (row.level > 0) node.style.setProperty("--s-level", String(row.level));
    if (!row.enabled) node.setAttribute("aria-disabled", "true");
    if (look === "messages" && row.own) node.classList.add("s-own");
    if (list.drags && row.enabled && !stale) node.draggable = true;
    fill(node, row, stale);
    mark(node, row);
    return node;
  }

  function cell(row, place, className) {
    const node = make(look === "messages" && place === 0 ? "div" : "span", className);
    writeSpans(node, row.cells[place] || [], tools.openLink);
    return node;
  }

  function lead(row, stale) {
    const parts = [];
    if (row.unfolded !== null && row.unfolded !== undefined) {
      const fold = make("button", "s-fold", { type: "button", tabindex: "-1", "aria-hidden": "true" });
      fold.disabled = stale;
      fold.append(icon(row.unfolded ? "down" : "forward"));
      fold.addEventListener("click", (event) => {
        event.stopPropagation();
        if (stale) return;
        tools.did({ row_unfolded: [id, row.key, !row.unfolded] });
      });
      parts.push(fold);
    }
    if (row.picture) {
      const picture = make("span", "s-row-picture");
      tools.picture(picture, row.picture, row.picture_alt);
      parts.push(picture);
    } else if (row.icon) {
      const own = make("span", "s-row-icon");
      own.append(icon(row.icon));
      parts.push(own);
    }
    return parts;
  }

  const badgesOf = (row) => row.badges.map((badge) => tools.badge(badge));

  /** A person who hears the page gets the same in the menu of the row. */
  function buttonsOf(row, stale) {
    if (row.buttons.length === 0 && !list.menu) return [];
    const buttons = make("span", "s-row-buttons", { "aria-hidden": "true" });
    for (const button of row.buttons) {
      const made = make("button", "s-row-button", { type: "button", tabindex: "-1", title: button.label });
      made.disabled = stale;
      if (button.icon) made.append(icon(button.icon));
      else made.textContent = button.label;
      made.addEventListener("click", (event) => {
        event.stopPropagation();
        if (stale) return;
        tools.did({ row_pressed: [id, row.key, button.id] });
      });
      buttons.append(made);
    }
    if (list.menu) {
      const more = make("button", "s-row-button s-more", { type: "button", tabindex: "-1", title: say("home-gui.more") });
      more.disabled = stale;
      more.append(icon("more"));
      more.addEventListener("click", (event) => {
        event.stopPropagation();
        if (stale) return;
        openRowMenu(row, more.getBoundingClientRect());
      });
      buttons.append(more);
    }
    return [buttons];
  }

  function fill(node, row, stale) {
    if (look === "table") {
      const cells = columns().map(([column, place], at) => {
        const made = make("div", `s-cell${column.at_end ? " s-end" : ""}`, { role: "gridcell", "aria-colindex": String(place + 1) });
        if (at === 0) made.append(...lead(row, stale));
        made.append(cell(row, place, "s-cell-words"));
        if (at === 0) made.append(...badgesOf(row));
        return made;
      });
      node.append(...cells, ...buttonsOf(row, stale));
      return;
    }
    if (look === "messages" && !row.own && !row.cells[1]?.length) {
      // Nobody said this: it happened. One quiet line between the messages.
      const line = make("p", "s-happened");
      line.append(cell(row, 0, "s-said-text"));
      if (row.cells[2]?.length) line.append(" · ", cell(row, 2, "s-at"));
      node.classList.add("s-between");
      node.append(line);
      return;
    }
    if (look === "messages") {
      const bubble = make("div", "s-bubble");
      const by = make("div", "s-by");
      if (!row.own || row.cells[1]?.length) by.append(cell(row, 1, "s-who"));
      by.append(cell(row, 2, "s-at"));
      bubble.append(by);
      if (row.picture) {
        const picture = make("span", "s-message-picture");
        tools.picture(picture, row.picture, row.picture_alt);
        bubble.append(picture);
      }
      bubble.append(cell(row, 0, "s-said-text"), ...badgesOf(row), ...buttonsOf(row, stale));
      node.append(bubble);
      return;
    }
    const words = make("span", "s-row-words");
    words.append(cell(row, 0, "s-title"));
    if (row.cells[1]?.length) words.append(cell(row, 1, "s-second"));
    node.append(...lead(row, stale), words);
    if (row.cells[2]?.length) node.append(cell(row, 2, "s-note"));
    node.append(...badgesOf(row), ...buttonsOf(row, stale));
  }

  function nameOf(row) {
    const cells = look === "table" ? columns().map(([, place]) => place) : row.cells.map((_, place) => place);
    const words = cells.map((place) => plainText(row.cells[place] || [])).filter(Boolean);
    const badges = row.badges.map((badge) => badge.label);
    const picture = row.picture_alt ? [row.picture_alt] : [];
    const fold = typeof row.unfolded === "boolean" ? [foldWord(row.unfolded)] : [];
    return [...words, ...picture, ...badges, ...fold].join(", ");
  }

  function mark(node, row) {
    if (look !== "table") node.setAttribute("aria-label", nameOf(row));
    if (list.choose !== "none") node.setAttribute("aria-selected", String(chosen.has(row.key)));
    node.classList.toggle("s-chosen", chosen.has(row.key));
    node.classList.toggle("s-in-hand", hand.list === id && hand.keys.includes(row.key));
    if (row.unfolded !== null && row.unfolded !== undefined) node.setAttribute("aria-expanded", String(row.unfolded));
  }

  function openRowMenu(row, at) {
    const items = row.buttons.map((button) => ({ ...button, enabled: true, own: true }));
    if (list.menu) items.push(...tools.menuItems(list.menu));
    if (list.drags && row.enabled) items.push({ id: "", label: say("home-gui.move"), icon: "cut", enabled: true, move: true });
    if (items.length === 0) return;
    // The menu of a chosen row is for all that were chosen with it.
    const own = { row, picks: picks() };
    tools.openMenu({
      label: plainText(row.cells[0]), items, at, opener: view,
      closed: () => { if (menu === own) menu = null; },
      chosen: (item) => {
        if (!list) return;
        onRow(own.row, null, (place) => {
          const now = rows.get(place);
          if (item.move) take(now);
          else tools.pressItem(item, () => tools.did({ row_pressed: [id, now.key, item.id] }));
        }, Infinity);
      },
    });
    menu = own;
  }

  function take(row) {
    if (!list.drags || !row) return;
    const keys = chosen.has(row.key) && chosen.size > 0 ? [...chosen] : [row.key];
    hand.take(id, keys, () => paint(true));
    tools.tell(say("home-gui.count_items_taken_go_to_a_place_and_drop", { count: keys.length }));
    tools.takes(true);
    paint(true);
  }

  const sizes = () => [view.clientWidth, view.clientHeight, view.scrollHeight, heights.whole,
    view.getBoundingClientRect().height].join(" ");
  /** Puts the view at its end. */
  function toEnd() {
    view.scrollTop = heights.whole;
    seen = stood = view.scrollTop;
    lowest = { top: stood, sizes: sizes() };
  }
  /** Whether the view stands above its very end, by any part of a point. */
  function aboveEnd(top, end) {
    if (look !== "messages") return end - top >= 1;
    const now = sizes();
    if (lowest.sizes !== now) {
      view.scrollTop = view.scrollHeight;
      lowest = { top: view.scrollTop, sizes: now };
      view.scrollTop = top;
    }
    return top < lowest.top;
  }

  function keepPlace() {
    if (away() || !list) return;
    seen = view.scrollTop;
    const line = heights.at(seen);
    stays = { place: line * across, by: seen - heights.top(line) };
  }

  /** Back to the row that was at the top. */
  function putBack() {
    if (away() || !list || list.total === 0) return;
    space.style.height = `${heights.whole}px`;
    const line = Math.floor(Math.min(stays.place, list.total - 1) / across);
    const high = heights.top(line + 1) - heights.top(line);
    view.scrollTop = atEnd && look === "messages" ? heights.whole : heights.top(line) + Math.min(stays.by, high - 1);
  }

  function measureAcross() {
    across = look === "tiles" ? Math.max(1, Math.floor(view.clientWidth / TILE)) : 1;
  }

  /** A mouse gets the buttons of a tile when it comes near. For a finger they
      are always there, so one with words stands under the name and not over
      the picture. All tiles of a list are as high then. */
  function roomForWords() {
    if (look !== "tiles") return;
    const words = (row) => row.buttons.some((button) => !button.icon);
    worded = (isPhone() || finger.matches) && (worded || [...rows.values()].some(words));
    root.classList.toggle("s-worded", worded);
    const high = worded ? TILE_WITH_WORDS : GUESS.tiles;
    if (heights.guess !== high) heights = new Heights(lines(), high);
  }

  function forgetRequests() {
    for (const request of asked.values()) clearTimeout(request.timer);
    asked.clear();
  }

  function want(first, last) {
    if (paused) return;
    const missing = [];
    for (let place = first; place <= last; place += 1) if (!rows.has(place)) missing.push(place);
    retryBar.hidden = true;
    if (missing.length === 0) return;
    // A page before and after comes along, so scrolling does not wait.
    const from = Math.max(0, Math.floor(missing[0] / 50) * 50 - 50);
    const count = Math.min(PART, Math.max(100, missing.at(-1) - from + 51), list.total - from);
    const name = `${version}:${from}:${count}`;
    const previous = asked.get(name);
    if (previous?.timer) return;
    if (previous?.attempts >= MAX_ATTEMPTS) {
      retryBar.hidden = false;
      return;
    }
    const request = { attempts: (previous?.attempts ?? 0) + 1 };
    asked.set(name, request);
    const giveUp = () => {
      if (!view.isConnected) return;
      fail();
      if (before.size > 0) {
        before.clear();
        paint(true);
        if (menu && find(rows, menu.row) < 0) tools.closeMenu?.();
      }
      retryBar.hidden = false;
    };
    // A stationary list can retry a missed page. A repaint still waits its turn.
    request.timer = setTimeout(() => {
      request.timer = 0;
      if (missing.every(at => rows.has(at))) asked.delete(name);
      else if (request.attempts < MAX_ATTEMPTS && view.isConnected && !away()) soon();
      else if (request.attempts >= MAX_ATTEMPTS) giveUp();
    }, 5_000);
    tools.did({ rows_wanted: [id, version, from, count] }).catch(error => {
      if (asked.get(name) !== request) return;
      if ([401, 403, 410].includes(error.status)) {
        clearTimeout(request.timer);
        if (request.recovered && error.status !== 410) {
          asked.delete(name);
          soon();
          return;
        }
        request.timer = 0;
        request.attempts = MAX_ATTEMPTS;
        giveUp();
      }
    });
  }

  function paint(again = false) {
    if (!list || !view.isConnected) return;
    if (look === "table" && tailOf() !== tail) paintHead();
    roomForWords();
    // A list that is put away has its rows too, so it is there at once.
    const hidden = away();
    const top = hidden ? heights.top(Math.floor(stays.place / across)) : view.scrollTop;
    const height = view.clientHeight || 400;
    const count = lines();
    if (heights.count !== count) heights.resize(count);
    space.style.height = `${heights.whole}px`;
    if (count === 0) {
      space.replaceChildren();
      shown.clear();
      retryBar.hidden = true;
      root.style.setProperty("--s-high", "0px");
      return;
    }
    const first = heights.at(Math.max(0, top - AROUND));
    const last = heights.at(top + height + AROUND);
    const places = new Set();
    for (let place = first * across; place < Math.min(list.total, (last + 1) * across); place += 1) places.add(place);
    for (const [place, node] of shown) {
      if (!places.has(place) || again) {
        node.remove();
        shown.delete(place);
      }
    }
    // In the order a person hears them, from the last one up.
    let added = false;
    let after = null;
    for (const place of [...places].reverse()) {
      if (!shown.has(place)) {
        const node = rowNode(place);
        shown.set(place, node);
        space.insertBefore(node, after);
        added = true;
      }
      after = shown.get(place);
    }
    let above = 0;
    const here = heights.at(top);
    if (look !== "tiles") {
      for (const [place, node] of shown) {
        const real = node.getBoundingClientRect().height;
        if (real > 0 && rows.has(place)) {
          const change = heights.set(place, real);
          if (place < here) above += change;
        }
      }
    }
    for (const [place, node] of shown) {
      node.style.transform = `translateY(${heights.top(Math.floor(place / across))}px)`;
      if (look === "tiles") {
        node.style.insetInlineStart = `${(place % across) * (100 / across)}%`;
        node.style.width = `${100 / across}%`;
      }
      node.classList.toggle("s-active", place === active && focusedBy(view) === view);
    }
    space.style.height = `${heights.whole}px`;
    root.style.setProperty("--s-high", `${Math.ceil(heights.whole)}px`);
    if (!hidden) {
      if (atEnd && look === "messages") toEnd();
      else if (above !== 0) {
        view.scrollTop = top + above;
        stood = view.scrollTop;
      }
      keepPlace();
    }
    // Rows that were measured now may leave room for more.
    if (added && look !== "tiles") soon();
    want(first * across, Math.min(list.total, (last + 1) * across) - 1);
    if (shown.has(active)) view.setAttribute("aria-activedescendant", `r-${id}-${active}`);
    else view.removeAttribute("aria-activedescendant");
  }

  function soon() {
    paintNext ||= requestAnimationFrame(() => {
      paintNext = 0;
      paint();
    });
  }

  function reveal(place) {
    if (away()) {
      // It stands there when the person comes.
      stays = { place, by: 0 };
      paint();
      return;
    }
    const line = Math.floor(place / across);
    const top = heights.top(line);
    const bottom = heights.top(line + 1);
    if (top < view.scrollTop) view.scrollTop = top;
    else if (bottom > view.scrollTop + view.clientHeight) view.scrollTop = bottom - view.clientHeight;
    paint();
  }

  // What a button of the app does with them, it does with those that Home has.
  const given = keeps(tools.did, (keys) => {
    chosen = new Set(keys);
    for (const [place, node] of shown) if (rows.has(place)) mark(node, rows.get(place));
  });
  function choose(keys) {
    wait.begin();
    if (list.choose === "none") return;
    chosen = new Set(keys.slice(0, list.choose === "one" ? 1 : 1000));
    given.did({ rows_chosen: [id, [...chosen]] }, [...chosen]);
    for (const [place, node] of shown) if (rows.has(place)) mark(node, rows.get(place));
  }

  function chooseTo(place, { extend, toggle }) {
    const row = rows.get(place);
    if (!row) {
      // The keyboard went to a row that is not here yet.
      onRow(before.get(place), (at) => {
        active = at;
        chooseTo(at, { extend, toggle });
        paint();
        return rows.get(at).enabled;
      }, null, 1, place);
      return;
    }
    if (list.choose === "many" && extend) {
      const [from, to] = [Math.min(anchor, place), Math.max(anchor, place)];
      const keys = [];
      for (let at = from; at <= to; at += 1) if (rows.has(at)) keys.push(rows.get(at).key);
      choose(keys);
      return;
    }
    anchor = place;
    if (list.choose === "many" && toggle) {
      const next = new Set(chosen);
      if (!next.delete(row.key)) next.add(row.key);
      choose([...next]);
    } else choose([row.key]);
  }

  function go(place, event) {
    active = Math.max(0, Math.min(list.total - 1, place));
    wait.begin();
    reveal(active);
    if (event.shiftKey && list.choose === "many") chooseTo(active, { extend: true });
    else if (!command(event) && list.choose !== "none" && look !== "messages") chooseTo(active, {});
  }

  const openRow = (place) => {
    const row = rows.get(place);
    if (list.opens && row.enabled) tools.did({ row_opened: [id, row.key] });
  };

  let typed = { text: "", at: 0 };
  view.addEventListener("keydown", (event) => {
    if (event.target !== view || !list || list.total === 0) return;
    const page = Math.max(1, Math.floor(view.clientHeight / heights.guess) - 1) * across;
    const row = rows.get(active);
    const step = look === "tiles" ? across : 1;
    const key = alongKey(event.key);
    if (key === "ArrowDown") go(active + step, event);
    else if (key === "ArrowUp") go(active - step, event);
    else if (key === "ArrowRight" && look === "tiles") go(active + 1, event);
    else if (key === "ArrowLeft" && look === "tiles") go(active - 1, event);
    else if (key === "ArrowRight" && row?.unfolded === false) tools.did({ row_unfolded: [id, row.key, true] });
    else if (key === "ArrowLeft" && row?.unfolded === true) tools.did({ row_unfolded: [id, row.key, false] });
    else if (key === "PageDown") go(active + page, event);
    else if (key === "PageUp") go(active - page, event);
    else if (key === "Home") go(0, event);
    else if (key === "End") go(list.total - 1, event);
    else if (key === "Enter") {
      if (!list.opens) return;
      if (!wait.follow(openRow, view)) onRow(standing(active), null, openRow);
    } else if (key === " ") chooseTo(active, { toggle: true, extend: event.shiftKey });
    else if (command(event) && key.toLowerCase() === "a" && list.choose === "many") {
      choose([...rows.entries()].sort((a, b) => a[0] - b[0]).map(([, each]) => each.key));
    } else if (command(event) && key.toLowerCase() === "x" && list.drags) take(rows.get(active));
    else if (command(event) && key.toLowerCase() === "v" && hand.list) tools.drop(id, row?.key ?? null);
    else if (key === "ContextMenu" || (key === "F10" && event.shiftKey)) {
      const at = shown.get(active)?.getBoundingClientRect();
      if (row && at) openRowMenu(row, at);
    } else if (key.length === 1 && !event.ctrlKey && !event.metaKey && !event.altKey) {
      const now = Date.now();
      typed = { text: now - typed.at < 700 ? typed.text + key : key, at: now };
      const wanted = typed.text.toLowerCase();
      const found = [...rows.entries()].sort((a, b) => a[0] - b[0])
        .find(([, each]) => plainText(each.cells[0]).toLowerCase().startsWith(wanted));
      if (found) go(found[0], event);
    } else return;
    event.preventDefault();
    event.stopPropagation();
  });

  /** Speaks messages that came after the ones a person found here. */
  function speak() {
    if (look !== "messages") return;
    const last = [...rows.entries()].filter(([place]) => place >= list.total - 20).sort((a, b) => a[0] - b[0]);
    if (last.length === 0) return;
    const first = heard === null;
    heard ??= new Set();
    for (const [, row] of last) {
      if (!first && !heard.has(row.key) && !row.own) {
        const line = make("p");
        line.textContent = [row.cells[1], row.cells[0]].map((cell) => plainText(cell || [])).filter(Boolean).join(": ");
        news.append(line);
      }
      heard.add(row.key);
    }
    while (news.children.length > 5) news.firstElementChild.remove();
  }

  const placeOf = (event) => {
    const node = event.target.closest?.("[data-place]");
    return node && space.contains(node) ? Number(node.dataset.place) : -1;
  };

  // Where one press opens, the second one of somebody who presses twice by habit
  // opens nothing: not the row again, and not what lies under the finger by now.
  let opensAtOnce = false;
  const stand = (at) => {
    active = at;
    paint();
  };
  view.addEventListener("click", (event) => {
    const place = placeOf(event);
    const row = standing(place);
    if ((opensAtOnce && event.detail > 1) || row?.enabled === false) return;
    const { shiftKey: extend, pointerType } = event;
    const { keys } = hand;
    const drops = hand.list && tools.accepts(list.accepts, 1);
    const quiet = drops || look === "messages";
    // One press opens on a phone, as it does everywhere there; a mouse
    // chooses first and opens with the second press.
    const touch = isPhone() || pointerType === "touch";
    // While several are being chosen, a finger goes on choosing.
    const opensNow = list.opens && (list.choose !== "many" || chosen.size === 0);
    const toggle = command(event) || (touch && list.choose === "many");
    opensAtOnce = !quiet && list.opens && (touch ? opensNow : list.choose === "none");
    const act = !quiet && list.choose !== "none" && !(touch && opensNow) && ((at) => {
      stand(at);
      chooseTo(at, { extend, toggle });
    });
    const then = drops ? (at) => hand.keys === keys ? tools.drop(id, rows.get(at).key) : wait.fail() : opensAtOnce && openRow;
    if (act || then) {
      onRow(row, act, then && ((at) => {
        stand(at);
        then(at);
      }));
      return;
    }
    // Nothing waits for a press that does nothing.
    wait.begin();
    if (rows.has(place)) stand(place);
  });
  view.addEventListener("dblclick", (event) => {
    const row = standing(placeOf(event));
    if (look === "messages" || opensAtOnce || !list.opens || row?.enabled === false) return;
    onRow(row, wait.of(view).act, openRow);
  });
  /** The menu of the row under a mouse or a finger. */
  function menuUnder(place, x, y) {
    const row = standing(place);
    if (!row || (!list.menu && row.buttons.length === 0 && !list.drags)) return false;
    onRow(row, list.choose !== "none" && !chosen.has(row.key) && ((at) => {
      stand(at);
      chooseTo(at, {});
    }), (at) => {
      stand(at);
      openRowMenu(rows.get(at), new DOMRect(x, y, 0, 0));
    });
    return true;
  }
  // The phone and Home can both ask for the menu of the same held touch.
  let resting = 0;
  let held = false;
  let touchMenu = null;
  view.addEventListener("contextmenu", (event) => {
    const open = touchMenu || (() => menuUnder(placeOf(event), event.clientX, event.clientY));
    if (held || open()) event.preventDefault();
  });
  view.addEventListener("pointerdown", (event) => {
    held = false;
    touchMenu = null;
    clearTimeout(resting);
    if (event.pointerType !== "touch") return;
    const place = placeOf(event);
    const { clientX: x, clientY: y } = event;
    const row = standing(place);
    touchMenu = () => {
      // The list may have changed under the finger during the hold.
      held ||= !sameRow(row, standing(place)) || menuUnder(place, x, y);
      return held;
    };
    resting = setTimeout(touchMenu, 500);
    const moved = (next) => {
      // This finger, not a mouse that lies there as well.
      if (next.pointerId === event.pointerId && Math.hypot(next.clientX - x, next.clientY - y) > 8) clearTimeout(resting);
    };
    const over = () => {
      touchMenu = null;
      clearTimeout(resting);
      view.removeEventListener("pointermove", moved);
      view.removeEventListener("pointerup", over);
      view.removeEventListener("pointercancel", over);
    };
    view.addEventListener("pointermove", moved);
    for (const end of ["pointerup", "pointercancel"]) view.addEventListener(end, over, { once: true });
  });
  // The finger that opened the menu goes up over the row: that is no press.
  view.addEventListener("click", (event) => {
    if (!held) return;
    held = false;
    event.stopImmediatePropagation();
  }, true);
  view.addEventListener("dragstart", (event) => {
    const row = rows.get(placeOf(event));
    if (!row || !list.drags) return;
    const keys = chosen.has(row.key) ? [...chosen] : [row.key];
    hand.take(id, keys);
    event.dataTransfer.effectAllowed = "move";
    event.dataTransfer.setData("text/plain", plainText(row.cells[0]));
  });
  view.addEventListener("dragend", () => hand.letGo());
  tools.dropZone(view, () => list?.accepts || 0, () => id, (event) => {
    return standing(placeOf(event))?.key ?? null;
  });
  view.addEventListener("scroll", () => {
    if (away()) return;
    moved();
    for (const [name, request] of asked) {
      if (request.timer) request.attempts = 0;
      else {
        asked.delete(name);
        retryBar.hidden = true;
      }
    }
    // Whoever scrolls up reads what stands above, also near the end, until they scroll down again.
    const top = view.scrollTop;
    const end = Math.max(0, heights.whole - view.clientHeight);
    const up = (top < stood || (top === stood && !atEnd)) && aboveEnd(top, end);
    stood = Math.max(top, 0);
    atEnd = !up && top + view.clientHeight >= heights.whole - 24 && (top > 0 || end < 1);
    soon();
  }, { passive: true });
  // The page can hear of a scroll only after this, and paint forgets it.
  for (const turn of ["focus", "blur"]) view.addEventListener(turn, () => { moved(); paint(); });
  /** The list has a size again, or another one. */
  function settle() {
    if (away()) noWait();
    if (away() || !list) return;
    const before = across;
    measureAcross();
    if (wide !== view.clientWidth) {
      if (look !== "tiles") heights.forget();
      if (before !== across) heights.resize(lines());
      paintHead();
    }
    const again = wide !== view.clientWidth;
    wide = view.clientWidth;
    putBack();
    paint(again);
  }
  const watch = new ResizeObserver(settle);
  watch.observe(view);

  return {
    root,
    focus: () => view.focus({ preventScroll: true }),
    picks,
    set(element, next, kept, wordsOnly = false) {
      moved();
      id = element.id;
      const other = look !== next.look;
      const newVersion = version !== next.version;
      const topKey = rows.get(heights.at(view.scrollTop) * across)?.key;
      const grown = list && next.total > list.total;
      const followEnd = atEnd;
      list = next;
      look = next.look;
      root.dataset.look = look;
      root.hidden = false;
      const kinds = { table: "grid", list: "listbox", tiles: "listbox", messages: "log" };
      view.setAttribute("role", kinds[look]);
      view.setAttribute("aria-label", next.label);
      if (look === "table") {
        view.setAttribute("aria-rowcount", String(next.total + 1));
        view.setAttribute("aria-colcount", String(next.columns.length));
      }
      if (look === "messages") view.setAttribute("aria-live", "off");
      else view.removeAttribute("aria-live");
      if (next.choose === "many" && look !== "messages") view.setAttribute("aria-multiselectable", "true");
      else view.removeAttribute("aria-multiselectable");
      if (other) {
        measureAcross();
        heights = new Heights(lines(), GUESS[look]);
      }
      if (newVersion) {
        version = next.version;
        const now = wait.of(view);
        // One more list may come before its row, and not a third.
        if (now) now.row && !now.anew ? wait.late(now.anew = true) : fail();
        before = rows.size > 0 ? rows : before;
        rows = new Map();
        retryBar.hidden = true;
        forgetRequests();
      }
      for (const [place, row] of kept || []) rows.set(Number(place), row);
      for (const kept of [rows, before]) {
        for (const place of kept.keys()) if (place >= next.total) kept.delete(place);
      }
      if (!wordsOnly) given.has(next.chosen);
      active = Math.min(active, Math.max(0, next.total - 1));
      empty.textContent = next.total === 0 ? next.empty : "";
      empty.hidden = next.total > 0 || !next.empty;
      for (const place of rows.keys()) before.delete(place);
      speak();
      paintHead();
      paint(true);
      // The row at the top stays there when the list has moved on.
      if (newVersion && topKey) root.dataset.top = topKey;
      const wanted = `${version}:${next.show}`;
      if (next.show !== null && next.show !== undefined && showed !== wanted) {
        showed = wanted;
        active = next.show;
        atEnd = look === "messages" && next.show === next.total - 1;
        reveal(next.show);
      } else if (look === "messages" && followEnd && grown) {
        atEnd = true;
        toEnd();
      }
      newRowsAreHere();
    },
    /** Rows that came since. */
    bring(ofVersion, came) {
      if (ofVersion !== version) return;
      moved();
      const kept = root.dataset.top;
      for (const [place, row] of came) {
        rows.set(Number(place), row);
        before.delete(Number(place));
        shown.get(Number(place))?.remove();
        shown.delete(Number(place));
        if (kept && row.key === kept) {
          delete root.dataset.top;
          view.scrollTop = heights.top(Math.floor(Number(place) / across));
        }
      }
      // Rows far from the view leave again, as Home lets them go.
      if (rows.size > 3_000) {
        const middle = heights.at(view.scrollTop) * across;
        const far = [...rows.keys()].sort((a, b) => Math.abs(b - middle) - Math.abs(a - middle));
        for (const place of far.slice(0, rows.size - 2_000)) rows.delete(place);
      }
      speak();
      paint();
      newRowsAreHere();
    },
    /** Its window stands in another place, or somewhere again. */
    arrives: settle,
    // Home is back. Only pages out of tries need help. Keep the last delay if it is still running.
    retryRows() {
      if (paused) return;
      for (const [name, request] of asked) {
        // A refusal from the old launch can still be on its way.
        request.recovered = true;
        if (request.attempts < MAX_ATTEMPTS) continue;
        if (request.timer) request.attempts = 0;
        else {
          asked.delete(name);
          retryBar.hidden = true;
          soon();
        }
      }
    },
    hold(on) {
      if (paused === on) return;
      paused = on;
      retryBar.hidden = true;
      if (on) {
        fail();
        forgetRequests();
      } else soon();
    },
    gone: () => {
      watch.disconnect();
      list = null;
      noWait();
      if (menu) tools.closeMenu?.(false);
      forgetRequests();
      clearTimeout(resting);
      if (hand.list === id) hand.letGo();
    },
  };
}
