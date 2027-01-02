// Home's own sheets over an app: its questions, the choice of a file or of a
// place, and how far an upload is. An app has no words and no hand in them.
import "../words.js";
import "../../yes-no-sheet.js?v=yes-no-sheet-1";
import { icon } from "./icons.js";
import { Refused } from "./link.js";
import { fileSize, make } from "./words.js";

const PART = 1024 * 1024;
const MOST = 100 * 1024 * 1024;

let serial = 0;
// An answer takes no press for this long after its question can be read.
const READ_MS = 500;

/** `layers` are those of the window that the sheet stands over. */
function sheet(layers, title, className = "") {
  // No name of an app begins like this one, so none can speak for Home here.
  const id = `s-home-title-${serial += 1}`;
  const box = make("dialog", `s-home-sheet ${className}`, { "aria-labelledby": id });
  const head = make("h2", "", { id });
  // A name in it may come from another person or from a file.
  elastosSheet.fill(head, Array.isArray(title) ? title : [title]);
  const from = make("p", "s-home-from");
  from.append(icon("home"), say("home-gui.home_asks"));
  box.append(from, head);
  let settled = false;
  let settle;
  const answer = new Promise((resolve) => { settle = resolve; });
  const close = (value) => {
    if (settled) return;
    settled = true;
    forget();
    layers.close(box);
    box.remove();
    settle(value);
  };
  // `held`: too late to stop, so Escape does nothing. The end of the window does.
  let held = false;
  box.addEventListener("cancel", (event) => {
    event.preventDefault();
    if (held) event.stopImmediatePropagation();
    else close(null);
  });
  // Also one that waits for its moment, as an upload does.
  const forget = layers.ends(() => { held = false; box.dispatchEvent(new Event("cancel", { cancelable: true })); });
  const show = (more) => { if (!settled) layers.open(box, { home: true, ...more }); };
  return { box, close, answer, show, hold: () => { held = true; } };
}

function actions(box, buttons) {
  const row = make("div", "s-home-actions");
  const made = buttons.map(({ label, look = "", press, first }) => {
    const button = make("button", `s-button ${look}`, { type: "button" });
    button.textContent = elastosSheet.clean(label);
    if (first) button.dataset.first = "";
    button.addEventListener("click", press);
    return button;
  });
  row.append(...made);
  box.append(row);
  return made;
}

/** Home's question before it does what an app asked. `passkey` does the step
    that the question needs. */
export async function askPerson(question, { app, passkey, over, layers }) {
  const { box, close, answer, show } = sheet(layers, question.title);
  // The app gave up, or Home did: nobody waits for this answer any more.
  over.addEventListener("abort", () => close(null), { once: true });
  const text = make("p");
  elastosSheet.fill(text, [question.text]);
  const who = make("p", "s-home-who");
  elastosSheet.fill(who, say.parts("home-gui.app_asked_for_this", { app: { name: app } }));
  const problem = make("p", "s-problem", { role: "alert" });
  box.append(text, who, problem);
  let read = false;
  let busy = false;
  const [no, yes] = actions(box, [
    { label: say("home-gui.cancel"), first: true, press: () => close(null) },
    {
      label: question.passkey ? say("home-gui.yes_with_passkey", { yes: question.yes }) : question.yes,
      look: question.danger ? "s-danger" : "s-primary",
      press: async () => {
        if (!question.passkey) {
          close({ yes: true });
          return;
        }
        busy = true;
        yes.disabled = true;
        problem.textContent = "";
        try {
          const token = await passkey(question.passkey.operation, question.passkey.request, { signal: over });
          close({ yes: true, step_up_token: token });
        } catch (error) {
          problem.textContent = say.again(error.message);
          busy = false;
          yes.disabled = !read;
          layers.give(no);
        }
      },
    },
  ]);
  // The app chose the moment, so the yes could come under a press for the app.
  yes.disabled = true;
  show({ reads: [READ_MS, (now) => {
    read = now;
    yes.disabled = busy || !read;
  }] });
  return answer;
}

/** One more press for a browser that copies only in a press. */
export function askToCopy(text, copy, layers) {
  const { box, close, show } = sheet(layers, say("home-gui.copy_this"));
  const words = make("p", "s-to-copy");
  elastosSheet.fill(words, [text]);
  box.append(words);
  actions(box, [
    { label: say("home-gui.cancel"), press: () => close(null) },
    { label: say("home-gui.copy"), look: "s-primary", first: true, press: () => { close(null); copy(text); } },
  ]);
  show();
}

/** The person's Library, folder by folder. */
function browser(link, { folders, many, accepts, changed, layers }) {
  const root = make("div", "s-browse");
  const path = make("nav", "s-browse-path", { "aria-label": say("home-gui.folder") });
  const list = make("ul", "s-browse-list", { "aria-label": say("home-gui.files"), tabindex: "-1" });
  const more = make("button", "s-button", { type: "button" });
  more.textContent = say("home-gui.show_more");
  const note = make("p", "s-problem", { role: "status" });
  root.append(path, list, more, note);
  const chosen = new Map();
  let folder = "";
  let turn = 0;
  /** A press chose this folder, and the button that was pressed is gone. */
  const go = (next) => {
    void open(next);
    layers.give(list);
  };

  function crumbs() {
    const parts = folder ? folder.split("/") : [];
    path.replaceChildren(...[say("home-gui.library"), ...parts].map((name, at) => {
      const button = make("button", "", { type: "button" });
      button.replaceChildren(elastosSheet.nameNode(name));
      if (at === parts.length) button.setAttribute("aria-current", "location");
      button.addEventListener("click", () => go(parts.slice(0, at).join("/")));
      return button;
    }));
  }

  async function page(start) {
    const own = ++turn;
    note.textContent = "";
    more.hidden = true;
    try {
      const found = await link.browse(folder, start);
      if (own !== turn) return;
      for (const entry of found.entries) {
        if (!entry.directory && (folders || !accepts(entry.name))) continue;
        const item = make("li");
        const button = make("button", "s-browse-entry", { type: "button" });
        button.append(icon(entry.directory ? "folder" : "file"), elastosSheet.nameNode(entry.name));
        if (!entry.directory) button.setAttribute("aria-pressed", String(chosen.has(entry.uri)));
        button.addEventListener("click", () => {
          if (entry.directory) {
            go(entry.uri);
            return;
          }
          if (!many) {
            chosen.clear();
            for (const other of list.querySelectorAll("[aria-pressed]")) other.setAttribute("aria-pressed", "false");
          }
          if (chosen.has(entry.uri)) chosen.delete(entry.uri);
          else if (chosen.size < 100) chosen.set(entry.uri, entry.name);
          button.setAttribute("aria-pressed", String(chosen.has(entry.uri)));
          changed({ folder, chosen: [...chosen.keys()] });
        });
        item.append(button);
        list.append(item);
      }
      if (Number.isInteger(found.next)) {
        more.hidden = false;
        more.onclick = () => page(found.next);
      } else if (list.children.length === 0) {
        note.textContent = folders ? say("home-gui.no_folders_in_here") : say("home-gui.nothing_in_here_that_this_app_takes");
      }
    } catch (error) {
      if (own !== turn) return;
      note.textContent = say.again(error.message);
      // The files behind these are still there to be asked for.
      more.hidden = start === 0;
    }
  }

  function open(next) {
    folder = next;
    chosen.clear();
    list.replaceChildren();
    crumbs();
    changed({ folder, chosen: [...chosen.keys()] });
    return page(0);
  }
  return { root, list, open };
}

export function kindFits(kinds, name, mediaType) {
  if (kinds.length === 0) return true;
  const lower = name.toLowerCase();
  return kinds.map((kind) => kind.toLowerCase()).some((kind) => kind.startsWith(".")
    ? lower.endsWith(kind)
    : kind.endsWith("*") ? mediaType.startsWith(kind.slice(0, -1)) : mediaType === kind);
}

/** Browser gets one Library file, only after the person confirms the choice. */
export function chooseBrowserFile(link, layers, send, cancel) {
  const { box, close, answer, show } = sheet(layers, say("home-gui.choose_file_for_browser"), "s-wide-sheet");
  const problem = make("p", "s-problem", { role: "alert" });
  let path;
  const files = browser(link, {
    layers, accepts: () => true,
    changed: ({ chosen }) => {
      if (files.root.inert) return;
      path = chosen[0];
      use.disabled = !path;
      problem.textContent = "";
    },
  });
  box.append(files.root, problem);
  const [back, use] = actions(box, [
    { label: say("home-gui.cancel"), press: () => close(null) },
    { label: say("home-gui.choose"), look: "s-primary", press: async () => {
      box.inert = true;
      try {
        await send(path);
      } catch (error) {
        box.inert = false;
        problem.textContent = error.message;
        if (error.retryable === false) {
          files.root.inert = true;
          use.disabled = true;
          layers.give(back);
        } else layers.give(use);
      }
    } },
  ]);
  answer.then(cancel);
  show({ first: () => files.list });
  void files.open("");
}

/** The system Paste command delivers files to this field. No text leaves it. */
export function askToPaste(layers, receive) {
  const label = say("home-gui.paste_file");
  const { box, close, show } = sheet(layers, label);
  const field = make("textarea", "s-input", { rows: "2", "aria-label": label });
  const hint = make("p", "s-hint", { role: "status" });
  hint.textContent = say("home-gui.paste_here");
  field.addEventListener("paste", (event) => {
    event.preventDefault();
    const problem = receive(event);
    if (problem) hint.textContent = problem;
    else close(null);
  });
  field.addEventListener("beforeinput", (event) => event.preventDefault());
  box.append(hint, field);
  actions(box, [{ label: say("home-gui.cancel"), press: () => close(null) }]);
  show({ first: () => field });
}

/** Where a file comes from: this device or the Library. The answer is a list
    of File, a list of Library names, or null. With `changes` the app may also
    save over what is chosen in Library, and the person reads that first. */
export async function chooseFiles(link, { label, many, kinds, changes = false, app = "", layers }) {
  const { box, close, answer, show } = sheet(layers, label, "s-wide-sheet");
  const input = make("input", "s-hidden", { type: "file", accept: kinds.join(",") });
  input.multiple = many;
  input.addEventListener("change", () => {
    if (input.files.length > 0) close({ files: [...input.files] });
  });
  const device = make("button", "s-button s-device", { type: "button" });
  device.append(icon("upload"), say("home-gui.from_this_device"));
  device.addEventListener("click", () => input.click());
  let chosen = [];
  // A name says little about what is in it, so Library shows what it cannot
  // tell; Home checks the kind when the file is handed over.
  const endings = kinds.filter((kind) => kind.startsWith("."));
  const accepts = (name) => endings.length === 0 || endings.length < kinds.length || kindFits(endings, name, "");
  const files = browser(link, {
    many, accepts, layers,
    changed: (now) => {
      chosen = now.chosen;
      use.disabled = chosen.length === 0;
      use.textContent = chosen.length > 1 ? say("home-gui.choose_count_files", { count: chosen.length }) : say("home-gui.choose");
    },
  });
  const library = make("h3");
  library.textContent = say("home-gui.from_your_library");
  box.append(device, input, library);
  if (changes) {
    const note = make("p", "s-home-who s-home-changes");
    elastosSheet.fill(note, many
      ? say.parts("home-gui.app_may_change_the_files_you_choose_here", { app: { name: app } })
      : say.parts("home-gui.app_may_change_the_file_you_choose_here", { app: { name: app } }));
    box.append(note);
  }
  box.append(files.root);
  const [, use] = actions(box, [
    { label: say("home-gui.cancel"), press: () => close(null) },
    { label: say("home-gui.choose"), look: "s-primary", press: () => close({ library: chosen }) },
  ]);
  show({ first: () => files.list });
  void files.open("");
  return answer;
}

// The folder that Home offers first. This is its name in the Library, in each
// language of Home.
const FIRST_FOLDER = "Documents";

/** Where a file of an app is kept. `problem` is why it is not there yet, and
    `last` the place that the person chose then. `taken`: a file of this name
    lies there already. Only that very one is replaced, and only when the person
    says so with its name and its folder before them. */
export function choosePlace(link, { name, size, problem = "", last = null, taken = false, app, layers }) {
  const { box, close, answer, show } = sheet(layers, say("home-gui.save_to_your_library"), "s-wide-sheet");
  const who = make("p", "s-home-who");
  elastosSheet.fill(who, say.parts("home-gui.app_saves_size", { app: { name: app }, size: fileSize(size) }));
  const label = make("label", "s-label");
  const field = make("input", "s-input", { type: "text", maxlength: "255", spellcheck: "false" });
  field.value = last?.name ?? name;
  label.append(say("home-gui.name"), field);
  const note = make("p", "s-problem", { role: "alert" });
  let folder = "";
  const placeOf = (at) => `${at.folder}/${at.name}`;
  const chosen = () => ({ folder, name: field.value.trim() });
  const isLast = () => last !== null && placeOf(chosen()) === placeOf(last);
  const replaces = () => taken && isLast();
  // What stands there belongs to the name and the folder that are chosen now.
  let told = null;
  function fit() {
    // Without the last place nobody knows which one the problem is about.
    const now = problem !== "" && (last ? isLast() : told === null);
    if (now === told) return;
    told = now;
    use.textContent = replaces() ? say("home-gui.replace") : say("home-gui.save");
    elastosSheet.fill(note, now ? [replaces() ? say("home-gui.problem_save_again_to_replace_it_or_change", { problem }) : problem] : []);
  }
  const place = browser(link, {
    folders: true, many: false, accepts: () => false, layers,
    changed: (now) => {
      folder = now.folder;
      fit();
    },
  });
  field.addEventListener("input", fit);
  box.append(who, label, place.root, note);
  const [, use] = actions(box, [
    { label: say("home-gui.cancel"), press: () => close(null) },
    {
      label: say("home-gui.save"), look: "s-primary",
      press: () => {
        const own = chosen();
        if (!own.name || /[/\\]/.test(own.name) || own.name === "." || own.name === "..") {
          elastosSheet.fill(note, [say("home-gui.choose_a_name_without_or")]);
          // It goes with the next letter.
          told = undefined;
          field.focus();
          return;
        }
        close({ ...own, replace: replaces() });
      },
    },
  ]);
  void place.open(last?.folder ?? (name.includes("/") ? "" : FIRST_FOLDER));
  // The app chose the moment, so this could come under a press for the app.
  use.disabled = true;
  show({
    first: () => field, reads: [READ_MS, (now) => { use.disabled = !now; }],
    arrived: () => field.setSelectionRange(0, Math.max(0, field.value.lastIndexOf(".")) || field.value.length),
  });
  return answer;
}

/** Brings files of the device to Home, in parts, and hands them to the app. */
/** `seen` is the screen on which the person began: see `did` in mount.js. */
export async function bringFiles(link, { window, seen, id, row = null, files, tell, layers }) {
  const { box, close, show, hold } = sheet(layers, files.length === 1
    ? [say("home-gui.bringing"), { name: files[0].name }, "”"] : say("home-gui.bringing_count_files", { count: files.length }));
  const bar = make("progress", "s-bar", { max: "1", "aria-label": say("home-gui.how_far") });
  const text = make("p", "", { role: "status" });
  box.append(bar, text);
  const stop = new AbortController();
  const [stops] = actions(box, [{ label: say("home-gui.stop"), press: () => { stop.abort(); close(null); } }]);
  box.addEventListener("cancel", () => stop.abort());
  // A small file is there before anybody could read this.
  const late = setTimeout(show, 400);
  const whole = files.reduce((sum, file) => sum + file.size, 0) || 1;
  const uploads = [];
  let done = 0;
  try {
    if (files.length > 100) throw new Error(say.english("home-gui.at_most_100_files_at_once"));
    const large = files.find((file) => file.size > MOST);
    if (large) throw new Error(say.english("home-gui.name_is_larger_than_100_mb", { name: large.name }));
    for (const file of files) {
      const { file: name } = await link.upload({ window, id, name: file.name, media_type: file.type, size: file.size });
      uploads.push(name);
      for (let from = 0; from < file.size; from += PART) {
        if (stop.signal.aborted) throw new DOMException("Stopped", "AbortError");
        const part = await file.slice(from, from + PART).arrayBuffer();
        await link.part(name, from, part);
        done += part.byteLength;
        bar.value = done / whole;
        text.textContent = say("home-gui.file_size_of_file_size2", { fileSize: fileSize(done), fileSize2: fileSize(whole) });
      }
    }
    if (stop.signal.aborted) throw new DOMException("Stopped", "AbortError");
    // From here on the app gets the files, whatever anybody presses.
    hold();
    stops.disabled = true;
    await link.give({ window, seen, id, row, uploads });
  } catch (error) {
    for (const name of uploads) link.dropUpload(name);
    if (error.name !== "AbortError") tell(error.message, "bad");
  } finally {
    clearTimeout(late);
    close(null);
  }
}

// A new launch is on its way (401, 403), or the app cannot be reached (503).
const PASSES = [401, 403, 503];
/** Asks again while the answer gets lost on the way. `late` says so. */
async function answered(question, signal, late = () => {}) {
  for (let failed = 1; ; failed += 1) {
    try {
      return await question();
    } catch (error) {
      signal.throwIfAborted();
      if (error instanceof Refused && !PASSES.includes(error.status)) throw error;
      if (failed === 3) late();
      await new Promise((resolve) => setTimeout(resolve, Math.min(5_000, 250 * 2 ** failed)));
    }
  }
}

/** What the person answered gets to Home, also when the line breaks on the way.
    Home takes an answer once. When it knows nothing of what was asked, it has
    the answer: here, or in the browser itself, somebody said it twice. A
    question that ended without one is gone from the window as well. */
export async function giveAnswer(link, said, signal) {
  await answered(() => link.answer(said), signal)
    .catch((error) => { if (error.status !== 404) throw error; });
}

/** Takes a file of an app to the device of the person. Home keeps it until it
    is asked for what comes after the end, and tells the app then. `signal`: the
    window is gone, and with it what is still on its way. */
export async function takeFile(link, { save, name, size }, tell, signal) {
  const parts = [];
  const late = () => tell(say("home-gui.the_file_is_not_on_this_device_yet_this_goes"));
  for (let from = 0; from < size;) {
    const part = await answered(() => link.download(save, from), signal, late);
    if (part.byteLength === 0) throw new Error(say.english("home-gui.this_file_is_not_whole_save_it_again"));
    // A browser puts these on the disk when they are many.
    parts.push(new Blob([part]));
    from += part.byteLength;
  }
  // The name says what it is. The address belongs to Home's page for a while,
  // and a page of an app must not open there.
  const address = URL.createObjectURL(new Blob(parts, { type: "application/octet-stream" }));
  const link_ = make("a", "s-hidden", { href: address, download: name });
  document.body.append(link_);
  link_.click();
  link_.remove();
  setTimeout(() => URL.revokeObjectURL(address), 60_000);
  // The person has the file, also when Home let go of it already.
  await answered(() => link.download(save, size), signal).catch(() => {});
}
