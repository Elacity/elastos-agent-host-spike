/* GENERATED from capsules/_shared/elastos-keyboard.js — do not edit. Run `just vendor-ui`. */
// Home by keyboard (docs/HOME_FOR_EVERYBODY.md). Every page of Home and every
// app loads this file beside elastos-theme.js, so these hold wherever a person
// goes:
//
// 1. A list that is drawn anew keeps the keyboard. The place that had it is
//    found again by what it is; when it is gone, its neighbour takes over. A
//    button that is switched off while it works has it again afterwards, and
//    what closes gives it back to the button that opened it.
//    After a press only the very same place gets the keyboard back, and not at
//    once: a second Enter never presses something that was not there before.
//    An entry of a list that leads somewhere may have other words by then.
// 2. Arrow keys go through a list, a group of choices, tabs or a menu, and a
//    letter goes to the entry that begins with it, unless the page has keys of
//    its own for that. A list is one stop for Tab, however long it is.
// 3. In a question that covers the page Tab goes round inside the question.
// 4. Shift+F10 and the menu key open the menu of the chosen place.
// 5. A person who comes back to an app goes on where they were in it.
// 6. Home's own keys work inside an app too. An app sits in a frame, so Home
//    never sees its keys. This passes on the name of a key of Home that the
//    app itself did not use, and nothing else of what a person types.
//
// A part of a page with a tree of its own (a shadow root) has all of this for
// itself: `within(root, { signal, passOn })`, until the signal ends it. The
// page around it sees only that the keyboard is somewhere in that part.
(function () {
  if (typeof document === "undefined" || typeof document.addEventListener !== "function"
    || typeof MutationObserver !== "function") return;
  function attend(root, { signal, passOn } = {}) {
  const whole = root === document;
  const top = whole ? document.documentElement : root;
  const nodeOf = (event) => (whole ? event.target : event.composedPath()[0]);
  const listen = (type, act, capture = false) => window.addEventListener(type,
    whole ? act : (event) => { if (nodeOf(event)?.getRootNode?.() === root) act(event); }, { capture, signal });
  const watch = (act, what) => {
    const watcher = new MutationObserver(act);
    watcher.observe(top, what);
    signal?.addEventListener("abort", () => watcher.disconnect(), { once: true });
  };
  const PLACES = "a[href],button,input,select,textarea,summary,[tabindex],[contenteditable=true]";
  let place = null; // where the keyboard is, or was before its place went
  let openers = []; // { place, opened }: a pressed place, and the part of the page that came with it
  let returns = [];
  let byPointer = false;
  let pointing = false;
  let lastByKey = false; // the last thing a person did here
  const MOST_RETURNS = 20; // in a second
  const QUIET_MS = 600;
  let quiet = null; // { node, until }: this place came back after a press on it
  const clock = () => new Event("now").timeStamp;

  const writes = (node) => Boolean(node?.closest?.("input:not([type=checkbox],[type=radio],[type=button],[type=range]),textarea,select,[contenteditable=true]"));
  const words = (node) => (node.getAttribute("aria-label") || node.textContent || "").trim().slice(0, 120);
  // What a page notes on a thing itself; the mark of `go` below is none of it.
  const data = (node) => JSON.stringify(Object.entries(node.dataset || {}).filter(([name]) => name !== "elByKey").sort());
  const seen = (node) => node.checkVisibility?.({ visibilityProperty: true }) !== false && !node.closest("[inert]");
  const usable = (node) => node.isConnected && !node.disabled && seen(node);
  // The first class says what a thing is; the others often say how it is just now.
  const kindOf = (node) => node.classList?.[0] || "";
  const alike = (container, { tag, kind }) =>
    [...container.querySelectorAll(tag)].filter((node) => kindOf(node) === kind && node.matches(PLACES) && usable(node));

  const sameAs = (node, was) => data(node) === was.data && words(node) === was.words;

  function remember(node) {
    const before = place;
    // Where a page keeps the keyboard by a stricter rule of its own, such as the
    // answers to a request in Inbox, it is not led to a place that looks alike.
    if (!(node instanceof Element) || !node.matches(PLACES) || node.tagName === "IFRAME" || node.closest("[data-own-keyboard]")) {
      place = null;
      return;
    }
    const around = [];
    for (let up = node.parentElement; up && up !== document.body; up = up.parentElement) around.push(up);
    place = { node, id: node.id, tag: node.tagName, kind: kindOf(node), data: data(node), words: words(node), around, pressed: pointing,
      leads: Boolean(node.closest("nav,[role=navigation],[role=listbox],[role=tablist]")) };
    const list = around.find((up) => alike(up, place).length > 1);
    place.list = list || null;
    const listed = list ? alike(list, place) : [];
    place.index = Math.max(0, listed.indexOf(node));
    place.twin = Math.max(0, listed.filter((other) => sameAs(other, place)).indexOf(node));
    // The press before brought the keyboard here: that place gets it back.
    if (before?.pressed && before.node !== node && !pointing) {
      const opened = around.filter((up) => !up.contains(before.node)).at(-1) || node;
      openers = [...openers.filter((other) => other.place.node !== before.node).slice(-4), { place: before, opened }];
    }
  }

  function findAgain(was) {
    const same = was.id && root.getElementById(was.id);
    if (same && same.matches(PLACES) && usable(same) && (!was.pressed || words(same) === was.words)) return same;
    const kept = was.around.find((up) => up.isConnected);
    // A place without a name and without a mark of its own could be any other.
    if (!kept || (!was.words && was.data === "[]")) return null;
    const others = alike(kept, was);
    const identical = others.filter((node) => sameAs(node, was));
    // Of two that are the same in everything, nobody knows which one was pressed.
    if (was.pressed) {
      if (identical.length === 1) return identical[0];
      // What only leads somewhere may say something else after it, such as a chat that is read now.
      const led = was.leads && was.data !== "[]" ? others.filter((node) => data(node) === was.data) : [];
      return led.length === 1 ? led[0] : null;
    }
    return identical[was.twin] || identical[0]
      || (was.data !== "[]" && others.find((node) => data(node) === was.data))
      || others.find((node) => words(node) === was.words)
      // Only within the list the place stood in: elsewhere a neighbour is a stranger.
      || (was.list && !was.list.closest("form,dialog,[role=dialog],[role=alertdialog]") && others[Math.min(was.index, others.length - 1)])
      || null;
  }

  function findOpener(was) {
    while (openers.length) {
      const { place: opener, opened } = openers.pop();
      if (opened !== was.node && !was.around.includes(opened)) continue;
      const node = usable(opener.node) ? opener.node : opener.node.isConnected ? null : findAgain(opener);
      if (node) return node;
    }
    return null;
  }

  /** The place went, or is switched off: who has the keyboard now, if nobody took it? */
  function settle() {
    if (!place || place.left) return;
    if (place.node.disabled) place.off = true;
    const now = root.activeElement;
    // Outside a part of a page the keyboard may have gone to the rest of the page.
    const free = !document.activeElement || document.activeElement === document.body || document.activeElement === root.host;
    if ((now && now !== document.body) || !free || !document.hasFocus()) return;
    const was = place;
    let again = null;
    if (!was.node.isConnected) {
      place = null;
      again = findAgain(was) || findOpener(was);
    } else if (usable(was.node)) {
      // It was switched off for a moment and can be used again.
      again = was.off ? was.node : null;
    } else {
      was.off = true;
      again = seen(was.node) ? null : findOpener(was);
    }
    if (!again) return;
    // Some pages draw a list several times in a row. One that draws anew at
    // every focus must not send the keyboard in a circle without an end.
    const time = clock();
    returns = returns.filter((before) => time - before < 1000);
    if (returns.length >= MOST_RETURNS) return;
    returns.push(time);
    place = null;
    if (lastByKey) go(again);
    else again.focus({ preventScroll: true });
    if (!was.pressed) return;
    quiet = { node: again, until: clock() + QUIET_MS };
    if (place) place.pressed = true;
  }

  root.addEventListener("focusin", (event) => remember(event.target), { signal });
  root.addEventListener("focusout", (event) => {
    if (place?.node !== event.target || event.relatedTarget || !document.hasFocus()) return;
    const was = place;
    // A place that is just being taken away tells of it while it is still there.
    queueMicrotask(() => {
      if (place !== was || !document.hasFocus()) return;
      // The person, or the page itself, left this place, and it can still be used.
      if (usable(was.node)) was.left = true;
      settle();
    });
  }, { signal });
  watch(settle, { childList: true, subtree: true, attributes: true, attributeFilter: ["disabled", "hidden", "inert"] });
  listen("pointerdown", (event) => {
    pointing = true;
    lastByKey = false;
    if (place) place.pressed = place.node.contains(nodeOf(event));
  }, true);
  for (const end of ["pointerup", "pointercancel"]) window.addEventListener(end, () => { pointing = false; }, { capture: true, signal });
  listen("keydown", (event) => {
    const press = (event.key === "Enter" || event.key === " ") && !writes(nodeOf(event));
    lastByKey = true;
    // The rest of the press before: a key held down, or a hurried second one.
    if (press && quiet?.node === nodeOf(event) && (event.repeat || event.timeStamp < quiet.until)) {
      if (event.repeat) quiet.until = event.timeStamp + QUIET_MS;
      event.preventDefault();
      event.stopImmediatePropagation();
      return;
    }
    if (press && quiet?.node === nodeOf(event)) quiet = null;
    if (place) place.pressed = press;
  }, true);

  /** The node next to `from` for an arrow key, Home or End, in a row, a column or a grid; null at the edge. */
  function next(key, from, nodes) {
    const at = nodes.indexOf(from);
    if (at < 0) return /^(Arrow|Home$|End$)/.test(key) ? nodes[0] || null : null;
    if (key === "Home" || key === "End") return nodes.at(key === "Home" ? 0 : -1) || null;
    if (key === "ArrowLeft" || key === "ArrowRight") return nodes[key === "ArrowRight" ? at + 1 : at - 1] || null;
    if (key !== "ArrowUp" && key !== "ArrowDown") return null;
    const way = key === "ArrowDown" ? 1 : -1;
    const middle = (node) => {
      const { left, top, width, height } = node.getBoundingClientRect();
      return [left + width / 2, top + height / 2];
    };
    const [x, y] = middle(from);
    let best = null, least = Infinity;
    for (const node of nodes) {
      const [nx, ny] = middle(node), along = (ny - y) * way, cost = along + Math.abs(nx - x) * 2.5;
      if (node !== from && along > 1 && cost < least) [best, least] = [node, cost];
    }
    return best;
  }
  /** Gives `node` the keyboard, and the mark with it: a key led there, perhaps one that was pressed in another frame. */
  function go(node) {
    // Set before, so that a page that follows the keyboard knows it at once.
    node.setAttribute("data-el-by-key", "");
    node.focus({ preventScroll: true, focusVisible: true });
    if (node.getRootNode().activeElement !== node || node.matches(":focus-visible")) node.removeAttribute("data-el-by-key");
    else node.addEventListener("blur", () => node.removeAttribute("data-el-by-key"), { once: true });
  }
  if (whole) window.elastosKeyboard = { next, go, within: attend };

  // On the window, so that a page that has keys of its own for a group comes first.
  const GROUP_OF = { radio: "radiogroup", tab: "tablist", option: "listbox", menuitem: "menu", menuitemradio: "menu", menuitemcheckbox: "menu" };
  const groupOf = (item) => {
    const role = item?.getAttribute?.("role") || "";
    return Object.hasOwn(GROUP_OF, role) ? item.closest(`[role=${GROUP_OF[role]}]`) : null;
  };
  const membersOf = (group, role) => [...group.querySelectorAll("[role]")].filter((node) =>
    GROUP_OF[node.getAttribute("role")] === GROUP_OF[role] && !node.disabled && node.getAttribute("aria-disabled") !== "true"
    && node.checkVisibility?.() !== false);

  listen("keydown", (event) => {
    const item = nodeOf(event);
    const group = groupOf(item);
    if (!group || event.defaultPrevented || event.isComposing || event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return;
    const role = item.getAttribute("role");
    const items = membersOf(group, role);
    const at = items.indexOf(item);
    if (at < 0) return;
    let to = null;
    if (event.key.length === 1 && event.key !== " " && (role === "option" || GROUP_OF[role] === "menu")) {
      const letter = event.key.toLocaleLowerCase();
      to = [...items.slice(at + 1), ...items.slice(0, at)].find((node) => words(node).toLocaleLowerCase().startsWith(letter));
    } else if (GROUP_OF[role] !== "menu" || !["ArrowLeft", "ArrowRight"].includes(event.key)) {
      to = next(event.key, item, items);
      // Choices, tabs and menus go round; a long list ends at its end.
      const step = { ArrowUp: -1, ArrowLeft: -1, ArrowDown: 1, ArrowRight: 1 }[event.key];
      if (!to && step && (role !== "option")) to = items[(at + step + items.length) % items.length];
    }
    if (!to) return;
    event.preventDefault();
    if (to === item) return;
    to.focus();
    to.scrollIntoView?.({ block: "nearest", inline: "nearest" });
    // One of these is always chosen, so the keyboard chooses as it goes.
    if (role === "radio" || role === "tab") to.click();
  });

  // A list is one stop for Tab, however long it is: the entry where the person
  // was last, or its first. Only what changes is touched, for long lists.
  const stops = new Map(); // list -> its stop
  const optionsIn = (node) => (node instanceof Element ? [...(node.matches("[role=option]") ? [node] : []), ...node.querySelectorAll("[role=option]")] : []);
  function stopAt(list, item) {
    const before = stops.get(list);
    if (!before) {
      for (const other of optionsIn(list)) other.tabIndex = -1;
    } else if (before !== item) {
      before.tabIndex = -1;
    }
    item.tabIndex = 0;
    stops.set(list, item);
  }
  root.addEventListener("focusin", (event) => {
    const list = event.target.getAttribute?.("role") === "option" && groupOf(event.target);
    if (list && !list.hasAttribute("aria-activedescendant")) stopAt(list, event.target);
  }, { signal });
  watch((records) => {
    if (stops.size === 0) return;
    for (const [list, stop] of stops) {
      if (!list.isConnected) stops.delete(list);
      else if (!list.contains(stop)) {
        const first = list.querySelector("[role=option]");
        if (first) stopAt(list, first);
      }
    }
    for (const { target, addedNodes } of records) {
      const list = addedNodes.length ? target.closest?.("[role=listbox]") : null;
      if (!stops.has(list)) continue;
      for (const node of addedNodes) {
        for (const item of optionsIn(node)) if (item !== stops.get(list)) item.tabIndex = -1;
      }
    }
  }, { childList: true, subtree: true });

  // A question that covers the page keeps Tab inside, unless it does so itself.
  const TABBED = "a[href],button,input:not([type=hidden]),select,textarea,summary,iframe,[tabindex],[contenteditable=true]";
  listen("keydown", (event) => {
    if (event.key !== "Tab" || event.defaultPrevented || event.altKey || event.ctrlKey || event.metaKey) return;
    const question = nodeOf(event).closest?.("[aria-modal=true]");
    if (!question) return;
    const stops = [...question.querySelectorAll(TABBED)].filter((node, _index, all) => node.tabIndex >= 0 && usable(node)
      // Tab meets the chosen one of some radio buttons only.
      && (node.type !== "radio" || node.checked || !all.some((other) => other.type === "radio" && other.name === node.name && other.checked)));
    const at = stops.indexOf(nodeOf(event));
    const to = event.shiftKey ? (at <= 0 ? stops.at(-1) : null) : at === stops.length - 1 ? stops[0] : null;
    if (!to) return;
    event.preventDefault();
    to.focus();
  });

  // Shift+F10 and the menu key open the menu of the place that has the keyboard,
  // also where the system has no such key. A page asks for the same event as
  // for a press with the right mouse button.
  let openedAt = -Infinity;
  listen("keydown", (event) => {
    const asks = event.key === "ContextMenu" || (event.key === "F10" && event.shiftKey);
    if (!asks || event.defaultPrevented || event.altKey || event.ctrlKey || event.metaKey || writes(nodeOf(event))) return;
    const holder = root.activeElement;
    const node = root.getElementById(holder?.getAttribute?.("aria-activedescendant") || "") || holder;
    if (!node || node === document.body) return;
    const { left, top, width, height } = node.getBoundingClientRect();
    const menu = new MouseEvent("contextmenu", { bubbles: true, cancelable: true, composed: true,
      clientX: left + Math.min(width / 2, 60), clientY: top + Math.min(height / 2, 40) });
    if (node.dispatchEvent(menu)) return;
    openedAt = event.timeStamp;
    event.preventDefault();
  });
  window.addEventListener("pointerdown", () => { openedAt = -Infinity; }, { capture: true, signal });
  listen("contextmenu", (event) => {
    // The same press, told once more by a system that has the key.
    if (!event.isTrusted || event.timeStamp - openedAt > 500) return;
    openedAt = -Infinity;
    event.preventDefault();
    event.stopImmediatePropagation();
  }, true);

  if (!passOn) return;

  if (whole) {
  window.addEventListener("pointerdown", () => { byPointer = true; }, true);
  window.addEventListener("keydown", () => { byPointer = false; }, true);
  window.addEventListener("blur", () => {
    byPointer = false;
    // An app in a frame of this page has the keyboard now, and is its own place.
    if (document.activeElement?.tagName === "IFRAME") place = null;
  });
  window.addEventListener("focus", () => {
    const now = document.activeElement;
    if (byPointer || !place?.node.isConnected || (now && now !== document.body)) return;
    go(place.node);
  });
  }

  function homeKey(event) {
    const { key, code, altKey: alt, ctrlKey: ctrl, metaKey: meta, shiftKey: shift } = event;
    const primary = (ctrl || meta) && !(ctrl && meta);
    if (key === "F6" && !alt && !ctrl && !meta) return shift ? "previous-area" : "next-area";
    if (key === "Tab" && alt && !primary) return "windows";
    if (code === "Space" && primary && !alt && !shift) return "search";
    if (key === "`" && primary && !alt && !shift) return "next-window";
    if (key === "/" && primary && !alt && !shift) return "shortcuts";
    // These also mean something to a person who is writing.
    if (writes(nodeOf(event))) return "";
    if (key === "F3" && !alt && !primary) return "overview";
    if (primary && alt && !shift) return { ArrowLeft: "window-left", ArrowRight: "window-right", ArrowUp: "window-larger", ArrowDown: "window-smaller" }[key] || "";
    if (primary && !alt && !shift) return { w: "close-window", W: "close-window", m: "minimize-window", M: "minimize-window" }[key] || "";
    return "";
  }

  function hand(event) {
    // The desktop itself takes these keys and has nobody to pass them on to.
    if (event.defaultPrevented || event.isComposing || event.repeat || (whole && document.body.dataset.homeGui !== undefined)) return;
    const key = homeKey(event);
    if (!key) return;
    event.preventDefault();
    passOn({ type: "elastos:home-key", key });
  }
  // Put at the end of the line for each key: what an app does with a key on the
  // window comes first, however late the app began to listen there.
  const last = whole ? hand : (event) => { if (nodeOf(event)?.getRootNode?.() === root) hand(event); };
  window.addEventListener("keydown", () => {
    window.removeEventListener("keydown", last);
    window.addEventListener("keydown", last, { signal });
  }, { capture: true, signal });
  }

  attend(document, { passOn: window.parent === window ? null : (message) => window.parent.postMessage(message, "*") });
})();
