/* Looks for words in the person's chats. Home's Search has no way to a
 * message; it opens Chat with the words, and Chat asks Home for its own
 * messages here, with its own launch token. */

import "./words.js";
const FIND_URL = "/api/apps/chat-room/find";
const TYPING_MS = 150;
/* A conversation that was opened draws its messages within this time. */
const SHOW_MS = 10_000;
const MARKED_MS = 2_500;

const MARKS = /[̀-゙゚ͯ]/g;
const plain = (text) => String(text ?? "").normalize("NFD").replace(MARKS, "").toLowerCase();

/** A text in parts, so that the words can be marked. */
export function markedParts(text, query) {
  const letters = [...String(text ?? "")];
  let line = "";
  const starts = letters.map((letter) => {
    const start = line.length;
    line += plain(letter);
    return start;
  });
  const whole = plain(query).trim();
  const words = whole && line.includes(whole)
    ? [whole] : plain(query).split(/[^\p{L}\p{N}]+/u).filter(Boolean);
  const on = letters.map(() => false);
  for (const word of words) {
    for (let at = line.indexOf(word); at >= 0; at = line.indexOf(word, at + word.length)) {
      starts.forEach((start, index) => {
        if (start >= at && start < at + word.length) on[index] = true;
      });
    }
  }
  const parts = [];
  letters.forEach((letter, index) => {
    const last = parts.at(-1);
    if (last && last.fits === on[index]) last.text += letter;
    else parts.push({ text: letter, fits: on[index] });
  });
  return parts;
}

/** "14:05" today, else the day. */
export function whenText(seconds, now = new Date(), language = undefined) {
  const at = new Date(Number(seconds) * 1000);
  if (Number.isNaN(at.getTime()) || Number(seconds) <= 0) return "";
  if (at.toDateString() === now.toDateString()) {
    return new Intl.DateTimeFormat(language, { hour: "2-digit", minute: "2-digit" }).format(at);
  }
  const year = at.getFullYear() === now.getFullYear() ? {} : { year: "numeric" };
  return new Intl.DateTimeFormat(language, { day: "numeric", month: "short", ...year }).format(at);
}

export function bindChatFind({ document, window, fetch, homeToken }) {
  const panel = document.getElementById("chat-find");
  const open = document.getElementById("chat-find-open");
  const input = document.getElementById("chat-find-input");
  const close = document.getElementById("chat-find-close");
  const list = document.getElementById("chat-find-results");
  const note = document.getElementById("chat-find-note");
  const messages = document.getElementById("message-list");
  if (!panel || !open || !input || !close || !list || !note) return null;
  let asking = null;
  let typing = 0;
  let community = true;
  let watching = null;

  function show(words) {
    panel.hidden = false;
    open.setAttribute("aria-expanded", "true");
    if (typeof words === "string") {
      input.value = words;
      forget();
    }
    input.focus({ preventScroll: true });
    ask();
  }

  function stop() {
    window.clearTimeout(typing);
    asking?.abort();
    asking = null;
  }

  /** Other words: what is asked and what is listed belong to the ones before. */
  function forget() {
    stop();
    list.replaceChildren();
    announce(input.value.trim() ? say("chat-room.looking_in_your_chats") : "");
  }

  function hide({ focus = true } = {}) {
    stop();
    panel.hidden = true;
    open.setAttribute("aria-expanded", "false");
    if (focus) open.focus({ preventScroll: true });
  }

  function announce(text) {
    note.textContent = text;
    note.hidden = !text;
  }

  async function ask() {
    stop();
    const words = input.value.trim();
    if (!words) return;
    const question = new AbortController();
    asking = question;
    if (!list.childElementCount) announce(say("chat-room.looking_in_your_chats"));
    try {
      const response = await fetch(FIND_URL, {
        method: "POST",
        signal: question.signal,
        headers: { "content-type": "application/json", "x-elastos-home-token": homeToken() },
        body: JSON.stringify({ text: words }),
      });
      if (!response.ok) throw new Error(`chat find failed: ${response.status}`);
      const answer = await response.json();
      if (asking !== question) return;
      asking = null;
      community = answer.community !== false;
      draw(words, Array.isArray(answer.messages) ? answer.messages : [], Number(answer.found) || 0);
    } catch (error) {
      if (asking !== question || error?.name === "AbortError") return;
      asking = null;
      list.replaceChildren();
      announce(say("chat-room.chat_could_not_look_for_this_now_try_again"));
    }
  }

  function draw(words, found, all) {
    list.replaceChildren(...found.map((message) => {
      const row = document.createElement("li");
      const button = document.createElement("button");
      button.type = "button";
      button.className = "secondary chat-find-row";
      const head = document.createElement("span");
      head.className = "chat-find-head";
      const chat = document.createElement("span");
      chat.className = "chat-find-chat";
      chat.textContent = message.chat;
      const at = document.createElement("span");
      at.className = "chat-find-at";
      at.textContent = whenText(message.at);
      head.append(chat, at);
      const text = document.createElement("span");
      text.className = "chat-find-text";
      const from = message.mine ? say("chat-room.you") : message.from !== message.chat ? message.from : "";
      if (from) text.append(`${from}: `);
      for (const part of markedParts(message.text, words)) {
        const piece = document.createElement(part.fits ? "mark" : "span");
        piece.textContent = part.text;
        text.append(piece);
      }
      button.append(head, text);
      button.addEventListener("click", () => openMessage(message));
      row.append(button);
      return row;
    }));
    announce(found.length === 0 ? say("chat-room.no_message_has_words", { words })
      : all > found.length ? say("chat-room.the_newest_count_of_all_more_words_find_fewer", { count: found.length, all }) : "");
  }

  function openMessage(message) {
    hide({ focus: false });
    if (message.conversation_id) {
      window.dispatchEvent(new window.CustomEvent("elastos-chat-open-conversation", {
        detail: message.conversation_id,
      }));
    } else {
      document.querySelector('#conversation-selector [data-conversation-choice="shared"]')?.click();
    }
    showMessage(message);
  }

  /* Bring the message into view once its conversation is drawn. Chat keeps a
     long one without its oldest messages, and then nothing moves. It is known by
     its id: other messages may have the same words. */
  function showMessage(message) {
    watching?.disconnect();
    if (!messages || typeof window.MutationObserver !== "function") return;
    const name = message.conversation_id ? "data-direct-message-id" : "data-seq";
    const wanted = `[${name}="${window.CSS.escape(message.id)}"]`;
    let shown = null;
    // Chat draws the list again when something comes in: mark it again too.
    const look = () => {
      const item = messages.querySelector(wanted);
      if (!item || item === shown) return;
      if (!shown) {
        window.clearTimeout(ending);
        ending = window.setTimeout(end, MARKED_MS);
      }
      shown = item;
      item.scrollIntoView({ block: "center" });
      item.classList.add("chat-find-shown");
    };
    const watch = new window.MutationObserver(look);
    const end = () => {
      watch.disconnect();
      shown?.classList.remove("chat-find-shown");
    };
    let ending = window.setTimeout(end, SHOW_MS);
    watching = watch;
    watch.observe(messages, { childList: true, subtree: true });
    look();
  }

  open.addEventListener("click", () => (panel.hidden ? show() : hide()));
  close.addEventListener("click", () => hide());
  input.addEventListener("input", () => {
    forget();
    typing = window.setTimeout(ask, TYPING_MS);
  });
  panel.addEventListener("keydown", (event) => {
    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      hide();
    } else if (event.key === "Enter" && event.target === input && !event.isComposing) {
      event.preventDefault();
      list.querySelector("button")?.click();
    }
  });
  window.addEventListener("elastos-chat-find", (event) => show(String(event.detail || "")));
  // Community opens a moment after the window. Then its messages count too.
  const state = document.getElementById("community-status");
  if (state && typeof window.MutationObserver === "function") {
    new window.MutationObserver(() => {
      if (!community && !panel.hidden) ask();
    }).observe(state, { attributes: true, attributeFilter: ["data-state"] });
  }
  open.hidden = false;
  return { show, hide };
}

if (typeof window !== "undefined" && typeof document !== "undefined") {
  const token = () => globalThis.elastosChatHomeToken?.()
    || new URLSearchParams(window.location.hash.replace(/^#/, "")).get("home_token") || "";
  if (token()) {
    const find = bindChatFind({ document, window, fetch: window.fetch.bind(window), homeToken: token });
    const words = new URLSearchParams(window.location.search).get("find");
    if (find && words) find.show(words);
  }
}
