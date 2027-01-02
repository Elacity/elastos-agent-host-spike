// Chat between friends: ticks, answers, photos and files, deleting for
// oneself, a search in one chat, unread marks and quiet hours.
//
// Chat's own code draws the rows and sends plain words. This module adds to
// each row what Home says about it (`details`), and sends what has a photo, a
// file or an answer. Home decides everything; this only shows it and asks.

const API = "/api/apps/chat-room/direct";
const MAX_FILE_BYTES = 100_000_000;
const MAX_FILES = 10;
// A larger photo loads when the person presses it.
const SHOW_PHOTO_BYTES = 30_000_000;
const PHOTOS_KEPT = 60;
const LOOK_AGAIN_MS = 15_000;

const list = document.getElementById("message-list");
const chats = document.getElementById("conversation-selector");
const composer = document.getElementById("composer-form");
const input = document.getElementById("message-input");
const title = document.getElementById("conversation-title");
const tray = document.getElementById("friend-tray");
const note = document.getElementById("friend-note");
const attach = document.getElementById("friend-attach");
const picker = document.getElementById("friend-files");
const menu = document.getElementById("friend-menu");
const searchToggle = document.getElementById("friend-search-toggle");
const searchPanel = document.getElementById("friend-search");
const searchField = document.getElementById("friend-search-field");
const searchCount = document.getElementById("friend-search-count");
const searchList = document.getElementById("friend-search-list");
const quietToggle = document.getElementById("friend-quiet-toggle");
const dialog = document.getElementById("friend-dialog");
const viewer = document.getElementById("friend-viewer");

let chat = "";
let details = new Map();
let detailsShown = "";
let firstUnread = "";
let keepsUnread = false;
let answering = null;
let chosen = [];
let sending = false;
let quietHours = null;
let shellVisible = window.top === window;
let looking = null;
let lookAgain = false;
let searchTurn = 0;
let menuFrom = null;
let libraryRequest = null;
const photos = new Map();

const token = () => globalThis.elastosChatHomeToken?.() || "";
const friend = () => title?.textContent?.trim() || say("chat-room.your_friend");
const launch = new URLSearchParams(window.location.search);
const homeOrigin = launch.get("home_origin") || "";
// Home's search never reads chats. It can open a chat with the wanted words.
let wantedWords = (launch.get("words") || "").slice(0, 100);

function randomId() {
  const bytes = crypto.getRandomValues(new Uint8Array(16));
  return Array.from(bytes, (byte) => byte.toString(16).padStart(2, "0")).join("");
}

function element(tag, className = "", text = "") {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text) node.textContent = text;
  return node;
}

function button(className, text, onPress) {
  const node = element("button", className, text);
  node.type = "button";
  if (onPress) node.addEventListener("click", onPress);
  return node;
}

function icon(paths, box = "0 0 24 24") {
  const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  svg.setAttribute("viewBox", box);
  svg.setAttribute("aria-hidden", "true");
  for (const data of paths) {
    const path = document.createElementNS("http://www.w3.org/2000/svg", "path");
    path.setAttribute("d", data);
    svg.append(path);
  }
  return svg;
}

/* What Home answered: the body, or an error with its status and code. */
async function ask(path, { method = "GET", body, headers = {} } = {}) {
  const response = await fetch(`${API}${path}`, {
    method,
    body: body === undefined || body instanceof Blob ? body : JSON.stringify(body),
    headers: {
      "x-elastos-home-token": token(),
      ...(body === undefined || body instanceof Blob ? {} : { "content-type": "application/json" }),
      ...headers,
    },
  });
  if (!response.ok) {
    const answer = await response.json().catch(() => ({}));
    throw Object.assign(new Error(say.english("chat-room.home_refused")), { status: response.status, code: answer.code || "" });
  }
  return response;
}

const askJson = async (path, options) => (await ask(path, options)).json();
const chatPath = (rest, id = chat) => `/conversations/${encodeURIComponent(id)}/${rest}`;

function openChat() {
  if (document.body.dataset.chatMode !== "direct") return "";
  // It stays open behind the list, with what the person chose for it.
  const row = chats?.querySelector("[data-conversation-choice].active");
  const id = row?.getAttribute("data-conversation-choice") || "";
  return id === "shared" ? "" : id;
}

const canWrite = () => Boolean(chat) && input && !input.disabled;
const inFront = () => document.body.dataset.chatView !== "list";
const visible = () => document.visibilityState === "visible" && shellVisible && inFront();

/* ---- words for times and sizes ---- */

/* As Chat writes it beside a Community post. */
function clock(seconds) {
  const date = new Date(seconds * 1000);
  return minuteText(date.getHours() * 60 + date.getMinutes());
}

function when(seconds) {
  const date = new Date(seconds * 1000);
  const day = (offset) => {
    const other = new Date();
    other.setDate(other.getDate() - offset);
    return other.toDateString() === date.toDateString();
  };
  if (day(0)) return say("chat-room.today_at_clock", { clock: clock(seconds) });
  if (day(1)) return say("chat-room.yesterday_at_clock", { clock: clock(seconds) });
  const text = date.toLocaleDateString([], { weekday: "long", day: "numeric", month: "long" });
  return say("chat-room.text_at_clock", { text, clock: clock(seconds) });
}

function size(bytes) {
  if (bytes < 1000) return `${bytes} B`;
  const units = ["KB", "MB", "GB"];
  let value = bytes;
  let unit = -1;
  do {
    value /= 1000;
    unit += 1;
  } while (value >= 999.95 && unit < units.length - 1);
  return `${value.toFixed(1)} ${units[unit]}`;
}

/* ---- the note line, dialogs and menus ---- */

let noteTimer = 0;
function announce(text, isError = false) {
  if (!note) return;
  window.clearTimeout(noteTimer);
  note.textContent = text;
  note.hidden = !text;
  note.classList.toggle("error", isError);
  if (text && !isError) noteTimer = window.setTimeout(() => announce(""), 6000);
}

function closeMenu(giveBack = false) {
  if (!menu || menu.hidden) return;
  menu.hidden = true;
  menuFrom?.setAttribute("aria-expanded", "false");
  if (giveBack) menuFrom?.focus();
  menuFrom = null;
}

function openMenu(from, entries, at = from) {
  const again = menuFrom === from && !menu.hidden;
  closeMenu();
  if (again) return;
  menu.replaceChildren(...entries.map(([label, press, danger]) => {
    const item = button(`friend-plain friend-menu-item${danger ? " danger" : ""}`, label, () => {
      closeMenu();
      press();
    });
    item.setAttribute("role", "menuitem");
    return item;
  }));
  menu.hidden = false;
  menuFrom = from;
  from.setAttribute("aria-expanded", "true");
  const place = at.getBoundingClientRect();
  const { offsetWidth: width, offsetHeight: height } = menu;
  const left = Math.min(Math.max(8, place.left), window.innerWidth - width - 8);
  const below = place.bottom + 6;
  const top = below + height > window.innerHeight - 8 ? Math.max(8, place.top - height - 6) : below;
  menu.style.setProperty("left", `${left}px`);
  menu.style.setProperty("top", `${top}px`);
  menu.querySelector("button")?.focus();
}

function openDialog(heading, content, actions) {
  const box = element("div", "friend-dialog-box");
  const name = element("h2", "", heading);
  name.id = "friend-dialog-title";
  const row = element("div", "friend-dialog-actions");
  row.append(...actions);
  box.append(name, ...content, row);
  dialog.replaceChildren(box);
  dialog.setAttribute("aria-labelledby", name.id);
  const before = document.activeElement;
  dialog.addEventListener("close", () => {
    if (before instanceof HTMLElement && before.isConnected) before.focus();
  }, { once: true });
  dialog.showModal();
}

/* ---- what became of each message ---- */

const ONE_TICK = ["m4 5.8 3.2 3.4 6.8-7.6"];
const TWO_TICKS = ["m1 5.8 3.2 3.4L10.6 1.6", "m7.2 7.8 1.4 1.4 6.8-7.6"];

function tickWords(message) {
  if (message.state === "arrived") {
    return [say("chat-room.it_arrived"), say("chat-room.arrived_when_friend_s_home_has_confirmed_it", { when: when(message.arrived_at), friend: friend() })];
  }
  if (message.waits_for === "newer_home") {
    return [say("chat-room.not_there_yet"), say("chat-room.friend_s_home_needs_its_next_update_before_it", { friend: friend() })];
  }
  // Home learns only from the other Home whether it takes photos and files.
  const as = message.files?.length ? say("chat-room.friend_s_home_can_take_it", { friend: friend() }) : say("chat-room.it_reaches_friend_s_home", { friend: friend() });
  return [say("chat-room.not_there_yet"), say("chat-room.your_home_keeps_it_and_delivers_it_as_soon_as", { as })];
}

function ticks(message) {
  const arrived = message.state === "arrived";
  const node = button("friend-plain friend-ticks", "", () => {
    const [heading, words] = tickWords(message);
    openDialog(heading, [element("p", "", words)], [button("", "OK", () => dialog.close())]);
  });
  node.dataset.ticks = arrived ? "two" : "one";
  node.setAttribute("aria-label", arrived ? say("chat-room.arrived") : say("chat-room.on_your_home_not_there_yet"));
  node.title = tickWords(message).at(-1);
  node.append(icon(arrived ? TWO_TICKS : ONE_TICK, "0 0 17 11"));
  return node;
}

function shownWords(message) {
  if (message.text) return message.text;
  const [first] = message.files || [];
  if (!first) return say("chat-room.message");
  return message.files.length > 1 ? say("chat-room.count_files", { count: message.files.length }) : first.photo ? say("chat-room.photo") : first.name;
}

function quote(answers) {
  const node = button("friend-plain friend-quote", "", () => showMessage(answers.message_id));
  node.disabled = !answers.message_id;
  node.append(
    element("b", "", answers.own ? say("chat-room.you") : friend()),
    element("span", "", answers.text || say("chat-room.this_message_is_not_here_any_more")),
  );
  return node;
}

function photoWords(message) {
  return message.state === "received" ? say("chat-room.photo_from_friend", { friend: friend() }) : say("chat-room.photo_you_sent");
}

const onTheWay = new Map();

/* Chat may draw a row again while its photo is on the way: one read is enough. */
function fileUrl(messageId, file, id = chat) {
  const key = `${id}/${file.id}`;
  const known = photos.get(key);
  if (known) return Promise.resolve(known);
  if (!onTheWay.has(key)) {
    onTheWay.set(key, readFile(key, messageId, file, id).finally(() => onTheWay.delete(key)));
  }
  return onTheWay.get(key);
}

async function readFile(key, messageId, file, id) {
  const path = `messages/${encodeURIComponent(messageId)}/files/${encodeURIComponent(file.id)}`;
  const answer = await ask(chatPath(path, id));
  const blob = await answer.blob();
  const url = URL.createObjectURL(blob);
  photos.set(key, url);
  while (photos.size > PHOTOS_KEPT) {
    const [oldest, address] = photos.entries().next().value;
    photos.delete(oldest);
    URL.revokeObjectURL(address);
  }
  return url;
}

async function save(messageId, file) {
  try {
    const link = element("a");
    link.href = await fileUrl(messageId, file);
    link.download = file.name;
    document.body.append(link);
    link.click();
    link.remove();
  } catch {
    announce(say("chat-room.name_could_not_be_opened_try_again", { name: file.name }), true);
  }
}

function viewPhoto(messageId, file, url, words) {
  const picture = element("img");
  picture.src = url;
  picture.alt = words;
  const bar = element("div", "friend-viewer-bar");
  bar.append(
    element("span", "", file.name),
    button("secondary", say("chat-room.save"), () => save(messageId, file)),
    button("", say("chat-room.close"), () => viewer.close()),
  );
  viewer.replaceChildren(picture, bar);
  viewer.setAttribute("aria-label", words);
  viewer.showModal();
}

function fileRow(message, file) {
  const node = button("friend-plain friend-file", "", () => save(message.message_id, file));
  node.append(
    icon(["M7 3h7l4 4v14H7z", "M14 3v4h4"]),
    element("bdi", "", file.name),
    element("small", "", say("chat-room.size_save", { size: size(file.size) })),
  );
  node.setAttribute("aria-label", say("chat-room.save_name_size", { name: file.name, size: size(file.size) }));
  return node;
}

function photoBox(message, file) {
  const words = photoWords(message);
  const node = button("friend-plain friend-photo", "", async () => {
    try {
      viewPhoto(message.message_id, file, await fileUrl(message.message_id, file), words);
    } catch {
      announce(say("chat-room.the_photo_could_not_be_opened_try_again"), true);
    }
  });
  node.setAttribute("aria-label", say("chat-room.words_open_it", { words }));
  const show = async () => {
    const id = chat;
    try {
      const picture = element("img");
      picture.src = await fileUrl(message.message_id, file, id);
      picture.alt = words;
      await picture.decode();
      node.replaceChildren(picture);
    } catch {
      // What this browser cannot show is still a file that can be saved.
      node.replaceWith(fileRow(message, file));
    }
  };
  if (file.size <= SHOW_PHOTO_BYTES) show();
  else node.append(element("span", "", say("chat-room.show_the_photo_size", { size: size(file.size) })));
  return node;
}

function messageMenu(row, from, message) {
  const entries = [];
  if (canWrite()) entries.push([say("chat-room.answer"), () => answer(message)]);
  if (message.state === "received") {
    entries.push([say("chat-room.mark_unread_from_here"), () => markUnread(message)]);
  }
  entries.push([say("chat-room.delete_for_me"), () => askToDelete(message), true]);
  openMenu(from, entries, from.isConnected ? from : row);
}

/* Puts Home's words for one message into its row. Chat draws the row again
   whenever something changes, so all of this can be put in again. */
function dress(row, message) {
  row.querySelectorAll(".friend-part").forEach((part) => part.remove());
  row.classList.add("friend-message");
  const body = row.querySelector(".message-body");
  const settled = message.state !== "ended";
  // Chat's own words about a delivery stay only where Home gave up on one.
  row.classList.toggle("friend-settled", settled);
  body?.classList.toggle("friend-wordless", !message.text);
  const parts = [];
  const part = (node) => {
    node.classList.add("friend-part");
    parts.push(node);
    return node;
  };
  if (message.answers) part(quote(message.answers));
  for (const file of message.files || []) {
    part(file.photo ? photoBox(message, file) : fileRow(message, file));
  }
  body?.before(...parts);
  if (settled) {
    const foot = part(element("div", "friend-foot"));
    if (message.written_at) {
      foot.append(element("span", "",
        say("chat-room.written_when_arrived_when2", { when: when(message.written_at), when2: when(message.arrived_at) })));
    } else {
      foot.append(element("time", "", clock(message.arrived_at ?? message.at)));
    }
    if (message.state !== "received") foot.append(ticks(message));
    row.append(foot);
  }
  const more = part(button("friend-plain friend-more", "", () => messageMenu(row, more, message)));
  more.setAttribute("aria-label", say("chat-room.more_for_message", { message: shownWords(message).slice(0, 60) }));
  more.setAttribute("aria-haspopup", "menu");
  more.setAttribute("aria-expanded", "false");
  more.append(icon(["M5 12h.01M12 12h.01M19 12h.01"]));
  row.append(more);
  row.oncontextmenu = (event) => {
    if (event.target.closest?.("a, .friend-photo")) return;
    event.preventDefault();
    messageMenu(row, more, message);
  };
}

function dressRows() {
  list.querySelector(".friend-unread-line")?.remove();
  if (!chat) return;
  for (const row of list.querySelectorAll("[data-direct-message-id]")) {
    const message = details.get(row.getAttribute("data-direct-message-id"));
    if (!message) continue;
    const shows = JSON.stringify(message);
    if (row.dataset.friendShows === shows) continue;
    row.dataset.friendShows = shows;
    dress(row, message);
  }
  if (firstUnread) {
    const row = rowOf(firstUnread);
    if (row) {
      const line = element("li", "day-separator friend-unread-line", say("chat-room.new_messages"));
      row.before(line);
    }
  }
}

const rowOf = (id) => (id
  ? list.querySelector(`[data-direct-message-id="${CSS.escape(id)}"]`) : null);

/* ---- asking Home ---- */

async function look() {
  if (!chat || !token()) return;
  if (looking) {
    lookAgain = true;
    return;
  }
  const id = chat;
  const first = detailsShown !== id;
  // Chat gets the newest 200 by itself, and more when the person asks for them.
  const rows = list.querySelectorAll("[data-direct-message-id]").length;
  looking = askJson(chatPath(rows > 200 ? `details?count=${rows}` : "details"));
  try {
    const answer = await looking;
    if (id !== chat) return;
    details = new Map(answer.messages.map((message) => [message.message_id, message]));
    detailsShown = id;
    if (first) {
      firstUnread = answer.first_unread || "";
      keepsUnread = false;
    } else if (answer.first_unread && !firstUnread && !visible()) {
      firstUnread = answer.first_unread;
    }
    observing(dressRows);
    if (answer.unread && visible() && !keepsUnread) {
      await askJson(chatPath("mark", id), { method: "POST", body: { do: "read" } });
      lookAtChats();
    }
  } catch {
    // Chat itself says when Home does not answer. The next look tries again.
  } finally {
    looking = null;
    if (lookAgain) {
      lookAgain = false;
      look();
    }
  }
}

async function lookAtChats() {
  if (!token()) return;
  try {
    const answer = await askJson("/overview");
    quietHours = answer.quiet_hours || null;
    showQuiet();
    chats.friendCounts = new Map(answer.conversations.map((row) => [row.conversation_id, row.unread]));
    observing(dressChats);
  } catch {
    // The list stays as Chat drew it.
  }
}

function dressChats() {
  for (const row of chats.querySelectorAll("[data-conversation-choice]")) {
    const count = chats.friendCounts?.get(row.getAttribute("data-conversation-choice")) || 0;
    let badge = row.querySelector(".friend-count");
    const text = count > 99 ? "99+" : String(count);
    if (!count) {
      badge?.remove();
    } else if (badge?.textContent !== text) {
      badge?.remove();
      badge = element("span", "friend-count", text);
      badge.setAttribute("aria-label", say("chat-room.count_unread", { count }));
      row.append(badge);
    }
    row.classList.toggle("friend-counted", count > 0);
  }
}

/* ---- answering and deleting ---- */

function answer(message) {
  answering = message;
  showTray();
  input.focus();
}

function showMessage(id) {
  const row = rowOf(id);
  if (!row) return id ? showAround(id) : undefined;
  row.scrollIntoView({ block: "center" });
  row.classList.remove("friend-found");
  // Read once, so the sign starts again on a second press.
  void row.offsetWidth;
  row.classList.add("friend-found");
  return undefined;
}

async function markUnread(message) {
  try {
    keepsUnread = true;
    const body = { do: "unread_from", message_id: message.message_id };
    await askJson(chatPath("mark"), { method: "POST", body });
    firstUnread = message.message_id;
    observing(dressRows);
    announce(say("chat-room.marked_unread_until_you_open_this_chat_again"));
    lookAtChats();
  } catch {
    keepsUnread = false;
    announce(say("chat-room.this_could_not_be_marked_try_again"), true);
  }
}

function askToDelete(message) {
  const words = message.state === "waiting"
    ? say("chat-room.it_has_not_arrived_yet_your_home_stops")
    : say("chat-room.it_goes_from_your_home_with_its_photos_and", { friend: friend() });
  const id = chat;
  openDialog(say("chat-room.delete_this_message_for_you"), [element("p", "", words)], [
    button("secondary", say("chat-room.cancel"), () => dialog.close()),
    button("friend-plain friend-danger", say("chat-room.delete"), async () => {
      dialog.close();
      try {
        const body = { do: "delete", message_id: message.message_id };
        await askJson(chatPath("mark", id), { method: "POST", body });
        if (answering?.message_id === message.message_id) answering = null;
        if (id === chat) rowOf(message.message_id)?.remove();
        showTray();
        announce(say("chat-room.deleted_on_your_home"));
        look();
      } catch {
        announce(say("chat-room.the_message_could_not_be_deleted_try_again"), true);
      }
    }),
  ]);
}

/* ---- photos and files ---- */

function addFiles(files) {
  if (!canWrite()) return;
  for (const file of files) {
    if (chosen.length >= MAX_FILES) {
      announce(say("chat-room.one_message_takes_up_to_max_files_photos_and", { max_files: MAX_FILES }), true);
      break;
    }
    if (!file.size || file.size > MAX_FILE_BYTES) {
      announce(file.size ? say("chat-room.name_is_over_100_mb", { name: file.name }) : say("chat-room.name_is_empty", { name: file.name }), true);
      continue;
    }
    keep({ name: file.name || say("chat-room.photo"), size: file.size, blob: file }, () =>
      askJson(chatPath(`files?name=${encodeURIComponent(file.name || "photo")}`), {
        method: "POST",
        body: file,
        headers: { "content-type": "application/octet-stream" },
      }));
  }
}

const REFUSED_FILE = {
  file_size: say("chat-room.is_empty_or_over_100_mb"),
  not_found: say("chat-room.is_not_in_your_files_any_more"),
  changed: say("chat-room.was_changed_choose_it_again"),
  not_allowed_here: say("chat-room.cannot_go_into_a_chat"),
};

/* The file goes to this person's own Home at once, so Send does not wait. */
function keep(entry, upload) {
  const id = chat;
  Object.assign(entry, { chat: id, preview: "" });
  if (entry.blob?.type?.startsWith("image/")) entry.preview = URL.createObjectURL(entry.blob);
  entry.kept = upload().then((file) => {
    Object.assign(entry, { id: file.id, name: file.name, photo: file.photo, size: file.size });
    showTray();
  }).catch((error) => {
    drop(entry);
    if (id === chat) {
      announce(`“${entry.name}” ${REFUSED_FILE[error.code] || say("chat-room.could_not_be_added_try_again")}`, true);
    }
    throw error;
  });
  entry.kept.catch(() => {});
  chosen.push(entry);
  showTray();
}

function drop(entry) {
  chosen = chosen.filter((other) => other !== entry);
  if (entry.preview) URL.revokeObjectURL(entry.preview);
  showTray();
}

function showTray() {
  if (!tray) return;
  const rows = [];
  if (answering) {
    const row = element("div", "friend-answer");
    const words = element("div");
    words.append(
      element("b", "", answering.state === "received" ? say("chat-room.answer_to_friend", { friend: friend() }) : say("chat-room.answer_to_yourself")),
      element("span", "", shownWords(answering)),
    );
    const close = button("friend-plain friend-drop", "×", () => {
      answering = null;
      showTray();
      input.focus();
    });
    close.setAttribute("aria-label", say("chat-room.do_not_answer_this_message"));
    row.append(words, close);
    rows.push(row);
  }
  if (chosen.length) {
    const row = element("div", "friend-chosen");
    for (const entry of chosen) {
      const chip = element("div", "friend-chip");
      if (entry.preview) {
        const picture = element("img");
        picture.src = entry.preview;
        picture.alt = "";
        chip.append(picture);
      } else {
        chip.append(icon(["M7 3h7l4 4v14H7z", "M14 3v4h4"]));
      }
      const words = element("div");
      words.append(element("bdi", "", entry.name), element("small", "", entry.id ? size(entry.size) : say("chat-room.adding")));
      const close = button("friend-plain friend-drop", "×", () => drop(entry));
      close.setAttribute("aria-label", say("chat-room.take_name_out", { name: entry.name }));
      chip.append(words, close);
      row.append(chip);
    }
    rows.push(row);
  }
  tray.replaceChildren(...rows);
  tray.hidden = !rows.length;
}

function clearTray() {
  for (const entry of chosen) if (entry.preview) URL.revokeObjectURL(entry.preview);
  chosen = [];
  answering = null;
  showTray();
}

async function send() {
  if (sending || !canWrite()) return;
  const id = chat;
  const entries = [...chosen];
  const answers = answering;
  const text = input.value.trim();
  sending = true;
  composer.dataset.friendSending = "true";
  announce("");
  try {
    await Promise.all(entries.map((entry) => entry.kept));
    // The same try keeps its number, so a second press sends nothing twice.
    const intent = JSON.stringify([id, text, answers?.message_id, entries.map((entry) => entry.id)]);
    if (send.intent !== intent) Object.assign(send, { intent, requestId: `chat-message:${randomId()}` });
    await askJson(chatPath("send", id), {
      method: "POST",
      body: {
        request_id: send.requestId,
        text,
        files: entries.map((entry) => entry.id),
        ...(answers ? { reply_to: answers.message_id } : {}),
      },
    });
    send.intent = "";
    if (id === chat) {
      if (input.value.trim() === text) {
        input.value = "";
        input.dispatchEvent(new Event("input", { bubbles: true }));
      }
      showOnItsWay(text, entries, answers);
      clearTray();
    }
  } catch (error) {
    if (id === chat && error.status !== undefined) {
      announce(error.status === 403
        ? say("chat-room.you_and_friend_are_not_in_contact_any_more", { friend: friend() })
        : say("chat-room.your_message_could_not_be_sent_try_again"), true);
    } else if (id === chat && !entries.some((entry) => !entry.id)) {
      announce(say("chat-room.home_did_not_answer_try_again"), true);
    }
  } finally {
    sending = false;
    delete composer.dataset.friendSending;
  }
}

/* The row until Chat reads the stored message a moment later. */
function showOnItsWay(text, entries, answers) {
  const row = element("li", "message self-message friend-message friend-settled friend-new");
  if (answers) {
    const own = answers.state !== "received";
    row.append(quote({ own, text: shownWords(answers), message_id: answers.message_id }));
  }
  for (const entry of entries) {
    if (entry.photo && entry.blob) {
      const box = element("div", "friend-photo");
      const picture = element("img");
      const url = URL.createObjectURL(entry.blob);
      picture.src = url;
      picture.alt = say("chat-room.photo_you_sent");
      picture.addEventListener("load", () => URL.revokeObjectURL(url), { once: true });
      box.append(picture);
      row.append(box);
    } else {
      const file = element("div", "friend-file");
      file.append(icon(["M7 3h7l4 4v14H7z", "M14 3v4h4"]), element("bdi", "", entry.name),
        element("small", "", size(entry.size)));
      row.append(file);
    }
  }
  if (text) row.append(element("div", "message-body", text));
  const foot = element("div", "friend-foot");
  foot.append(element("time", "", clock(Date.now() / 1000)));
  row.append(foot);
  observing(() => {
    list.querySelector(".empty")?.remove();
    list.append(row);
  });
  list.scrollTop = list.scrollHeight;
}

/* Home's own window for choosing a file, as Community uses it. */
function chooseFromFiles() {
  if (!homeOrigin || window.top === window) return;
  libraryRequest = { requestId: `friend-file:${randomId()}`, nonce: randomId(), chat };
  window.top.postMessage({
    type: "home:open-target",
    target: "library",
    homeToken: token(),
    query: { mode: "attach", returnTarget: "chat-room" },
    requestId: libraryRequest.requestId,
    documentNonce: libraryRequest.nonce,
  }, homeOrigin);
}

function takeFromFiles(event) {
  const data = event.data;
  if (!libraryRequest || event.origin !== homeOrigin || event.source !== window.top
    || data?.type !== "chat-room:attach-library-item"
    || data.requestId !== libraryRequest.requestId
    || data.documentNonce !== libraryRequest.nonce
    || typeof data.pickerId !== "string" || typeof data.deliveryId !== "string"
    || data.pickerId.length > 128 || data.deliveryId.length > 128) {
    return;
  }
  const request = libraryRequest;
  libraryRequest = null;
  const uri = typeof data.objectUri === "string" ? data.objectUri : "";
  const accepted = request.chat === chat && canWrite() && uri.startsWith("localhost://")
    && chosen.length < MAX_FILES;
  if (accepted) {
    const name = String(data.fileName || data.title || say("chat-room.file"));
    const body = { uri, ...(typeof data.revision === "string" ? { if_revision: data.revision } : {}) };
    keep({ name, size: Number(data.sizeBytes) || 0 }, () =>
      askJson(chatPath("files/from-library"), { method: "POST", body }));
  }
  window.top.postMessage({
    type: "home:picker-accepted",
    homeToken: token(),
    pickerId: data.pickerId,
    requestId: request.requestId,
    documentNonce: request.nonce,
    deliveryId: data.deliveryId,
    accepted,
  }, homeOrigin);
}

/* ---- searching this chat ---- */

function closeSearch() {
  searchTurn += 1;
  searchPanel.hidden = true;
  searchToggle.setAttribute("aria-expanded", "false");
  searchField.value = "";
  searchCount.textContent = "";
  searchList.replaceChildren();
}

function toggleSearch() {
  if (!searchPanel.hidden) {
    closeSearch();
    searchToggle.focus();
    return;
  }
  searchPanel.hidden = false;
  searchToggle.setAttribute("aria-expanded", "true");
  searchField.placeholder = say("chat-room.search_in_your_chat_with_friend", { friend: friend() });
  searchField.setAttribute("aria-label", searchField.placeholder);
  searchField.focus();
}

/* The words with the wanted ones marked, whatever letters they are in. */
function marked(text, words) {
  const node = element("span");
  const place = text.toLowerCase().indexOf(words.toLowerCase());
  // A letter can get longer in small letters; then nothing is marked.
  if (place < 0 || text.toLowerCase().length !== text.length) {
    node.textContent = text;
    return node;
  }
  node.append(text.slice(0, place), element("mark", "", text.slice(place, place + words.length)),
    text.slice(place + words.length));
  return node;
}

async function search() {
  const words = searchField.value.trim().replace(/\s+/g, " ");
  const turn = ++searchTurn;
  if (!words) {
    searchCount.textContent = "";
    searchList.replaceChildren();
    return;
  }
  try {
    const found = await askJson(chatPath(`search?words=${encodeURIComponent(words)}`));
    if (turn !== searchTurn) return;
    const shown = found.messages.length;
    searchCount.textContent = found.count === 0 ? say("chat-room.nothing_in_this_chat")
      : found.count > shown ? say("chat-room.count_found_the_newest_shown_here", { count: found.count, shown })
        : say("chat-room.count_messages", { count: found.count });
    searchList.replaceChildren(...found.messages.map((message) => {
      const item = element("li");
      const row = button("friend-plain friend-hit", "", () => {
        if (rowOf(message.message_id)) {
          closeSearch();
          showMessage(message.message_id);
        } else {
          showAround(message.message_id);
        }
      });
      const head = element("div");
      head.append(element("b", "", message.own ? say("chat-room.you") : friend()), element("time", "", when(message.at)));
      row.append(head, marked(message.text, words));
      item.append(row);
      return item;
    }));
  } catch {
    if (turn === searchTurn) {
      searchCount.textContent = say("chat-room.the_search_did_not_work_try_again");
      searchList.replaceChildren();
    }
  }
}

/* A message from further back than Chat shows, with its neighbours. */
async function showAround(id) {
  if (searchPanel.hidden) toggleSearch();
  const turn = ++searchTurn;
  try {
    const answer = await askJson(chatPath(`details?around=${encodeURIComponent(id)}`));
    if (turn !== searchTurn) return;
    const back = element("li");
    back.append(button("secondary", searchField.value ? say("chat-room.back_to_what_was_found") : say("chat-room.close"), () => {
      if (searchField.value) search();
      else closeSearch();
    }));
    const rows = answer.messages.map((message) => {
      const own = message.state !== "received";
      const row = element("li", `message friend-message friend-settled${own ? " self-message" : ""}`);
      if (message.text) row.append(element("div", "message-body", message.text));
      for (const file of message.files || []) {
        row.append(file.photo ? photoBox(message, file) : fileRow(message, file));
      }
      const foot = element("div", "friend-foot");
      foot.append(element("time", "", when(message.at)));
      if (message.state === "waiting" || message.state === "arrived") foot.append(ticks(message));
      row.append(foot);
      if (message.message_id === id) row.classList.add("friend-found");
      return row;
    });
    searchCount.textContent = "";
    searchList.replaceChildren(back, ...rows);
    searchList.querySelector(".friend-found")?.scrollIntoView({ block: "center" });
  } catch {
    if (turn === searchTurn) searchCount.textContent = say("chat-room.this_message_is_not_here_any_more_2");
  }
}

/* ---- quiet hours ---- */

const minuteText = (minute) =>
  `${String(Math.floor(minute / 60)).padStart(2, "0")}:${String(minute % 60).padStart(2, "0")}`;

function minuteOf(text) {
  const parts = /^(\d{2}):(\d{2})/.exec(text || "");
  return parts ? Number(parts[1]) * 60 + Number(parts[2]) : NaN;
}

function showQuiet() {
  if (!quietToggle) return;
  const words = quietHours
    ? say("chat-room.quiet_hours_minute_text_to_minute_text2", { minuteText: minuteText(quietHours.from), minuteText2: minuteText(quietHours.to) }) : say("chat-room.quiet_hours_off");
  quietToggle.setAttribute("aria-label", words);
  quietToggle.title = words;
  quietToggle.classList.toggle("on", Boolean(quietHours));
}

function openQuiet() {
  const hours = quietHours || { from: 22 * 60, to: 7 * 60 };
  const field = (label, minute) => {
    const wrap = element("label", "friend-time", label);
    const time = element("input");
    time.type = "time";
    time.required = true;
    time.value = minuteText(minute);
    wrap.append(time);
    return [wrap, time];
  };
  const [fromLabel, from] = field(say("chat-room.from"), hours.from);
  const [toLabel, to] = field(say("chat-room.until"), hours.to);
  const times = element("div", "friend-times");
  times.append(fromLabel, toLabel);
  const wrong = element("p", "error");
  wrong.setAttribute("role", "alert");
  const keepHours = async (next) => {
    try {
      const answer = await askJson("/quiet-hours", { method: "POST", body: { hours: next } });
      quietHours = answer.quiet_hours || null;
      showQuiet();
      dialog.close();
      announce(next ? say("chat-room.quiet_from_minute_text_until_minute_text2", { minuteText: minuteText(next.from), minuteText2: minuteText(next.to) }) : say("chat-room.quiet_hours_are_off"));
    } catch {
      wrong.textContent = say("chat-room.this_could_not_be_saved_try_again");
    }
  };
  const actions = [button("secondary", say("chat-room.cancel"), () => dialog.close())];
  if (quietHours) actions.push(button("secondary", say("chat-room.turn_off"), () => keepHours(null)));
  actions.push(button("", quietHours ? say("chat-room.save") : say("chat-room.turn_on"), () => {
    const next = { from: minuteOf(from.value), to: minuteOf(to.value) };
    if (Number.isNaN(next.from) || Number.isNaN(next.to) || next.from === next.to) {
      wrong.textContent = say("chat-room.choose_two_different_times");
      return;
    }
    keepHours(next);
  }));
  openDialog(say("chat-room.quiet_hours"), [
    element("p", "", say("chat-room.home_shows_no_notice_and_makes_no_sound_when")),
    times, wrong,
  ], actions);
}

/* ---- following Chat ---- */

/* Chat draws its rows again when, and only when, something about them changed. */
const watcher = new MutationObserver((changes) =>
  follow(changes.some((change) => change.target === list
    || (change.attributeName === "data-chat-view" && inFront()))));

/* Runs a change of this module without hearing its own echo. */
function observing(change) {
  watcher.disconnect();
  change();
  watch();
}

function watch() {
  watcher.observe(list, { childList: true });
  watcher.observe(chats, { childList: true });
  watcher.observe(document.body, { attributes: true, attributeFilter: ["data-chat-mode", "data-chat-view"] });
  watcher.observe(input, { attributes: true, attributeFilter: ["disabled"] });
}

function follow(rowsChanged) {
  const now = openChat();
  if (now !== chat) {
    chat = now;
    details = new Map();
    detailsShown = "";
    firstUnread = "";
    libraryRequest = null;
    clearTray();
    closeMenu();
    closeSearch();
    announce("");
    lookAtChats();
    if (chat && wantedWords) {
      toggleSearch();
      searchField.value = wantedWords;
      wantedWords = "";
      search();
    }
  }
  document.body.dataset.friendChat = chat ? (canWrite() ? "open" : "read") : "none";
  observing(() => {
    dressRows();
    dressChats();
  });
  if (chat && (rowsChanged || detailsShown !== chat)) look();
}

function start() {
  if (!list || !chats || !composer || !input || !attach || !dialog) return;
  watch();
  composer.addEventListener("submit", (event) => {
    if (!chat || (!chosen.length && !answering)) return;
    event.preventDefault();
    event.stopImmediatePropagation();
    send();
  }, true);
  attach.addEventListener("click", () => openMenu(attach, [
    [say("chat-room.photo_or_file_from_this_device"), () => picker.click()],
    ...(homeOrigin && window.top !== window ? [[say("chat-room.from_your_files_on_home"), chooseFromFiles]] : []),
  ]));
  picker.addEventListener("change", () => {
    addFiles([...picker.files]);
    picker.value = "";
  });
  input.addEventListener("paste", (event) => {
    const files = [...(event.clipboardData?.files || [])];
    if (!chat || !files.length) return;
    event.preventDefault();
    addFiles(files);
  });
  const surface = document.querySelector(".conversation-surface");
  for (const kind of ["dragenter", "dragover"]) {
    surface.addEventListener(kind, (event) => {
      if (!canWrite() || ![...(event.dataTransfer?.types || [])].includes("Files")) return;
      event.preventDefault();
      surface.dataset.friendDrop = `Drop it for ${friend()}`;
    });
  }
  for (const kind of ["dragleave", "drop"]) {
    surface.addEventListener(kind, (event) => {
      if (kind === "dragleave" && surface.contains(event.relatedTarget)) return;
      delete surface.dataset.friendDrop;
      if (kind === "drop" && canWrite() && event.dataTransfer?.files.length) {
        event.preventDefault();
        addFiles([...event.dataTransfer.files]);
      }
    });
  }
  searchToggle.addEventListener("click", toggleSearch);
  let typing = 0;
  searchField.addEventListener("input", () => {
    window.clearTimeout(typing);
    typing = window.setTimeout(search, 200);
  });
  searchPanel.addEventListener("submit", (event) => {
    event.preventDefault();
    window.clearTimeout(typing);
    search();
  });
  quietToggle.addEventListener("click", openQuiet);
  document.addEventListener("pointerdown", (event) => {
    if (!menu.hidden && !menu.contains(event.target) && !menuFrom?.contains(event.target)) closeMenu();
  });
  document.addEventListener("keydown", (event) => {
    if (event.key !== "Escape") return;
    if (!menu.hidden) closeMenu(true);
    else if (!searchPanel.hidden && !dialog.open && !viewer.open) toggleSearch();
  });
  menu.addEventListener("keydown", (event) => {
    const step = { ArrowDown: 1, ArrowUp: -1 }[event.key];
    if (!step) return;
    event.preventDefault();
    const items = [...menu.querySelectorAll("button")];
    const next = items.indexOf(document.activeElement) + step;
    items[(next + items.length) % items.length]?.focus();
  });
  list.addEventListener("scroll", () => closeMenu(), { passive: true });
  viewer.addEventListener("click", (event) => {
    if (event.target === viewer) viewer.close();
  });
  window.addEventListener("message", (event) => {
    takeFromFiles(event);
    const shown = event.data?.layout?.visible;
    if ((event.origin === "null" || event.origin === homeOrigin) && event.source === window.parent
      && event.data.type === "elastos:shell-layout" && typeof shown === "boolean") {
      const appears = shown && !shellVisible;
      shellVisible = shown;
      if (appears) look();
    }
  });
  document.addEventListener("visibilitychange", () => {
    if (visible()) look();
  });
  window.setInterval(() => {
    if (!visible()) return;
    lookAtChats();
    if (chat && [...details.values()].some((message) => message.state === "waiting")) look();
  }, LOOK_AGAIN_MS);
  follow(true);
}

start();
