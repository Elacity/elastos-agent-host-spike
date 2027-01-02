// Home's own page for System where no desktop stands: over the screen that says that
// the desktop did not open. On a desktop the same page has a window (home-gui). It is
// a part of Home's page like any other: what covers it covers it, and it ends with the
// sign-in.
import "./words.js";
import { createSettingsFrame } from "./settings/frame.js";

const NAMES = new Set(["account", "personalization", "shell", "security", "permissions", "models", "storage", "sharing", "agents", "about"]);

/** What an address of Home, such as one that a person kept of System's former page,
    asks for: the query of a launch, or null. */
export function settingsAskedBy(address) {
  const asked = new URL(address, "http://home.invalid").searchParams;
  if (!asked.has("settings")) return null;
  const [settings, focus] = [asked.get("settings"), asked.get("focus") || ""];
  return { view: "page", ...(NAMES.has(settings) && { settings }),
    ...(NAMES.has(settings) && /^[a-z][a-z:0-9_-]{0,79}$/i.test(focus) && { focus }) };
}

/** `launch(query)` starts the page and gives its address, and `ended(address)` hears
    that nobody needs it any more. */
export function createHomeSettings({ place, launch, ended }) {
  const page = place.ownerDocument;
  let now = null;

  function draw() {
    const bar = page.createElement("div");
    bar.className = "home-settings-bar";
    const title = page.createElement("h2");
    title.id = "home-settings-title";
    title.setAttribute("data-say", "system.this_home");
    title.textContent = say.english("system.this_home");
    elastosWords.fill(title);
    const close = page.createElement("button");
    close.type = "button";
    close.className = "home-prompt-button";
    close.textContent = say("home.close");
    close.onclick = () => void leave();
    bar.append(title, close);
    const status = page.createElement("p");
    status.setAttribute("role", "status");
    status.textContent = say("home.system_is_opening");
    place.setAttribute("aria-labelledby", title.id);
    place.replaceChildren(bar, status);
    place.hidden = false;
    close.focus({ preventScroll: true });
    return status;
  }

  // Only one stands here. The keyboard goes back to `opener`: Safari does not give it
  // to a button that is pressed.
  async function open(query, opener = null) {
    if (!await agrees()) return undefined;
    const back = now?.opener || opener || page.activeElement;
    end({ quiet: true });
    return begin(query, back);
  }

  async function begin(query, opener) {
    const mine = now = { opener, frame: null, address: "" };
    const status = draw();
    try {
      const address = await launch(query);
      if (now !== mine) return ended(address);
      mine.address = address;
      mine.frame = createSettingsFrame({ view: page.defaultView });
      mine.frame.className = "home-settings-page";
      mine.frame.addEventListener("load", () => status.remove(), { once: true });
      place.append(mine.frame);
      mine.frame.src = address;
      mine.frame.focus();
    } catch (error) {
      console.error("System did not open", error);
      if (now !== mine) return undefined;
      status.setAttribute("role", "alert");
      status.textContent = say("home.system_did_not_open_try_again");
      const again = page.createElement("button");
      again.type = "button";
      again.className = "home-prompt-button";
      again.textContent = say("home.try_again");
      again.onclick = () => void open(query);
      status.after(again);
      again.focus({ preventScroll: true });
    }
    return undefined;
  }

  // What the person wrote there and did not save is asked about first: the page says it.
  const agrees = async () => {
    const mine = now;
    return !mine?.frame || (await mine.frame.asks() && now === mine);
  };
  async function leave() {
    if (await agrees()) end();
  }

  function end({ quiet = false } = {}) {
    const was = now;
    if (!was) return;
    now = null;
    was.frame?.close();
    if (was.address) ended(was.address);
    place.hidden = true;
    place.replaceChildren();
    if (!quiet && was.opener?.isConnected) was.opener.focus({ preventScroll: true });
  }

  place.addEventListener("keydown", (event) => {
    if (event.key !== "Escape" || event.defaultPrevented || event.isComposing) return;
    event.preventDefault();
    if (!now?.frame?.back()) void leave();
  });

  return { open, close: end, get shown() { return now !== null; } };
}
