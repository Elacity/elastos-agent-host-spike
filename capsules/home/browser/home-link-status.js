/* Home link status. The host page is the one document that talks to this
   Home's gateway. When the gateway stops answering (a phone leaving Wi-Fi,
   the gateway restarting) the host tells the active shell
   (`home:link-status`), so the shell says "Reconnecting" instead of quietly
   showing stale state. While the link is down the host retries on a short
   timer; the first answer clears it. Presentation only — no authority.

   When the silence lasts, a card says which side is silent. The same card is
   the page that a device keeps for the time when Home is silent from the
   start (away.html, away.js, away-worker.js), so this module imports nothing
   and touches no page while it loads. See docs/HOME_AWAY.md. */

import "./words.js";
export const LINK_STATUS_MESSAGE = "home:link-status";
export const LINK_RETRY_MS = 3_000;
// A Home that restarts answers sooner. After this long the shell also says how
// a person starts Home, because Home does not start with its computer.
export const LINK_STOPPED_MS = 30_000;
// A proxy in front of the gateway answering for it while it is gone.
const GATEWAY_GONE_STATUSES = new Set([502, 503, 504, 520, 521, 522, 523, 524, 530]);

// fetch rejects with a TypeError in every engine when the request never
// reaches the gateway; an HTTP answer carries `status` (shell-core fetchJson).
// A request that gets no answer before its deadline rejects with the
// deadline's TimeoutError; a cancelled request (AbortError) is not an outage.
export function isGatewayUnreachable(error) {
  if (error instanceof TypeError || error?.name === "TimeoutError") {
    return true;
  }
  return GATEWAY_GONE_STATUSES.has(Number(error?.status));
}

// `post` delivers to the active shell; `retry` asks the gateway again (the
// host's summary refresh, whose answer is what the shell needs anyway);
// `answered` hears of every answer.
export function createHomeLinkStatus({
  post,
  retry,
  answered = () => {},
  retryMs = LINK_RETRY_MS,
  setTimer = (callback, ms) => window.setTimeout(callback, ms),
  clearTimer = (timer) => window.clearTimeout(timer),
  now = () => performance.now(),
}) {
  let reachable = true;
  let stopped = false;
  let downSince = 0;
  let retryTimer = null;

  const announce = () => post({ type: LINK_STATUS_MESSAGE, reachable, ...(stopped ? { stopped } : {}) });
  const cancelRetry = () => {
    if (retryTimer !== null) {
      clearTimer(retryTimer);
      retryTimer = null;
    }
  };
  const markReachable = () => {
    cancelRetry();
    if (!reachable) {
      reachable = true;
      stopped = false;
      announce();
    }
  };

  return {
    reachable: () => reachable,
    // True when the failure means the gateway is unreachable (the caller has
    // nothing more to report); false for any answer the gateway gave.
    reportFailure(error) {
      if (!isGatewayUnreachable(error)) {
        // Any other HTTP status is an answer, so the link is back.
        if (Number.isInteger(error?.status)) {
          markReachable();
        }
        return false;
      }
      if (reachable) {
        reachable = false;
        downSince = now();
        announce();
      } else if (!stopped && now() - downSince >= LINK_STOPPED_MS) {
        stopped = true;
        announce();
      }
      // A second failure must not move the first retry further away.
      if (retryTimer !== null) return true;
      retryTimer = setTimer(() => {
        retryTimer = null;
        retry();
      }, retryMs);
      return true;
    },
    reportSuccess() {
      markReachable();
      answered();
    },
    // A reloaded shell starts out reachable; tell it again while down.
    replay() {
      if (!reachable) {
        announce();
      }
    },
  };
}

// ---------------------------------------------------------------------------
// "Your Home is not answering"

// The one thing a device writes down beside the page: when Home last answered.
export const LAST_SEEN_KEY = "elastos.home.last-seen";
export const LOOK_EVERY_MS = 4_000;
// A sleeping computer leaves a question open for minutes. A new one gets
// through as soon as it is awake.
export const LOOK_DEADLINE_MS = 8_000;
// A short restart ends before this: then "Reconnecting" was enough.
export const CARD_AFTER_MS = 12_000;
// The update has two minutes to bring Home back (update_controller.rs).
export const LATE_AFTER_MS = 5 * 60_000;
export const LEAVING_REASONS = Object.freeze(["update", "restart", "stop"]);
const SEEN_EVERY_MS = 15_000;
const DEVICES = Object.freeze({ phone: () => say("home.this_phone"), tablet: () => say("home.this_tablet"), computer: () => say("home.this_computer") });

export function deviceKind(view = window) {
  if (!view.matchMedia?.("(pointer: coarse) and (hover: none)").matches) {
    return "computer";
  }
  return Math.min(view.screen.width, view.screen.height) <= 500 ? "phone" : "tablet";
}

// Home on the very computer that shows the page: this page proves that the
// computer is awake, so "asleep" would be wrong.
export function homeIsOnThisComputer(hostname) {
  return ["localhost", "127.0.0.1", "[::1]"].includes(hostname);
}

export function whenWords(at, now = Date.now()) {
  const then = new Date(at);
  const time = then.toLocaleTimeString(elastosWords.locale(), { hour: "numeric", minute: "2-digit" });
  const day = (date) => new Date(date.getFullYear(), date.getMonth(), date.getDate()).getTime();
  const days = Math.round((day(new Date(now)) - day(then)) / 86_400_000);
  if (days <= 0) return say("home.today_at_time", { time });
  if (days === 1) return say("home.yesterday_at_time", { time });
  const locale = elastosWords.language() === "en" ? "en-GB" : elastosWords.locale();
  const date = then.toLocaleDateString(locale, days < 7 ? { weekday: "long" } : {
    day: "numeric", month: "long", ...(days > 300 ? { year: "numeric" } : {}),
  });
  return say("home.on_to_locale_date_string_at_time", { toLocaleDateString: date, time });
}

// What the card says. It claims only what this device knows: whether it has a
// connection, whether somebody in front of Home answered, and what Home said
// before it left. The reason for a silence it does not know, hence "most often".
export function awayWords({
  device = "computer",
  onThisComputer = false,
  connected = true,
  reached = false,
  leaving = "",
  silentSince = 0,
  lastSeen = 0,
  open = false,
  now = Date.now(),
} = {}) {
  const comesBack = open ? say("home.home_goes_on_by_itself") : say("home.this_page_opens_by_itself");
  const words = {
    title: say("home.your_home_is_not_answering"),
    lead: onThisComputer
      ? say("home.most_often_it_was_closed_open_it_again_and", { comesBack })
      : say("home.most_often_the_computer_is_asleep_or_switched", { comesBack }),
    device: { name: (DEVICES[device] ?? DEVICES.computer)(), state: reached || onThisComputer ? say("home.works_fine") : say("home.connected"), fine: true },
    home: { name: onThisComputer ? say("home.your_home") : say("home.your_computer_at_home"),
      state: lastSeen ? say("home.last_seen_when_words", { whenWords: whenWords(lastSeen, now) }) : say("home.no_answer_yet"), silent: true },
    looking: say("home.looking_for_it_every_few_seconds"),
    stays: open ? say("home.what_you_have_open_is_still_here") : 
      onThisComputer ? say("home.your_files_stay_where_they_are_on_this") : say("home.your_files_stay_where_they_are_on_that"),
  };
  if (!connected && !onThisComputer) {
    words.title = say("home.name_is_not_connected", { name: words.device.name });
    words.lead = device === "computer"
      ? say("home.home_cannot_be_asked_from_here_connect_it", { comesBack })
      : say("home.home_cannot_be_asked_from_here_switch_on_wi", { comesBack });
    words.device = { ...words.device, state: say("home.not_connected"), fine: false };
    // Nobody could ask Home, so it is not to blame.
    words.home.silent = false;
    words.looking = say("home.waiting_for_the_connection");
    return words;
  }
  if (leaving === "stop") {
    words.title = say("home.your_home_is_closed");
    words.lead = onThisComputer
      ? say("home.open_it_again_and_comes_back", { comesBack })
      : say("home.it_was_closed_on_the_computer_or_the_computer", { comesBack });
    if (lastSeen) words.home.state = say("home.closed_when_words", { whenWords: whenWords(lastSeen, now) });
  } else if (leaving === "update" || leaving === "restart") {
    const update = leaving === "update";
    if (silentSince && now - silentSince > LATE_AFTER_MS) {
      words.lead = update
        ? onThisComputer ? say("home.it_was_putting_in_an_update_and_is_not_back")
          : say("home.it_was_putting_in_an_update_and_is_not_back_2")
        : onThisComputer ? say("home.it_was_starting_again_and_is_not_back_yet")
          : say("home.it_was_starting_again_and_is_not_back_yet_2");
    } else {
      words.title = say("home.home_will_be_right_back");
      words.lead = update ? say("home.it_is_putting_in_an_update_that_usually_takes", { comesBack })
        : say("home.it_is_starting_again_that_usually_takes_less", { comesBack });
      words.home.state = update ? say("home.putting_in_the_update") : say("home.starting_again");
    }
  }
  return words;
}

const SVG = "http://www.w3.org/2000/svg";
const DRAWINGS = Object.freeze({
  phone: "M8 3h8a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H8a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2zM11 18h2",
  tablet: "M6 3h12a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2zM11 18h2",
  computer: "M6.5 5h11A1.5 1.5 0 0 1 19 6.5v7A1.5 1.5 0 0 1 17.5 15h-11A1.5 1.5 0 0 1 5 13.5v-7A1.5 1.5 0 0 1 6.5 5zM2.5 19h19",
  home: "M5.5 5h13a2 2 0 0 1 2 2v7a2 2 0 0 1-2 2h-13a2 2 0 0 1-2-2V7a2 2 0 0 1 2-2zM9 20h6M12 16v4",
  fine: "m5 12.5 4.5 4.5L19 7.5",
  silent: "M12 3a9 9 0 1 0 0 18 9 9 0 0 0 0-18zM12 7.5V13M12 16.5h.01",
});

function drawing(doc, name) {
  const svg = doc.createElementNS(SVG, "svg");
  svg.setAttribute("viewBox", "0 0 24 24");
  svg.setAttribute("aria-hidden", "true");
  svg.append(doc.createElementNS(SVG, "path"));
  svg.firstChild.setAttribute("d", DRAWINGS[name]);
  return svg;
}

function part(doc, tag, className, ...children) {
  const node = doc.createElement(tag);
  node.className = className;
  node.append(...children);
  return node;
}

// `show(facts)` fills the card. A sentence is written again only when it
// changed, so a screen reader says each one once.
export function createAwayCard(doc = document) {
  const text = {};
  const announce = (key, tag, className) => (text[key] = part(doc, tag, className));
  const side = (key) => {
    const picture = part(doc, "span", "home-away-picture");
    const mark = part(doc, "span", "home-away-mark");
    const row = part(doc, "div", "home-away-side", picture,
      part(doc, "p", "home-away-words", announce(`${key}Name`, "b", ""), announce(`${key}State`, "span", "")), mark);
    return { row, picture, mark };
  };
  const title = announce("title", "h1", "home-away-title");
  title.id = "home-away-title";
  const device = side("device");
  const home = side("home");
  home.picture.append(drawing(doc, "home"));
  home.mark.append(drawing(doc, "silent"));
  const live = part(doc, "div", "home-away-live", title, announce("lead", "p", "home-away-lead"),
    part(doc, "div", "home-away-sides", device.row, home.row));
  live.setAttribute("aria-live", "polite");
  const card = part(doc, "section", "home-away-card", live,
    part(doc, "p", "home-away-looking", part(doc, "span", "home-away-pulse"), announce("looking", "span", "")),
    announce("stays", "p", "home-away-stays"));
  card.setAttribute("aria-labelledby", title.id);
  let drawn = "";
  return {
    card,
    show(facts) {
      const words = awayWords(facts);
      const sentences = {
        title: words.title, lead: words.lead, looking: words.looking, stays: words.stays,
        deviceName: words.device.name, deviceState: words.device.state,
        homeName: words.home.name, homeState: words.home.state,
      };
      for (const [key, sentence] of Object.entries(sentences)) {
        if (text[key].textContent !== sentence) text[key].textContent = sentence;
      }
      const picture = `${facts.device} ${words.device.fine}`;
      if (picture !== drawn) {
        drawn = picture;
        device.picture.replaceChildren(drawing(doc, facts.device in DEVICES ? facts.device : "computer"));
        device.mark.replaceChildren(drawing(doc, words.device.fine ? "fine" : "silent"));
        device.mark.dataset.fine = String(words.device.fine);
      }
      home.mark.hidden = !words.home.silent;
      return words;
    },
  };
}

export function readLastSeen(storage) {
  try {
    const at = Number(storage().getItem(LAST_SEEN_KEY));
    return Number.isSafeInteger(at) && at > 0 && at <= Date.now() ? at : 0;
  } catch {
    return 0;
  }
}

// One look: "home" when Home's own page comes, "between" when somebody in front
// of Home answered for it, "" when nobody did.
export async function lookForHome({ path, ask = (...args) => fetch(...args), deadlineMs = LOOK_DEADLINE_MS }) {
  const controller = new AbortController();
  const deadline = setTimeout(() => controller.abort(), deadlineMs);
  try {
    const page = await ask(path, { cache: "no-store", credentials: "same-origin", signal: controller.signal });
    if (GATEWAY_GONE_STATUSES.has(page.status)) return "between";
    return page.ok && (await page.text()).includes("data-home-shell-host=") ? "home" : "";
  } catch {
    return "";
  } finally {
    clearTimeout(deadline);
  }
}

// The card in the open Home page. It never reloads that page: what a person
// typed stays in its window, and Home goes on where it was. Only a page that
// Home never filled (`notOpened`) is opened again.
export function createHomeAway({
  view = window,
  root = () => view.document.querySelector(".home-host-shell"),
  storage = () => view.localStorage,
  look = () => lookForHome({ path: view.location.pathname }),
  reopen = () => view.location.reload(),
  now = () => Date.now(),
  setTimer = (callback, ms) => view.setTimeout(callback, ms),
  clearTimer = (timer) => view.clearTimeout(timer),
} = {}) {
  let silentSince = 0;
  let leaving = "";
  let layer = null;
  let card = null;
  let timer = null;
  let written = 0;
  let empty = false;

  const facts = () => ({
    device: deviceKind(view),
    onThisComputer: homeIsOnThisComputer(view.location.hostname),
    connected: view.navigator.onLine !== false,
    leaving,
    silentSince,
    lastSeen: readLastSeen(storage),
    open: !empty,
    now: now(),
  });
  const stop = () => {
    if (timer !== null) clearTimer(timer);
    timer = null;
  };
  const hide = () => {
    if (layer) layer.hidden = true;
  };
  const show = () => {
    if (!layer) {
      const doc = view.document;
      card = createAwayCard(doc);
      const aside = part(doc, "button", "home-prompt-button home-prompt-button-secondary home-away-aside", say("home.show_what_is_open"));
      aside.type = "button";
      aside.addEventListener("click", hide);
      card.card.append(aside);
      layer = part(doc, "div", "home-away", card.card);
      root().append(layer);
    }
    layer.querySelector(".home-away-aside").hidden = empty;
    card.show(facts());
    layer.hidden = false;
  };
  const wait = () => {
    stop();
    timer = setTimer(again, LOOK_EVERY_MS);
  };
  const again = async () => {
    timer = null;
    card.show(facts());
    // A page with nothing in it asks for itself; the open one has its own retry.
    if (empty && (await look()) === "home") return reopen();
    if (silentSince && timer === null) wait();
  };
  const begin = (afterMs) => {
    stop();
    timer = setTimer(() => {
      show();
      wait();
    }, afterMs);
  };

  return {
    // Home answered this device just now.
    seen() {
      if (now() - written < SEEN_EVERY_MS) return;
      written = now();
      try {
        storage().setItem(LAST_SEEN_KEY, String(written));
      } catch {
        // A browser that keeps nothing shows the page without a time.
      }
    },
    linkChanged(reachable) {
      if (reachable) {
        silentSince = 0;
        leaving = "";
        stop();
        hide();
      } else if (!silentSince) {
        silentSince = now();
        begin(leaving ? 0 : CARD_AFTER_MS);
      }
    },
    // Home's last word before it goes: `home-leaving` on its event stream.
    leaves(reason) {
      if (!LEAVING_REASONS.includes(reason)) return;
      leaving = reason;
      written = 0;
      this.seen();
      if (silentSince) begin(0);
    },
    // Home tells this page its news again. A stop so short that no request met it
    // is over, and the next silence has a reason of its own.
    listens() {
      if (!silentSince) leaving = "";
    },
    // Home fell silent before this page had anything in it.
    notOpened() {
      empty = true;
      silentSince ||= now();
      begin(0);
    },
    shown: () => Boolean(layer && !layer.hidden),
  };
}

// ---------------------------------------------------------------------------
// The page that this device keeps

export const AWAY_WORKER = "/home/away-worker.js";

const isAwayWorker = (registration) => [registration.active, registration.waiting, registration.installing]
  .some((worker) => worker && new URL(worker.scriptURL).pathname === AWAY_WORKER);

// Older builds left workers that kept Home's own code. They go; the one that
// keeps only the away page may stay.
export async function clearOlderWorkers(workers = globalThis.navigator?.serviceWorker) {
  for (const registration of (await workers?.getRegistrations?.()) ?? []) {
    if (!isAwayWorker(registration)) await registration.unregister();
  }
}

// Only for somebody who signed in here, and only on Home's own address: a
// passer-by's browser keeps nothing. With another `version` of Home the device
// takes the page anew.
export async function keepAwayPage(version, view = window) {
  const workers = view.navigator.serviceWorker;
  if (!workers || !view.isSecureContext || !view.location.pathname.startsWith("/home/")) return false;
  const address = `${AWAY_WORKER}?v=${encodeURIComponent(version || "")}`;
  await workers.register(address, { scope: "/home/", updateViaCache: "none" });
  return true;
}
