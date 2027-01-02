/* The page that a device keeps for the time when Home is silent. It shows the
   card of home-link-status.js, looks for Home every few seconds and opens Home
   as soon as Home's own page comes. It holds nothing about the person. */
import "./words.js";
import {
  LOOK_EVERY_MS,
  createAwayCard,
  deviceKind,
  homeIsOnThisComputer,
  lookForHome,
  readLastSeen,
} from "./home-link-status.js";

const card = createAwayCard();
document.querySelector("#home-away").append(card.card);
let reached = false;
let timer = 0;
let looking = false;

function show() {
  document.title = say("home.title_elastos", { title: card.show({
    device: deviceKind(),
    onThisComputer: homeIsOnThisComputer(location.hostname),
    connected: navigator.onLine !== false,
    reached,
    lastSeen: readLastSeen(() => localStorage),
  }).title });
}

async function look() {
  window.clearTimeout(timer);
  if (looking) return;
  looking = true;
  const found = await lookForHome({ path: location.pathname });
  looking = false;
  if (found === "home") {
    location.reload();
    return;
  }
  reached = found === "between";
  show();
  wait();
}

// A page nobody looks at asks nothing. It asks at once when it is seen again,
// and when this device has its connection back.
function wait() {
  window.clearTimeout(timer);
  if (!document.hidden) timer = window.setTimeout(look, LOOK_EVERY_MS);
}

document.addEventListener("visibilitychange", () => (document.hidden ? wait() : look()));
window.addEventListener("online", () => { show(); void look(); });
window.addEventListener("offline", show);
window.addEventListener("pageshow", (event) => { if (event.persisted) void look(); });
show();
wait();
