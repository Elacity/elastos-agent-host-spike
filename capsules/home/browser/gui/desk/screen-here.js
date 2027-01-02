// The larger screen of an app in a window of the desktop, when that stands in
// Home's own page: no page and no frame, and the desktop and Home hold it as if
// it had both. It has a window that they send messages to, it loads an address,
// and it takes the keyboard. So all that they check of an app they check here.
import "../words.js";
import { writes } from "../screen/home-keys.js";
import { openWindow } from "../screen/window.js";
import { SHELL_LAYOUT_MESSAGE } from "../shell-capsule-layout.js?v=home-20261101d";

// Whoever wrote a letter so recently is still writing.
const WRITES_MS = 4_000;

// These are the app's own business. The desktop hears of a press on an app that
// it came, so that the window comes forward, and nothing else.
const OF_THE_APP = ["click", "dblclick", "contextmenu", "input", "change", "dragstart", "wheel"];

/** What all windows of one desktop share. The person works in one of them: a
    window whose place in it went away hears nothing of that by itself. */
export function createDrawing(shared) {
  const drawing = { ...shared, front: null, place: null, wrote: { frame: null, at: 0 },
    /** Where the person has written a letter a moment ago. */
    writesIn: () => (performance.now() - drawing.wrote.at < WRITES_MS ? drawing.wrote.frame : null) };
  // Who presses beside it, or goes on somewhere else with the keyboard, leaves
  // the window that they worked in. A question that Home puts over all windows
  // is no such step, and no press on its buttons: the person is back after it.
  const leaves = (event) => {
    if (!drawing.front || event.composedPath().includes(drawing.place)) return;
    if (shared.asks()) return;
    drawing.ends(drawing.front);
  };
  for (const type of ["pointerdown", "focusin"]) shared.life.listen(document, type, leaves, true);
  /** This window is not the one that the person works in any more. */
  drawing.ends = (screen) => {
    if (drawing.front !== screen) return;
    [drawing.front, drawing.place] = [null, null];
    screen?.setActive(false);
  };
  return drawing;
}

export function createScreenFrame(drawing) {
  const { life, asks, moving, news } = drawing;
  const frame = document.createElement("div");
  frame.dataset.frame = "screen";
  let address = "";
  let own = null;

  // As from the window of a frame: copies, one after the other, a moment later.
  const { port1: theirs, port2: ours } = new MessageChannel();
  const self = Object.freeze({ postMessage: (message) => theirs.postMessage({ to: message }) });
  ours.onmessage = ({ data: { to } }) => {
    if (!own || !to || typeof to !== "object") return;
    own.fromHome(to);
    own.fromDesktop(to);
    // What lay over the window may be gone, and what had the keyboard before with
    // it: no event says so, and the person is in this window again. Not when
    // another window has come in front meanwhile.
    if (to.type !== SHELL_LAYOUT_MESSAGE) return;
    const behind = frame.closest(".window")?.classList.contains("window-active") === false;
    if (behind && !frame.contains(document.activeElement)) drawing.ends(own.screen);
    else active();
  };
  theirs.onmessage = ({ data }) => {
    if (!own) return;
    const event = new MessageEvent("message", { data, origin: "null" });
    Object.defineProperty(event, "source", { value: self });
    window.dispatchEvent(event);
  };
  const says = (message) => ours.postMessage(message);

  function open(next) {
    if (own) drawing.ends(own.screen);
    own?.end();
    address = next;
    own = openWindow(new URL(next), {
      embedded: true, sends: says, tells: says, covered: asks,
      draw: { moving, news }, tree: () => frame.firstElementChild?.shadowRoot,
    });
    own.screen.mount(frame);
    active();
    // Nothing has to be loaded, so the window is there as soon as this is.
    queueMicrotask(() => frame.dispatchEvent(new Event("load")));
  }

  // What had the keyboard can go, as a button just pressed, and Safari can leave
  // it in a closed box. The person is still here, and reads the next question.
  function active({ left = false } = {}) {
    if (!own) return;
    const at = document.activeElement;
    const nobody = !at || at === document.body || at.matches("dialog:not([open]) *, [hidden] *");
    const on = !left && document.hasFocus() && (frame.contains(at) || (nobody && drawing.front === own.screen));
    if (on && drawing.front !== own.screen) {
      drawing.front?.setActive(false);
      [drawing.front, drawing.place] = [own.screen, frame];
    }
    own.screen.setActive(on);
  }
  frame.addEventListener("focusin", () => active());
  frame.addEventListener("focusout", ({ relatedTarget }) => {
    if (!frame.contains(relatedTarget)) active({ left: relatedTarget !== null });
  });
  life.listen(window, "blur", () => active());
  life.listen(window, "focus", () => active());
  life.listen(document, "visibilitychange", () => own?.looks());
  for (const type of OF_THE_APP) frame.addEventListener(type, (event) => event.stopPropagation());
  frame.addEventListener("keydown", (event) => {
    if (writes(event.composedPath()[0])) drawing.wrote = { frame, at: performance.now() };
    own?.key(event);
  });

  const close = () => {
    if (own) drawing.ends(own.screen);
    own?.end();
    own = null;
    ours.close();
  };
  const over = life.ends(close);
  return Object.defineProperties(frame, {
    contentWindow: { get: () => (own ? self : null) },
    src: { get: () => address, set: open },
    focus: { value: () => own?.screen.focus() },
    /** Whether the window may close: false while something written is not saved. */
    asks: { value: () => (own ? own.screen.close() : Promise.resolve(true)) },
    close: { value: () => { over(); close(); } },
    /** `act` puts the window to another place. What is scrolled stays so. */
    moves: { value(act) {
      const aside = document.createElement("div");
      own?.screen.mount(aside);
      act();
      own?.screen.mount(frame);
    } },
  });
}
