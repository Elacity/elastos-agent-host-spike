import "../words.js";
import { factAgain, partsAgain, requestAgain } from "./again.js";
import "../../yes-no-sheet.js?v=yes-no-sheet-1";
// Home's own question about one request of a person's Inbox.
//
// An app can say no for the person, never yes. Before a yes Home shows the
// request itself, as Home has it, in its own page: no app words it, answers it
// or draws over it. When the answer needs a passkey, the passkey approves
// exactly the request on the screen, and Home does nothing when the request
// is another one by then.

// The yes takes no press for this long after the question appears, so it
// cannot come under a press that the person already began.
export const REQUEST_QUESTION_GUARD_MS = 500;
// A title longer than this can have a scroll of its own, for the keyboard too.
const LONG_TITLE = 300;

const isText = (value) => typeof value === "string";
// A word of Home's own, such as the one on a button.
const isWord = (value, most = 200) => isText(value) && value.trim() !== "" && value.length <= most;
const isTime = (value) => value === undefined || value === null || (Number.isSafeInteger(value) && value > 0);

// The question as Home's server gave it, or null when this page cannot show
// all of it. What cannot be shown whole is not asked. A long request is shown
// whole, however long it is: the person moves through it, and a limit here
// would leave them without an answer to give.
export function readRequestQuestion(question) {
  if (!question || typeof question !== "object" || Array.isArray(question)) return null;
  const { title, body, outside = [], facts = [], on, site, sure, yes, yes_is_name, no, danger, passkey } = question;
  if (!isText(title) || !title.trim() || !isText(body)) return null;
  if (!isWord(yes) || !isWord(no) || !isTime(on)) return null;
  if (![site, sure].every((text) => text === null || text === undefined || isText(text))) return null;
  if (!Array.isArray(outside) || !outside.every(isText)) return null;
  if (!Array.isArray(facts)) return null;
  if (!facts.every((fact) => fact && isText(fact.label) && isText(fact.value) && isTime(fact.at))) return null;
  if (passkey !== null && passkey !== undefined) {
    const { operation, request } = passkey;
    if (!isWord(operation, 128)) return null;
    if (!request || typeof request !== "object" || Array.isArray(request)) return null;
  }
  return { title, body, outside, facts, on, site, sure, yes, yes_is_name: yes_is_name === true, no, danger: danger === true, passkey: passkey ?? null };
}

// Words that somebody else wrote stand by themselves, so they cannot turn
// round Home's own words beside them.
export function outsideParts(text, outside) {
  const marks = [];
  for (const words of outside.filter(Boolean)) {
    for (let at = text.indexOf(words); at >= 0; at = text.indexOf(words, at + words.length)) {
      marks.push([at, at + words.length]);
    }
  }
  marks.sort((left, right) => left[0] - right[0] || right[1] - left[1]);
  const parts = [];
  let cursor = 0;
  for (const [start, end] of marks) {
    if (start < cursor) continue;
    if (start > cursor) parts.push(text.slice(cursor, start));
    parts.push({ name: text.slice(start, end) });
    cursor = end;
  }
  if (cursor < text.length || parts.length === 0) parts.push(text.slice(cursor));
  return parts;
}

const written = (at) => new Intl.DateTimeFormat(globalThis.elastosWords?.locale(), { dateStyle: "medium", timeStyle: "short" }).format(new Date(at));

// "Add Nora" ends with the first name of a person, and a contact to choose is all a name.
function yesParts({ yes, yes_is_name, outside }) {
  if (yes_is_name) return [{ name: yes }];
  for (const words of outside) {
    const first = words.trim().split(/\s+/)[0];
    if (first && yes.endsWith(` ${first}`)) return partsAgain([yes.slice(0, -first.length), { name: first }]);
  }
  return [requestAgain(yes)];
}

function draw(doc, question) {
  const sheet = globalThis.elastosSheet;
  const make = (tag, className, parts) => {
    const node = doc.createElement(tag);
    if (className) node.className = className;
    if (parts) sheet.fill(node, parts, doc);
    return node;
  };
  const dialog = make("dialog", "request-question");
  const from = make("p", "request-question-from", [say("home-gui.home_asks")]);
  const title = make("h1", "", partsAgain(outsideParts(question.title, question.outside)));
  title.id = "request-question-title";
  if (question.title.length > LONG_TITLE) title.setAttribute("tabindex", "0");
  dialog.setAttribute("aria-labelledby", title.id);
  const text = make("div", "request-question-text");
  text.id = "request-question-text";
  // It can be longer than the screen, so the keyboard can move it.
  text.setAttribute("tabindex", "0");
  dialog.setAttribute("aria-describedby", text.id);
  // The lines of the body stand as facts when Home gave them so.
  if (question.facts.length === 0) {
    const body = partsAgain(outsideParts(question.body, question.outside));
    if (question.on && typeof body.at(-1) === "string") body.push(body.pop().replace(/\.$/, ""));
    text.append(make("p", "", question.on ? [...body, ...say.parts("home-gui.body_on_written", { body: "", written: written(question.on) })] : body));
  }
  const lines = (facts) => {
    const list = make("dl");
    for (const fact of facts) {
      const value = fact.at ? written(fact.at) : fact.value;
      if (fact.label) list.append(make("dt", "", [requestAgain(fact.label)]));
      const note = () => partsAgain(outsideParts(value, question.outside)).map((part) => (typeof part === "string" ? part : part.name)).join("");
      list.append(make("dd", fact.label ? "" : "request-question-note", [fact.at ? value : { name: fact.label ? factAgain(fact.label, value) : note() }]));
    }
    return list;
  };
  if (question.facts.length) text.append(lines(question.facts));
  if (question.site) {
    text.append(make("p", "", say.parts("home-gui.site_in_browser_site", { site: { name: question.site } })));
  }
  if (question.sure) text.append(make("p", "request-question-sure", [requestAgain(question.sure)]));
  const status = make("p", "request-question-status");
  status.setAttribute("role", "status");
  if (question.passkey) sheet.fill(status, [say("home-gui.your_passkey_confirms_it")], doc);
  const actions = make("div", "request-question-actions");
  const no = make("button", "", [requestAgain(question.no)]);
  const yes = make("button", `request-question-yes${question.danger ? " request-question-danger" : ""}`, yesParts(question));
  no.type = "button";
  yes.type = "button";
  actions.append(no, yes);
  dialog.append(from, title, text, status, actions);
  return { dialog, status, no, yes };
}

// A page that shows nothing else: the question stands over all of it.
const wholePage = (doc) => ({
  open(dialog, { first, reads: [ms, tell] }) {
    let timer = 0;
    // The wait begins anew when the person comes back to this page.
    const hold = () => {
      tell(false);
      clearTimeout(timer);
      if (doc.visibilityState !== "hidden") timer = setTimeout(() => tell(true), ms);
    };
    this.over = () => {
      clearTimeout(timer);
      doc.removeEventListener?.("visibilitychange", hold);
    };
    doc.addEventListener?.("visibilitychange", hold);
    doc.body.append(dialog);
    dialog.showModal();
    first().focus();
    hold();
  },
  close(dialog) {
    this.over();
    if (dialog.open) dialog.close();
  },
});

// One in each window. A second question there is a no, also while one stands.
const open = new WeakSet();
const onPage = Symbol("the page itself");
const held = new Set();

// Asks and waits. The answer is `{ yes, proof }`: `proof` is the passkey's,
// and `yes` is false for Cancel, Escape, a lock, another person, a question
// that cannot be shown, and a second question in the same window while one stands. `layers` are
// those of the window that asks (drawing-layers.js).
export function askRequestQuestion(given, { passkey, layers = null, document: doc = globalThis.document, guardMs = REQUEST_QUESTION_GUARD_MS, signal } = {}) {
  const question = readRequestQuestion(given);
  const stands = layers ? open.has(layers) : held.has(onPage);
  if (!question || stands || signal?.aborted) return Promise.resolve({ yes: false });
  const place = layers || wholePage(doc);
  return new Promise((resolve) => {
    const { dialog, status, no, yes } = draw(doc, question);
    let settled = false;
    let ready = false;
    let work = null;
    const settle = (answer) => {
      if (settled) return;
      settled = true;
      if (layers) open.delete(layers);
      else held.delete(onPage);
      signal?.removeEventListener("abort", refuse);
      forget();
      sheet.end();
      place.close(dialog);
      dialog.remove();
      resolve(answer);
    };
    const refuse = () => settle({ yes: false });
    const sheet = globalThis.elastosSheet.run(refuse);
    if (layers) open.add(layers);
    else held.add(onPage);
    // The window goes, and the question with it.
    const forget = layers?.ends(refuse) || (() => {});
    signal?.addEventListener("abort", refuse, { once: true });
    no.addEventListener("click", refuse);
    dialog.addEventListener("cancel", (event) => { event.preventDefault(); refuse(); });
    dialog.addEventListener("close", refuse);
    yes.addEventListener("click", async (event) => {
      if (!ready || work || event?.isTrusted === false) return;
      if (!question.passkey) {
        settle({ yes: true });
        return;
      }
      const { operation, request } = question.passkey;
      work = sheet.begin();
      yes.disabled = true;
      globalThis.elastosSheet.fill(status, [say("home-gui.confirm_with_your_passkey")], doc);
      try {
        const proof = await passkey(operation, request, { signal: work.signal });
        if (work?.live()) settle({ yes: true, proof });
      } catch (error) {
        if (settled) return;
        // The question stays, so the person can try the passkey again.
        const why = error instanceof Error && error.name !== "NotAllowedError" && error.name !== "AbortError"
          ? `${say.again(error.message.replace(/\.?$/, "."))} ` : "";
        status.setAttribute("role", "alert");
        globalThis.elastosSheet.fill(status, [why, say("home-gui.nothing_was_changed_you_can_try_your_passkey")], doc);
        yes.disabled = false;
        work = null;
      }
    });
    place.open(dialog, { home: true, first: () => no, reads: [guardMs, (read) => { ready = read; }] });
  });
}
