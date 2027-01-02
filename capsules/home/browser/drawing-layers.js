// What stands over one window of an app: its own dialogs, and Home's questions
// above them. Each covers its window and nothing else. The app beside it and
// Home itself go on, so no app can stop them with a dialog, and none can draw
// over a question of Home.
//
// A plain module without imports. Vendored by `just vendor-ui`.

const nobody = () => [document.body, null].includes(document.activeElement);

/** What has the keyboard in the tree of this element. A window in Home's page has
    a tree of its own, and the page itself sees only that window. */
export const focusedBy = (node) => node.getRootNode().activeElement ?? null;

const REACHED = "a[href], button, input, select, textarea, [tabindex]";
/** What Tab goes through in a dialog. Of a group of round buttons it is one. */
function reached(box) {
  const all = [...box.querySelectorAll(REACHED)]
    .filter((node) => node.tabIndex >= 0 && !node.disabled && node.type !== "file" && node.getClientRects().length > 0);
  const group = (node) => all.filter((other) => other.type === "radio" && other.name === node.name);
  return all.filter((node) => node.type !== "radio" || node.checked
    || (group(node)[0] === node && !group(node).some((other) => other.checked)));
}

/** `takesKeys()` says whether the person works in this window, and nothing of
    Home stands over all of them. What opens in
    another one waits with the keyboard until they come there. */
export function createLayers({ box: window, root, over, life, takesKeys, opens }) {
  const shade = document.createElement("div");
  shade.className = "s-shade";
  shade.setAttribute("aria-hidden", "true");
  shade.hidden = true;
  over.prepend(shade);
  // The lowest first. Those of Home stand behind all of the app.
  const stack = [];
  const top = () => stack.at(-1);
  let held = false;
  // Where the keyboard was in this window.
  let last = null;
  let before = null;
  // What gets it when the person comes.
  let waits = null;
  life.listen(window, "focusin", (event) => {
    last = event.target;
    waits = null;
  });

  /** Who asks here hears when the person had the time to read it: the window is
      in front, and nothing stands over the question. An app chooses the moment
      of a question, and an answer must not lie under a press that was meant for
      something else. */
  function readers() {
    for (const layer of stack) {
      const { reads } = layer;
      if (!reads) continue;
      const seen = layer === top() && !held && takesKeys() && document.visibilityState !== "hidden";
      if (seen === reads.seen) continue;
      reads.seen = seen;
      reads.stop();
      const told = (read) => {
        reads.done = read;
        reads.tell(read);
      };
      if (seen) reads.stop = life.after(reads.ms, () => told(true));
      else told(false);
    }
  }
  life.listen(document, "visibilitychange", readers);

  function settle() {
    root.inert = held || stack.length > 0;
    shade.hidden = stack.length === 0;
    shade.style.zIndex = String(stack.length * 2);
    stack.forEach((layer, at) => {
      layer.box.inert = held || layer !== top();
      layer.box.style.zIndex = String(at * 2 + 3);
    });
    readers();
  }

  function into(layer) {
    // Whoever comes to a question begins where Enter says no.
    const own = layer.reads?.done !== false && layer.box.contains(last) && last.isConnected ? last : null;
    // Not `autofocus`: a browser gives such a one the keyboard by itself, also in a
    // window behind the one that the person works in.
    const to = own || layer.first?.() || layer.box.querySelector("[data-first]:not(:disabled)") || reached(layer.box)[0] || layer.box;
    if (to === layer.box) layer.box.tabIndex = -1;
    to.focus({ preventScroll: true });
    if (!own) layer.arrived?.(to);
  }

  /** The keyboard goes back to where it was in this window. */
  function focus() {
    const there = (node) => node?.isConnected && window.contains(node) && !node.closest("[inert]") && node.getClientRects().length > 0;
    const { node, how } = waits || {};
    waits = null;
    if (there(node)) how();
    else if (top() && !held) into(top());
    else if (there(last)) last.focus({ preventScroll: true });
    else if (!held) {
      root.tabIndex = -1;
      root.focus({ preventScroll: true });
    }
  }

  const layers = {
    /** Shows a dialog. `home`: a question of Home. `first()` is what gets the
        keyboard, `arrived(node)` hears that it has it, `outside()` is a press
        beside the dialog, and `reads: [ms, tell]` hears whether it was read.
        Escape makes the event `cancel`, as in a browser. */
    open(box, { home = false, first, arrived, outside, reads } = {}) {
      if (!life.live()) return;
      if (stack.some((layer) => layer.box === box)) return;
      opens?.();
      // On the whole display nobody would see it.
      if (window.querySelector(":fullscreen")) document.exitFullscreen().catch(() => {});
      const now = focusedBy(window);
      const layer = { box, home, first, arrived, outside, before: window.contains(now) ? now : last };
      if (reads) layer.reads = { ms: reads[0], tell: reads[1], seen: false, done: false, stop() {} };
      const place = home ? stack.length : stack.filter((other) => !other.home).length;
      stack.splice(place, 0, layer);
      if (!box.isConnected) over.append(box);
      box.setAttribute("open", "");
      settle();
      if (layer === top() && takesKeys()) into(layer);
    },
    close(box) {
      const at = stack.findIndex((layer) => layer.box === box);
      if (at < 0) return;
      const [layer] = stack.splice(at, 1);
      layer.reads?.stop();
      const had = box.contains(focusedBy(window)) || nobody();
      box.removeAttribute("open");
      box.inert = false;
      settle();
      if (!had || !takesKeys()) {
        if (layer.before) last = layer.before;
        return;
      }
      if (layer.before?.isConnected && !layer.before.closest("[inert]")) layer.before.focus({ preventScroll: true });
      else focus();
    },
    /** The app is over or out of reach: nothing in its window takes a press
        until it goes on, and the keyboard is where it was then. */
    hold(on) {
      if (held === on) return;
      held = on;
      if (on) before = last;
      else last = before;
      settle();
      if (!on && takesKeys() && nobody()) focus();
    },
    focus,
    /** The window came in front or went behind. */
    seen: readers,
    /** The app or Home puts the keyboard there. The person has it at once in the
        window that they work in, and in another one when they come. `here` says
        what counts as this window, for a page with a window of its own. */
    give(node, how = node.focus.bind(node, { preventScroll: true }), here = takesKeys()) {
      if (here) how();
      else waits = { node, how };
    },
    /** Whoever asks here hears that the window ended, and nobody answers. */
    ends: life.ends,
  };

  function keys(event) {
    const layer = top();
    if (!layer || held || event.defaultPrevented) return;
    if (event.key === "Escape" && !event.isComposing && event.keyCode !== 229) {
      event.preventDefault();
      event.stopPropagation();
      layer.box.dispatchEvent(new Event("cancel", { cancelable: true }));
    } else if (event.key === "Tab" && layer.box.contains(event.target)) {
      // Behind the last one comes the first one again. Not every browser stops
      // at a button by itself, and one would leave the dialog there.
      const all = reached(layer.box);
      const at = all.indexOf(event.target);
      event.preventDefault();
      (at < 0 ? all.at(event.shiftKey ? -1 : 0) : all.at((at + (event.shiftKey ? -1 : 1)) % all.length))?.focus();
    }
  }
  life.listen(window, "keydown", keys);
  // Nothing has the keyboard, and the person works here.
  life.listen(document, "keydown", (event) => { if (nobody() && takesKeys()) keys(event); });
  // A press beside the dialog leaves the keyboard in it.
  shade.addEventListener("pointerdown", (event) => event.preventDefault());
  shade.addEventListener("mousedown", (event) => event.preventDefault());
  shade.addEventListener("click", () => top()?.outside?.());
  life.ends(() => { stack.length = 0; });
  return layers;
}
