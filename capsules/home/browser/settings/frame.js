// The place of Home's own page for System, in Home's page itself: no page and no
// frame, and whoever holds it does so as if it had both. It has a window that they
// send messages to, it loads an address, and it takes the keyboard. What stands in
// it hears and may ask what a page in a frame could (here.js).
import "../words.js";

const PAGE = "/apps/system/";
const TRIES = 4;

/** Whether this address is the one of Home's own page for System. */
export const isSettingsRoute = (route) => {
  try {
    return new URL(route, globalThis.location?.href || "http://home.invalid").pathname === PAGE;
  } catch {
    return false;
  }
};

// The code of the page comes with its first opening. A browser can keep a failed
// look at a file, so each next one has an address of its own.
let loading = null;
function load() {
  loading ??= (async () => {
    for (let tries = 0; ; tries += 1) {
      try {
        return await import(`./here.js${tries ? `?try=${tries}` : ""}`);
      } catch (error) {
        if (tries === TRIES - 1) throw error;
        await new Promise((resolve) => setTimeout(resolve, 500 * (tries + 1)));
      }
    }
  })();
  loading.catch(() => { loading = null; });
  return loading;
}

export function createSettingsFrame({ view = window, open = async (...given) => (await load()).openPage(...given) } = {}) {
  const doc = view.document;
  const frame = doc.createElement("div");
  frame.dataset.frame = "settings";
  let address = "";
  let own = null;
  let turn = 0;
  let wants = false;
  // Whether the page may take the keyboard by itself. The person can be in another
  // window by then, or write in the search over this one. What had the keyboard when
  // this place got it, such as a button of the Dock, keeps nobody there.
  let from = null;
  const free = () => {
    const around = frame.closest(".window");
    const at = doc.activeElement;
    return !around || (around.classList.contains("window-active")
      && (!at || at === doc.body || at === from || around.contains(at)));
  };
  let waiting = [];

  // As from the window of a frame: copies, one after the other, a moment later.
  const { port1: theirs, port2: ours } = new view.MessageChannel();
  const self = Object.freeze({ postMessage: (message, _target, transfer = []) => theirs.postMessage({ to: message }, transfer) });
  // The desktop, or whoever else holds this place, speaks of the window. All other
  // words are Home's.
  const hears = (page, message) => (String(message.type).startsWith("elastos.system.window")
    ? page.fromOwner(message) : page.fromHome(message));
  ours.onmessage = ({ data: { to } }) => {
    if (!address || !to || typeof to !== "object") return;
    if (own) hears(own, to);
    else waiting.push(to);
  };
  theirs.onmessage = ({ data: { message, activated } }) => {
    if (!address) return;
    const event = new view.MessageEvent("message", { data: message, origin: "null" });
    Object.defineProperty(event, "source", { value: self });
    if (activated) Object.defineProperty(event, "userActivation", { value: { isActive: true, hasBeenActive: true } });
    view.dispatchEvent(event);
  };

  // A file that the page brings along and that did not come once is not looked for
  // again by the browser, until Home's page is loaded anew. So the second time
  // the button does that.
  let fails = 0;
  function failed(error, again) {
    fails += 1;
    console.error("System did not open", error);
    const note = doc.createElement("div");
    note.setAttribute("role", "alert");
    note.className = "home-settings-failed";
    const words = doc.createElement("p");
    words.textContent = say("home.system_did_not_open_try_again");
    const retry = doc.createElement("button");
    retry.type = "button";
    retry.textContent = fails > 1 ? say("home.reload") : say("home.try_again");
    retry.onclick = fails > 1 ? () => view.location.reload() : again;
    note.append(words, retry);
    frame.replaceChildren(note);
  }

  function start(next) {
    end();
    address = next;
    const mine = turn;
    const url = new URL(next, view.location.href);
    const { home_origin: origin = "", ...query } = Object.fromEntries(url.searchParams);
    open(frame, {
      token: new URLSearchParams(url.hash.slice(1)).get("home_token") || "", origin, query, view, free,
      toHome: (message, activated) => ours.postMessage({ message, activated }),
      toOwner: (message) => ours.postMessage({ message: { type: "desk:of-app", data: message } }),
    }).then((page) => {
      if (turn !== mine) return page.close();
      own = page;
      fails = 0;
      for (const message of waiting.splice(0)) hears(page, message);
      if (wants && free()) page.focus();
      return undefined;
    }, (error) => { if (turn === mine) failed(error, () => start(next)); })
      .finally(() => { if (turn === mine) frame.dispatchEvent(new view.Event("load")); });
  }

  function end() {
    turn += 1;
    own?.close();
    [own, address, waiting] = [null, "", []];
    frame.replaceChildren();
  }

  // These are the page's own business. The desktop hears of a press on it that it
  // came, so that the window comes forward, and nothing else.
  for (const type of ["click", "dblclick", "contextmenu", "input", "change", "dragstart", "wheel"]) {
    frame.addEventListener(type, (event) => event.stopPropagation());
  }

  return Object.defineProperties(frame, {
    contentWindow: { get: () => (address ? self : null) },
    src: { get: () => address, set: start },
    focus: { value: () => {
      [wants, from] = [true, doc.activeElement];
      own?.focus();
    } },
    /** One step back inside the page. False when there was none. */
    back: { value: () => own?.back() === true },
    close: { value: () => { end(); ours.close(); } },
    /** Whether it may close, asked before the person's own close. */
    asks: { value: async () => !own || own.asks() },
    /** `act` puts the window to another place. What stands in it stays. */
    moves: { value: (act) => act() },
  });
}
