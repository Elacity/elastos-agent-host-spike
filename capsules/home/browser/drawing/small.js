// The small screen of a sealed app, wherever Home has a place for it: in a
// window, beside the windows, or over them. Held by the calls of
// drawing-mount.js, as the larger screen is.
//
//   const screen = mountSmallScreen({ app, run, window: 0 }, { title, home });
//   screen.mount(holder);
//
// `run` is the name under which Home runs the app. `home` is what Home does for
// this window, and all of it is there in each place:
//   read(signal, after, inFront)   the screen of the app, or an error with
//                              `status`; whether the person has it in front of them
//   press, submit, change, picker(body)   what the person did
//   chooser(choice)            Home's own window for a file; without it the list
//                              of the small screen itself
//   copyFrom(app), drawFrom(app)   for the apps that may copy a code or draw one
//   checkAuthority()           whether the same person is still signed in
//   question: { read(run), answer(body), openInbox() }   what the app waits for,
//                              asked over its own window
//   covered()                  whether Home itself asks something over all windows
//   ended(), drawn()           the app is over; its first screen is there
import { createLayers } from "../drawing-layers.js";
import { createMount } from "../drawing-mount.js";
import { createAppQuestion } from "../home-app-question.js?v=home-app-question-1";
import { startHomeFrame, unsentIn } from "../home-frame.js?v=home-31-2";
import "../words.js";

const EVERY_MS = 2000;
// Empty answers in a row until the app counts as ended.
const MISSES = 3;
const STYLES = ["../elastos-ui.css", "./small.css"];
const LOOKS = ["data-el-theme", "data-el-form-factor"];

let sheets = null;
function styles() {
  sheets ??= Promise.all(STYLES.map(async (name) => {
    const address = new URL(name, import.meta.url);
    const answer = await fetch(address);
    if (!answer.ok) throw new Error(String(answer.status));
    return new CSSStyleSheet({ baseURL: address.href }).replace(await answer.text());
  }));
  sheets.catch(() => { sheets = null; });
  return sheets;
}

const make = (tag, className, parent, attributes = {}) => {
  const node = document.createElement(tag);
  node.className = className;
  for (const [name, value] of Object.entries(attributes)) node.setAttribute(name, value);
  parent.append(node);
  return node;
};

export const mountSmallScreen = (identity, options) =>
  createMount(identity, (place) => drawSmallScreen(place, options));

function drawSmallScreen({ run, life }, { title, home }) {
  const place = document.createElement("div");
  const tree = place.attachShadow({ mode: "open" });
  const box = make("div", "v-window", tree);
  const root = make("section", "v-screen", box, { role: "region", "aria-label": title, id: "app" });
  const status = make("p", "v-status", box, { role: "status" });
  const over = make("div", "v-layers", box);
  root.dataset.app = run;
  root.dataset.title = title;

  let visible = false;
  let active = false;
  const layers = createLayers({ box, root, over, life, takesKeys: () => visible && active && !home.covered?.() });
  // Whoever gives this window the keyboard back gives it to where it was.
  place.focus = () => layers.focus();

  // Light or dark, and a phone: what Home says of its page counts here too.
  const page = document.documentElement;
  const dress = () => { for (const name of LOOKS) box.setAttribute(name, page.getAttribute(name) || ""); };
  const looks = new MutationObserver(dress);
  looks.observe(page, { attributes: true, attributeFilter: LOOKS });
  life.ends(() => looks.disconnect());
  dress();

  let misses = 0;
  let drawn = false;
  async function read(signal, after) {
    if (tree.adoptedStyleSheets.length === 0) tree.adoptedStyleSheets = await styles();
    const inFront = visible && active && !document.hidden && !home.covered?.();
    const frame = await home.read(signal, after, inFront);
    const there = Array.isArray(frame?.nodes) && frame.nodes.length > 0;
    misses = there ? 0 : misses + 1;
    if (misses === MISSES) home.ended?.();
    if (there && !drawn) {
      drawn = true;
      home.drawn?.();
    }
    return frame;
  }
  let again = () => {};
  let ask = () => {};
  startHomeFrame(root, read, EVERY_MS, {
    watchMedia: true, status, signal: life.signal, layers: { over, layers },
    hidden: () => !visible || document.hidden,
    onRefresh: (repoll) => { again = repoll; },
    press: home.press, submit: home.submit, change: home.change, picker: home.picker, chooser: home.chooser,
    copyFrom: home.copyFrom, drawFrom: home.drawFrom, checkAuthority: home.checkAuthority,
  });
  life.listen(document, "visibilitychange", () => again());
  // One question at a time, and in the window where the person is. The others
  // wait in Inbox and behind their windows.
  if (home.question) {
    const questions = createAppQuestion({
      ...home.question, document, layers, clock: globalThis,
      shown: () => (visible && active && !home.covered?.() ? run : ""), answered: () => again(),
    });
    ask = questions.look;
    questions.start();
    life.ends(() => questions.stop());
  }

  // Where the person was, when the window goes to another place.
  let had = null;
  let at = 0;
  let warned = false;
  // What they write after the warning was not in it.
  life.listen(box, "input", () => { warned = false; });
  return {
    root: place,
    update({ title: next } = {}) {
      if (typeof next === "string" && next) {
        root.dataset.title = next;
        root.setAttribute("aria-label", next);
      }
      // News in Home: look now, not at the next turn.
      again();
    },
    setVisible(on) {
      visible = on;
      again();
      layers.seen();
    },
    setActive(on) {
      active = on;
      layers.seen();
      if (on) void ask();
    },
    leaves() {
      had = tree.activeElement;
      at = root.scrollTop;
    },
    arrives() {
      root.scrollTop = at;
      if (had) layers.give(had);
      had = null;
    },
    focus: layers.focus,
    /** What stands in a field here was not sent to anybody yet. */
    close() {
      if (warned || !unsentIn(root)) return true;
      warned = true;
      life.after(20_000, () => { warned = false; });
      status.textContent = say("home.what_you_wrote_here_is_not_sent");
      return false;
    },
  };
}
