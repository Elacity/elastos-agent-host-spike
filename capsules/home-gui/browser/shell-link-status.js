/* Home link status, shell side. The host says when this Home's gateway stops
   answering (`home:link-status`, home/browser/home-link-status.js). The bar
   shows a quiet "Reconnecting…" and Notification Centre explains it, both
   keyed on body[data-home-link]. When Home stays silent, both say how to start
   it. Presentation only. docs/HOME_MOBILE.md. */

export const HOME_LINK_RECONNECTING = "reconnecting";
export const HOME_LINK_STOPPED = "stopped";
const BAR_STATUS_TEXT = "Reconnecting…";
// The page cannot know whether Home stopped or the way to it is cut.
export const HOME_START_TEXT = "Home does not answer. If its computer was restarted or the terminal window of Home was closed, open a terminal there and run: elastos home --browser";

// Anything but a boolean `reachable` is ignored.
export function applyHomeLinkStatus(message, doc = document) {
  if (typeof message?.reachable !== "boolean") {
    return;
  }
  const stopped = !message.reachable && message.stopped === true;
  if (message.reachable) {
    delete doc.body.dataset.homeLink;
  } else {
    doc.body.dataset.homeLink = stopped ? HOME_LINK_STOPPED : HOME_LINK_RECONNECTING;
  }
  const barStatus = doc.querySelector("#toolbar-link-status-text");
  if (barStatus) {
    barStatus.textContent = message.reachable ? "" : stopped ? HOME_START_TEXT : BAR_STATUS_TEXT;
  }
  const start = doc.querySelector("#notification-center-link-start");
  if (start) {
    start.textContent = stopped ? HOME_START_TEXT : "";
  }
}
