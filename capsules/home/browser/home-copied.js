// What Home itself copied goes from this device's clipboard when that person has
// left. shell-auth.js asks for this file at the sign-in picture, and only while
// something that Home copied may still be there.
import { COPIED_KEY, takeBackCopied } from "./home-clipboard-host.js?v=home-person-switch-3";

const STAYS = "Something copied in Home may still be on this device's clipboard. Copy something else to replace it.";
const picture = document.querySelector("#home-unlock");
const line = document.createElement("p");
line.id = "home-unlock-copied";
line.setAttribute("role", "status");
line.hidden = true;
const done = document.createElement("button");
done.id = "home-unlock-copied-done";
done.type = "button";
done.textContent = "I copied something else";
done.hidden = true;

// They stand in what a person has before them: the open sheet, the form or the picture.
function place() {
  const sheet = document.querySelector(".signin-dialog[open] > .signin-body");
  const spot = sheet || picture.querySelector(picture.dataset.surface === "lock-face" ? "#home-unlock-face-status" : "#home-unlock-copy");
  if (line.previousElementSibling === spot) return;
  line.className = sheet ? "connection-note" : "home-unlock-face-status";
  done.className = sheet ? "el-button el-button-quiet" : "home-unlock-recover";
  line.style.margin = sheet ? "16px 0" : "";
  done.style.minHeight = sheet ? "44px" : "";
  spot.after(line, done);
}

// The print of the text that may still be there. The words stand as long as it does.
let waits = "";
function say(print) {
  waits = print;
  if (print) place();
  // Written once, so a screen reader reads it once.
  if (line.hidden === !print) return;
  line.textContent = print ? STAYS : "";
  line.hidden = done.hidden = !print;
}

// The words belong to this lock. The print stays for the next one. Meanwhile
// they go where the person goes.
new MutationObserver(() => { if (waits) picture.hidden ? say("") : place(); })
  .observe(document.body, { childList: true, subtree: true, attributes: true, attributeFilter: ["hidden", "data-surface", "open"] });

export async function takeBackCopies() {
  const print = window.localStorage.getItem(COPIED_KEY);
  // Another tab took it back before anybody came to this one.
  if (!print) return say("");
  const gone = await takeBackCopied(print);
  // Meanwhile another tab took it back, or somebody signed in and copied again.
  if (window.localStorage.getItem(COPIED_KEY) !== print || (!gone && picture.hidden)) return;
  if (gone) window.localStorage.removeItem(COPIED_KEY);
  say(gone ? "" : print);
}

// No browser lets a page behind another one look. It looks when somebody comes to it.
window.addEventListener("focus", () => { if (waits) void takeBackCopies(); });
// Another tab took it back or copied something newer, or this one copied over it.
window.addEventListener("storage", () => { if (window.localStorage.getItem(COPIED_KEY) !== waits) say(""); });
// Who has replaced it says so, and Home does not say it again.
done.addEventListener("click", () => {
  window.localStorage.removeItem(COPIED_KEY);
  say("");
  const around = done.closest(".signin-dialog, .home-unlock-card, .home-unlock-face");
  [...around.querySelectorAll("input, button")].find((one) => !one.disabled && one.getClientRects().length)?.focus();
});
