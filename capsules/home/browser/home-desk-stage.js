// The place of the desktop on Home's page (docs/HOME_DESK.md). The rest of Home
// speaks to it as to any part that is not its own: with messages, and never with
// more than such a part would hear.
import "./words.js";
import { lateFile } from "./home-later-part.js";
import { topQuestion } from "./home-top-question.js";

const PAGE = "/home/desktop";
const EMPTY = "about:blank";

/** The address that stands for a desktop, with the name by which Home knows it. */
export const deskRoute = (origin, name) =>
  `${PAGE}?${new URLSearchParams({ home_origin: origin })}#${new URLSearchParams({ home_token: name })}`;

/** What the rest of Home uses for the desktop in `place`. `failed(error)` hears that one did not open. */
export function createDeskStage(place, { token = () => "", failed = () => {}, page = document, view = window, load = lateFile((again) => import(`/apps/home/gui/desk/here.js?v=home-desk-1${again}`)) } = {}) {
  const heard = new EventTarget();
  let address = "";
  let title = "";
  let unseen = true;
  let here = null;
  const show = () => { place.hidden = unseen || !here; };

  // Two ways, each with the order and the copies of a window's messages.
  function open(route) {
    const now = { end: () => {}, ways: new MessageChannel() };
    const { port1: ours, port2: theirs } = now.ways;
    now.window = Object.freeze({ postMessage: (message, _target, transfer = []) => ours.postMessage(message, transfer) });
    ours.onmessage = ({ data }) => {
      if (here !== now) return;
      const event = new MessageEvent("message", { data, origin: "null" });
      Object.defineProperty(event, "source", { value: now.window });
      view.dispatchEvent(event);
    };
    const url = new URL(route, view.location.href);
    const acts = [];
    theirs.onmessage = ({ data }) => { for (const act of acts) if (here === now) act(data); };
    const home = { post: (message) => theirs.postMessage(message), hear: (act) => { acts.push(act); } };
    here = now;
    if (url.pathname !== PAGE) return void Promise.resolve().then(() => failed(new Error(say.english("home.the_view_did_not_start"))));
    // A place that tells of each change would read out all that happens on a desktop.
    place.parentElement?.setAttribute("aria-live", "off");
    void load().then(({ openDesktop }) => openDesktop(place, {
      home, live: () => here === now, authority: token,
      homeToken: new URLSearchParams(url.hash.slice(1)).get("home_token") || "",
      homeOrigin: url.searchParams.get("home_origin") || "",
      asks: () => topQuestion(page) !== null || page.querySelector("#home-unlock")?.hidden === false,
    })).then((end) => {
      if (here !== now) return end();
      now.end = end;
      // Whoever waits for the desktop hears that it is there.
      return heard.dispatchEvent(new Event("load"));
    }).catch((error) => {
      console.error("the desktop did not open", error);
      if (here === now) failed(error);
    });
  }

  function close() {
    const now = here;
    if (!now) return;
    now.end();
    here = null;
    place.parentElement?.setAttribute("aria-live", "polite");
    // What the desktop said last is still on its way out.
    view.setTimeout(() => now.ways.port1.close(), 0);
    place.replaceChildren();
  }

  return {
    get contentWindow() { return here ? here.window : null; },
    dataset: place.dataset,
    get title() { return title; },
    set title(next) { title = next; },
    get hidden() { return unseen; },
    set hidden(on) { unseen = Boolean(on); show(); },
    get src() { return address; },
    set src(next) {
      close();
      address = next;
      if (next && next !== EMPTY) open(next);
      show();
    },
    getAttribute: (name) => (name === "src" ? address || null : place.getAttribute(name)),
    addEventListener: (...given) => heard.addEventListener(...given),
    removeEventListener: (...given) => heard.removeEventListener(...given),
    set failed(act) { failed = act; },
  };
}
