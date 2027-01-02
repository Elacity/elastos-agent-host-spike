// One window of an app with the larger screen, and the words that it has with
// Home and with the desktop around it (docs/UI_V03.md). What stands in it is
// drawn by mount.js, at a place in Home's own page (../desk/screen-here.js).
import "../words.js";
import { homeKey, writes } from "./home-keys.js";
import { mountScreen } from "./mount.js";

/** `address` is what the launch gave: the app, its run, the window and the right
    to it. `sends(message)` goes to Home's page and `tells(message)` to the
    desktop, if there is one. `draw` is for mountScreen, and `tree()` gives where
    its elements stand. */
export function openWindow(address, { embedded, sends, tells = null, draw = {}, tree = () => document, covered, drawn = () => {}, named, state }) {
  const app = address.searchParams.get("app") || "";
  const run = address.searchParams.get("run") || "";
  const number = Number(address.searchParams.get("window") || 0);
  const homeOrigin = address.searchParams.get("home_origin") || "";
  let homeToken = new URLSearchParams(address.hash.slice(1)).get("home_token") || "";
  const first = number === 0;

  // The desktop keeps a way back until the Assistant has something to show.
  const assistant = first && app === "assistant" && Boolean(tells);
  const docId = assistant ? crypto.randomUUID().replaceAll("-", "") : "";
  let ready = false;
  if (assistant) tells({ type: "home-agent:hello", docId });

  /** A key that nothing in the app took: one of Home's, or Escape, which leads
      out of the room of the Assistant. */
  function key(event) {
    if (!tells || event.defaultPrevented || event.isComposing || event.repeat) return;
    const of = homeKey(event, writes(event.composedPath()[0]));
    if (of) tells({ type: "elastos:home-key", key: of });
    else if (assistant && event.key === "Escape" && !tree()?.querySelector("dialog[open], [role=menu]")) tells({ type: "home-agent:close" });
    else return;
    event.preventDefault();
  }

  function assistantReady() {
    if (!assistant || ready) return;
    ready = true;
    tells({ type: "home-agent:ready", docId });
  }

  // -- Home around this window ------------------------------------------------

  const toHome = (message) => sends({ ...message, homeToken });
  const ask = (kind, what = {}) => toHome({ type: "home:screen", ask: { [kind]: what } });

  // The desktop asks where Library stands, so that it opens there again. It can ask
  // before the folder loads or after it is on screen.
  const library = embedded && first && app === "library";
  const documentNonce = library ? crypto.randomUUID() : "";
  let probe = "", folder = "", sequence = 0;
  let pendingProbe = null;
  function reportFolder() {
    if (!probe) return;
    toHome({ type: "home:navigation-hint", requestId: probe, documentNonce, sequence: ++sequence,
      phase: "state", query: folder ? { uri: folder } : null });
  }

  const waiting = new Map();
  /** One question to Home's page with one answer. */
  function askHome(message, answerType, seconds) {
    const requestId = crypto.randomUUID();
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        waiting.delete(requestId);
        reject(new Error(say.english("home-gui.home_did_not_answer_try_again")));
      }, seconds * 1000);
      waiting.set(requestId, { answerType, timer, resolve });
      toHome({ ...message, requestId });
    });
  }

  /** What Home's page says to this window. */
  function fromHome(data) {
    if (data.type === "home:library-picker" && first && app === "library" && embedded) return void screen.update({ picker: data });
    if (data.type === "home:screen-token" && typeof data.homeToken === "string") return void take(data.homeToken);
    if (data.type === "home:screen-renew" && first) return void renew().catch(() => {});
    const asked = waiting.get(data.requestId);
    if (asked && asked.answerType === data.type) {
      clearTimeout(asked.timer);
      waiting.delete(data.requestId);
      return void asked.resolve(data);
    }
    if (data.type === "elastos:runtime-events" && Array.isArray(data.events)) screen.update({ events: data.events });
    if (data.type === "home:wallet-signin-changed") screen.update({ events: [{ scope: "wallet" }] });
    return undefined;
  }

  /** What the desktop says to it. */
  function fromDesktop(data) {
    if (library && data.type === "elastos.home.navigation.request/v1"
        && typeof data.requestId === "string" && /^[A-Za-z0-9-]{1,64}$/.test(data.requestId)) {
      if (data.homeToken === homeToken) {
        probe = data.requestId;
        reportFolder();
      } else if (renewing && typeof data.homeToken === "string") {
        // The desktop can hear about the new launch before Home answers this window.
        pendingProbe = { homeToken: data.homeToken, requestId: data.requestId };
      }
      return;
    }
    if (data.type === "elastos:shell-layout" && typeof data.layout?.visible === "boolean") {
      shownByHome = data.layout.visible;
      const { front } = data.layout;
      if (typeof front === "boolean" && front !== inFront) screen.update({ inFront: inFront = front });
      looks();
    }
    // The button to refresh stands on the desktop, beside the window of Inbox.
    if (data.type === "elastos:inbox-chrome-command" && data.cmd === "refresh") screen.update({ events: [{ scope: "inbox" }] });
    if (app === "wallet" && data.type === "elastos:wallet-refresh" && data.schema === "elastos.home.wallet-refresh/v1") {
      screen.update({ events: [{ scope: "wallet" }] });
    }
  }

  // What waits for a new launch of this window.
  let took = () => {};
  function take(token) {
    const changed = library && token !== homeToken;
    homeToken = token;
    if (changed) {
      probe = pendingProbe?.homeToken === token ? pendingProbe.requestId : "";
      sequence = 0;
      pendingProbe = null;
      reportFolder();
    }
    screen.update({ token });
    took(token);
  }

  let renewing = null;
  /** The launch of this window ends after some hours. Home gives it a new one,
      and the app goes on as it is. */
  function renew() {
    renewing ??= askHome({ type: "home:launch-target", target: app, query: { run } }, "home:shell-response", 30)
      .then(({ result, error }) => {
        if (error) throw new Error(error);
        const route = new URL(result?.route || "", homeOrigin);
        const token = new URLSearchParams(route.hash.slice(1)).get("home_token");
        if (route.origin !== homeOrigin || !token || route.searchParams.get("run") !== run) {
          throw new Error(say.english("home-gui.home_could_not_go_on_with_this_app"));
        }
        take(token);
        return token;
      })
      .finally(() => { renewing = null; pendingProbe = null; });
    return renewing;
  }

  /** The first window renews the launch for all of them, and Home hands it on.
      Its own look may go on for 25 seconds, so this window asks it to do that now.
      Home has 30 seconds to answer. */
  function handedOn() {
    ask("renew");
    return new Promise((resolve, reject) => {
      const timer = setTimeout(reject, 60_000);
      took = (token) => {
        clearTimeout(timer);
        took = () => {};
        resolve(token);
      };
    });
  }

  async function passkey(operation, request) {
    const { stepUpToken, error } = await askHome(
      { type: "elastos.home.passkey-step-up.request/v1", operation, request },
      "elastos.home.passkey-step-up.result/v1", 280,
    );
    if (error || !stepUpToken) throw new Error(error || say.english("home-gui.the_passkey_was_not_confirmed"));
    return stepUpToken;
  }

  /** What a payment, a signature or a recovery key needs is asked by Home's page
      itself. This window hands on the number of the question and learns only that
      it is over; the app hears from Home what became of it. */
  async function wallet(number, over) {
    const end = () => toHome({ type: "elastos.home.wallet-question.end/v1", number });
    over.addEventListener("abort", end, { once: true });
    await askHome(
      { type: "elastos.home.wallet-question.request/v1", number },
      "elastos.home.wallet-question.result/v1", 330,
    ).finally(() => over.removeEventListener("abort", end));
  }

  // Only the Library screen holds the launch that can read the chosen file.
  async function sendToBrowser({ root, pickerId }, path) {
    const limit = 16 * 1024 * 1024;
    const uri = root.replace(/\/+$/, "") + "/" + path;
    const response = await fetch("/api/provider/object/download/raw?uri=" + encodeURIComponent(uri), {
      headers: { "x-elastos-home-token": homeToken }, cache: "no-store", credentials: "omit",
    });
    if (!response.ok) throw new Error(say("home-gui.cannot_attach_file"));
    if (Number(response.headers.get("content-length")) > limit) {
      await response.body?.cancel();
      throw new Error(say("home-gui.browser_file_size"));
    }
    const blob = await response.blob();
    if (!blob.size || blob.size > limit) throw new Error(say("home-gui.browser_file_size"));
    const payload = { type: "browser:file-picker-selection", fileName: path.split("/").pop(), mimeType: blob.type, blob };
    const { result } = await askHome({ type: "home:deliver-to-target", target: "browser", pickerId, payload },
      "home:shell-response", 35).catch(() => ({ result: null }));
    // Home takes one delivery per picker, even if its answer never arrives.
    if (result?.accepted !== true) {
      throw Object.assign(new Error(say("home-gui.browser_did_not_accept_file")), { retryable: false });
    }
    toHome({ type: "home:close-self" });
  }

  // -- the window ---------------------------------------------------------------

  // Inside Home nobody knows it before Home has said so.
  let inFront = !embedded;
  const screen = mountScreen({ app, run, window: number }, {
    ...draw, token: homeToken, title: address.searchParams.get("title") || "",
    home: {
      ask, passkey, wallet, sendToBrowser, covered, inFront: () => inFront,
      renew: () => (!embedded ? Promise.reject(new Error("no_home")) : first ? renew() : handedOn()),
      openLink: (url) => {
        if (embedded) toHome({ type: "home:open-external", url });
        else window.open(url, "_blank", "noopener,noreferrer");
      },
      // Home's own sheet asks with whom. It takes this from Library alone.
      share: (uri) => toHome({ type: "home:share-file", uri }),
      close: () => toHome({ type: "home:close-self" }),
      drawn() {
        assistantReady();
        drawn();
      },
      folder(uri) {
        if (!library || uri === folder) return;
        folder = uri;
        reportFolder();
      },
      chatWindow: (number, talk) => tells?.({ type: "home-chat:window", window: number, talk }),
      chatGoes: (talk) => tells?.({ type: "home-chat:go", talk }),
      named, state,
    },
  });

  let shownByHome = !address.searchParams.has("preload");
  const looks = () => screen.setVisible(shownByHome && !document.hidden);
  const hello = () => (first ? toHome({ type: "home:app-ready" }) : ask("ready", { window: number }));
  hello();
  looks();
  return { screen, first, hello, looks, key, fromHome, fromDesktop,
    /** Whoever waits for an answer of Home hears none any more. */
    end() {
      for (const { timer } of waiting.values()) clearTimeout(timer);
      waiting.clear();
      screen.dispose();
    } };
}
