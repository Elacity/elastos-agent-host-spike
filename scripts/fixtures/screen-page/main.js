// One window of an app with the larger screen, in a page of its own
// (scripts/lib/screen-page.mjs). It knows its address and the ways to the page
// around it. What the window says to that stands in window.js.
import "/apps/home/gui/words.js";
import { openWindow } from "/apps/home/gui/screen/window.js";

const address = new URL(location.href);
const homeOrigin = address.searchParams.get("home_origin") || "";
const embedded = window.top !== window && homeOrigin !== "" && homeOrigin !== "null";
const place = (id) => document.getElementById(id);

const own = openWindow(address, {
  embedded,
  sends: (message) => { if (embedded) window.top.postMessage(message, homeOrigin); },
  tells: window.parent === window ? null : (message) => window.parent.postMessage(message, "*"),
  draw: { alone: true,
    areas: { box: place("screen-window"), root: place("screen"), over: place("screen-over"), said: place("screen-said") } },
  named: (title) => { document.title = say("home-gui.title_elastos", { title }); },
  state: (what) => { document.documentElement.dataset.screen = what; },
});

window.addEventListener("message", (event) => {
  const data = event.data || {};
  if (event.source === window.top && event.origin === homeOrigin) own.fromHome(data);
  if (event.source === window.parent && event.origin === "null") own.fromDesktop(data);
});
window.addEventListener("keydown", own.key);

const works = () => own.screen.setActive(document.hasFocus());
document.addEventListener("visibilitychange", own.looks);
// Who comes back goes on where they were. A press says itself where that is.
let pressed = false;
window.addEventListener("pointerdown", () => { pressed = true; }, true);
window.addEventListener("focus", () => {
  own.screen.setActive(true);
  if (!pressed && [document.body, null].includes(document.activeElement)) own.screen.focus();
});
window.addEventListener("blur", () => {
  pressed = false;
  own.screen.setActive(false);
});
window.addEventListener("pageshow", (event) => {
  if (event.persisted && own.first) own.hello();
  works();
});
// A file that misses its target must not take the page away.
for (const kind of ["dragover", "drop"]) {
  window.addEventListener(kind, (event) => {
    if ([...(event.dataTransfer?.types || [])].includes("Files")) event.preventDefault();
  });
}
works();
own.screen.mount(document.body);
