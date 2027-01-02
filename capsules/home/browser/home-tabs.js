// Home's side of the apps that have a browser tab of their own (Creator,
// Custody, Player, Reader and Viewer): Home starts them, says what became of the
// tab, asks the person for what such a tab may not do itself, and brings them
// back to where they were. home-tab.js has the way of one opening.
import "./words.js";
import "./yes-no-sheet.js?v=yes-no-sheet-1";
import { askInHome, openHomeTab } from "./home-tab.js?v=home-tab-2";
import { homeClipboardValidWriteText } from "./home-clipboard-protocol.js?v=home-20261111a";
import { tabsOfHome } from "./tab-client.js";

const VIEWERS = { "elacity-player": "home.player", "elacity-reader": "home.reader", "file-viewer": "home.viewer" };

/** What Home's page gives: its launch, its passkey step, its link sheet, its sheet for a copy
    in another program, and `open` for its own apps. `front(homeToken)` brings the window back
    that asked; `titleOf(app)` is its name in Home's list. */
export function createHomeTabs({ token, fetchJson, homeLockSignal, requestPasskeyStepUp, copyShownText,
  open: openApp, outside, link, front, titleOf }) {
  tabsOfHome(token);
  const title = (app) => (Object.hasOwn(VIEWERS, app) ? say(VIEWERS[app]) : titleOf(app) || say("home.desktop"));
  const launch = (target, query, source) => fetchJson("/api/apps/home/launch", {
    method: "POST", signal: homeLockSignal(), body: JSON.stringify({ target, query, source }),
  });

  // The bytes that a tab hands on. They come from Home, never from the tab.
  async function copyOf(opening, ask, signal) {
    const answer = await fetch(`/api/apps/home/tab/copy?${new URLSearchParams({ opening, ask })}`,
      { cache: "no-store", signal, headers: { "x-elastos-home-token": token() } });
    if (!answer.ok) throw new Error(say.english("home.the_file_answered_status", { status: answer.status }));
    return answer.blob();
  }

  async function reveal({ target, uri = "", section = "", ...more }) {
    const [, folder] = /^(localhost:\/\/[^/].*)\/[^/]+$/.exec(uri) || [];
    const query = target === "library" && folder ? { uri: folder, objectUri: uri }
      : target === "system" ? { settings: section } : more;
    if (!await openApp(target, { query, requestId: crypto.randomUUID() })) {
      throw new Error(say.english("home.home_denied_this_open_target"));
    }
  }

  // The openings that stand for a tab, for what else in Home asks who is there,
  // each with its launch. A second try of it has a name of its own.
  const live = new Map();
  // Custody has one working draft, in one tab.
  let custody = null;

  // Home's own sentence about it, when it has one for the person.
  function reason(error) {
    try {
      const told = JSON.parse(error.detail).error;
      if (typeof told === "string" && told.trim()) return say.again(told);
    } catch { /* A Home that did not answer has no sentence. */ }
    return say("home.the_app_could_not_open_try_again");
  }

  const app = (words, about) => say(words, { app: about.title });
  const asks = {
    "home:passkey": ({ step, request }, about) => askInHome({
      ...about, words: app("home.tab_asks_passkey", about), yes: say("home.continue"),
      act: async () => ({ step_up_token: await requestPasskeyStepUp(about.opening, step, request, { signal: about.signal }) }),
    }),
    "home:recovery": (_wish, about) => askInHome({
      ...about, words: app("home.tab_asks_recovery", about), yes: say("home.continue"), act: () => reveal({ target: "system", section: "security" }),
    }),
    // It shows only what this person has here, so it needs no question.
    "home:reveal": async ({ to }) => {
      await reveal(to);
      return { ok: true };
    },
    // Only Custody copies, and only what its purpose says: an address, a whole fingerprint.
    "home:copy": ({ purpose, text }, about) => (homeClipboardValidWriteText(about.app, purpose, text) ? askInHome({
      ...about, words: app("home.tab_asks_copy", about), detail: text, yes: say("home.copy"), act: () => copyShownText(text),
    }) : { ok: false }),
    // Both have a sheet of Home's own. The tab only hears that it is there.
    "home:open-external": async ({ url }, about) => ({ ok: await link(about.opening, url) }),
    "home:open-outside": (_wish, about) => new Promise((resolve) => {
      outside(about.opening, (part, owner) => {
        const load = async (signal) => {
          try {
            const file = await copyOf(about.opening, about.ask, signal);
            resolve({ ok: true });
            return file;
          } catch (error) {
            resolve({ ok: false });
            throw error;
          }
        };
        if (!part.offer({ name: about.title, owner, load })) resolve({ ok: false });
      });
    }),
  };

  /** Opens `target` in a tab. The answer says whether the person has it there.
      `direct`: a press of the person is still under way, so the browser takes
      the link at once; otherwise they press it in Home's sheet. */
  async function open(target, query, { from = "", token: homeToken, direct = false } = {}) {
    const source = { title: from ? title(from) : "", token: homeToken };
    const signal = elastosSheet.personSignal();
    if (target === "custody" && custody) {
      const { ok } = await askInHome({ title: custody.title, words: say("home.tab_custody_is_open"), yes: say("home.open_again"), act: async () => {} });
      if (!ok) return true;
      direct = true;
    }
    let launched = null;
    while (!launched) {
      try {
        const answer = await launch(target, query, source.title);
        if (answer?.launch_status && answer.launch_status !== "launched") {
          throw Object.assign(new Error(answer.launch_status), { detail: JSON.stringify({ error: answer.launch_detail }) });
        }
        if (answer?.destination !== "tab") throw new Error("no-tab");
        launched = answer;
      } catch (error) {
        // Locked, signed out or another person: this page says so itself.
        if ([401, 423].includes(error?.status) || error?.name === "AbortError") throw error;
        const { ok } = await askInHome({ title: title(target), words: reason(error), yes: say("home.try_again"), act: async () => {} });
        if (!ok) return false;
        direct = true;
      }
    }
    const gone = () => {
      signal.removeEventListener("abort", gone);
      for (const [opening, its] of live) if (its === launched) live.delete(opening);
      if (custody === launched) custody = null;
    };
    const opened = openHomeTab(launched, {
      direct, source, signal,
      onAsk(wish, about) {
        live.set(about.opening, launched);
        return asks[wish?.operation]?.(wish, about) ?? { ok: false };
      },
      onReturn(choice) {
        gone();
        if (choice === "done") front(source.token);
        else reveal(choice).catch((error) => console.error("home could not show the result of a tab", error));
      },
    });
    live.set(launched.opening, launched);
    // Home locks, or another person comes: the tab ends with it, and no way back is told.
    signal.addEventListener("abort", gone);
    const there = await opened;
    if (!there) gone();
    else if (target === "custody" && live.has(launched.opening)) custody = launched;
    return there;
  }

  return { open, isLive: (opening) => live.has(opening) };
}
