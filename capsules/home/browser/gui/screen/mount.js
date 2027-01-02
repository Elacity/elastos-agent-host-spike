// The larger screen of an app (docs/UI_V03.md), wherever Home has a place for
// it. The app says what is on it; Home draws it and says what the person did.
//
//   const screen = mountScreen({ app, run, window }, { token, title, home });
//   screen.mount(holder);
//
// `home` is what the app may ask of Home, and nothing else goes out from here:
//   ask(kind, what)              windows, other apps, settings (home-screen-frames.js)
//   renew()                      a new launch for this run, or an error
//   passkey(operation, request)  the proof of the person's passkey, or an error
//   wallet(number, over)         ends when Home's own question about a wallet is over
//   openLink(url), share(uri)    Home's own sheets for a web address and a file
//   folder(uri)                  the last folder that Library opened in this window
//   covered()                    whether Home itself asks something over all windows
//   inFront()                    for a page of its own: whether the person has it in
//                                front of them. `update({ inFront })` says that it changed
//   drawn(), named(title), state(what)   what the holder shows around it
import { createLayers } from "../../drawing-layers.js";
import { createMount } from "../../drawing-mount.js";
import { noteCopied } from "../../home-clipboard-host.js?v=home-31-1";
import "../words.js";
import { chatTalks, GO_TO_NEWER } from "../chat-place.js";
import { inTheirLanguage, isSaidAgain, keptWords, questionAgain, titleAgain } from "./again.js";
import { createLink, createSayer, isPress, Refused } from "./link.js";
import { createMenus } from "./menu.js";
import { createMoving } from "./moving.js";
import { createPainter } from "./paint.js";
import { createPictures } from "./pictures.js";
import { askRequestQuestion, readRequestQuestion } from "./request-question.js";
import { askPerson, askToCopy, bringFiles, chooseBrowserFile, chooseFiles, choosePlace, giveAnswer, takeFile } from "./sheet.js";
import { bytesIn, focusedBy, make, refreshTimes, widthClass } from "./words.js";

/** `areas` are the places of a page that has them already. `alone`: that page
    shows nothing else, so the window has the keyboard of the page. `moving`: one
    for all windows of a page (moving.js), so that their pictures leave Home a
    line for everything else. `news`: the one question of all windows (news.js);
    without it this window asks for itself. */
export const mountScreen = (identity, { areas, ...given }) =>
  createMount(identity, (place) => drawScreen(place, given, areas || madeAreas()));

// Each window has a tree of its own. An app chooses the names of its elements,
// and Home's page neither finds one of them nor takes it for its own: a press on
// an element that an app calls `close.browser` is a press on this window. For
// the same reason no style of Home reaches into it, and none out of it.
const STYLES = ["../../elastos-ui.css", "./screen.css", "./request-question.css"];
const sheets = new Map();
async function style(name) {
  const address = new URL(name, import.meta.url);
  const answer = await fetch(address);
  if (!answer.ok) throw new Refused("unavailable", "", answer.status);
  return new CSSStyleSheet({ baseURL: address.href }).replace(await answer.text());
}
function styles(app) {
  const names = app === "browser" ? [...STYLES, "./service-display.css"] : STYLES;
  return Promise.all(names.map(name => {
    if (!sheets.has(name)) {
      const sheet = style(name);
      sheets.set(name, sheet);
      sheet.catch(() => sheets.delete(name));
    }
    return sheets.get(name);
  }));
}

function madeAreas() {
  const place = make("div", "s-place");
  const tree = place.attachShadow({ mode: "open" });
  const box = make("div", "s-window");
  const root = make("div", "s-screen", { role: "region", "aria-busy": "true" });
  const over = make("div", "s-layers");
  const said = make("p", "s-said", { role: "status" });
  box.append(root, over, said);
  tree.append(box);
  return { place, tree, box, root, over, said };
}

function drawScreen({ app, run, window: number, life }, { token, title: given = "", home, alone = false, moving = createMoving(Infinity), news = null }, { place = null, tree = null, box, root, over, said }) {
  let homeToken = token;
  let pickerId;
  const first = number === 0;
  const link = createLink({ app, run, token, signal: life.signal });

  // What waits for a new launch of this window.
  let took = () => {};
  function take(next) {
    if (typeof next !== "string" || next === "") return;
    const changed = next !== homeToken;
    homeToken = next;
    link.setToken(next);
    if (changed) painter.retryRows();
    took();
  }

  // -- short words to the person ----------------------------------------------

  let quiet = () => {};
  // Home's word that a press came too late stands until the next one is taken.
  let late = false;
  function hush() {
    quiet();
    late = false;
    said.className = "s-said";
    said.textContent = "";
  }
  const tellLate = () => { tell(say("home-gui.that_changed_just_now")); late = true; };
  function tell(text, tone = "neutral") {
    if (!life.live()) return;
    said.textContent = "";
    said.className = `s-toast s-tone-${tone}`;
    // Emptied and filled, so the same words are spoken twice.
    requestAnimationFrame(() => { if (said.className !== "s-said") said.textContent = say.again(text); });
    quiet();
    late = false;
    quiet = life.after(Math.max(4_000, text.length * 70), hush);
  }

  // -- what the person does ---------------------------------------------------

  // Something that the person did has not reached Home.
  let unsaid = false;
  const sayer = createSayer(link, {
    refused: (error) => {
      if (!(error instanceof Refused) || error.status !== 0) unsaid = true;
      if (error.why === "conflict") return tellLate();
      if (error.status === 401 || error.status === 403 || error.status === 410) return;
      tell(error.message, "bad");
    },
  });
  // What is taken away says its last words, and then nothing more.
  let silent = false;
  // The revision that stands on this page. What the person does belongs to it:
  // Home takes nothing that was meant for something else than what is there now.
  let drawn = 0;
  const did = (what, seen = drawn, repeat = false) => {
    if (silent) return Promise.resolve({});
    stirred();
    // The desktop hears it before Chat can answer.
    if (app === "chat-room" && what.pressed === GO_TO_NEWER) home.chatGoes?.(chats?.get(number) || "");
    const sent = sayer.say({ [repeat ? "repeat" : "did"]: { window: number, seen, what } });
    if (isPress(what)) sent.then(() => late && hush(), () => {});
    return sent;
  };

  // A window that is put away has no width. It keeps the one it had.
  let wide = 0;
  const width = () => widthClass(wide = root.clientWidth || wide || globalThis.innerWidth);
  // The desktop may load Wallet before anybody looks, and says when somebody does.
  let visible = false;
  let told = "";
  // Nobody has seen anything before the first look is here.
  let begun = false;
  function showOrHide() {
    if (!begun) return;
    const looks = visible ? width() : "";
    if (looks === told) return;
    told = looks;
    did(looks ? { window_shown: looks } : "window_hidden").catch(() => { told = "?"; });
  }

  const pictures = createPictures({ link, life });

  /** Copies what the app put on the screen for it, as a person does it by hand.
      Only Home's top page works with the clipboard itself. */
  function copy(text, refused = () => tell(say("home-gui.this_browser_did_not_copy_it"), "bad")) {
    // To copy by hand takes the keyboard for a moment, so only where the person is.
    if (!works() || !writeByHand(text)) return refused();
    tell(say("home-gui.copied"));
    // It goes when this person has left.
    return void noteCopied(text);
  }
  function writeByHand(text) {
    const area = make("textarea", "s-hidden-text", { "aria-hidden": "true", tabindex: "-1" });
    const before = focusedBy(root);
    area.value = text;
    over.append(area);
    area.select();
    const done = document.execCommand("copy");
    area.remove();
    before?.focus?.({ preventScroll: true });
    return done;
  }

  // Whether the person works here, and Home asks nothing over all windows.
  const works = () => alone || (active && visible && !home.covered?.());
  // The menus of the app go when something stands over it.
  let menus = null;
  // Home's page knows only the window. Whoever gives it the keyboard back, after
  // a question over all windows for example, gives it to where it was.
  if (place) place.focus = () => layers.focus();
  const layers = createLayers({ box, root, over, life, takesKeys: works, opens: () => menus.close(false) });
  menus = createMenus({ over, life });
  const painter = createPainter(root, {
    app, over, layers, menus, moving, did,
    seen: () => ({ visible, front: visible && (alone || active) }),
    tell, width, copy, picture: pictures.get,
    wrote: (wrote) => sayer.say({ wrote: { window: number, ...wrote } }),
    letGo: sayer.letGo,
    media: (id, signal) => link.media(number, id, signal),
    service: (picture, message) => link.service(picture, message),
    // By hand as well. Without a press the picture offers a button for it.
    write: async (text) => {
      if (!writeByHand(text)) throw new Error(say.english("home-gui.this_browser_did_not_copy_it"));
    },
    openLink: (url) => home.openLink(url),
    leave(from, backwards) {
      const all = [...root.querySelectorAll("button, input, select, textarea, a[href], [tabindex='0']")]
        .filter((node) => !node.disabled && node.offsetParent !== null);
      const outside = all.filter((node) => !from.contains(node));
      const next = outside.filter((node) =>
        from.compareDocumentPosition(node) & (backwards ? Node.DOCUMENT_POSITION_PRECEDING : Node.DOCUMENT_POSITION_FOLLOWING));
      const goal = (backwards ? next.at(-1) : next[0]) || outside[0];
      if (goal) goal.focus();
      else focusedBy(root)?.blur?.();
    },
    async choose(id, button) {
      const seen = drawn;
      const chosen = await chooseFiles(link, {
        label: button.label, many: button.pick === "many_files", kinds: button.accepts,
        changes: button.may_change === true, app: title(), layers,
      });
      if (!chosen) return;
      if (chosen.files) {
        await bringFiles(link, { window: number, seen, id, files: chosen.files, tell, layers });
        return;
      }
      await link.give({ window: number, seen, id, library: chosen.library })
        .catch((error) => tell(error.message, "bad"));
    },
    bring: (id, row, files) => bringFiles(link, { window: number, seen: drawn, id, row, files, tell, layers }),
    drawn: () => drawn, tooLate: tellLate,
  });

  // -- what the app asks of Home ------------------------------------------------

  const doing = new Set();
  // Where the person wanted each file that waits for its place.
  const wanted = new Map();
  /** The file gets its place, or the person says no. What Home refuses is asked
      again, with the name and the folder that the person chose. */
  async function findPlace({ save, name, size, problem = "" }) {
    let last = wanted.get(save) || null;
    for (let why = problem, taken = problem !== "" && last !== null; ;) {
      const place = await choosePlace(link, { name, size, problem: why, last, taken, app: title(), layers });
      if (!life.live()) return;
      if (place) wanted.set(save, place);
      else wanted.delete(save);
      try {
        await giveAnswer(link, { place: place ? { save, place } : { save } }, life.signal);
        return;
      } catch (error) {
        if (!place || !life.live() || error.status === 410) throw error;
        [why, taken, last] = [error.message, false, place];
      }
    }
  }
  async function notice(what) {
    // Some browsers copy only in the press itself, and this comes after it.
    if (typeof what.copy === "string") {
      copy(what.copy, () => {
        if (windows.size > 1) home.ask("front");
        askToCopy(what.copy, copy, layers);
      });
    } else if (what.open_app) {
      const asked = { app: what.open_app.app, start: what.open_app.start ?? null };
      // Home says beside it which app shows the file that Chat opens.
      if (what.home_opens?.library) {
        const { library, viewer = null, name = "", media_type = "", start = null } = what.home_opens;
        asked.file = { library, viewer, name, media_type, start };
      }
      home.ask("open_app", asked);
    } else if (what.late) tellLate();
    else if (what.close) home.close();
    else if (what.home_opens?.system) {
      const { system: page, agent, task } = what.home_opens;
      const settings = agent ? { page, agent } : { page };
      if (agent && task === true) settings.task = true;
      home.ask("settings", settings);
    }
    // Home's own sheet asks with whom. It takes this from Library alone.
    else if (typeof what.home_opens?.share === "string") home.share(what.home_opens.share);
    else if (what.home_opens?.library) {
      const { library, viewer = null, name = "", media_type = "", start = null } = what.home_opens;
      if (bytesIn(library) > 4096) return tell(say("server.this_address_is_too_long"), "bad");
      home.ask("file", { library, viewer, name, media_type, start });
    } else if (what.download) {
      await takeFile(link, what.download, tell, life.signal);
    } else if (what.place) {
      await findPlace(what.place);
    }
  }

  async function notices(all) {
    for (const what of all) {
      const save = what.place?.save ?? what.download?.save;
      const key = save === undefined ? null : `${save}:${what.place?.problem || ""}`;
      if (key && doing.has(key)) continue;
      if (key) doing.add(key);
      notice(what).catch((error) => tell(error.message, "bad"))
        .finally(() => { if (key) doing.delete(key); });
    }
  }

  /** A question about a request of the Inbox shows the whole request. */
  async function askAbout(question, over) {
    if (!question.request) return askPerson(questionAgain(question), { app: title(), passkey: home.passkey, over, layers });
    if (!readRequestQuestion(question.request)) {
      tell(say("home-gui.home_cannot_show_this_request_here_nothing"), "bad");
      return null;
    }
    const { yes, proof } = await askRequestQuestion(question.request, { passkey: home.passkey, signal: over, layers });
    if (!yes) return null;
    return proof ? { yes: true, step_up_token: proof } : { yes: true };
  }

  let asked = Promise.resolve();
  // The questions that wait, each with what ends it.
  const open = new Map();
  const answered = new Set();
  /** One question after the other, in front of everything of the app. */
  function questions(all) {
    const waits = new Set(all.map((question) => question.number));
    for (const [number, over] of open) {
      if (waits.has(number)) continue;
      over.abort();
      open.delete(number);
    }
    for (const question of all) {
      if (answered.has(question.number)) continue;
      answered.add(question.number);
      // It belongs to the sign-in of another window, which alone can answer it.
      if (question.elsewhere) {
        tell(say("home-gui.home_asks_you_this_in_another_window_title", { title: question.title }));
        continue;
      }
      const over = new AbortController();
      open.set(question.number, over);
      asked = asked.then(async () => {
        if (over.signal.aborted) return;
        if (windows.size > 1) home.ask("front");
        const wallet = question.passkey?.wallet_question;
        const consent = wallet ? await home.wallet(wallet, over.signal).then(() => ({ wallet_question: wallet }))
          : await askAbout(question, over.signal);
        if (over.signal.aborted || !life.live()) return;
        await giveAnswer(link, { question: { number: question.number, ...(consent ? { consent } : {}) } }, over.signal);
      }).catch((error) => {
        // Nobody waits for this answer any more, or it is there.
        if (!over.signal.aborted) tell(error.message, "bad");
      });
    }
  }

  /** What is new in Home. The app hears of a service that it may read. */
  const SERVICES = {
    people: ["contacts", "profile"], "people-online": ["contacts"],
    // Who asks to be a contact waits in Inbox, and People names them.
    inbox: ["inbox", "browser", "contacts"], library: ["library"], browser: ["browser"],
    home: ["catalog", "settings"], system: ["settings"], wallet: ["wallet"],
    "web-access": ["wallet", "catalog", "settings"], assistant: ["assistant"],
  };
  const ofWallet = (event) => /^wallet\.|^account\.balance\.changed$/.test(event?.kind || "");
  function changed(events) {
    if (!first || !life.live()) return;
    const services = new Set(events.flatMap((event) =>
      [...(SERVICES[event?.scope] || []), ...(ofWallet(event) ? ["wallet"] : [])]));
    if (events.some(event => event?.scope === "services") && app === "system") services.add("settings");
    for (const service of services) sayer.say({ changed: { service } }).catch(() => {});
  }

  // -- the screen -------------------------------------------------------------

  const windows = new Map();
  // Home's own name for the app, never the one that the app gives a window.
  const title = () => given || app;

  /** The other windows of this app, for the desktop. The first one sees to them. */
  function lookAfterWindows(all) {
    const now = new Set(all.map((window) => window.id));
    for (const window of all) {
      if (typeof window.title === "string" && windows.get(window.id) !== window.title) {
        windows.set(window.id, window.title);
        home.ask("window", { window: window.id, title: titleAgain(app, window.title) || title() });
      }
    }
    for (const id of [...windows.keys()]) {
      if (now.has(id)) continue;
      windows.delete(id);
      if (id !== 0) home.ask("close", { window: id });
    }
  }

  const talks = chatTalks();
  let chats = null;
  let called = null;
  function nameIt() {
    if (called === null) return;
    const named = titleAgain(app, called) || title();
    home.named?.(named);
    root.setAttribute("aria-label", named);
  }
  const drawAgain = isSaidAgain(app) ? keptWords(app, window, life.signal, painter.apply) : null;
  if (drawAgain) window.addEventListener("elastos:language", nameIt, { signal: life.signal });
  function show(view) {
    const own = view.windows.find((window) => window.id === number);
    if (!own) {
      // The app closed this window. The desktop takes the frame away.
      drawAgain?.(null);
      painter.clear();
      return;
    }
    if (typeof own.title === "string") {
      called = own.title;
      nameIt();
      root.dataset.width = own.width || "";
    }
    // Before the screen is drawn: what it shows of them is then loaded once.
    pictures.changed(view.pictures);
    own.revision = view.revision;
    if (drawAgain) drawAgain(own);
    else painter.apply(inTheirLanguage(app, own));
    if (own.order?.length) home.drawn?.();
    // Even a hidden tab can inherit a run whose width Home already knows.
    if (!begun && own.shown && app === "system") changed([{ scope: "system" }]);
    if (own.shown === false) {
      // Another page of this run was hidden, on a phone or beside the desktop.
      // Say again that somebody looks here.
      told = "";
      showOrHide();
    }
    if (view.pictures.length > 0) painter.picturesChanged(view.pictures);
    root.removeAttribute("aria-busy");
    home.state?.("shown");
    notices(view.notices);
    if (app === "chat-room") chats = talks(view.windows);
    if (!first) return;
    lookAfterWindows(view.windows);
    if (app === "library") {
      const menu = own.elements?.find(item => item.id === "more-menu")?.body.menu;
      const address = menu?.items.find(item => item.id === "m-address" && item.enabled)?.copies;
      if (address) home.folder?.(address);
    }
    if (app === "chat-room") {
      const chosen = view.windows.find(item => item.focus === "chat");
      if (chosen) home.chatWindow?.(chosen.id, chats.get(chosen.id));
    }
    if (view.questions) questions(view.questions);
    if (Number.isInteger(view.badge)) home.ask("badge", { count: view.badge });
  }

  /** The app is over, or cannot be reached. The person can go on from here. */
  function stand(text, action, press) {
    menus.close(false);
    const box = make("div", "s-stand", { role: "alert" });
    const words = make("p");
    words.textContent = text;
    const button = make("button", "s-button s-primary", { type: "button" });
    button.textContent = action;
    button.addEventListener("click", press);
    box.append(words, button);
    over.querySelector(".s-stand")?.remove();
    over.append(box);
    home.state?.("stands");
    painter.hold(true);
    home.drawn?.();
    // Taking the keyboard brings a window in front, and an app that ends behind
    // the others must not cover what somebody writes.
    layers.give(button, undefined, active && visible && !home.covered?.());
  }
  function goOn() {
    over.querySelector(".s-stand")?.remove();
    painter.hold(false);
  }
  // A look that waits for news holds one of the few connections that a browser
  // has to Home, so Home lets only some of them wait. The window with the focus
  // always may, and gives that up with the focus. One that Home answers at once,
  // with nothing new, asks again a little later, and sooner when something just
  // happened in it.
  const JUST_NOW_MS = 10_000;
  let stirredAt = Date.now();
  let endPause = () => {};
  let inFront = null;
  function stirred() {
    stirredAt = Date.now();
    endPause();
  }
  const pause = () => new Promise((resolve) => {
    const forget = life.after(Date.now() - stirredAt < JUST_NOW_MS ? 150 : 1_000, resolve);
    endPause = () => { forget(); resolve(); };
  });
  let active = false;
  // Whether the person can see this window now, and whether it is the one in front
  // of them. Home tells a sender that a message was shown only of the one in front.
  const looks = () => visible && !document.hidden;
  // A page of its own inside Home knows that from Home alone.
  const isInFront = () => looks() && (home.inFront ? home.inFront() : works());
  const looksChanged = () => (news ? news.changed() : inFront?.abort());
  document.addEventListener("visibilitychange", looksChanged, { signal: life.signal });

  // What this page has of the run. A pause keeps it, so that nothing comes a
  // second time over what the person wrote.
  let revision = 0;
  let stopped = false;
  function repeatEdits() {
    if (!unsaid) return;
    unsaid = false;
    void painter.settled();
  }
  async function look() {
    // System may have missed a change while the page stood still. Home
    // filters repeated widths, so ask for settings on resume as well.
    if (begun && visible && app === "system") {
      told = "";
      showOrHide();
      changed([{ scope: "system" }]);
    }
    let failed = 0;
    let renewed = false;
    while (life.live()) {
      const launch = homeToken;
      const asked = Date.now();
      const own = inFront = new AbortController();
      let view;
      try {
        if (tree && tree.adoptedStyleSheets.length === 0) tree.adoptedStyleSheets = await styles(app);
        // Home can come back without a new revision. Check the view before waiting for news again.
        view = news
          ? await news.look({ app, run, token: homeToken, after: failed > 0 ? 0 : revision, front: () => active, looks, inFront: isInFront, signal: life.signal },
            () => link.view(revision, { window: number, now: true }))
          : await link.view(revision, { window: number, front: active, looks: looks(), inFront: isInFront(), signal: own.signal });
        if (!life.live()) return;
        if (failed > 0) {
          goOn();
          painter.retryRows();
          // Home may have started again meanwhile: say how this window looks.
          told = "?";
          painter.picturesMissing();
        }
        failed = 0;
        renewed = false;
        if (app !== "chat-room") repeatEdits();
      } catch (error) {
        if (!life.live()) return;
        if (!news && own.signal.aborted) continue;
        if (error instanceof Refused && error.status === 410) {
          stopped = true;
          if (first) stand(say("home-gui.this_app_has_stopped"), say("home-gui.open_again"), () => home.ask("again"));
          else stand(say("home-gui.this_app_has_stopped"), say("home-gui.close"), () => home.ask("close", { window: number }));
          return;
        }
        if (error instanceof Refused && [401, 403].includes(error.status)) {
          // The new launch came while this page asked with the old one.
          if (homeToken !== launch) continue;
          if (!renewed) {
            renewed = true;
            try {
              const next = await home.renew();
              if (!life.live()) return;
              take(next);
              continue;
            } catch {
              // The person signs in first.
              if (!life.live()) return;
            }
          }
          // A launch that comes later goes on by itself.
          took = () => {
            took = () => {};
            goOn();
            look();
          };
          stand(say("home-gui.sign_in_to_home_to_go_on_what_you_wrote_is"), say("home-gui.try_again"), () => took());
          return;
        }
        failed += 1;
        if (failed === 3) stand(say("home-gui.home_cannot_be_reached_this_goes_on_by_itself"), say("home-gui.try_now"), goOn);
        await new Promise((resolve) => life.after(Math.min(5_000, 250 * 2 ** failed), resolve));
        continue;
      }
      const isNew = view.revision !== revision;
      revision = view.revision;
      try {
        show(view);
        drawn = revision;
        // Chat can return an uncertain message beside the words typed since.
        // Repeating just those words first would cancel the retry.
        if (app === "chat-room") repeatEdits();
      } catch (error) {
        console.error("a part of this screen could not be drawn", error);
      }
      begun = true;
      showOrHide();
      if (!isNew && Date.now() - asked < 1_000) await pause();
    }
  }

  let was = width();
  let height = box.clientHeight;
  const watch = new ResizeObserver(() => {
    const now = width();
    root.classList.toggle("s-compact", now === "compact");
    // The soft keyboard can take half the window without changing its width.
    const shorter = box.clientHeight > 0 && box.clientHeight < height;
    height = box.clientHeight;
    if (shorter && active && visible && now === "compact") {
      const field = focusedBy(root);
      if (field?.matches("input, textarea") && root.contains(field)) field.scrollIntoView({ block: "nearest" });
    }
    if (now === was) return;
    was = now;
    painter.widthChanged();
    showOrHide();
  });
  watch.observe(box);
  life.ends(() => watch.disconnect());
  root.classList.toggle("s-compact", was === "compact");
  life.every(20_000, () => refreshTimes(root));
  if (tree) {
    // Light or dark, and a phone: what Home says of its page counts here too.
    const page = document.documentElement;
    const LOOKS = ["data-el-theme", "data-el-form-factor"];
    const dress = () => { for (const name of LOOKS) box.setAttribute(name, page.getAttribute(name) || ""); };
    const looks = new MutationObserver(dress);
    looks.observe(page, { attributes: true, attributeFilter: LOOKS });
    life.ends(() => looks.disconnect());
    dress();
  }
  // A file that misses its target must not take the page away.
  for (const kind of ["dragover", "drop"]) {
    life.listen(box, kind, (event) => {
      if ([...(event.dataTransfer?.types || [])].includes("Files")) event.preventDefault();
    });
  }

  // Where the person was, in all that can be scrolled. A browser forgets that,
  // and the keyboard, when the window goes to another place.
  const places = new Map();
  let had = null;
  const keepPlaces = () => {
    had = focusedBy(root);
    for (const node of places.keys()) if (!box.contains(node)) places.delete(node);
  };
  life.listen(box, "scroll", ({ target: node }) => {
    if (box.clientHeight > 0) places.set(node, [node.scrollTop, node.scrollLeft]);
  }, { capture: true, passive: true });

  // First of all, when the window ends: nobody works here any more, no question
  // is open, and each element lets go of what it holds.
  life.ends(() => {
    active = false;
    for (const over of open.values()) over.abort();
    open.clear();
    void painter.settled();
    silent = true;
    painter.clear();
  });

  // How long a window waits for the last words before it says so.
  const LAST_WORDS_MS = 8_000;
  let warned = false;
  // What they write after the warning was not in it.
  life.listen(box, "input", () => { warned = false; });
  /** Whether the window may go: only with all that the person wrote, or when
      they close it a second time and know what is lost. */
  async function close() {
    if (stopped || warned) return true;
    const late = new Promise((resolve) => life.after(LAST_WORDS_MS, () => resolve(null)));
    const left = await Promise.race([painter.settled(), late]);
    if (!life.live() || left?.length === 0) return true;
    warned = true;
    life.after(20_000, () => { warned = false; });
    tell(left ? say("home-gui.what_you_wrote_in_label_is_not_saved", { label: left[0] })
      : say("home-gui.what_you_wrote_here_is_not_saved"), "bad");
    return false;
  }

  look();
  return {
    root: place || box,
    update({ token: next, events, picker, inFront: moved }) {
      if (next !== undefined) take(next);
      if (moved !== undefined) looksChanged();
      if (events) changed(events);
      if (picker && picker.pickerId !== pickerId) {
        pickerId = picker.pickerId;
        chooseBrowserFile(link, layers, path => home.sendToBrowser(picker, path), home.close);
      }
    },
    leaves: keepPlaces,
    arrives() {
      for (const [node, [top, left]] of places) Object.assign(node, { scrollTop: top, scrollLeft: left });
      if (had) layers.give(had);
      had = null;
      painter.arrives();
    },
    setVisible(on) {
      const changed = visible !== on;
      visible = on;
      if (changed) looksChanged();
      // Assistant saves its current draft when the window goes away.
      painter.seen();
      showOrHide();
      layers.seen();
    },
    setActive(on) {
      const changed = active !== on;
      active = on;
      if (on) {
        stirred();
        news?.came();
      }
      if (changed) looksChanged();
      painter.seen();
      layers.seen();
    },
    focus: layers.focus,
    close,
  };
}
