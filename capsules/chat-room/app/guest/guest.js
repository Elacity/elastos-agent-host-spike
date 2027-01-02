// The page for somebody who has the link to a conversation and no Home.
//
// They ask with a name, whoever has the Home lets them in, and then they read
// and write here. Home keeps the session in a cookie that this page cannot
// read. Everything that others wrote is put in as text, never as markup.

import "./words.js";
const ASK = "/api/browser/session/request";
const ROOM = "/api/apps/chat-room";
const REMEMBERED = "elastos.chat.guest-request";
const WRITTEN = "elastos.chat.guest-text";
const TRIED = "elastos.chat.guest-tried";
// Home names the session that it let this page into, and keeps each in a cookie of its
// own. The page names it in every call, also after a reload: so it speaks as nobody else,
// whoever else comes in from this browser. One that is opened anew names none: it is the
// guest whom somebody let in last.
const SESSION = "x-elastos-guest-session";
const MINE = "elastos.chat.guest-session";
// A page that is out belongs to no session until somebody lets it in again.
const NONE = "none";
const WAIT_MS = 3000;
const LOOK_MS = 2000;
const LONGEST_PAUSE_MS = 30000;
// After twelve hours of such pauses no session is left.
const GIVES_UP = 1440;
const FILE_MAX = 8 * 1024 * 1024;
const PICTURES = ["image/png", "image/jpeg", "image/webp", "image/gif"];
const PLAYED = { audio: /^audio\/[\w.+-]+$/, video: /^video\/[\w.+-]+$/ };

export const WORDS = {
  closed: say("chat-guest.this_link_is_not_open_ask_whoever_sent_it_to"),
  community: say("chat-guest.this_home_has_no_room_for_guests_ask_whoever"),
  locked: say("chat-guest.this_home_is_locked_try_again_later"),
  waiting: say("chat-guest.waiting_for_an_answer"),
  denied: say("chat-guest.they_did_not_let_you_in"),
  expired: say("chat-guest.nobody_answered_in_time_you_can_ask_again"),
  left: say("chat-guest.you_left_the_conversation"),
  over: say("chat-guest.you_are_no_longer_in_this_conversation_you"),
  silent: say("chat-guest.no_answer_from_the_home_this_page_keeps"),
  notKept: say("chat-guest.this_browser_does_not_keep_what_you_write"),
  notSent: say("chat-guest.your_message_was_not_sent_try_again"),
  notSure: say("chat-guest.your_message_could_not_be_confirmed_send_it"),
  fileNotSent: say("chat-guest.this_file_was_not_sent_try_again"),
  fileNotThere: say("chat-guest.this_file_could_not_be_fetched_try_again"),
  empty: say("chat-guest.empty_files_cant_be_sent"),
  large: say("chat-guest.choose_a_file_of_8_mb_or_less"),
};

/** "3.6 MB", in the same steps as Home counts. */
export function sizeWords(bytes) {
  const units = ["B", "KB", "MB"];
  let unit = 0;
  let size = bytes;
  while (size >= 999.95 && unit < units.length - 1) {
    size /= 1000;
    unit += 1;
  }
  return unit === 0 ? `${bytes} B` : `${size.toFixed(1)} ${units[unit]}`;
}

/** The runs of a text: plain words and web addresses. */
export function runs(text) {
  const found = [];
  let from = 0;
  for (const match of text.matchAll(/\bhttps?:\/\/[^\s<>"'。、，]+/gi)) {
    const address = match[0].replace(/[.,;:!?)\]}]+$/, "");
    let url;
    try {
      url = new URL(address);
    } catch {
      continue;
    }
    if (url.username || url.password) continue;
    if (match.index > from) found.push({ text: text.slice(from, match.index) });
    found.push({ text: address, link: url.href });
    from = match.index + address.length;
  }
  if (from < text.length) found.push({ text: text.slice(from) });
  return found;
}

/** What a refused call means for this person. */
export function meaning(status, body) {
  if (status === 409) return WORDS.community;
  if (status === 423) return WORDS.locked;
  if (status === 403 && /admitted host and caller/i.test(body)) return WORDS.closed;
  if (status === 403 || status === 429) return globalThis.say.again(body.trim()) || WORDS.closed;
  return WORDS.silent;
}

export function start({ document, fetch, storage, setTimer, urls = URL }) {
  const node = (id) => document.getElementById(id);
  const page = node("page");
  let latest = 0;
  let failures = 0;
  let sending = false;
  let asking = false;
  let leaving = false;
  // Counts how often the person came back to the question at the start. An answer to
  // something from before says nothing about now, whatever it is.
  let visits = 0;
  // Counts each Leave too: what was on its way then stays stopped, whatever Home says.
  let turns = 0;
  const now = (count) => {
    const mine = count();
    return () => mine === count();
  };
  const visit = () => now(() => visits);
  const turn = () => now(() => turns);
  // Words about something that the person did stay until they do the next thing.
  let about = "";
  // A message that the Home may have got already, and its name there.
  // The page says that it arrives once, so both outlive a reload.
  let unsure = null;
  // Names of messages that Home has confirmed.
  const arrived = new Set();
  const shown = new Set();

  const tell = (words) => { node("state").textContent = words; };
  const tellAbout = (words) => tell(about = words);
  const store = (name, value) => {
    try {
      if (value) storage.setItem(name, value); else storage.removeItem(name);
      return true;
    } catch { return false; /* A browser without storage asks again after a reload. */ }
  };
  const stored = (name) => {
    try { return storage.getItem(name) || ""; } catch { return ""; }
  };
  const mayHaveArrived = (tried) => {
    unsure = tried;
    store(TRIED, tried && JSON.stringify(tried));
  };
  let question = stored(REMEMBERED);
  const remember = (id) => store(REMEMBERED, question = id);
  const remembered = () => question;
  let session = stored(MINE);
  const belongTo = (name) => store(MINE, session = name);

  function show(step, words) {
    page.dataset.step = step;
    node("ask").hidden = step !== "ask";
    node("waiting").hidden = step !== "waiting";
    node("room").hidden = step !== "room";
    node("leave").hidden = step !== "room";
    tellAbout(words);
  }

  async function call(path, { method = "POST", json, bytes, headers = {}, as = session } = {}) {
    const options = { method, headers: { ...headers, [SESSION]: as }, credentials: "same-origin", cache: "no-store" };
    if (json !== undefined) {
      options.headers["content-type"] = "application/json";
      options.body = JSON.stringify(json);
    } else if (bytes !== undefined) {
      options.headers["content-type"] = "application/octet-stream";
      options.body = bytes;
    }
    const response = await fetch(path, options);
    if (!response.ok) {
      const error = new Error(await response.text().catch(() => ""));
      error.status = response.status;
      throw error;
    }
    return response;
  }

  const pause = (usual) => (failures ? Math.min(usual * 2 ** failures, LONGEST_PAUSE_MS) : usual);

  function askAgain(words) {
    visits += 1;
    turns += 1;
    asking = leaving = sending = false;
    belongTo(NONE);
    node("send").disabled = node("attach").disabled = false;
    node("file").value = node("people").textContent = "";
    remember("");
    latest = 0;
    shown.clear();
    node("messages").replaceChildren();
    show("ask", words);
    node("name").focus();
  }

  const isOut = (error) => error.status === 401 || error.status === 403;

  /** Home does not know this session any more. While Leave waits, its answer says why. */
  const over = () => { if (!leaving) askAgain(WORDS.over); };

  /** A yes lets somebody in, also when nobody waits for it any more. */
  function giveBack(as, tries = 1) {
    call(`${ROOM}/session/leave`, { as }).catch((error) => {
      const later = !error.status || error.status >= 500 || error.status === 423 || error.status === 429;
      if (later && tries < GIVES_UP) setTimer(() => giveBack(as, tries + 1), Math.min(LOOK_MS * 2 ** tries, LONGEST_PAUSE_MS));
    });
  }

  async function waitForAnswer(id) {
    const still = visit();
    if (page.dataset.step !== "waiting" || remembered() !== id) return;
    try {
      const response = await call(`${ASK}/${encodeURIComponent(id)}`, { method: "GET" });
      const answer = await response.json();
      const named = response.headers.get(SESSION);
      if (!still()) {
        if (named) giveBack(named);
        return;
      }
      failures = 0;
      if (answer.status === "approved") {
        remember("");
        belongTo(named || "");
        show("room", say("chat-guest.you_are_in"));
        look();
        return;
      }
      if (answer.status === "denied") return askAgain(WORDS.denied);
      if (answer.status !== "pending") return askAgain(WORDS.expired);
      tell(WORDS.waiting);
    } catch (error) {
      if (!still()) return;
      if (error.status === 404) return askAgain(WORDS.expired);
      if (error.status) return askAgain(meaning(error.status, error.message));
      failures += 1;
      tell(WORDS.silent);
    }
    setTimer(() => waitForAnswer(id), pause(WAIT_MS));
  }

  async function ask(event) {
    event.preventDefault();
    const name = node("name").value.trim();
    if (!name || asking) return;
    asking = true;
    const still = visit();
    tell(say("chat-guest.asking"));
    try {
      const json = { display_name: name, device_label: "Browser", capabilities: ["room.access"] };
      // Whoever asks is nobody yet, also after a reload, whoever else is in from this browser.
      belongTo(NONE);
      const asked = await (await call(ASK, { json })).json();
      if (!still()) return;
      remember(asked.request_id);
      show("waiting", WORDS.waiting);
      waitForAnswer(asked.request_id);
    } catch (error) {
      if (still()) tell(error.status ? meaning(error.status, error.message) : WORDS.silent);
    } finally {
      if (still()) asking = false;
    }
  }

  function line(tag, words, name) {
    const made = document.createElement(tag);
    if (name) made.className = name;
    made.textContent = words;
    return made;
  }

  function file(attachment) {
    const still = visit();
    const row = document.createElement("div");
    row.append(line("p", `${attachment.file_name} · ${sizeWords(attachment.size_bytes)}`));
    const get = async (counts) => {
      const path = `${ROOM}/attachments/${encodeURIComponent(attachment.attachment_id)}`;
      const bytes = await (await call(path, { method: "GET" })).blob();
      return counts() ? urls.createObjectURL(bytes) : "";
    };
    if (PICTURES.includes(attachment.mime_type)) {
      const picture = document.createElement("img");
      picture.alt = attachment.file_name;
      // One that did not come is asked for again, each time after a longer pause.
      const show = (tries) => get(still).then((address) => { if (address) { picture.src = address; row.append(picture); } })
        .catch(() => { if (still() && tries < 6) setTimer(() => { if (still()) show(tries + 1); }, LOOK_MS * 2 ** tries); });
      show(1);
    }
    const [kind] = Object.entries(PLAYED).find(([, types]) => types.test(attachment.mime_type)) || [];
    if (kind) {
      const play = line("button", say("chat-guest.play"));
      play.type = "button";
      play.addEventListener("click", async () => {
        const wanted = turn();
        try {
          const address = await get(wanted);
          if (!address) return;
          const player = document.createElement(kind);
          player.controls = true;
          player.src = address;
          play.replaceWith(player);
          player.play?.()?.catch?.(() => {});
        } catch {
          if (wanted()) tellAbout(WORDS.fileNotThere);
        }
      });
      row.append(play);
    }
    const save = line("button", say("chat-guest.save"));
    save.type = "button";
    save.addEventListener("click", async () => {
      const wanted = turn();
      try {
        const address = await get(wanted);
        if (!address) return;
        const link = document.createElement("a");
        link.href = address;
        link.download = attachment.file_name;
        link.click();
        setTimer(() => urls.revokeObjectURL(link.href), 60000);
      } catch {
        if (wanted()) tellAbout(WORDS.fileNotThere);
      }
    });
    row.append(save);
    return row;
  }

  function message(object) {
    const item = document.createElement("li");
    const at = new Date(object.created_at * 1000);
    const time = at.toLocaleString(elastosWords.locale(), { dateStyle: "medium", timeStyle: "short" });
    if (object.kind === "system") {
      item.className = "told";
      item.textContent = `${object.sender} ${object.body || ""}`;
      return item;
    }
    if (object.from_current_session) item.className = "own";
    const who = object.from_current_session ? say("chat-guest.you") : object.sender;
    item.append(line("p", `${who} · ${time}`, "about"));
    if (object.attachment) {
      item.append(file(object.attachment));
      return item;
    }
    const words = document.createElement("p");
    for (const run of runs(object.body || object.emoji || object.link?.url || "")) {
      if (!run.link) {
        words.append(run.text);
        continue;
      }
      const link = line("a", run.text);
      link.href = run.link;
      link.target = "_blank";
      link.rel = "noopener noreferrer";
      words.append(link);
    }
    item.append(words);
    return item;
  }

  function put(objects) {
    const list = node("messages");
    const atEnd = list.scrollHeight - list.clientHeight - list.scrollTop < 48;
    let own = false;
    for (const object of objects) {
      if (shown.has(object.seq)) continue;
      shown.add(object.seq);
      own ||= object.from_current_session;
      // A send can be confirmed before the poll containing its predecessors.
      const item = message(object);
      item.dataset.seq = String(object.seq);
      let at = list.children.length;
      while (at && Number(list.children[at - 1].dataset.seq) > object.seq) at--;
      if (at === list.children.length) list.append(item);
      else list.insertBefore(item, list.children[at]);
    }
    if (atEnd || own) list.scrollTop = list.scrollHeight;
  }

  async function look() {
    if (page.dataset.step !== "room" && page.dataset.step !== "opening") return;
    const still = visit();
    try {
      const response = await call(`${ROOM}/poll`, { json: { since: latest } });
      const poll = await response.json();
      if (!still()) return;
      if (!session) belongTo(response.headers.get(SESSION) || "");
      failures = 0;
      if (page.dataset.step === "opening") show("room", "");
      put(poll.objects || []);
      latest = Math.max(latest, poll.latest_seq || 0);
      const names = (poll.participants || []).map((person) => person.display_name);
      node("people").textContent = names.length ? say("chat-guest.here_names", { names: names.join(", ") }) : "";
      tell(about);
    } catch (error) {
      if (!still()) return;
      if (page.dataset.step === "opening") return begin(error);
      if (!isOut(error)) {
        failures += 1;
        tell(error.status === 423 ? WORDS.locked : WORDS.silent);
      } else if (!leaving) return over();
    }
    setTimer(() => { if (still()) return look(); }, pause(LOOK_MS));
  }

  /** Nobody let this browser in yet: go on with an open question, or ask. */
  function begin(error) {
    if (isOut(error)) belongTo(NONE);
    const id = remembered();
    if (id) {
      show("waiting", WORDS.waiting);
      return waitForAnswer(id);
    }
    if (error.status === 409) return show("closed", WORDS.community);
    if (error.status === 423) return show("closed", WORDS.locked);
    show("ask", error.status ? "" : WORDS.silent);
  }

  async function send(event) {
    event.preventDefault();
    const text = node("text").value.trim();
    if (!text || sending) return;
    sending = true;
    node("send").disabled = true;
    // The same words that may have arrived go under the same name, so they
    // cannot arrive twice.
    const again = unsure?.text === text;
    const id = again ? unsure.id : `guest:${crypto.randomUUID()}`;
    mayHaveArrived({ text, id });
    const still = visit();
    try {
      const json = { request_id: id, body: text };
      const sent = await (await call(`${ROOM}/objects/send`, { json })).json();
      arrived.add(id);
      // Whoever wrote the same words anew has not sent those.
      if (unsure?.id === id) {
        mayHaveArrived(null);
        if (node("text").value.trim() === text) {
          node("text").value = "";
          store(WRITTEN, "");
        }
      }
      if (!still()) return;
      put([sent]);
      tellAbout("");
    } catch (error) {
      if (!still()) return;
      // The first try was confirmed while this one was under way.
      if (arrived.has(id)) return tellAbout("");
      if (isOut(error)) return over();
      // A no to this try says nothing about the one before it.
      if (again || !error.status || error.status >= 500) return tellAbout(WORDS.notSure);
      mayHaveArrived(null);
      tellAbout(error.status === 400 || error.status === 429 ? globalThis.say.again(error.message) : WORDS.notSent);
    } finally {
      if (still()) {
        sending = false;
        node("send").disabled = false;
      }
    }
  }

  async function attach() {
    const chosen = node("file").files?.[0];
    if (!chosen) return;
    if (chosen.size === 0) return tellAbout(WORDS.empty);
    if (chosen.size > FILE_MAX) return tellAbout(WORDS.large);
    node("attach").disabled = true;
    const still = visit();
    const wanted = turn();
    try {
      const json = { file_name: chosen.name, mime_type: chosen.type, size_bytes: chosen.size };
      const begun = await (await call(`${ROOM}/upload/start`, { json })).json();
      const path = `${ROOM}/upload/${encodeURIComponent(begun.upload_id)}`;
      const part = begun.chunk_size_bytes || 256 * 1024;
      for (let from = 0; from < chosen.size; from += part) {
        if (!wanted()) return;
        tellAbout(say("chat-guest.sending_name_round", { name: chosen.name, round: Math.round((from / chosen.size) * 100) }));
        const bytes = await chosen.slice(from, from + part).arrayBuffer();
        if (!wanted()) return;
        await call(`${path}/chunk`, { bytes, headers: { "x-elastos-upload-offset": String(from) } });
      }
      if (!wanted()) return;
      const sent = await (await call(`${path}/finish`)).json();
      if (!still()) return;
      put([sent]);
      tellAbout("");
    } catch (error) {
      if (!still()) return;
      if (isOut(error)) return over();
      tellAbout(WORDS.fileNotSent);
    } finally {
      if (still()) {
        node("attach").disabled = false;
        node("file").value = "";
      }
    }
  }

  async function leave() {
    if (leaving) return;
    const still = visit();
    const cut = node("attach").disabled;
    leaving = true;
    turns += 1;
    try {
      await call(`${ROOM}/session/leave`);
      if (still()) askAgain(WORDS.left);
    } catch (error) {
      if (!still()) return;
      // Only Home ends the session, and only its yes says that they left. Without it this
      // page is still let in, and the next look tells how things are.
      leaving = false;
      if (isOut(error)) return over();
      if (cut) tellAbout(WORDS.fileNotSent);
      else tell(meaning(error.status, error.message));
    }
  }

  node("ask").addEventListener("submit", ask);
  node("write").addEventListener("submit", send);
  node("text").addEventListener("keydown", (event) => {
    const plain = !event.shiftKey && !event.altKey && !event.ctrlKey && !event.metaKey;
    if (event.key === "Enter" && plain && !event.isComposing && event.keyCode !== 229
      && !(globalThis.matchMedia?.("(pointer: coarse)").matches)) send(event);
  });
  node("text").addEventListener("input", () => {
    const text = node("text").value;
    // Whoever writes something else has given up that try.
    if (unsure && unsure.text !== text.trim()) mayHaveArrived(null);
    if (!store(WRITTEN, text) && text.trim()) tellAbout(WORDS.notKept);
    else if (about === WORDS.notKept) tellAbout("");
  });
  node("text").value = stored(WRITTEN);
  try { unsure = JSON.parse(stored(TRIED) || "null"); } catch { /* Then it is another message. */ }
  node("attach").addEventListener("click", () => node("file").click());
  node("file").addEventListener("change", attach);
  node("leave").addEventListener("click", leave);
  node("start-over").addEventListener("click", () => askAgain(""));
  return look();
}

/** The page in its browser, also in one that lets it keep nothing. */
export function open(browser) {
  let storage;
  try { storage = browser.sessionStorage; } catch { /* Then it asks again after a reload. */ }
  return start({
    document: browser.document,
    fetch: browser.fetch.bind(browser),
    storage,
    setTimer: (act, ms) => browser.setTimeout(act, ms),
  });
}

if (typeof document !== "undefined") open(globalThis);
