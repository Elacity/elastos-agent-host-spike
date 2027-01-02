/* Home link status, shell side. The host says when this Home's gateway stops
   answering (`home:link-status`, home/browser/home-link-status.js). The bar
   shows a quiet "Reconnecting…" and Notification Centre explains it, both
   keyed on body[data-home-link]. When Home stays silent, both say how to start
   it. Presentation only. docs/HOME_MOBILE.md. */

import "./words.js";
export const HOME_LINK_RECONNECTING = "reconnecting";
export const HOME_LINK_STOPPED = "stopped";
const BAR_STATUS_TEXT = say("home-gui.reconnecting");
// The page cannot know whether Home stopped or the way to it is cut.
export const HOME_START_TEXT = say("home-gui.home_does_not_answer_if_its_computer_was");

// What a stopped Home asks for now, for a panel that is drawn later.
const asksFor = new WeakMap();
export const homeStartText = (doc = document) => asksFor.get(doc) || "";

// `automatic` is what Home said of its start: it has an icon then. Nothing is
// known of it for a Home from the command line.
// Anything but a boolean `reachable` is ignored.
export function applyHomeLinkStatus(message, doc = document, automatic) {
  if (typeof message?.reachable !== "boolean") {
    return;
  }
  const stopped = !message.reachable && message.stopped === true;
  if (message.reachable) {
    delete doc.body.dataset.homeLink;
  } else {
    doc.body.dataset.homeLink = stopped ? HOME_LINK_STOPPED : HOME_LINK_RECONNECTING;
  }
  const how = typeof automatic !== "boolean" ? HOME_START_TEXT
    : automatic ? say("home-gui.home_auto_on") : say("home-gui.home_auto_off");
  asksFor.set(doc, stopped ? how : "");
  const barStatus = doc.querySelector("#toolbar-link-status-text");
  if (barStatus) {
    barStatus.textContent = message.reachable ? "" : stopped ? how : BAR_STATUS_TEXT;
  }
  const start = doc.querySelector("#notification-center-link-start");
  if (start) {
    start.textContent = stopped ? how : "";
  }
}
