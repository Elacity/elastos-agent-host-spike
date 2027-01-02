// What of Chat is on screen: the list of chats, or one of them. A wide window
// shows the list beside the chat, a narrow one shows them one after the other.
// The page program (chat-room-ui) owns every conversation. This file only says
// which part the person looks at, and where Home may put its question.
(function () {
  const body = document.body;
  // A web guest has one room and no list.
  if (body.dataset.roomAccessMode !== "shell") return;
  const byId = (id) => document.getElementById(id);
  const list = byId("conversation-selector");
  const thread = document.querySelector(".chat-thread");
  const surface = document.querySelector(".conversation-surface");
  const start = byId("chat-start");
  const back = byId("conversation-back");
  const community = byId("community-status");
  const params = new URLSearchParams(window.location.search);
  const homeOrigin = params.get("home_origin") || "";
  const token = () => globalThis.elastosChatHomeToken?.()
    || new URLSearchParams(window.location.hash.replace(/^#/, "")).get("home_token") || "";
  const tellHome = (message) => {
    if (homeOrigin && window.top !== window && token()) {
      window.top.postMessage({ ...message, homeToken: token() }, homeOrigin);
    }
  };

  // The same width as the narrow layout in style.css.
  const narrow = () => window.matchMedia("(max-width: 760px)").matches;

  let last = "";

  function show(view, { focus = false } = {}) {
    body.dataset.chatView = view;
    start.hidden = view !== "list";
    syncList();
    place();
    if (!focus || !narrow()) return;
    if (view === "talk") back.focus();
    else ([...list.children].find((row) => row.dataset.conversationChoice === last) || list.querySelector("button"))?.focus();
  }

  // The page program draws the list anew whenever something in it changes. The
  // row that the keyboard was on is a new one then, and the keyboard goes along.
  const rowAt = (event) => event.target.closest?.("[data-conversation-choice]");
  let held = "";
  document.addEventListener("focusin", (event) => { held = rowAt(event)?.dataset.conversationChoice || ""; });
  // A press beside the row takes the keyboard from it, also where nothing else can have it.
  document.addEventListener("mousedown", (event) => { if (rowAt(event)?.dataset.conversationChoice !== held) held = ""; }, true);
  function keepPlace() {
    if (held && document.activeElement === body && document.hasFocus()) {
      [...list.children].find((row) => row.dataset.conversationChoice === held)?.focus({ preventScroll: true });
    }
  }
  // Chat may not have had the keyboard when the list was drawn.
  window.addEventListener("focus", keepPlace);
  // A press of the mouse that began on a row ends on the new one, and the browser makes no click of it. For a finger it
  // looks for the row when the finger is lifted, and clicks the new one itself.
  let pressed = null;
  document.addEventListener("pointerdown", (event) => { pressed = event.pointerType === "mouse" && event.button === 0 ? rowAt(event) : null; }, true);
  list.addEventListener("pointerup", (event) => {
    const row = rowAt(event);
    if (pressed && !pressed.isConnected && row?.dataset.conversationChoice === pressed.dataset.conversationChoice) row.click();
    pressed = null;
  });

  function syncList() {
    keepPlace();
    const open = list.querySelector(".conversation-choice.active");
    if (open) last = open.dataset.conversationChoice;
    // While only the list is there, a screen reader hears of no open chat.
    open?.setAttribute("aria-current", String(body.dataset.chatView !== "list"));
    // With somebody in the list there is nothing to explain any more.
    const people = Boolean(list.querySelector('[data-conversation-choice]:not([data-conversation-choice="shared"])'));
    const alone = community?.dataset.alone === "true";
    byId("chat-start-title").textContent = people ? say("chat-room.choose_a_chat") : alone ? community.textContent.replace(/\.$/, "") : say("chat-room.your_chats_will_be_here");
    start.dataset.people = String(people);
    for (const invites of [start.querySelector("p"), byId("chat-start-invite"), byId("chat-invite")]) invites.hidden = alone;
  }

  const invite = () => tellHome({ type: "home:open-target", target: "people", query: {} });

  list.addEventListener("click", (event) => {
    const row = rowAt(event);
    if (!row) return;
    // The page program still has this one open and up to date. It would clear
    // it and load everything again.
    if (row.classList.contains("active") && body.dataset.roomSessionActive === "true") event.stopPropagation();
    last = row.dataset.conversationChoice;
    show("talk", { focus: event.detail === 0 });
  }, { capture: true });
  // Another app or a saved address opens a conversation in this window.
  window.addEventListener("elastos-chat-open-conversation", () => show("talk"));
  back.addEventListener("click", (event) => show("list", { focus: event.detail === 0 }));
  byId("chat-invite").addEventListener("click", invite);
  byId("chat-start-invite").addEventListener("click", invite);
  new MutationObserver(syncList).observe(list, { childList: true });
  if (community) new MutationObserver(syncList).observe(community, { attributeFilter: ["data-alone"] });

  // Home asks here, in the room, how Community may show this person. Chat only
  // says which part of its window is free for that. Inbox's own page stands
  // there then, so Chat neither draws the question nor hears the answer.
  let asked = "";
  let covered = false;

  function place() {
    const open = body.dataset.communityPresence === "requested" && body.dataset.chatView === "talk";
    if (!open && !asked) return;
    const box = open ? (narrow() ? surface : thread).getBoundingClientRect() : null;
    const at = box && { left: Math.round(box.left), top: Math.round(box.top),
      width: Math.round(box.width), height: Math.round(box.height) };
    const next = at ? JSON.stringify(at) : "";
    if (next === asked) return;
    asked = next;
    tellHome({ type: "home:ask-in-window", question: "community", place: at });
  }

  // The part below the question takes no key. The list and the way back do.
  function cover(on) {
    covered = on;
    const part = narrow() ? surface : thread;
    for (const node of [surface, thread]) node.inert = on && node === part;
  }

  window.addEventListener("message", (event) => {
    if (event.origin !== "null" || event.source !== window.parent) return;
    const message = event.data;
    if (message?.type === "elastos:window-question" && message.question === "community") cover(message.shown === true);
  });
  new MutationObserver(place).observe(body, { attributes: true, attributeFilter: ["data-community-presence"] });
  new ResizeObserver(() => { if (covered) cover(true); place(); }).observe(thread);
  // "Join" asks again, also when the question is open already.
  byId("community-presence-request").addEventListener("click", () => { asked = ""; place(); });

  // The page program tells what is written and not sent, first when it has
  // started. Home remembers it for the time after this window, and gives this
  // one what an earlier window left. Until that is here, nothing replaces it.
  let written = [];
  let given = false;
  globalThis.elastosChatDrafts = (drafts) => {
    written = JSON.parse(drafts);
    tellHome({ type: "home:chat-drafts", drafts: given ? written : null });
  };
  window.addEventListener("message", (event) => {
    if (event.origin !== homeOrigin || event.source !== window.top || event.data?.type !== "home:chat-drafts") return;
    if (given || !Array.isArray(event.data.drafts)) return;
    given = true;
    window.dispatchEvent(new CustomEvent("elastos-chat-drafts", { detail: JSON.stringify(event.data.drafts) }));
    // Also what was written while Home answered.
    tellHome({ type: "home:chat-drafts", drafts: written });
  });

  show(params.get("conversation_id") ? "talk" : "list");
})();
