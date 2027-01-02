import "./words.js";
import "./yes-no-sheet.js?v=yes-no-sheet-1";

// The question of an app, over the app that asks.
//
// Home's server says what the app on screen waits for, in words, and which
// answers this person has. This sheet is Home's own: the app cannot draw it,
// see it, or press in it. The same request stands in Inbox, so closing the
// sheet answers nothing.

// An app chooses when it asks, so its question can come up under a finger that
// is on its way to a button of the app. The answers take no press until the
// person had a moment to see that this is a question.
export const READ_MS = 700;
const LOOK_MS = 2000;
// While Home tells of every new question, an app that asks nothing is looked at
// this often all the same.
const LOOK_ANYWAY_MS = 30_000;

const FOLDER = "M3.5 7.5a2 2 0 0 1 2-2h4l2 2.200h7a2 2 0 0 1 2 2v7.300a2 2 0 0 1-2 2h-13a2 2 0 0 1-2-2z";
const ARROW = "M4 12h15M14 7l5 5-5 5";
// What a yes means, or the request as Inbox says it.
const noteOf = (question) => {
  const note = elastosSheet.clean(question.note);
  const asked = say.request(note);
  return asked === note ? say.again(note) : asked;
};

/** `layers`: the question belongs to one window of the page and stands over that
    one alone (drawing-layers.js). Without them it stands over all.
    `news`: `live()` names the open line on which Home tells of new questions, or
    nothing. While it is open, an app that asks nothing waits for `told()`, or
    until `front()` names another opening of the app in front. */
export function createAppQuestion({ document, shown, read, answer, openInbox, answered = () => {}, clock = globalThis, layers = null,
  news = null }) {
  const make = (tag, className = "", text = "") => {
    const node = document.createElement(tag);
    if (className) node.className = className;
    if (text) node.textContent = text;
    return node;
  };
  const drawing = (path) => {
    const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
    svg.setAttribute("viewBox", "0 0 24 24");
    svg.setAttribute("aria-hidden", "true");
    const line = document.createElementNS("http://www.w3.org/2000/svg", "path");
    line.setAttribute("d", path);
    svg.appendChild(line);
    return svg;
  };

  // Made with the first question. Most days have none.
  let ui = null;
  function build() {
    const dialog = make("dialog", "home-sheet");
    dialog.id = "home-app-question";
    dialog.setAttribute("aria-labelledby", "home-app-question-title");
    dialog.setAttribute("aria-describedby", "home-app-question-note");
    const pair = make("div", "home-sheet-pair");
    pair.setAttribute("aria-hidden", "true");
    const letter = make("span", "home-sheet-app");
    const place = make("span", "home-sheet-place");
    place.appendChild(drawing(FOLDER));
    const arrow = drawing(ARROW);
    arrow.style.transform = `scaleX(${elastosWords.along(1)})`;
    pair.append(letter, arrow, place);
    const title = make("h1");
    title.id = "home-app-question-title";
    title.tabIndex = -1;
    const note = make("p");
    note.id = "home-app-question-note";
    const more = make("details", "home-sheet-more");
    const exactly = make("p");
    const address = make("code");
    more.append(make("summary", "", say("home.what_exactly")), exactly, address);
    const answers = make("div", "home-sheet-answers");
    const status = make("p", "home-sheet-status");
    status.setAttribute("role", "status");
    dialog.append(pair, title, note, answers, status, more);
    dialog.addEventListener("cancel", (event) => {
      event.preventDefault();
      if (!work.busy) putAside();
    });
    // The app's own window closes on Escape too, and must not close with this.
    if (!layers) dialog.addEventListener("keydown", (event) => { if (event.key === "Escape") event.stopPropagation(); });
    if (!layers) document.body.appendChild(dialog);
    return { dialog, letter, title, note, more, exactly, address, answers, status };
  }
  const isOpen = () => Boolean(ui?.dialog.open);

  let asked = null;
  let aside = new Set();
  let timer = 0;
  let turn = 0;
  let before = null;
  // The apps that asked nothing since Home's last word, with that line and time.
  const quiet = new Map();
  let words = 0;
  let looking = false;
  let again = false;
  const now = () => (news?.now ? news.now() : Date.now());
  // The person changed, or Home locked: the question goes, and what was put
  // aside belongs to the person who did it.
  const work = elastosSheet.run(() => { aside = new Set(); quiet.clear(); words += 1; close(); });

  function close() {
    turn += 1;
    asked = null;
    work.end();
    if (!isOpen()) return;
    if (layers) {
      // The layers know where the keyboard was.
      layers.close(ui.dialog);
      return;
    }
    ui.dialog.close();
    if (before?.isConnected) before.focus({ preventScroll: true });
    before = null;
  }

  function button(label, press, className = "") {
    const node = make("button", `home-sheet-button ${className}`.trim(), label);
    node.type = "button";
    node.addEventListener("click", press);
    ui.answers.appendChild(node);
  }

  function show(question) {
    ui ??= build();
    const { dialog, letter, title, note, more, exactly, address, answers, status } = ui;
    const first = !isOpen();
    asked = question;
    letter.textContent = [...String(question.app || "A")][0].toUpperCase();
    elastosSheet.fill(title, say.againParts(question.title), document);
    note.textContent = noteOf(question);
    elastosSheet.fill(exactly, question.maker
      ? say.parts("home.asked_by_app_the_key_of_its_maker_is_key", { app: { name: question.app }, key: elastosSheet.clean(question.maker) })
      : say.parts("home.asked_by_app", { app: { name: question.app } }), document);
    address.textContent = elastosSheet.clean(question.exactly);
    more.open = false;
    status.textContent = "";
    answers.replaceChildren();
    for (const choice of question.answers) {
      // It can be the name of a contact, who chose it.
      const label = elastosSheet.clean(choice.label);
      button(String(choice.answer).startsWith("person:") ? label : say.again(label), () => give(question, choice.answer), choice.answer === "no" ? "home-sheet-button-plain" : "");
    }
    if (!question.answers.length) {
      button(say("home.answer_in_inbox"), () => { putAside(); openInbox(); });
    }
    const mine = ++turn;
    const buttons = [...answers.children];
    for (const node of buttons) node.disabled = true;
    const allow = (now) => {
      if (mine === turn && !work.busy) for (const node of buttons) node.disabled = !now;
    };
    if (layers) {
      // Another question in the same sheet is read from its beginning.
      if (!first) layers.close(dialog);
      layers.open(dialog, { home: true, first: () => title, reads: [READ_MS, allow] });
      return;
    }
    clock.setTimeout(() => allow(true), READ_MS);
    if (!first) return;
    before = document.activeElement;
    dialog.showModal();
    // Never on an answer: Enter must not say yes to a question nobody read.
    title.focus({ preventScroll: true });
  }

  async function give(question, choice) {
    if (work.busy || asked !== question) return;
    const run = work.begin();
    const { answers, status } = ui;
    for (const node of answers.children) node.disabled = true;
    status.textContent = say("home.saving_your_answer");
    try {
      await answer({ id: question.id, answer: choice });
      if (!run.live()) return;
      run.done();
      aside.add(question.id);
      close();
      answered();
      if (news) told();
      else look();
    } catch (error) {
      if (!run.live()) return;
      run.done();
      status.textContent = say.again(elastosSheet.clean(error?.detail || error?.message || "")) || say("home.home_did_not_answer_try_again");
      for (const node of answers.children) node.disabled = false;
    }
  }

  // Escape, or a press beside the sheet: no answer. It waits in Inbox.
  function putAside() {
    if (asked) aside.add(asked.id);
    close();
  }

  function due(app) {
    const line = news.live();
    const seen = quiet.get(app);
    return !line || isOpen() || !seen || seen.line !== line || seen.front !== news.front?.()
      || now() - seen.at >= LOOK_ANYWAY_MS;
  }

  async function look(app = shown()) {
    if (!app) { if (isOpen()) close(); return; }
    if (work.busy || document.hidden) return;
    const mine = turn;
    const line = news?.live();
    const front = news?.front?.();
    const [word, at] = [words, news ? now() : 0];
    quiet.delete(app);
    let question;
    try {
      ({ question } = await read(app));
    } catch {
      // Home did not answer: what is shown stays, and the next look decides.
      return;
    }
    // An app that was due keeps its turn until its answer comes.
    const same = news ? (id) => id === app : undefined;
    if (mine !== turn || work.busy || shown(same) !== app) return;
    if (!question || aside.has(question.id)) {
      // Answered in Inbox, or the app stopped waiting.
      if (isOpen()) close();
      if (line && word === words && news.live() === line) quiet.set(app, { line, front, at });
      return;
    }
    if (asked?.id !== question.id) show(question);
    // The app went on meanwhile, and that is said beside the same question.
    else ui.note.textContent = noteOf(question);
  }

  // Looks at each app that is due, one after the other.
  async function tick() {
    if (!timer) return;
    if (document.hidden) { quiet.clear(); return; }
    if (looking) return;
    looking = true;
    const tried = new Set();
    const next = (app) => !tried.has(app) && due(app);
    try {
      let app = shown(next);
      if (!app) {
        quiet.clear();
        if (isOpen()) close();
      }
      while (app && next(app) && timer && !document.hidden && !work.busy) {
        tried.add(app);
        await look(app);
        if (isOpen()) break;
        app = shown(next);
      }
    } finally {
      looking = false;
    }
    if (again) {
      again = false;
      void tick();
    }
  }

  // Home tells that a question may have come.
  function told() {
    if (!news) {
      if (timer) void look();
      return;
    }
    words += 1;
    quiet.clear();
    if (looking) again = true;
    else void tick();
  }

  function seenAgain() {
    quiet.clear();
    words += 1;
    if (!document.hidden) told();
  }

  return {
    look: () => look(),
    told,
    start() {
      if (timer) return;
      if (news) {
        timer = clock.setInterval(tick, LOOK_MS);
        document.addEventListener?.("visibilitychange", seenAgain);
        void tick();
        return;
      }
      timer = clock.setInterval(look, LOOK_MS);
      look();
    },
    stop() {
      clock.clearInterval(timer);
      timer = 0;
      if (news) {
        document.removeEventListener?.("visibilitychange", seenAgain);
        quiet.clear();
        words += 1;
      }
      close();
    },
  };
}
