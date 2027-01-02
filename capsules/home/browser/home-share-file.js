import "./home-share-file-words.js";
import "./yes-no-sheet.js?v=yes-no-sheet-1";
import { formatBytes } from "./byte-format.js?v=download-progress-20261112";
// Home's sheet to share one file with one person.
//
// An app only says which file. Home reads the file, the people and who has it
// with its own authority, draws the faces and the words, and sends. So an app
// learns no contact, and nothing goes out before the person has pressed a face
// and then the button with that name. The press on a face is the permission.

export const HOME_SHARE_FILE_TYPE = "home:share-file";
export const HOME_SHARED_FILES_TYPE = "home:shared-files";
const ROUTE = "/api/apps/home/share-file/";
const SCHEMA = "elastos.home.share-file/v1";
const MAX_URI_LENGTH = 4096;
const MAX_NOTE_LENGTH = 2000;
// A press that began before the sheet was there is not a press on the sheet.
export const SHARE_GUARD_MS = 500;
// From here on a field finds a person by name.
const MANY_PEOPLE = 12;
const FAILED = () => say("home.home_could_not_do_this_try_again");
const FACES = 6;

/// The file an app asks to share, or "" when the message is not a request that
/// Home understands.
export function requestedShare(context, data) {
  const asks = context.kind === "app-frame" && context.targetId === "library";
  const keys = Object.keys(data).sort().join();
  if (!asks || keys !== "homeToken,type,uri" || data.homeToken !== context.homeToken) return "";
  if (typeof data.uri !== "string" || data.uri.length > MAX_URI_LENGTH) return "";
  return data.uri.startsWith("localhost://") ? data.uri : "";
}

/// Whether an app asks for the list of everything that is shared.
export function asksForSharedFiles(context, data) {
  return context.kind === "app-frame" && context.targetId === "library"
    && Object.keys(data).sort().join() === "homeToken,type" && data.homeToken === context.homeToken;
}

function isPerson(one) {
  return one && typeof one === "object" && typeof one.id === "string" && one.id
    && typeof one.name === "string" && (one.mark == null || typeof one.mark === "string");
}

function isView(answer) {
  return answer && typeof answer === "object" && answer.schema === SCHEMA
    && answer.file && typeof answer.file.name === "string" && typeof answer.file.uri === "string"
    && Array.isArray(answer.people) && answer.people.every(isPerson)
    && Array.isArray(answer.access) && answer.access.every(isPerson)
    && (answer.cannot === undefined || typeof answer.cannot === "string")
    && (answer.everyone == null || Number.isSafeInteger(answer.everyone.contacts));
}

function isList(answer) {
  return answer && typeof answer === "object" && answer.schema === SCHEMA && Array.isArray(answer.files)
    && answer.files.every((file) => file && typeof file.uri === "string" && typeof file.name === "string"
      && Array.isArray(file.access) && file.access.every(isPerson));
}

/// Home's own words for a refusal. A body that is not from Home says nothing.
export function wordsOf(error) {
  const text = String(error?.message || "");
  try {
    const body = JSON.parse(text.slice(text.indexOf("{")));
    if (body?.status === "error" && typeof body.message === "string" && body.message) return say.again(body.message);
  } catch { /* Not Home's answer. */ }
  return FAILED();
}

/// "Rent contract 2027.pdf" is "Rent contract 2027", a PDF.
export function nameAndKind(name) {
  const dot = name.lastIndexOf(".");
  const kind = dot > 0 ? name.slice(dot + 1) : "";
  return /^[a-z0-9]{1,5}$/i.test(kind)
    ? { title: name.slice(0, dot), kind: kind.toUpperCase() }
    : { title: name, kind: "File" };
}

export function initialOf(name) {
  const letters = Array.from(elastosSheet.clean(name).trim());
  return (letters.find((letter) => /[\p{L}\p{N}]/u.test(letter)) || letters[0] || "?").toUpperCase();
}

// Who can open the file besides this one person, as words, or nothing. A file
// can be shared with single people and with all contacts at the same time.
function others(view, person) {
  if (view.everyone) return [say("home.all_your_contacts")];
  const rest = view.access.filter((one) => one.id !== person?.id && one.contact !== false);
  const [first, second] = rest.map(({ name }) => ({ name }));
  if (rest.length > 2) return say.parts("home.first_and_count_more", { first, count: String(rest.length - 1) });
  return second ? say.parts("home.first_and_second", { first, second }) : first ? [first] : [];
}

/// Who can open the file once `person` has it: "only" is said when it is so.
export function whoCanOpen(view, person) {
  const who = person && { name: person.name };
  const rest = others(view, person);
  if (!rest.length) return who ? say.parts("home.only_who_can_open_it", { who }) : [say("home.only_the_person_you_choose_can_open_it")];
  return (who ? say.parts("home.who_can_open_it_and_so_can_rest", { who, rest })
    : say.parts("home.the_person_you_choose_can_open_it_and_so_can", { rest })).flat();
}

/// What a press on Stop did, by the file as it is afterwards. `person` is
/// `null` for all contacts.
export function whatStopped(view, person) {
  const rest = others(view, person);
  if (!person) {
    return [...(rest.length ? say.parts("home.your_other_contacts_cant_open_it_any_more_but_2", { rest }).flat()
      : [say("home.your_contacts_cant_open_it_any_more")]), " ", say("home.copies_that_they_saved_stay_with_them")];
  }
  const name = { name: person.name };
  if (view.everyone && person.contact !== false) {
    return say.parts("home.you_took_it_back_from_name_but_all_your", { name });
  }
  return say.parts("home.name_cant_open_it_any_more_a_copy_that_name", { name });
}

function faceNumber(id) {
  let sum = 0;
  for (const character of id) sum = (sum * 31 + character.codePointAt(0)) >>> 0;
  return sum % FACES;
}

export function createHomeShareSheet({
  dialog,
  fetchJson,
  openPeople = () => {},
  openChat = () => {},
  otherSheetShown = () => false,
  windowRef = globalThis.window,
  now = () => windowRef.performance.now(),
  newRequestId = () => `share-${windowRef.crypto.randomUUID()}`,
} = {}) {
  const doc = dialog.ownerDocument;
  let open = null;
  const work = elastosSheet.run(() => dialog.open && dialog.close());

  const ask = (what, body, signal) => fetchJson(ROUTE + what, {
    method: "POST", signal, body: JSON.stringify(body),
  });

  function make(tag, className = "", text = "") {
    const node = doc.createElement(tag);
    if (className) node.className = className;
    if (text) node.textContent = text;
    return node;
  }

  function announce(node, ...parts) {
    elastosSheet.fill(node, parts, doc);
    return node;
  }

  function button(className, text, press) {
    const node = make("button", className, text);
    node.type = "button";
    // Only a person's own press counts, and only on a sheet that was there.
    node.addEventListener("click", (event) => {
      if (event.isTrusted && open && now() - open.shownAt >= SHARE_GUARD_MS) press(event);
    });
    return node;
  }

  function face(person, className = "home-share-face") {
    const node = make("span", className, initialOf(person.name));
    node.dataset.face = String(faceNumber(person.id));
    node.setAttribute("aria-hidden", "true");
    return node;
  }

  function paper(kind) {
    const node = make("span", "home-share-paper", kind === say("home.file") ? "" : kind);
    node.setAttribute("aria-hidden", "true");
    return node;
  }

  function head(view) {
    const { title, kind } = nameAndKind(view.file.name);
    const top = make("header", "home-share-head");
    const words = make("div");
    const h = make("h1");
    h.id = "home-share-title";
    announce(h, ...say.parts("home.share_title", { title: { name: title } }));
    const size = Number.isSafeInteger(view.file.size_bytes) ? ` · ${formatBytes(view.file.size_bytes)}` : "";
    words.append(h, make("p", "", kind + size));
    top.append(paper(kind), words);
    return top;
  }

  function choose(id) {
    if (open.sending) return;
    open.person = open.view.people.find((one) => one.id === id) || null;
    for (const node of dialog.querySelectorAll("[role=radio]")) {
      const chosen = node.dataset.person === id;
      node.setAttribute("aria-checked", String(chosen));
      node.tabIndex = chosen ? 0 : -1;
    }
    showChoice();
  }

  // Who can open it, in one sentence, and the word on the button.
  function showChoice() {
    const { person, sending } = open;
    for (const node of dialog.querySelectorAll("[role=radio], .home-share-field")) node.disabled = Boolean(sending);
    const send = dialog.querySelector("[data-share-send]");
    if (!send) return;
    send.disabled = !person || sending;
    if (!person) send.textContent = say("home.choose_a_person");
    else announce(send, ...(sending ? say.parts("home.sending_to_name", { name: { name: person.name } })
      : say.parts("home.send_to_name", { name: { name: person.name } })));
    const honest = dialog.querySelector("[data-share-honest]");
    const name = person && { name: person.name };
    announce(honest, ...whoCanOpen(open.view, person), say("home.while_your_home_is_open"), " ",
      ...(name ? say.parts("home.you_can_stop_sharing_any_time_a_copy_that", { name })
        : [say("home.you_can_stop_sharing_any_time_a_copy_that_2")]));
  }

  function people(view) {
    const box = make("div", "home-share-people");
    const group = make("div", "home-share-faces");
    group.setAttribute("role", "radiogroup");
    group.setAttribute("aria-label", say("home.share_with"));
    for (const person of view.people) {
      const one = button("home-share-person", "", () => choose(person.id));
      one.setAttribute("role", "radio");
      one.setAttribute("aria-checked", "false");
      one.dataset.person = person.id;
      one.tabIndex = -1;
      const name = announce(make("span", "home-share-name"), { name: person.name });
      one.append(face(person), name);
      if (person.mark) one.append(announce(make("small"), { name: person.mark }));
      group.append(one);
    }
    const faces = () => [...group.querySelectorAll("[role=radio]:not([hidden])")];
    if (faces()[0]) faces()[0].tabIndex = 0;
    group.addEventListener("keydown", (event) => {
      const step = { ArrowRight: 1, ArrowDown: 1, ArrowLeft: -1, ArrowUp: -1 }[event.key];
      const shown = faces();
      const at = shown.indexOf(doc.activeElement);
      if (!step || at < 0 || open.sending) return;
      event.preventDefault();
      const next = shown[(at + step + shown.length) % shown.length];
      choose(next.dataset.person);
      next.focus();
    });
    // The person who is not here yet comes in through People.
    const someone = button("home-share-person home-share-new", "", () => { close(); openPeople(); });
    const plus = make("span", "home-share-face", "+");
    plus.setAttribute("aria-hidden", "true");
    someone.append(plus, make("span", "home-share-name", say("home.someone_new")));
    if (view.people.length > MANY_PEOPLE) box.append(finder(view, group));
    const row = make("div", "home-share-row");
    row.append(group, someone);
    box.append(row);
    return box;
  }

  function finder(view, group) {
    const field = make("input", "home-share-field");
    field.type = "search";
    field.placeholder = say("home.find_a_person");
    field.setAttribute("aria-label", say("home.find_a_person"));
    const names = new Map(view.people.map((one) => [one.id, `${one.name} ${one.mark || ""}`.toLowerCase()]));
    field.addEventListener("input", () => {
      const wanted = field.value.trim().toLowerCase();
      const shown = [...group.children].filter((node) => {
        node.hidden = !names.get(node.dataset.person).includes(wanted);
        return !node.hidden;
      });
      // A person who is out of sight is not chosen any more.
      if (open.person && !shown.some((node) => node.dataset.person === open.person.id)) choose("");
      if (!shown.some((node) => node.tabIndex === 0) && shown[0]) shown[0].tabIndex = 0;
    });
    return field;
  }

  function message() {
    const field = make("input", "home-share-field");
    field.type = "text";
    field.placeholder = say("home.add_a_message");
    field.maxLength = MAX_NOTE_LENGTH;
    field.autocomplete = "off";
    field.setAttribute("aria-label", say("home.add_a_message"));
    field.dataset.shareNote = "";
    field.addEventListener("keydown", (event) => {
      if (event.key !== "Enter" || event.isComposing || event.repeat || !event.isTrusted) return;
      event.preventDefault();
      if (open.person) void send();
    });
    return field;
  }

  function lock() {
    const line = make("p", "home-share-honest");
    line.innerHTML = '<svg viewBox="0 0 16 16" aria-hidden="true"><rect x="3" y="7" width="10" height="7" rx="1.5"/><path d="M5.5 7V5a2.5 2.5 0 0 1 5 0v2"/></svg>';
    const words = make("span");
    words.dataset.shareHonest = "";
    line.append(words);
    return line;
  }

  function when(seconds) {
    const date = new Date(seconds * 1000);
    return Number.isFinite(date.getTime()) && seconds > 0
      ? date.toLocaleDateString(elastosWords.locale(), { day: "numeric", month: "long" }) : "";
  }

  // Who has it now. One press takes it back: that is always the safe side.
  function access(view) {
    if (!view.access.length && !view.everyone) return null;
    const box = make("section", "home-share-access");
    const title = make("h2", "", say("home.who_can_open_it"));
    title.id = "home-share-access-title";
    box.setAttribute("aria-labelledby", title.id);
    const list = make("ul");
    if (view.everyone) {
      const line = make("li");
      const count = view.everyone.contacts;
      const words = make("span", "home-share-who");
      words.append(make("strong", "", count > 1 ? say("home.all_count_contacts", { count }) : say("home.all_your_contacts_2")),
        make("small", "", say("home.it_was_shared_with_everybody_you_know")));
      const all = make("span", "home-share-face home-share-small", "∗");
      all.setAttribute("aria-hidden", "true");
      const stop = button("home-share-stop", say("home.stop"), () => take(null));
      stop.setAttribute("aria-label", say("home.stop_sharing_with_all_contacts"));
      line.append(all, words, stop);
      list.append(line);
    }
    for (const person of view.access) {
      const line = make("li");
      const words = make("span", "home-share-who");
      const since = when(person.since);
      const about = person.contact === false ? say("home.no_contact_any_more_so_it_does_not_open")
        : person.earlier_version ? say("home.has_an_earlier_version") : since ? say("home.since_since", { since }) : "";
      words.append(announce(make("strong"), { name: person.name }));
      if (about) words.append(make("small", "", about));
      const stop = button("home-share-stop", say("home.stop"), () => take(person));
      stop.setAttribute("aria-label", say("home.stop_sharing_with_elastos_sheet", { elastosSheet: elastosSheet.clean(person.name) }));
      line.append(face(person, "home-share-face home-share-small"), words, stop);
      list.append(line);
    }
    box.append(title, list);
    return box;
  }

  function actions(...buttons) {
    const row = make("div", "home-share-actions");
    row.append(...buttons);
    return row;
  }

  function closer() {
    const node = button("home-share-close", "", close);
    node.setAttribute("aria-label", say("home.close"));
    node.innerHTML = '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M4 4l8 8M12 4l-8 8"/></svg>';
    return node;
  }

  function status(text = "") {
    const line = make("p", "home-share-status", text);
    line.setAttribute("role", "status");
    line.hidden = !text;
    return line;
  }

  function tell(...parts) {
    const line = dialog.querySelector(".home-share-status");
    announce(line, ...parts);
    line.hidden = false;
  }

  function show(...nodes) {
    const back = open.fromList && open.view
      ? button("home-share-back", say("home.what_you_share"), () => void showList()) : null;
    if (back) {
      const arrow = make("span", "", "‹ ");
      arrow.setAttribute("aria-hidden", "true");
      back.prepend(arrow);
    }
    dialog.replaceChildren(...[closer(), back, ...nodes].filter(Boolean));
    dialog.removeAttribute("aria-busy");
    // The buttons moved: the second half of a double press is not for them.
    open.shownAt = now();
  }

  // Everything that somebody else can open, the newest first. A press on a file
  // opens its sheet, where it is taken back.
  function list(files) {
    const title = make("h1", "", say("home.what_you_share"));
    title.id = "home-share-title";
    if (!files.length) {
      show(title, make("p", "home-share-empty", say("home.nobody_else_can_open_any_of_your_files")),
        actions(button("home-share-send", "OK", close)));
      return;
    }
    const rows = make("ul", "home-share-files");
    for (const file of files) {
      const { title: name, kind } = nameAndKind(file.name);
      const row = button("home-share-file", "", () => void showFile(file.uri));
      const words = make("span", "home-share-who");
      const people = file.access.slice(0, 3).flatMap((one, at) => [at ? ", " : "", { name: one.name }]);
      const more = file.access.length - 3;
      if (file.everyone) people.push(people.length ? ` ${say("home.and_all_your_contacts")}` : say("home.all_your_contacts_2"));
      else if (more > 0) people.push(` ${say("home.and_more_more", { more })}`);
      words.append(announce(make("strong"), { name }), announce(make("small"), ...people));
      if (file.here === false) words.append(make("small", "", say("home.the_file_is_not_in_this_place_any_more")));
      row.append(paper(kind), words);
      const line = make("li");
      line.append(row);
      rows.append(line);
    }
    show(title, rows);
  }

  async function step(ask_, draw) {
    if (work.busy) return;
    const run = work.begin();
    try {
      if (!await ask_(run) || !run.live()) return;
      run.done();
      draw();
    } catch (error) {
      if (!run.live()) return;
      run.done();
      refused(error);
    }
  }

  function refused(error) {
    const words = make("p", "home-share-empty", wordsOf(error));
    words.id = "home-share-title";
    show(words, actions(button("home-share-send", "OK", close)));
    dialog.querySelector(".home-share-send").focus({ preventScroll: true });
  }

  function showList() {
    if (work.busy) return;
    Object.assign(open, { uri: "", view: null, person: null, note: "" });
    let files = [];
    return step(async (run) => {
      const answer = await ask("list", {}, run.signal);
      if (!isList(answer)) throw new Error(say.english("home.not_a_list"));
      files = answer.files;
      return true;
    }, () => {
      list(files);
      dialog.querySelector(".home-share-file, .home-share-send")?.focus({ preventScroll: true });
    });
  }

  function showFile(uri) {
    open.uri = uri;
    return step(look, () => {
      render();
      (dialog.querySelector("[role=radio]") || dialog.querySelector(".home-share-send"))
        ?.focus({ preventScroll: true });
    });
  }

  // The sheet as it is after each look at the file. What the person wrote and
  // whom they chose stays.
  function render() {
    const { view, note } = open;
    if (view.cannot) {
      show(head(view), status(view.cannot), access(view),
        actions(button("home-share-send", "OK", close)));
      return;
    }
    if (!view.people.length) {
      const words = make("p", "home-share-empty", say("home.you_have_no_contacts_yet_add_somebody_then"));
      show(head(view), words, status(), access(view),
        actions(button("home-share-send", say("home.add_somebody"), () => { close(); openPeople(); })));
      return;
    }
    const field = message();
    field.value = note;
    const press = button("home-share-send", "", () => send());
    press.dataset.shareSend = "";
    show(head(view), people(view), field, status(), actions(press), lock(), access(view));
    if (open.person) choose(open.person.id);
    showChoice();
  }

  function sent(answer, person) {
    const name = { name: answer.name || person.name };
    const top = make("header", "home-share-done");
    const h = announce(make("h1"), ...say.parts("home.sent_to_name", { name }));
    h.id = "home-share-title";
    top.append(face(person), h);
    const words = make("p", "home-share-empty");
    const who = whoCanOpen(open.view, { id: person.id, name: name.name });
    if (answer.arrived) announce(words, ...say.parts("home.it_is_in_your_chat_with_name", { name }), " ", ...who, say("home.while_your_home_is_open"));
    else announce(words, ...say.parts("home.name_gets_it_as_soon_as_both_homes_are_open", { name }), " ", ...who, ".");
    const missing = answer.note_sent === false
      ? status(say("home.your_message_did_not_go_along_write_it_in")) : null;
    const done = button("home-share-send", say("home.done"), close);
    const conversation = answer.conversation;
    const chat = button("home-share-second", say("home.open_chat"), () => { close(); openChat(conversation); });
    show(top, words, missing, actions(done, ...(typeof conversation === "string" && conversation ? [chat] : [])));
    done.focus({ preventScroll: true });
  }

  async function look(run) {
    const view = await ask("look", { uri: open.uri }, run.signal);
    if (!run.live()) return false;
    if (!isView(view)) throw new Error(say.english("home.not_a_sheet"));
    open.view = view;
    // Somebody who is no contact any more cannot be chosen.
    if (open.person) open.person = view.people.find((one) => one.id === open.person.id) || null;
    return true;
  }

  async function send() {
    const { person, view } = open;
    if (work.busy || !person) return;
    const run = work.begin();
    open.sending = true;
    open.note = dialog.querySelector("[data-share-note]").value;
    // The same press asked again is the same message.
    const wish = JSON.stringify([view.file.uri, view.file.revision, person.id, open.note]);
    if (open.wish !== wish) Object.assign(open, { wish, requestId: newRequestId() });
    showChoice();
    try {
      const answer = await ask("send", {
        request_id: open.requestId, uri: view.file.uri, revision: view.file.revision,
        person: person.id, note: open.note,
      }, run.signal);
      if (!run.live()) return;
      open.sending = false;
      open.changed = true;
      run.done();
      sent(answer, person);
    } catch (error) {
      if (!run.live()) return;
      const words = wordsOf(error);
      open.sending = false;
      if (words !== FAILED()) {
        // Home said no: a new press is a new message, with the file as it is.
        open.wish = "";
        try {
          if (!await look(run)) return;
          render();
        } catch { /* The sheet stays as it is. */ }
      }
      if (!run.live()) return;
      run.done();
      showChoice();
      tell(words);
    }
  }

  async function take(person) {
    if (work.busy) return;
    const run = work.begin();
    open.note = dialog.querySelector("[data-share-note]")?.value ?? open.note;
    for (const stop of dialog.querySelectorAll(".home-share-stop")) stop.disabled = true;
    try {
      await ask("stop", { uri: open.uri, ...(person ? { person: person.id } : {}) }, run.signal);
      if (!run.live()) return;
      open.changed = true;
      let left = false;
      try {
        if (!await look(run)) return;
        left = true;
      } catch (error) {
        // A file that is gone, and that nobody has any more, has no sheet.
        if (!run.live()) return;
      }
      run.done();
      if (!left) {
        if (open.fromList) void showList();
        else close();
        return;
      }
      render();
      tell(...whatStopped(open.view, person));
    } catch (error) {
      if (!run.live()) return;
      run.done();
      for (const stop of dialog.querySelectorAll(".home-share-stop")) stop.disabled = false;
      tell(wordsOf(error));
    }
  }

  function close() {
    if (dialog.open) dialog.close();
  }

  dialog.addEventListener("close", () => {
    const ended = open;
    open = null;
    work.end();
    // Nothing of this person stays on the page.
    dialog.replaceChildren();
    ended?.finished({ changed: ended.changed });
  });
  // A press beside the card closes it, and one that began in it does not.
  let beganBeside = false;
  dialog.addEventListener("pointerdown", (event) => { beganBeside = event.target === dialog; });
  dialog.addEventListener("click", (event) => {
    if (event.isTrusted && beganBeside && event.target === dialog) close();
  });

  // The promise is there when the sheet closes, with whether somebody got a
  // file or lost it.
  function begin(owner, fromList, first) {
    if (open || dialog.open || otherSheetShown()) return Promise.resolve({ changed: false });
    const closed = new Promise((finished) => {
      open = {
        uri: "", owner, fromList, finished, view: null, person: null, note: "", wish: "", requestId: "",
        sending: false, changed: false, shownAt: now(),
      };
    });
    const wait = make("p", "home-share-empty", say("home.one_moment_2"));
    wait.id = "home-share-title";
    dialog.replaceChildren(closer(), wait);
    dialog.setAttribute("aria-labelledby", wait.id);
    dialog.setAttribute("aria-busy", "true");
    dialog.showModal();
    void first();
    return closed;
  }

  return {
    /// Opens the sheet for one file. `owner` is the app that asked.
    open: ({ uri, owner = "" }) => begin(owner, false, () => showFile(uri)),
    /// Opens the list of everything that somebody else can open.
    openList: ({ owner = "" } = {}) => begin(owner, true, showList),
    // The app that asked has a new token, or is gone. What is on its way
    // stays: the person pressed it in Home.
    transfer(oldOwner, freshOwner) {
      if (open?.owner && open.owner === oldOwner) open.owner = freshOwner;
    },
    retire(owner) {
      if (open?.owner && open.owner === owner && !open.sending) close();
    },
    close,
  };
}
