/* Agent session nav, search, CRUD, project create.
   Bound from agent-harness.js. Tip: home-20260804bb
   Host session.agent persist only — UI ≠ authority (Principle 16).
   Wave 1: archive soft-hide, JSON export, body search (already). */

import "./words.js";
import {
  listProjects,
  createProject,
  shownTitle,
} from "./agent-state.js";
import {
  persistAgentWorkspaceSoon, captureActiveSessionState, restoreSessionState, serializeSessionForPersist,
} from "./agent-workspace.js";
import { closeHarnessPage } from "./agent-configure.js";
import { clearBackendReports, cancelModelTurn } from "./agent-live.js";
import {
  keepReplaced,
  renderActiveSession,
  renderFollowUpQueue,
  stopAgentStream,
  titleFromPrompt,
} from "./agent-stream.js";
import {
  syncAgentSendButton,
  composerInput as shelfComposerInput,
} from "./agent-shelf.js?v=download-progress-20261112";

/** @type {null | object} */
let ctx = null;
/** @type {null | Record<string, Function>} */
let host = null;

/** Session whose "…" menu is open; null when closed. */
let sessionActionsId = null;
/** When creating a project from a chat’s menu, file that chat into it. */
let pendingProjectAssignSessionId = null;

export function currentSessionActionsId() {
  return sessionActionsId;
}

export function bindAgentSessions(nextCtx, nextHost = {}) {
  ctx = nextCtx;
  host = nextHost;
}

export function relativeTime(ts) {
  if (!ts) {
    return "";
  }
  const delta = Date.now() - ts;
  if (delta < 60_000) {
    return "now";
  }
  if (delta < 3_600_000) {
    return `${Math.max(1, Math.round(delta / 60_000))}m`;
  }
  if (delta < 86_400_000) {
    return `${Math.max(1, Math.round(delta / 3_600_000))}h`;
  }
  return `${Math.max(1, Math.round(delta / 86_400_000))}d`;
}

export function touchSession(session) {
  if (session) {
    session.updatedAt = Date.now();
    session.mode = ctx.sessionMode;
  }
  persistAgentWorkspaceSoon();
}

export function exportActiveSessionMarkdown(sessionId = ctx.activeSessionId) {
  const session = ctx.sessions.find((s) => s.id === sessionId);
  if (!session) {
    return;
  }
  const lines = [`# ${session.title}`, "", say("assistant.mode_mode", { mode: session.mode || ctx.sessionMode }), ""];
  for (const msg of session.messages) {
    if (msg.role === "user") {
      lines.push(`## You`, "", msg.text, "");
    } else if (msg.role === "agent") {
      if (msg.thinking) {
        lines.push(`## Thinking`, "", msg.thinking, "");
      }
      lines.push(`## Agent`, "", msg.text, "");
    }
  }
  const blob = new Blob([lines.join("\n")], { type: "text/markdown;charset=utf-8" });
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = `${(session.title || "chat").replace(/[^\w\-]+/g, "_").slice(0, 48)}.md`;
  a.click();
  URL.revokeObjectURL(url);
}

export function exportActiveSessionJson(sessionId = ctx.activeSessionId) {
  captureActiveSessionState();
  const session = ctx.sessions.find((s) => s.id === sessionId);
  if (!session) {
    return;
  }
  const payload = {
    schema: "elastos.home.agent.session/v1",
    exportedAt: Date.now(),
    session: serializeSessionForPersist(session),
  };
  const blob = new Blob([JSON.stringify(payload, null, 2)], {
    type: "application/json;charset=utf-8",
  });
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = `${(session.title || "chat").replace(/[^\w\-]+/g, "_").slice(0, 48)}.json`;
  a.click();
  URL.revokeObjectURL(url);
}

export function sessionSearchOpen() {
  const root = document.querySelector("#agent-session-search");
  return Boolean(root) && !root.hidden;
}

export function renderSessionSearchResults(query = "") {
  const host = document.querySelector("#agent-session-search-results");
  if (!host) {
    return;
  }
  host.replaceChildren();
  const q = String(query || "").trim().toLowerCase();
  const matches = ctx.sessions.filter((session) => {
    if (session.archived && !q) {
      return false;
    }
    let needle = q;
    let tagOnly = null;
    if (q.startsWith("archived:")) {
      needle = q.slice("archived:".length).trim();
    } else if (q.startsWith("tag:")) {
      tagOnly = q.slice(4).trim().replace(/^#/, "");
      needle = tagOnly;
    } else if (q.startsWith("#") && !q.includes(" ")) {
      tagOnly = q.slice(1).trim();
      needle = tagOnly;
    }
    if (!needle) {
      return true;
    }
    const tags = Array.isArray(session.tags) ? session.tags : [];
    if (tagOnly) {
      return tags.some((t) => String(t).toLowerCase().includes(tagOnly));
    }
    if (tags.some((t) => String(t).toLowerCase().includes(needle))) {
      return true;
    }
    if (session.title.toLowerCase().includes(needle)) {
      return true;
    }
    return (session.messages || []).some((m) =>
      String(m.text || m.thinking || "").toLowerCase().includes(needle),
    );
  });
  if (!matches.length) {
    const empty = document.createElement("p");
    empty.className = "agent-session-search-empty";
    empty.textContent = q ? say("assistant.no_chats_match") : say("assistant.no_chats_yet");
    host.append(empty);
    return;
  }
  for (const session of matches) {
    const row = document.createElement("button");
    row.type = "button";
    row.className = `agent-session-search-row${
      session.id === ctx.activeSessionId ? " is-active" : ""
    }`;
    row.dataset.sessionId = session.id;
    row.setAttribute("role", "option");
    row.innerHTML =
      `<span class="agent-session-search-row-mark" aria-hidden="true"></span>` +
      `<span class="agent-session-search-row-title"></span>` +
      `<span class="agent-session-search-row-when"></span>`;
    row.querySelector(".agent-session-search-row-title").textContent = shownTitle(session.title);
    row.querySelector(".agent-session-search-row-when").textContent =
      session.archived ? say("assistant.archived") : session.group || "";
    host.append(row);
  }
}

export function openSessionSearch() {
  if (!ctx.active) {
    return;
  }
  const root = document.querySelector("#agent-session-search");
  const input = document.querySelector("#agent-session-search-input");
  if (!root) {
    return;
  }
  root.hidden = false;
  root.inert = false;
  root.setAttribute("aria-hidden", "false");
  renderSessionSearchResults(input?.value || "");
  window.requestAnimationFrame(() => {
    input?.focus({ preventScroll: true });
    input?.select?.();
  });
}

export function closeSessionSearch() {
  const root = document.querySelector("#agent-session-search");
  const input = document.querySelector("#agent-session-search-input");
  if (!root || root.hidden) {
    return;
  }
  root.hidden = true;
  root.inert = true;
  root.setAttribute("aria-hidden", "true");
  if (input) {
    input.value = "";
  }
}

export function appendSessionRow(host, session, { nested = false } = {}) {
  const row = document.createElement("div");
  row.className = `agent-harness-session${session.id === ctx.activeSessionId ? " is-active" : ""}${
    nested ? " agent-projects-session" : ""
  }${session.pinned ? " is-pinned" : ""}`;
  row.dataset.sessionId = session.id;

  const btn = document.createElement("button");
  btn.type = "button";
  btn.className = "agent-harness-session-btn";
  if (session.pinned) {
    const pinMark = document.createElement("span");
    pinMark.className = "agent-harness-session-pin";
    pinMark.setAttribute("aria-hidden", "true");
    pinMark.title = say("assistant.pinned");
    btn.append(pinMark);
  }
  const title = document.createElement("span");
  title.className = "agent-harness-session-title";
  title.textContent = shownTitle(session.title);
  btn.append(title);
  if ((session.mode || "chat") === "build") {
    const meta = document.createElement("span");
    meta.className = "agent-harness-session-meta";
    meta.textContent = say("assistant.build");
    btn.append(meta);
  }
  if (session.forkedFrom) {
    const forkMeta = document.createElement("span");
    forkMeta.className = "agent-harness-session-meta";
    forkMeta.textContent = say("assistant.fork");
    forkMeta.title = say("assistant.forked_from_another_chat");
    btn.append(forkMeta);
  }
  const tags = Array.isArray(session.tags) ? session.tags.filter(Boolean).slice(0, 3) : [];
  if (tags.length) {
    const tagMeta = document.createElement("span");
    tagMeta.className = "agent-harness-session-meta is-tags";
    tagMeta.textContent = tags.map((t) => `#${t}`).join(" ");
    tagMeta.title = tags.map((t) => `#${t}`).join(" · ");
    btn.append(tagMeta);
  }
  btn.title = [
    shownTitle(session.title),
    session.pinned ? say("assistant.pinned") : "",
    tags.length ? tags.map((t) => `#${t}`).join(" ") : "",
    relativeTime(session.updatedAt),
  ]
    .filter(Boolean)
    .join(" · ");

  const kebab = document.createElement("button");
  kebab.type = "button";
  kebab.className = "agent-harness-session-menu";
  kebab.dataset.sessionMenu = session.id;
  kebab.setAttribute("aria-label", say("assistant.chat_actions_for_title", { title: shownTitle(session.title) }));
  kebab.setAttribute("aria-haspopup", "menu");
  kebab.setAttribute("aria-expanded", "false");
  kebab.title = say("assistant.pin_add_to_project_fork");
  kebab.textContent = "···";

  row.append(btn, kebab);
  host.append(row);
}

export function renderProjectsNav() {
  const host = document.querySelector("[data-projects-list]");
  if (!host) {
    return;
  }
  host.replaceChildren();
  const projects = listProjects();
  for (const project of projects) {
    const wrap = document.createElement("div");
    wrap.className = "agent-projects-item";
    wrap.dataset.projectId = project.id;
    const head = document.createElement("div");
    head.className = "agent-projects-item-head";
    const toggle = document.createElement("button");
    toggle.type = "button";
    toggle.className = "agent-projects-toggle";
    toggle.dataset.projectToggle = project.id;
    toggle.setAttribute("aria-expanded", "true");
    toggle.textContent = project.title;
    const remove = document.createElement("button");
    remove.type = "button";
    remove.className = "agent-projects-remove";
    remove.dataset.projectRemove = project.id;
    remove.setAttribute("aria-label", say("assistant.remove_project_title", { title: project.title }));
    remove.title = say("assistant.remove_project_chats_stay_under_chats");
    remove.textContent = "×";
    head.append(toggle, remove);
    const nest = document.createElement("div");
    nest.className = "agent-projects-sessions";
    nest.dataset.projectSessions = project.id;
    const kids = ctx.sessions
      .filter((s) => s.projectId === project.id && !s.archived)
      .sort((a, b) => Number(Boolean(b.pinned)) - Number(Boolean(a.pinned)));
    if (!kids.length) {
      const none = document.createElement("p");
      none.className = "agent-projects-none";
      none.textContent = say("assistant.no_chats");
      nest.append(none);
    } else {
      for (const session of kids) {
        appendSessionRow(nest, session, { nested: true });
      }
    }
    wrap.append(head, nest);
    host.append(wrap);
  }
}

export function renderSessions() {
  const list = host.sessionListEl();
  if (!list) {
    return;
  }
  const archiveOpen = list.querySelector("[data-archived-chats]")?.open === true;
  list.replaceChildren();
  renderProjectsNav();
  // Another window can have removed the project of a chat.
  const projects = new Set(listProjects().map((project) => project.id));
  const ungrouped = ctx.sessions.filter((s) => !projects.has(s.projectId) && !s.archived);
  const pinned = ungrouped.filter((s) => s.pinned);
  const groups = [
    { id: "Pinned", items: pinned },
    { id: "Today", items: ungrouped.filter((s) => !s.pinned && s.group === "Today") },
    { id: "Earlier", items: ungrouped.filter((s) => !s.pinned && s.group === "Earlier") },
  ];
  if (ungrouped.length) {
    const chatsLabel = document.createElement("div");
    chatsLabel.className = "agent-harness-group-label";
    chatsLabel.textContent = say("assistant.chats");
    list.append(chatsLabel);
    for (const group of groups) {
      if (!group.items.length) {
        continue;
      }
      const label = document.createElement("div");
      label.className = "agent-harness-group-label agent-harness-group-label-sub";
      label.textContent = { Pinned: say("assistant.pinned"), Today: say("assistant.today"), Earlier: say("assistant.earlier") }[group.id];
      list.append(label);
      for (const session of group.items) {
        appendSessionRow(list, session);
      }
    }
  }
  const archived = ctx.sessions.filter((s) => s.archived);
  if (archived.length) {
    const group = document.createElement("details");
    group.dataset.archivedChats = "1";
    group.open = archiveOpen;
    const label = document.createElement("summary");
    label.className = "agent-harness-group-label";
    label.textContent = say("assistant.archived");
    group.append(label);
    for (const session of archived) {
      appendSessionRow(group, session);
    }
    list.append(group);
  }
}

/* Settings / Usage / workbench → agent-configure.js */
export function projectCreateEl() {
  return document.querySelector("[data-project-create]");
}

export function closeProjectCreate() {
  const form = projectCreateEl();
  const input = document.querySelector("[data-project-create-input]");
  if (form) {
    form.hidden = true;
  }
  if (input) {
    input.value = "";
  }
}

export function openProjectCreate() {
  const form = projectCreateEl();
  const input = document.querySelector("[data-project-create-input]");
  if (!form || !input) {
    return;
  }
  form.hidden = false;
  input.focus();
  input.select?.();
}

export function submitProjectCreate() {
  const input = document.querySelector("[data-project-create-input]");
  const title = String(input?.value || "").trim();
  if (!title) {
    closeProjectCreate();
    return false;
  }
  const project = createProject(title);
  closeProjectCreate();
  if (!project) {
    return false;
  }
  /* After add: file the chat that opened “New project…”, else the ctx.active
     ungrouped chat. */
  const pending = ctx.sessions.find((s) => s.id === pendingProjectAssignSessionId);
  pendingProjectAssignSessionId = null;
  if (pending) {
    pending.projectId = project.id;
  } else {
    const session = ctx.sessions.find((s) => s.id === ctx.activeSessionId);
    if (session && !session.projectId) {
      session.projectId = project.id;
    }
  }
  renderSessions();
  const item = document.querySelector(`.agent-projects-item[data-project-id="${project.id}"]`);
  const nest = item?.querySelector("[data-project-sessions]");
  const toggle = item?.querySelector("[data-project-toggle]");
  if (nest) {
    nest.hidden = false;
  }
  toggle?.setAttribute("aria-expanded", "true");
  item?.classList.add("is-just-created");
  item?.scrollIntoView?.({ block: "nearest" });
  window.setTimeout(() => item?.classList.remove("is-just-created"), 1200);
  persistAgentWorkspaceSoon();
  return true;
}

export function ensureSessionForPrompt(prompt) {
  /* Always continue the active chat. Previously we only returned `existing` when
     it was empty / still titled "New chat", so the 2nd user turn minted a fresh
     session and Live saw no history (felt like a brand-new chat every message). */
  if (ctx.activeSessionId) {
    const existing = ctx.sessions.find((s) => s.id === ctx.activeSessionId);
    if (existing) {
      keepReplaced(existing);
      if (existing.messages.length === 0 || existing.title === "New chat") {
        existing.title = titleFromPrompt(prompt);
      }
      return existing;
    }
  }
  const session = {
    id: `s-${Date.now()}`,
    title: titleFromPrompt(prompt),
    group: "Today",
    messages: [],
  };
  ctx.sessions = [session, ...ctx.sessions];
  ctx.activeSessionId = session.id;
  return session;
}

export function selectSession(sessionId) {
  if (!sessionId || !ctx.sessions.some((s) => s.id === sessionId)) {
    return;
  }
  captureActiveSessionState();
  stopAgentStream({ keepPartial: true, cancelRun: false });
  closeHarnessPage();
  ctx.activeSessionId = sessionId;
  restoreSessionState(ctx.sessions.find((s) => s.id === sessionId));
  host.syncTruthStrip?.();
  renderSessions();
  renderActiveSession();
  persistAgentWorkspaceSoon();
}

export function newChat() {
  captureActiveSessionState();
  clearBackendReports();
  const previous = ctx.sessions.find(session => session.id === ctx.activeSessionId);
  // A chat with waiting messages is not stuck: they stay in its own draft.
  const recoveryDraft = !ctx.followUpQueue.length && previous?.lastTurn && !previous.lastTurn.completedAt &&
    !["completed", "failed", "stopped"].includes(previous.lastTurn.state)
    ? structuredClone(previous.composerDraft || {text: "", parts: []}) : null;
  stopAgentStream({ keepPartial: true, cancelRun: false });
  closeHarnessPage();
  ctx.followUpQueue = [];
  try {
    renderFollowUpQueue();
  } catch {
    /* queue chrome is optional — never block starting a blank chat */
  }
  host.refreshHarnessDomCache?.();
  const blank = ctx.sessions.find(
    (s) => s.title === "New chat" && !s.archived && !s.lastTurn && !(s.messages && s.messages.length) &&
      !s.composerDraft?.text && !s.composerDraft?.parts?.length,
  );
  if (blank) {
    ctx.sessions = [blank, ...ctx.sessions.filter((s) => s.id !== blank.id)];
    ctx.activeSessionId = blank.id;
  } else {
    const session = {
      id: `s-${globalThis.crypto.randomUUID()}`,
      title: "New chat",
      group: "Today",
      mode: ctx.sessionMode === "build" ? "build" : "chat",
      messages: [],
    };
    ctx.sessions = [session, ...ctx.sessions];
    ctx.activeSessionId = session.id;
  }
  const current = ctx.sessions.find((s) => s.id === ctx.activeSessionId);
  if (recoveryDraft && current) current.composerDraft = recoveryDraft;
  restoreSessionState(current);
  host.syncTruthStrip?.();
  renderSessions();
  renderActiveSession();
  shelfComposerInput()?.focus({ preventScroll: true });
  syncAgentSendButton();
  persistAgentWorkspaceSoon();
}

/** Wave 7.02 — copy chat into a new session (host-persisted; no Capsule authority). */
export function forkSession(sessionId) {
  captureActiveSessionState();
  const source = ctx.sessions.find((s) => s.id === sessionId);
  if (!source) {
    return;
  }
  stopAgentStream({ keepPartial: true, cancelRun: false });
  const baseTitle = String(source.title || say("assistant.chat")).replace(/\s*\(fork\)\s*$/i, "");
  const forkBytes = new Uint8Array(3);
  globalThis.crypto.getRandomValues(forkBytes);
  const forkSuffix = Array.from(forkBytes, (byte) => byte.toString(16).padStart(2, "0")).join("");
  const forked = {
    ...serializeSessionForPersist(source),
    id: `s-${Date.now()}-${forkSuffix}`,
    title: say("assistant.base_title_fork", { baseTitle }),
    group: "Today",
    pinned: false,
    archived: false,
    projectId: source.projectId || null,
    mode: source.mode || "chat",
    forkedFrom: source.id,
    updatedAt: Date.now(),
    ...(source.lastTurn ? { lastTurn: { ...serializeSessionForPersist(source).lastTurn, attachmentAllowed: false } } : {}),
  };
  ctx.sessions = [forked, ...ctx.sessions];
  ctx.activeSessionId = forked.id;
  restoreSessionState(forked);
  host.syncTruthStrip?.();
  renderSessions();
  renderActiveSession();
  persistAgentWorkspaceSoon();
}

export function deleteSession(sessionId) {
  cancelModelTurn(ctx.sessions.find((s) => s.id === sessionId)?.lastTurn);
  globalThis.window?.dispatchEvent(new CustomEvent("assistant:session-deleted", { detail: { sessionId } }));
  ctx.sessions = ctx.sessions.filter((s) => s.id !== sessionId);
  if (ctx.activeSessionId === sessionId) {
    stopAgentStream({ keepPartial: true, cancelRun: false });
    ctx.activeSessionId = ctx.sessions[0]?.id || null;
    restoreSessionState(ctx.sessions.find((s) => s.id === ctx.activeSessionId));
    host.syncTruthStrip?.();
    renderActiveSession();
  }
  renderSessions();
  persistAgentWorkspaceSoon();
}

export function assignSessionProject(sessionId, projectId) {
  const session = ctx.sessions.find((s) => s.id === sessionId);
  if (!session) {
    return;
  }
  session.projectId = projectId || null;
  renderSessions();
  persistAgentWorkspaceSoon();
}

export function sessionActionsEl() {
  return document.getElementById("agent-session-actions");
}

export function sessionActionsOpen() {
  const menu = sessionActionsEl();
  return Boolean(menu && !menu.hidden);
}

export function closeSessionActions() {
  const menu = sessionActionsEl();
  if (menu) {
    menu.hidden = true;
    host.clearFloatingMenuStyle(menu);
  }
  for (const btn of document.querySelectorAll("[data-session-menu][aria-expanded='true']")) {
    btn.setAttribute("aria-expanded", "false");
  }
  sessionActionsId = null;
}

export function openSessionActions(sessionId, anchor) {
  const menu = sessionActionsEl();
  const list = menu?.querySelector("[data-session-actions-list]");
  const session = ctx.sessions.find((s) => s.id === sessionId);
  if (!menu || !list || !session || !anchor) {
    return;
  }
  host.closeModelMenu();
  sessionActionsId = sessionId;
  list.replaceChildren();

  const addAction = (label, action, { danger = false, disabled = false } = {}) => {
    const btn = document.createElement("button");
    btn.type = "button";
    btn.className = `agent-session-action${danger ? " is-danger" : ""}`;
    btn.role = "menuitem";
    btn.dataset.sessionAction = action;
    btn.textContent = label;
    btn.disabled = disabled;
    list.append(btn);
  };

  addAction(session.pinned ? say("assistant.unpin") : say("assistant.pin"), "pin");

  const projects = listProjects();
  if (session.projectId) {
    addAction(say("assistant.remove_from_project"), "ungroup");
  }
  if (!projects.length) {
    addAction(say("assistant.add_to_project"), "new-project");
  } else {
    const label = document.createElement("p");
    label.className = "agent-session-actions-label";
    label.textContent = session.projectId ? say("assistant.move_to_project") : say("assistant.add_to_project_2");
    list.append(label);
    for (const project of projects) {
      if (project.id === session.projectId) {
        continue;
      }
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = "agent-session-action";
      btn.role = "menuitem";
      btn.dataset.sessionProject = project.id;
      btn.textContent = project.title;
      list.append(btn);
    }
    const create = document.createElement("button");
    create.type = "button";
    create.className = "agent-session-action is-quiet";
    create.role = "menuitem";
    create.dataset.sessionAction = "new-project";
    create.textContent = say("assistant.new_project");
    list.append(create);
  }

  addAction(say("assistant.fork_chat"), "fork");
  addAction(session.archived ? say("assistant.unarchive") : say("assistant.archive"), "archive");
  addAction(say("assistant.export_markdown"), "export");
  addAction(say("assistant.export_json"), "export-json");
  addAction(say("assistant.delete"), "delete", { danger: true });

  for (const btn of document.querySelectorAll("[data-session-menu]")) {
    btn.setAttribute("aria-expanded", btn.dataset.sessionMenu === sessionId ? "true" : "false");
  }
  menu.hidden = false;
  host.positionFloatingMenu(menu, anchor, { minWidth: 200, maxWidth: 260, preferRight: true });
  menu.focus?.({ preventScroll: true });
}

/* The menu itself asks: this page cannot open a dialog. */
function askDeleteSession() {
  const menu = sessionActionsEl();
  const question = document.createElement("p");
  question.className = "agent-session-actions-question";
  question.setAttribute("role", "alert");
  question.textContent = say("assistant.delete_this_chat_this_cannot_be_undone");
  const [cancel, confirm] = [[say("assistant.cancel"), "delete-cancel"], [say("assistant.delete"), "delete-confirm"]].map(([label, action]) => {
    const btn = document.createElement("button");
    btn.type = "button";
    btn.className = "agent-session-action";
    btn.role = "menuitem";
    btn.dataset.sessionAction = action;
    btn.textContent = label;
    return btn;
  });
  confirm.classList.add("is-danger");
  // Cancel comes last, where the first press was: a second one deletes nothing.
  menu.querySelector("[data-session-actions-list]").replaceChildren(question, confirm, cancel);
  host.positionFloatingMenu(menu, document.querySelector("[data-session-menu][aria-expanded='true']"),
    { minWidth: 200, maxWidth: 260, preferRight: true });
  cancel.focus({ preventScroll: true });
}

export function runSessionAction(action) {
  const id = sessionActionsId;
  const session = ctx.sessions.find((s) => s.id === id);
  if (session && action === "delete") {
    askDeleteSession();
    return;
  }
  closeSessionActions();
  if (!session || !action) {
    return;
  }
  if (action === "pin") {
    session.pinned = !session.pinned;
    renderSessions();
    persistAgentWorkspaceSoon();
    return;
  }
  if (action === "ungroup") {
    assignSessionProject(id, null);
    return;
  }
  if (action === "new-project") {
    openProjectCreate();
    /* After create, submitProjectCreate already assigns the ctx.active chat if ungrouped.
       If this chat isn't ctx.active, assign once the project exists via a one-shot flag. */
    pendingProjectAssignSessionId = id;
    return;
  }
  if (action === "fork") {
    forkSession(id);
    return;
  }
  if (action === "archive") {
    session.archived = !session.archived;
    if (session.archived && ctx.activeSessionId === id) {
      captureActiveSessionState();
      stopAgentStream({ keepPartial: true, cancelRun: false });
      ctx.activeSessionId =
        ctx.sessions.find((s) => !s.archived && s.id !== id)?.id || null;
      restoreSessionState(ctx.sessions.find((s) => s.id === ctx.activeSessionId));
      host.syncTruthStrip?.();
      renderActiveSession();
    }
    renderSessions();
    persistAgentWorkspaceSoon();
    return;
  }
  if (action === "export") {
    exportActiveSessionMarkdown(id);
    return;
  }
  if (action === "export-json") {
    exportActiveSessionJson(id);
    return;
  }
  if (action === "delete-confirm") {
    deleteSession(id);
  }
}
