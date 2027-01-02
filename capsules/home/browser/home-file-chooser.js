import "./words.js";
import "./yes-no-sheet.js?v=yes-no-sheet-1";

// Home's own window for choosing one of the person's files. The choice is the
// permission: the app gets this one file. It learns no other name, no folder,
// and not that somebody looked.

const PICTURE = /\.(?:jpe?g|png|webp|gif)$/i;
const TILE_PX = 240;
const ICONS = {
  folder: "M3.5 7.5a2 2 0 0 1 2-2h4l2 2.200h7a2 2 0 0 1 2 2v7.300a2 2 0 0 1-2 2h-13a2 2 0 0 1-2-2z",
  file: "M6.5 3.500h7l4 4v13h-11zM13.500 3.500v4h4",
  picture: "M4 5.500h16v13h-16zM4 15.500l4.500-4.500 4 4 2.500-2.500 5 5M15.500 9.500h.01",
};

// `browse(folder, start)` answers `{ entries, next }`, `picture(uri)` a Blob or
// null, `choose(uri)` throws an Error whose message is for the person when the
// window stays open. `cancel()` runs when the person leaves without a file.
export function openFileChooser({ document, app, browse, picture, choose, cancel, closed = () => {} }) {
  const make = (tag, className = "", text = "") => {
    const node = document.createElement(tag);
    if (className) node.className = className;
    if (text) node.textContent = text;
    return node;
  };
  const button = (text, press, className = "") => {
    const node = make("button", `home-sheet-button ${className}`.trim(), text);
    node.type = "button";
    node.addEventListener("click", press);
    return node;
  };
  const icon = (name) => {
    const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
    svg.setAttribute("viewBox", "0 0 24 24");
    svg.setAttribute("aria-hidden", "true");
    const line = document.createElementNS("http://www.w3.org/2000/svg", "path");
    line.setAttribute("d", ICONS[name]);
    svg.appendChild(line);
    return svg;
  };

  const dialog = make("dialog", "home-sheet home-chooser");
  const title = make("h1");
  title.id = "home-chooser-title";
  const note = make("p");
  note.id = "home-chooser-note";
  dialog.setAttribute("aria-labelledby", title.id);
  dialog.setAttribute("aria-describedby", note.id);
  const where = make("div", "home-chooser-where");
  const back = button(say("home.back"), () => open(folder.split("/").slice(0, -1).join("/")), "home-chooser-back");
  const path = make("span");
  where.append(back, path);
  const grid = make("div", "home-chooser-grid");
  grid.setAttribute("role", "listbox");
  grid.setAttribute("aria-label", say("home.your_files"));
  const status = make("p", "home-sheet-status");
  status.setAttribute("role", "status");
  const more = button(say("home.show_more"), () => load(folder, next), "home-sheet-button-plain");
  const foot = make("div", "home-chooser-foot");
  const leave = button(say("home.cancel"), () => finish(cancel));
  const use = button(say("home.use_this_file"), () => give(), "home-sheet-button-main");
  foot.append(leave, use);
  dialog.append(title, note, where, grid, more, status, foot);
  document.body.appendChild(dialog);

  let folder = "";
  let next = null;
  let turn = 0;
  let chosen = null;
  let giving = false;
  let over = false;
  const addresses = new Set();
  // The person changed, or Home locked. Nothing is sent for them any more.
  const work = elastosSheet.run(() => finish(() => {}));

  function words() {
    const photo = chosen && PICTURE.test(chosen.dataset.uri);
    const name = { name: app };
    elastosSheet.fill(title, photo ? say.parts("home.choose_a_photo_for_app", { app: name }) : say.parts("home.choose_a_file_for_app", { app: name }), document);
    elastosSheet.fill(note, photo ? say.parts("home.app_gets_only_the_photo_you_choose", { app: name })
      : say.parts("home.app_gets_only_the_file_you_choose", { app: name }), document);
    use.textContent = photo ? say("home.use_this_photo") : say("home.use_this_file");
    use.disabled = !chosen || giving;
  }

  function finish(then) {
    if (over) return;
    over = true;
    turn += 1;
    work.end();
    for (const address of addresses) URL.revokeObjectURL(address);
    if (dialog.open) dialog.close();
    dialog.remove();
    then();
    closed();
  }

  const items = () => [...grid.children];
  function mark(item) {
    for (const other of items()) {
      const same = other === item;
      if (other.getAttribute("aria-selected") !== null) other.setAttribute("aria-selected", String(same));
      other.tabIndex = same ? 0 : -1;
    }
  }
  function pick(item) {
    if (giving) return;
    chosen = item;
    mark(item);
    words();
    status.textContent = "";
  }

  function tile(entry) {
    const item = make("button", "home-chooser-item");
    item.type = "button";
    item.tabIndex = -1;
    item.setAttribute("role", "option");
    const photo = !entry.directory && PICTURE.test(entry.name);
    const face = make("span", "home-chooser-face");
    face.appendChild(icon(entry.directory ? "folder" : photo ? "picture" : "file"));
    const name = make("span", "home-chooser-name");
    name.appendChild(elastosSheet.nameNode(entry.name, document));
    item.append(face, name);
    if (typeof entry.uri !== "string" || !entry.uri.trim()) {
      item.disabled = true;
      item.appendChild(make("small", "", /[#?*]/.test(entry.name)
        ? say("home.home_cannot_share_a_name_with_or_rename_it_in")
        : say("home.home_cannot_share_this_name_rename_it_in")));
      return item;
    }
    item.dataset.uri = entry.uri;
    if (entry.directory) {
      item.setAttribute("aria-label", say("home.open_folder_elastos_sheet", { elastosSheet: elastosSheet.clean(entry.name) }));
      item.addEventListener("click", () => { if (!giving) open(entry.uri); });
    } else {
      // The tick on a chosen file is no part of its name.
      item.setAttribute("aria-label", elastosSheet.clean(entry.name));
      item.setAttribute("aria-selected", "false");
      item.addEventListener("click", () => pick(item));
      item.addEventListener("dblclick", () => { pick(item); give(); });
      if (photo) queue.push(() => preview(entry.uri, face));
    }
    return item;
  }

  // One small picture after the other, for the folder that is open.
  let queue = [];
  let drawing = false;
  async function draw() {
    if (drawing) return;
    drawing = true;
    while (queue.length && !over) await queue.shift()();
    drawing = false;
  }
  async function preview(uri, face) {
    const mine = turn;
    try {
      const blob = await picture(uri);
      if (!blob || mine !== turn || over) return;
      const address = URL.createObjectURL(blob);
      addresses.add(address);
      const image = make("img");
      image.alt = "";
      image.width = image.height = TILE_PX;
      image.decoding = "async";
      image.src = address;
      await image.decode();
      if (mine === turn && !over) face.replaceChildren(image);
    } catch {
      // A file that is no picture keeps its drawing.
    }
  }

  async function load(directory, start) {
    const mine = ++turn;
    const fresh = !start;
    more.hidden = true;
    status.textContent = say("home.loading");
    let page;
    try {
      page = await browse(directory, start || 0);
    } catch {
      if (mine !== turn || over) return;
      status.textContent = say("home.home_could_not_open_this_folder");
      more.textContent = say("home.try_again");
      next = start || 0;
      more.hidden = false;
      return;
    }
    if (mine !== turn || over) return;
    more.textContent = say("home.show_more");
    next = Number.isSafeInteger(page.next) ? page.next : null;
    more.hidden = next === null;
    const from = items().length;
    grid.append(...page.entries.map(tile));
    status.textContent = items().length ? "" : next === null ? say("home.nothing_in_this_folder") : "";
    const first = items().slice(from).find((item) => !item.disabled);
    if (first) {
      if (!chosen) mark(null);
      if (!items().some((item) => item.tabIndex === 0)) first.tabIndex = 0;
      first.focus({ preventScroll: !fresh });
    }
    draw();
  }

  function open(directory) {
    folder = directory;
    chosen = null;
    queue = [];
    grid.replaceChildren();
    back.hidden = !folder;
    const parts = [say("home.library"), ...folder.split("/").filter(Boolean)];
    elastosSheet.fill(path, parts.flatMap((name, index) => (index ? [" › ", { name }] : [name])), document);
    words();
    return load(folder, 0);
  }

  async function give() {
    if (giving || !chosen) return;
    giving = true;
    const run = work.begin();
    words();
    status.textContent = say("home.sending_your_choice");
    try {
      await choose(chosen.dataset.uri);
      if (!run.live()) return;
      finish(() => {});
    } catch (error) {
      if (!run.live()) return;
      run.done();
      giving = false;
      words();
      status.textContent = say.again(elastosSheet.clean(error?.message || say("home.home_could_not_share_this_file")));
    }
  }

  // The grid is one stop for Tab, and the arrows walk in it.
  grid.addEventListener("keydown", (event) => {
    const all = items();
    const at = all.indexOf(document.activeElement);
    if (at < 0) return;
    const top = all[0].offsetTop;
    const row = Math.max(1, all.filter((item) => item.offsetTop === top).length);
    const to = { ArrowRight: at + 1, ArrowLeft: at - 1, ArrowDown: at + row, ArrowUp: at - row, Home: 0, End: all.length - 1 }[event.key];
    if (event.key === "Enter" && all[at].getAttribute("aria-selected") !== null) {
      event.preventDefault();
      pick(all[at]);
      give();
    } else if (event.key === "Backspace" && folder) {
      event.preventDefault();
      back.click();
    } else if (to !== undefined) {
      event.preventDefault();
      let index = Math.min(all.length - 1, Math.max(0, to));
      const step = event.key === "Home" ? 1 : event.key === "End" ? -1 : Math.sign(to - at);
      while (all[index]?.disabled) index += step;
      const target = all[index];
      if (!target) return;
      for (const item of all) item.tabIndex = item === target ? 0 : -1;
      target.focus();
    }
  });
  dialog.addEventListener("cancel", (event) => {
    event.preventDefault();
    if (!giving) finish(cancel);
  });
  dialog.addEventListener("keydown", (event) => { if (event.key === "Escape") event.stopPropagation(); });

  dialog.showModal();
  open("");
  return { close: () => finish(() => {}) };
}
