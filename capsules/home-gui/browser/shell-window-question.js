import { pushUiPreferencesToFrameWindow, shellState } from "./shell-core.js?v=home-20261101d";
import {
  iframeAllowForLaunch,
  iframeSandboxForLaunch,
  launchHomeTarget,
  openTarget,
} from "./shell-windows.js?v=home-20261101d";

/* A question where it belongs: over the app that needs the answer, in the room
   that it is about, or in Home's notice. What a person sees and presses there is
   Inbox's own page with one request (`presentation=question`). The desktop only
   gives it a place. It cannot answer, and neither can the app below it. */
const QUESTIONS = Object.freeze({
  browser: { layout: "sheet", title: "Let Browser open websites?", notification: "browser-internet:permission" },
  community: { layout: "room", title: "Say hello to the Community?", notification: "community-presence:permission" },
  contact: { layout: "notice", title: "Somebody wants to add you" },
});
/* A room that is smaller than this could cut words or a button off. Then the
   question takes the whole window. */
const ROOM_MIN = Object.freeze({ width: 280, height: 360 });
const asked = new Map();

window.addEventListener("message", onQuestionMessage);

export function askedFrames() {
  prune();
  return [...asked.values()].map((record) => record.frame);
}

/* `place` is the part of its own window that the app leaves free, or null when
   it no longer shows it. Asking again for the same question moves it. */
export function askInWindow(entry, { question, site = "", place = null }) {
  const about = Object.hasOwn(QUESTIONS, question) ? QUESTIONS[question] : null;
  const body = entry?.node?.querySelector(".window-body");
  if (!about || about.layout === "notice" || !body) return false;
  prune();
  const open = asked.get(entry.id);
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
  const record = { id: entry.id, entry, question, about, body, site, place, below: body.querySelector(".window-frame") };
  begin(record, body);
  return true;
}

/* In Home's notice. `over` runs when the person has answered or somebody else
   has, `failed` when there is no page to answer on. */
export function askInNotice(host, notification, { over, failed }) {
  prune();
  const open = asked.get("notice");
  if (open) finish(open);
  const record = { id: "notice", question: "contact", about: QUESTIONS.contact, body: host, site: "", notification, over, failed };
  begin(record, host);
  return () => {
    if (asked.get("notice") === record) finish(record);
  };
}

function begin(record, host) {
  record.layer = document.createElement("div");
  record.layer.className = "window-question";
  record.layer.dataset.layout = record.about.layout;
  record.frame = document.createElement("iframe");
  record.frame.className = "window-question-frame";
  record.frame.title = record.about.title;
  record.layer.append(record.frame);
  host.append(record.layer);
  asked.set(record.id, record);
  arrange(record);
  mount(record).catch((error) => {
    console.error("home could not show a question", error);
    giveUp(record);
  });
}

async function mount(record) {
  const launched = await launchHomeTarget("inbox", {});
  if (asked.get(record.id) !== record) return;
  if (launched.attach_kind !== "iframe"
    || (typeof launched.launch_status === "string" && launched.launch_status.trim() !== "" && launched.launch_status !== "launched")) {
    throw new Error("Inbox could not be opened for a question");
  }
  record.frame.setAttribute("sandbox", iframeSandboxForLaunch(launched));
  record.frame.setAttribute("allow", iframeAllowForLaunch(launched));
  const route = new URL(String(launched.route || ""), window.location.origin);
  route.searchParams.set("presentation", "question");
  route.searchParams.set("question", record.question);
  if (record.site) route.searchParams.set("site", record.site);
  if (record.notification) route.searchParams.set("notification_id", record.notification);
  record.frame.addEventListener("load", () => pushUiPreferencesToFrameWindow(record.frame.contentWindow));
  record.frame.src = route.href;
}

function onQuestionMessage(event) {
  const message = event.data;
  if (event.origin !== "null" || message?.type !== "inbox:question") return;
  const record = [...asked.values()].find((item) => item.frame.contentWindow === event.source);
  if (!record) return;
  if (message.state === "shown") {
    const height = Number(message.height);
    if (Number.isSafeInteger(height) && height > 0) record.height = Math.min(height, 2000);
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
}

function arrange(record) {
  const { layer, frame, body, about, place } = record;
  if (about.layout === "room") {
    const width = body.clientWidth;
    const height = body.clientHeight;
    const fits = place.width >= ROOM_MIN.width && place.height >= ROOM_MIN.height
      && place.left >= 0 && place.top >= 0
      && place.left + place.width <= width + 1 && place.top + place.height <= height + 1;
    const room = fits ? place : { left: 0, top: 0, width, height };
    for (const side of ["left", "top", "width", "height"]) layer.style[side] = `${room[side]}px`;
  } else if (record.height) {
    frame.style.height = `${record.height}px`;
  }
}

/* While a sheet lies over an app, the app below takes no key and no press. A
   room is a part of its app, which steps back there by itself. */
function cover(record, on) {
  if (!record.below) return;
  if (record.about.layout === "sheet") record.below.inert = on;
  record.below.contentWindow?.postMessage({ type: "elastos:window-question", question: record.question, shown: on }, "*");
}

function takeKeyboard(record) {
  if (record.about.layout === "notice" || !record.shown || shellState.activeWindowId !== record.id) return;
  const active = document.activeElement;
  if (active && active !== document.body && !record.entry.node.contains(active)) return;
  record.frame.focus({ preventScroll: true });
  record.frame.contentWindow?.postMessage({ type: "elastos:inbox-question", focus: true }, "*");
}

function finish(record) {
  if (asked.get(record.id) !== record) return;
  asked.delete(record.id);
  const hadKeyboard = document.activeElement === record.frame;
  cover(record, false);
  record.layer.remove();
  if (hadKeyboard) record.below?.focus({ preventScroll: true });
}

/* The question cannot stand here. Inbox itself still has it. */
function giveUp(record) {
  finish(record);
  if (record.failed) record.failed();
  else if (record.about.notification) openTarget("inbox", { query: { notification_id: record.about.notification } });
}

/* A closed window takes its question along. */
function prune() {
  for (const [id, record] of asked) {
    if (!record.layer.isConnected) asked.delete(id);
  }
}
