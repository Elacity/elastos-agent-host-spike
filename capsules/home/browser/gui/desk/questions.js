// A question where it belongs: over the app that needs the answer, in the room
// that it is about, or in Home's notice. What a person sees and presses there is
// Inbox's own page with one request (`presentation=question`). The desktop only
// gives it a place. It cannot answer, and neither can the app below it.
import "../words.js";
import { ALLOW, sandboxFor, screenOf } from "./contents.js";

const QUESTIONS = Object.freeze({
  browser: { app: "browser", layout: "sheet", title: () => say("home-gui.let_browser_open_websites"), request: "browser-internet:permission" },
  community: { app: "chat-room", layout: "room", title: () => say("home-gui.say_hello_to_the_community"), request: "community-presence:permission" },
  contact: { layout: "notice", title: () => say("home-gui.somebody_wants_to_add_you") },
});
// A room that is smaller than this could cut words or a button off. Then the
// question takes the whole window.
const ROOM_MIN = Object.freeze({ width: 280, height: 360 });
const NOTICE = "notice";
const SIDES = ["left", "top", "width", "height"];
const MOST_HIGH = 2000;

export function createQuestions({
  launch, openInbox, inboxHasPage, focused, preferences, homeOrigin, doc = document, view = window,
}) {
  const asked = new Map();
  // Where the room of each Chat was the last time that it asked.
  const places = new WeakMap();

  // `place` is the part of its own window that the app leaves free, or null when
  // it no longer shows it. Asking again for the same question moves it.
  function inWindow(entry, { question, site = "", place = null }) {
    const about = Object.hasOwn(QUESTIONS, question) ? QUESTIONS[question] : null;
    if (!about || about.app !== entry?.app || !entry.body) return false;
    // A sealed Inbox shows the request in its own window. The room says its place
    // again when its size changes, and the same one again when the person asks to
    // join once more.
    if (!inboxHasPage()) {
      const before = places.get(entry);
      places.set(entry, about.layout === "room" ? place : null);
      if (about.layout === "room" && (!place || (before && SIDES.some((side) => before[side] !== place[side])))) return false;
      openInbox(about.request);
      return true;
    }
    prune();
    const open = asked.get(entry);
    if (about.layout === "room" && !place) {
      if (open?.question === question) finish(open);
      return true;
    }
    if (open?.question === question) {
      open.place = place;
      arrange(open);
      if (open.site !== site) {
        open.site = site;
        open.frame.contentWindow?.postMessage({ type: "elastos:inbox-question", site }, "*");
      }
      takeKeyboard(open);
      return true;
    }
    if (open) finish(open);
    begin({ key: entry, entry, question, about, host: entry.body, site, place, below: entry.frame, request: about.request });
    return true;
  }

  // In Home's notice. `over` runs when the person has answered or somebody else
  // has, `failed` when there is no page to answer on. The answer ends it.
  function inNotice(host, request, { over, failed }) {
    const open = asked.get(NOTICE);
    if (open) finish(open);
    const record = { key: NOTICE, question: "contact", about: QUESTIONS.contact, host, site: "", request, over, failed };
    begin(record);
    return () => finish(record);
  }

  function begin(record) {
    record.layer = doc.createElement("div");
    record.layer.className = "window-question";
    record.layer.dataset.layout = record.about.layout;
    record.frame = doc.createElement("iframe");
    record.frame.className = "window-question-frame";
    record.frame.title = record.about.title();
    record.layer.append(record.frame);
    record.host.append(record.layer);
    asked.set(record.key, record);
    arrange(record);
    mount(record).catch((error) => {
      console.error("home could not show a question", error);
      giveUp(record);
    });
  }

  async function mount(record) {
    // Inbox as a sealed app shows the same request on its own screen.
    if (!inboxHasPage()) return giveUp(record);
    const launched = await launch("inbox", {});
    if (asked.get(record.key) !== record) return undefined;
    const status = typeof launched.launch_status === "string" ? launched.launch_status.trim() : "";
    if (launched.attach_kind !== "iframe" || (status && status !== "launched")) {
      throw new Error(say.english("home-gui.inbox_could_not_be_opened_for_a_question"));
    }
    if (screenOf(launched.route)) return giveUp(record);
    record.frame.setAttribute("sandbox", sandboxFor("inbox"));
    record.frame.setAttribute("allow", ALLOW);
    const route = new URL(launched.route, homeOrigin);
    route.searchParams.set("presentation", "question");
    route.searchParams.set("question", record.question);
    if (record.site) route.searchParams.set("site", record.site);
    if (record.request) route.searchParams.set("notification_id", record.request);
    record.frame.addEventListener("load", () => {
      record.frame.contentWindow?.postMessage({ type: "elastos:ui-preference", preferences: preferences() }, "*");
    });
    record.frame.src = elastosWords.addressed(route.href);
    return undefined;
  }

  function heard(event) {
    const message = event.data;
    if (event.origin !== "null" || message?.type !== "inbox:question") return false;
    const record = [...asked.values()].find((item) => item.frame.contentWindow === event.source);
    if (!record) return false;
    if (message.state === "shown") {
      const height = Number(message.height);
      if (Number.isSafeInteger(height) && height > 0) record.height = Math.min(height, MOST_HIGH);
      const first = !record.shown;
      record.shown = true;
      arrange(record);
      if (first) {
        record.layer.classList.add("is-shown");
        cover(record, true);
        takeKeyboard(record);
      }
    } else if (message.state === "over") {
      finish(record);
      record.over?.();
    } else if (message.state === "failed") {
      giveUp(record);
    }
    return true;
  }

  function arrange({ layer, frame, host, about, place, height }) {
    if (about.layout === "room") {
      const [w, h] = [host.clientWidth, host.clientHeight];
      const fits = place.width >= ROOM_MIN.width && place.height >= ROOM_MIN.height && place.left >= 0 && place.top >= 0
        && place.left + place.width <= w + 1 && place.top + place.height <= h + 1;
      const room = fits ? place : { left: 0, top: 0, width: w, height: h };
      for (const side of SIDES) layer.style[side] = `${room[side]}px`; /* stays */
    } else if (height) {
      frame.style.height = `${height}px`;
    }
  }

  // While a sheet lies over an app, the app below takes no key and no press. A
  // room is a part of its app, which steps back there by itself.
  function cover({ below, about, question }, on) {
    if (!below) return;
    if (about.layout === "sheet") below.inert = on;
    below.contentWindow?.postMessage({ type: "elastos:window-question", question, shown: on }, "*");
  }

  function takeKeyboard(record) {
    if (record.about.layout === NOTICE || !record.shown || !focused(record.entry)) return;
    const active = doc.activeElement;
    if (active && active !== doc.body && !record.host.closest(".window")?.contains(active)) return;
    record.frame.focus({ preventScroll: true });
    record.frame.contentWindow?.postMessage({ type: "elastos:inbox-question", focus: true }, "*");
  }

  function finish(record) {
    if (asked.get(record.key) !== record) return;
    asked.delete(record.key);
    const hadKeyboard = doc.activeElement === record.frame;
    cover(record, false);
    record.layer.remove();
    if (hadKeyboard) record.below?.focus({ preventScroll: true });
  }

  // The question cannot stand here. Inbox itself still has it.
  function giveUp(record) {
    if (asked.get(record.key) !== record) return;
    finish(record);
    if (record.failed) record.failed();
    else if (record.request) openInbox(record.request);
  }

  // A closed window takes its question along.
  function prune() {
    for (const [key, record] of asked) if (!record.layer.isConnected) asked.delete(key);
  }

  view.addEventListener("message", heard);
  return {
    inWindow, inNotice,
    /** The pages of the questions that are open, for a changed look. */
    frames() {
      prune();
      return [...asked.values()].map((record) => record.frame);
    },
  };
}
