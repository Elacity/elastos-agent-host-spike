import "./words.js";
import { migrateLegacyWorkspaces, mergeWorkspaceDocuments, workspaceChanges, workspaceParts } from "./workspace-transition.js";
import { formatBytes, formatBytesOf } from "./byte-format.js?v=download-progress-20261112";
/* Host seam for the Home Agent capsule.

   The harness was written inside Home GUI and imported a handful of shell
   symbols. It now runs in its own capsule frame, so this module provides those
   symbols at the capsule boundary — nothing in the harness itself changes.

   Ownership: Home GUI keeps the Shelf morph, the room's place and the breathe.
   This capsule owns the composer, the conversation and the workspace. Anything
   that needs Home is asked for by message; anything that needs Runtime goes
   through the launch token like every other capsule. */

let homeToken = (() => {
  const params = new URLSearchParams(window.location.hash.replace(/^#/, ""));
  return params.get("home_token") || "";
})();

const homeTokenListeners = new Set();
export function onHomeTokenChanged(callback) { homeTokenListeners.add(callback); }
export function setHomeGuiLaunchToken(token) {
  homeToken = token;
  for (const callback of homeTokenListeners) callback(token);
}

/* ---- shell-core ------------------------------------------------------------ */

export function getHomeGuiLaunchToken() {
  return homeToken;
}

export async function fetchJson(url, init) {
  const response = await fetch(url, {
    ...init,
    headers: {
      "content-type": "application/json",
      ...(homeToken ? { "x-elastos-home-token": homeToken } : {}),
      ...(init && init.headers ? init.headers : {}),
    },
  });
  if (!response.ok) {
    const detail = await response.text().catch(() => "");
    const error = new Error(
      say.english("assistant.request_failed_status_status_text_value", { status: response.status, statusText: response.statusText, value: detail ? ` ${detail}` : "" }),
    );
    error.status = response.status;
    throw error;
  }
  if (response.status === 204) {
    return null;
  }
  return response.json();
}

/* The harness reads Home's summary only to list Desktop objects for the
   attach menu. A capsule does not see Home's desktop; until a typed Library
   operation exists the list is empty, and the menu does not speak of it. */
export const shellState = { currentSummary: null, restoringSession: false };

export function desktopObjects() {
  return [];
}

/* ---- shell-stages ----------------------------------------------------------
   Home owns Spaces. Inside this frame the Agent Space is always the active
   stage; leaving it means asking Home to close the Shelf. */

const AGENT_STAGE = "agent";
const DESKTOP_STAGE = "desktop";

export function agentStageId() {
  return AGENT_STAGE;
}

export function desktopStageId() {
  return DESKTOP_STAGE;
}

export function getActiveStageId() {
  return AGENT_STAGE;
}

export function isAgentSpace(stageId) {
  return stageId === AGENT_STAGE;
}

export function setActiveStage(stageId) {
  if (stageId === DESKTOP_STAGE) {
    postToHome({ type: "home-agent:close" });
  }
}

export function syncSpacePager() {}

/* ---- shell-windows: workspace persistence seam ----------------------------
   The workspace is a Runtime object: /api/apps/home-agent/workspace, bound to
   this capsule's launch token, principal-root protected, revisioned. The
   capsule owns the document's shape; the Runtime owns where it lives, who may
   read it and how large it may be. */

const WORKSPACE_URL = "/api/apps/assistant/workspace-v2";
const WORKSPACE_SCHEMA = "elastos.assistant.workspace/v2";
const PERSIST_DEBOUNCE_MS = 400;
/* A save that hangs would hold back every later one. */
const WORKSPACE_PATIENCE_MS = 2 * 60 * 1000;
/* All chats are one saved document. The Runtime refuses one above this size. */
const WORKSPACE_MAX_BYTES = 8 * 1024 * 1024;
const WORKSPACE_WARN_BYTES = 6 * 1024 * 1024;
/* From this length on a save names what stayed instead of sending every chat
   again: a phone may pay for each byte. */
const CHANGES_ONLY_FROM = 64 * 1024;

let snapshotFn = null;
let persistTimer = 0;
let persistInFlight = null;
let persistDirty = false;
let workspaceRevision = null;
let lastSnapshot = null;
/* The document as Home has it, in the words it was sent or read in. */
let savedDocument = "";
/* The same, chat by chat. null when Home may have other words. */
let savedParts = null;
let migrationRevision = null;
let applySnapshotFn = null;
let canApplySnapshot = () => true;
let mergeDeferred = false;
export function bindWorkspaceMergeGuard(fn) { canApplySnapshot = fn; }
let persistError = null;
let conflictNotice = null;
let roomNotice = null;
window.addEventListener("beforeunload", event => {
  if (persistDirty || persistInFlight || persistError) {
    event.preventDefault(); event.returnValue = "";
  }
});
export function bindWorkspaceApply(fn) { applySnapshotFn = fn; }
export function workspaceSaveError() { return persistError; }
function reportSave(error) {
  persistError = error;
  const notice = [conflictNotice, roomNotice].filter(Boolean).join(" ") || null;
  window.dispatchEvent(new CustomEvent("assistant:workspace-save", {detail: {error: error || notice}}));
}

/* Counted as the Runtime keeps it: indented, inside its own record. */
const savedSize = (document) => new Blob([JSON.stringify({ document }, null, 2)]).size;

/** What frees room, with the largest chats by name. */
function roomAdvice(snap) {
  const largest = (Array.isArray(snap.sessions) ? snap.sessions : [])
    .map((session) => ({ title: [...String(session?.title || say("assistant.chat"))].slice(0, 40).join(""), size: savedSize(session) }))
    .sort((a, b) => b.size - a.size)
    .slice(0, 3)
    .map(({ title, size }) => `\u201c${title}\u201d (${formatBytes(size)})`);
  return (largest.length ? say("assistant.delete_a_chat_you_no_longer_need_export_keeps", { largest: largest.join(", ") }) : say("assistant.delete_a_chat_you_no_longer_need_export_keeps_2"));
}

export function bindAgentWorkspaceSnapshot(getSnapshot) {
  snapshotFn = typeof getSnapshot === "function" ? getSnapshot : null;
}

/** GET the saved workspace; null when the Runtime has none or is unreachable. */
export async function loadAgentWorkspace() {
  const saved = await fetchJson(WORKSPACE_URL, { method: "GET", signal: AbortSignal.timeout(WORKSPACE_PATIENCE_MS) });
  if (!saved || saved.schema !== WORKSPACE_SCHEMA || !Number.isInteger(saved.revision)) {
    throw new Error(say.english("assistant.unsupported_workspace_response"));
  }
  workspaceRevision = Number.isInteger(saved.revision) ? saved.revision : 0;
  migrationRevision = saved.migration_revision ?? null;
  const document = saved.legacy ? migrateLegacyWorkspaces(saved.legacy) : saved.document;
  lastSnapshot = document && Object.keys(document).length ? structuredClone(document) : null;
  savedDocument = saved.legacy ? "" : JSON.stringify(document);
  savedParts = saved.legacy || !document ? null : workspaceParts(document);
  return lastSnapshot;
}

export function scheduleAgentWorkspacePersist() {
  persistDirty = true;
  window.clearTimeout(persistTimer);
  persistTimer = window.setTimeout(() => {
    persistTimer = 0;
    void persistAgentWorkspaceNow();
  }, PERSIST_DEBOUNCE_MS);
}

export async function persistAgentWorkspaceNow() {
  if (persistInFlight) {
    return persistInFlight;
  }
  if (workspaceRevision === null) {
    /* Never write before the saved workspace was read: a blind PUT would
       race the load and the Runtime would refuse it (revision) anyway. */
    return null;
  }
  if (mergeDeferred && !canApplySnapshot()) return null;
  let snap;
  try {
    snap = snapshotFn?.();
  } catch {
    return null; /* snapshot mid-mutation; the next change reschedules */
  }
  if (!snap || typeof snap !== "object") {
    return null;
  }
  const document = JSON.stringify(snap);
  snap = JSON.parse(document);
  persistDirty = false;
  /* All chats are one document. Home does not write it again when it is the
     same, as after Assistant was only opened. */
  if (document === savedDocument && workspaceRevision > 0 && !migrationRevision && !persistError) {
    return true;
  }
  persistInFlight = (async () => {
    try {
      const sentRevision = workspaceRevision;
      const put = (body) => fetchJson(`${WORKSPACE_URL}?answer=revision`, {
        method: "PUT", signal: AbortSignal.timeout(WORKSPACE_PATIENCE_MS),
        body: JSON.stringify({ schema: WORKSPACE_SCHEMA, if_revision: workspaceRevision, ...body, ...(migrationRevision ? {migration_revision: migrationRevision} : {}) }),
      });
      const parts = workspaceParts(snap);
      const short = document.length >= CHANGES_ONLY_FROM && savedParts && workspaceRevision > 0 && !migrationRevision;
      const saved = await put(short ? workspaceChanges(snap, parts, savedParts) : { document: snap })
        // An older Home, back after an update that did not work, knows only whole saves.
        .catch(error => short && [400, 422].includes(error?.status) ? put({ document: snap }) : Promise.reject(error));
      if (!saved || saved.schema !== WORKSPACE_SCHEMA || saved.revision !== sentRevision + 1 || !saved.document || typeof saved.document !== "object") {
        throw new Error(say.english("assistant.invalid_workspace_save_acknowledgement"));
      }
      if (saved) {
        workspaceRevision = saved.revision;
        lastSnapshot = snap;
        savedDocument = document;
        savedParts = parts;
        migrationRevision = null;
        const size = savedSize(snap);
        roomNotice = size < WORKSPACE_WARN_BYTES ? null
          : say("assistant.your_chats_use_size_that_assistant_can_save", { size: formatBytesOf(size, WORKSPACE_MAX_BYTES), roomAdvice: roomAdvice(snap) });
        reportSave(null);
        return true;
      }
    } catch (error) {
      reportSave(error?.status === 413
        ? say("assistant.your_changes_are_still_open_here_but_not", { workspace_max_bytes: formatBytes(WORKSPACE_MAX_BYTES), roomAdvice: roomAdvice(snap) })
        : say("assistant.your_changes_are_still_open_here_workspace"));
      if (error?.status === 409) {
        if (!canApplySnapshot()) {
          mergeDeferred = true;
          reportSave(say("assistant.this_window_has_unsaved_changes_finish_the"));
          return;
        }
        try {
          const current = await fetchJson(WORKSPACE_URL, { method: "GET", signal: AbortSignal.timeout(WORKSPACE_PATIENCE_MS) });
          if (!current || !Number.isInteger(current.revision)) return;
          const remote = current.legacy ? migrateLegacyWorkspaces(current.legacy) : current.document;
          // Include edits made while this request was in flight. Retain same-session
          // conflicts as visible copies instead of overwriting either writer.
          const local = snapshotFn?.() || snap;
          const merged = mergeWorkspaceDocuments(lastSnapshot || {}, local, remote || {});
          if (!applySnapshotFn) return;
          if (!canApplySnapshot()) {
            mergeDeferred = true;
            reportSave(say("assistant.finish_the_current_run_then_select_this"));
            return;
          }
          if (applySnapshotFn(merged.document) === false) throw new Error(say.english("assistant.workspace_merge_could_not_be_applied"));
          mergeDeferred = false;
          workspaceRevision = current.revision;
          migrationRevision = current.migration_revision ?? null;
          lastSnapshot = structuredClone(remote || {});
          savedDocument = "";
          savedParts = null;
          persistDirty = true;
          if (merged.conflicts.length) conflictNotice = say("assistant.changes_from_both_windows_were_kept_review");
          reportSave(null);
        } catch {
          // Keep local work and the original revision; an explicit retry can recover.
        }
      }
    } finally {
      persistInFlight = null;
      if (persistDirty) {
        scheduleAgentWorkspacePersist();
      }
    }
  })();
  return persistInFlight;
}

/** Flush the latest state before dispatching a new externally owned run. */
export async function flushAgentWorkspace() {
  for (let attempt = 0; attempt < 3; attempt++) {
    if (workspaceRevision === null || (mergeDeferred && !canApplySnapshot())) return false;
    await persistAgentWorkspaceNow();
    if (persistError) return false;
    if (JSON.stringify(lastSnapshot) === JSON.stringify(snapshotFn?.())) return true;
  }
  return false;
}

/* ---- messaging ------------------------------------------------------------- */

/* Home's origin as Home named it in the launch route; "" when it is missing
   or not exactly an http(s) origin. */
export function homeOrigin() {
  try {
    const value = new URL(window.location.href).searchParams.get("home_origin");
    const parsed = new URL(value);
    return ["http:", "https:"].includes(parsed.protocol) && parsed.origin === value ? value : "";
  } catch { return ""; }
}

function postHomeOpenTarget(target, query) {
  const origin = homeOrigin();
  if (!origin || !homeToken || window.top === window) return false;
  window.top.postMessage({ type: "home:app-ready", homeToken }, origin);
  window.top.postMessage({ type: "home:open-target", target, query, homeToken }, origin);
  return true;
}

export function openModelsFromAgent() {
  return postHomeOpenTarget("marketplace", { category: "models" });
}

export function openAiProviderSettingsFromAgent() {
  return postHomeOpenTarget("system", { settings: "models" });
}

export function openInboxFromAgent() {
  return postHomeOpenTarget("inbox", {});
}

/* The Home GUI frame is opaque-sandboxed, so the only honest target is "*";
   the parent reference pins the recipient and Home checks event.source. */
export function postToHome(message) {
  if (window.parent && window.parent !== window) {
    window.parent.postMessage(message, "*");
  }
}

/* A web link goes to Home GUI, which opens it in the Browser app. A Home
   without that app answers home-agent:open-link for the same address; only
   then does the link go to Home's own link prompt (#430), as this app's
   request, where the person sees the address and chooses Open link. */
let pendingWebLink = "";
export function openWebLink(url) {
  pendingWebLink = url;
  postToHome({ type: "home-agent:open-browser", url });
}

export function openWebLinkThroughHomePrompt(url) {
  if (!url || url !== pendingWebLink) return false;
  pendingWebLink = "";
  const origin = homeOrigin();
  if (!origin || !homeToken || window.top === window) return false;
  window.top.postMessage({ type: "home:open-external", url, homeToken }, origin);
  return true;
}

/* ---- copy ------------------------------------------------------------------ */

/* Copy is Home's to perform: home-agent.js binds the one function that asks
   Home to write. Unbound, Copy says the clipboard is unavailable. */
let homeCopy = null;
const COPY_STATUS_MS = 2400;
const COPY_FAILURE_TEXT = {
  too_large: say("assistant.too_long_to_copy"),
  cancelled: say("assistant.copy_cancelled"),
  denied: say("assistant.copy_not_allowed"),
  busy: say("assistant.home_is_showing_another_request"),
  timeout: say("assistant.copy_timed_out"),
  unavailable: say("assistant.clipboard_unavailable"),
  retired: say("assistant.copy_stopped"),
  // The Home page still runs code from before an update (home-clipboard-client.js).
  unknown_purpose: say("assistant.reload_home_to_copy"),
};
const copyStatusTimers = new WeakMap();

export function bindHomeCopy(copy) {
  homeCopy = copy;
}

/* The result shows right after the button that asked: "Copied", or why not. */
function showCopyStatus(button, text, ok) {
  let status = button.nextElementSibling;
  if (!status?.classList.contains("agent-copy-status")) {
    status = document.createElement("span");
    status.className = "agent-copy-status";
    status.setAttribute("role", "status");
    button.after(status);
  }
  status.textContent = say.again(text);
  status.dataset.tone = ok ? "ok" : "error";
  button.dataset.copied = ok ? "true" : "false";
  clearTimeout(copyStatusTimers.get(button));
  copyStatusTimers.set(button, setTimeout(() => {
    status.remove();
    delete button.dataset.copied;
  }, COPY_STATUS_MS));
}

export async function copyFromButton(button, text) {
  if (button.dataset.copyPending === "1") {
    return;
  }
  if (!text) {
    showCopyStatus(button, say("assistant.nothing_to_copy"), false);
    return;
  }
  if (!homeCopy) {
    showCopyStatus(button, COPY_FAILURE_TEXT.unavailable, false);
    return;
  }
  button.dataset.copyPending = "1";
  try {
    await homeCopy(text);
    showCopyStatus(button, say("assistant.copied"), true);
  } catch (error) {
    showCopyStatus(button, COPY_FAILURE_TEXT[error?.code] || say("assistant.copy_failed"), false);
  } finally {
    delete button.dataset.copyPending;
  }
}
