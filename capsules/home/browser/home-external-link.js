import "./words.js";
import "./yes-no-sheet.js?v=yes-no-sheet-1";
import { isTopQuestion } from "./home-top-question.js";
import { formatBytes as formatSize } from "./byte-format.js?v=download-progress-20261112";
import { rememberFocus } from "./home-focus.js";
// Home opens an app's web link or shared file after the person sees the exact address
// and presses Home's own button: nothing else opens it, and the app gets no reply.
// The Runtime names the app from its signed launch and returns the one checked address.
// Where it goes is fixed when the sheet appears: Browser's window, or a new tab without
// opener and referrer, made in the click itself.

// The name a Chat post gives a shared file, fit to show and to save under: no path, no
// control characters, no leading dots, at most 200 UTF-8 bytes, cut before the extension.
// It decides neither the type nor the app. 200, because the Runtime writes through
// ".<name>.<16 hex>.tmp" within 255 bytes, and a second copy gets "-2". Chat, Documents and
// Library have the same rule; documents-entrypaths.test.mjs checks it.
export function sharedFileName(value) {
  if (typeof value !== "string" || /[/\\]/.test(value)) return "";
  const name = value.replace(/[\u0000-\u001f\u007f-\u009f]/g, "").replace(/^[.\s]+/, "").trimEnd();
  const encoder = new TextEncoder();
  const bytes = (text) => encoder.encode(text).length;
  if (bytes(name) <= 200) return name;
  const dot = name.lastIndexOf(".");
  const extension = dot > 0 && bytes(name.slice(dot)) <= 16 ? name.slice(dot) : "";
  let stem = "";
  let used = bytes(extension);
  for (const character of extension ? name.slice(0, dot) : name) {
    used += bytes(character);
    if (used > 200) break;
    stem += character;
  }
  stem = stem.replace(/[\s.]+$/, "");
  return stem ? stem + extension : "";
}

export const HOME_OPEN_EXTERNAL_TYPE = "home:open-external";
export const EXTERNAL_LINK_REQUEST_SCHEMA = "elastos.home.external-link.request/v1";
const EXTERNAL_LINK_RESULT_SCHEMA = "elastos.home.external-link.result/v1";
export const MAX_EXTERNAL_LINK_LENGTH = 2048;
const MAX_APP_TITLE_LENGTH = 128;
// After Cancel, the same app's link requests are ignored for this long, so an
// app cannot loop the sheet.
export const EXTERNAL_LINK_CANCEL_COOLDOWN_MS = 3_000;
// Open link ignores presses for this long after the sheet appears, so an app
// cannot time the sheet under a click or key press the person already started.
// A key press activates the button through the same click.
export const EXTERNAL_LINK_OPEN_GUARD_MS = 500;

function hasExactKeys(value, keys) {
  const actual = Object.keys(value).sort();
  const expected = [...keys].sort();
  return actual.length === expected.length
    && actual.every((key, index) => key === expected[index]);
}

// The Runtime result, accepted only when it names the asking app and its
// address is already the canonical http(s) form this browser would open.
function validatedResult(result, appId, homeOrigin) {
  if (
    !result || typeof result !== "object" || Array.isArray(result)
    || !hasExactKeys(result, ["schema", "app_id", "app_title", "url"])
    || result.schema !== EXTERNAL_LINK_RESULT_SCHEMA
    || result.app_id !== appId
    || typeof result.app_title !== "string"
    || !result.app_title.trim()
    || result.app_title.length > MAX_APP_TITLE_LENGTH
    || typeof result.url !== "string"
    || result.url.length > MAX_EXTERNAL_LINK_LENGTH
  ) {
    return null;
  }
  let parsed;
  try {
    parsed = new URL(result.url);
  } catch (_error) {
    return null;
  }
  if (
    (parsed.protocol !== "https:" && parsed.protocol !== "http:")
    || parsed.username
    || parsed.password
    || !parsed.hostname
    || parsed.href !== result.url
    || parsed.origin === homeOrigin
  ) {
    return null;
  }
  return { appTitle: result.app_title.trim(), href: parsed.href, host: parsed.host };
}

const SHARED_RESULT_SCHEMA = "elastos.home.shared-content.result/v1";
const CHECK_STATES = ["local", "available", "sender_offline", "not_contact", "not_here", "check_failed"];
const GET_STATES = ["local", "sender_offline", "not_shared", "too_large", "mismatch", "timeout"];

function validatedSharedResult(result, uri) {
  if (!result || typeof result !== "object" || Array.isArray(result)
    || Object.keys(result).some(key => !["schema", "check_id", "cid", "uri", "sender_display_name", "state", "size_bytes"].includes(key))
    || result.schema !== SHARED_RESULT_SCHEMA || result.uri !== uri
    || typeof result.cid !== "string" || !result.cid || uri !== `elastos://${result.cid}`
    || !CHECK_STATES.includes(result.state)
    || (["available", "sender_offline"].includes(result.state) && (typeof result.check_id !== "string" || !result.check_id))
    || (result.sender_display_name !== undefined && typeof result.sender_display_name !== "string")
    || (result.size_bytes !== undefined && (!Number.isSafeInteger(result.size_bytes) || result.size_bytes < 0))) return null;
  return result;
}

// The launch context is verified by Home before this boundary. Runtime owns
// CID and message validation; Home preserves the exact request and binding.
// The optional name is the file name the Chat post states: a title and default
// name for the opened file only, never part of the check or the app choice.
export function requestHomeSharedContent({ context, data, prompt, fetchJson }) {
  const source = data.source;
  const keys = ["type", "uri", "homeToken", ...(source === undefined ? [] : ["source"]),
    ...(data.name === undefined ? [] : ["name"])];
  if (context.kind !== "app-frame" || context.targetId !== "chat-room"
    || !hasExactKeys(data, keys) || data.type !== "home:open-uri"
    || data.homeToken !== context.homeToken || typeof data.uri !== "string"
    || !data.uri.startsWith("elastos://") || data.uri.length > MAX_EXTERNAL_LINK_LENGTH
    || (data.name !== undefined && (typeof data.name !== "string" || data.name.length > MAX_EXTERNAL_LINK_LENGTH))
    || (source !== undefined && (!source
      || typeof source !== "object" || Array.isArray(source)
      || !hasExactKeys(source, ["conversation_id", "message_id"])
      || ![source.conversation_id, source.message_id].every(value => typeof value === "string" && value.length > 0)))) return false;
  const check = (signal, homeToken = context.homeToken) => fetchJson("/api/apps/home/shared-content/check", {
    method: "POST", signal,
    body: JSON.stringify({ schema: "elastos.home.shared-content.check/v1", app_token: homeToken, uri: data.uri,
      ...(source === undefined ? {} : { source }) }),
  });
  const get = (check_id, signal) => fetchJson("/api/apps/home/shared-content/get", {
    method: "POST", signal, body: JSON.stringify({ check_id }),
  });
  const requestId = prompt.begin({ homeToken: context.homeToken, appId: context.targetId,
    kind: "shared", uri: data.uri, name: sharedFileName(data.name), check, get });
  if (!requestId) return false;
  check().then(result => prompt.show(requestId, result)).catch(() => prompt.checkFailed(requestId));
  return true;
}

// Read only the verified local gateway after the person chooses Open/Get.
// Text and binary shared files both open in Library with this cid and name.
export async function openHomeSharedFile({ cid, name }, { openTarget, fetchLocal = globalThis.fetch, signal } = {}) {
  const response = await fetchLocal(`/content/${encodeURIComponent(cid)}`, { cache: "no-store", signal });
  if (!response.ok) throw new Error(say.english("home.could_not_read_the_local_file"));
  const sizeHeader = response.headers.get("content-length");
  const size = sizeHeader !== null && /^\d+$/.test(sizeHeader) && Number.isSafeInteger(Number(sizeHeader)) ? sizeHeader : undefined;
  await response.body?.cancel();
  if (signal?.aborted) return;
  const fileName = sharedFileName(name);
  return openTarget("library", {
    query: { cid, ...(size !== undefined ? { size } : {}), ...(fileName ? { name: fileName } : {}) },
  });
}

export function createHomeExternalLinkPrompt({
  root,
  appName,
  host,
  address,
  openButton,
  cancelButton,
  eyebrow, title, asker, size, status,
  openSharedFile = async () => {},
  // When both are given and browserAvailable() is true as the sheet appears,
  // Open hands the confirmed address to openInBrowser instead of a new tab.
  browserAvailable = () => false,
  openInBrowser = null,
  windowRef = globalThis.window,
  isLive = () => true,
  // True while another Home sheet (the Clipboard prompt) is on screen; the two
  // never stack, so this request is dropped.
  otherSheetShown = () => false,
  // Monotonic, so a wall-clock change cannot shorten the guard or cool-down.
  now = () => windowRef.performance.now(),
  cooldownMs = EXTERNAL_LINK_CANCEL_COOLDOWN_MS,
} = {}) {
  if (!root || !appName || !host || !address || !openButton || !cancelButton || !windowRef) {
    throw new TypeError(say.english("home.home_link_sheet_nodes_are_required"));
  }
  let active = null;
  let returnFocus = null;
  let sequence = 0;
  let pointerPress = null;
  let keyboardPress = null;
  const cooldownUntil = new Map();
  const shownOutside = elastosSheet.clean;
  // A sentence in parts: words of Home, and { name } for words from outside.
  function showOutside(node, parts) {
    if (node) elastosSheet.fill(node, parts, windowRef.document);
  }

  function hide() {
    root.hidden = true;
    root.setAttribute("aria-hidden", "true");
    openButton.disabled = true;
    appName.textContent = "";
    host.textContent = "";
    address.textContent = "";
    returnFocus?.();
    returnFocus = null;
  }

  function close() {
    const request = active;
    active = null;
    pointerPress = null;
    keyboardPress = null;
    request?.controller?.abort();
    if (request?.phase === "shown") {
      hide();
    }
    return request;
  }

  function cancel() {
    if (active?.phase !== "shown") {
      return;
    }
    const request = close();
    cooldownUntil.set(request.appId, now() + cooldownMs);
  }

  // One short sheet: a title naming the sender, at most one quiet line, and
  // the buttons. The address stays out of view; Home already checked it.
  function renderShared(request) {
    const value = request.result;
    const sender = value?.sender_display_name || "";
    const name = shownOutside(sender) || say("home.the_sender");
    const state = request.state;
    if (eyebrow) eyebrow.hidden = true;
    if (appName.parentElement) appName.parentElement.hidden = true;
    appName.textContent = "";
    if (asker) asker.textContent = "";
    host.hidden = true;
    host.textContent = "";
    address.hidden = true;
    address.textContent = "";
    if (state === "local") title.textContent = say("home.open_this_file");
    else if (state === "not_contact") title.textContent = say("home.only_contacts_can_send_you_files");
    else if (sender) showOutside(title, say.parts("home.get_this_file_from_sender", { sender: { name: sender } }));
    else title.textContent = say("home.get_this_file");
    const ready = ["local", "available", "getting"].includes(state);
    size.textContent = ready && value?.size_bytes !== undefined ? formatSize(value.size_bytes) : "";
    size.hidden = !size.textContent;
    const messages = {
      sender_offline: say("home.sender_is_offline_try_again_later", { sender: name }),
      not_contact: say("home.add_sender_as_a_contact_to_get_this_file", { sender: shownOutside(sender) || say("home.this_person") }),
      not_here: say("home.this_file_isnt_on_your_home"),
      not_shared: say("home.sender_no_longer_shares_this_file", { sender: name }),
      too_large: say("home.this_file_is_too_large_to_get"),
      mismatch: say("home.this_file_didnt_match_its_link_so_home"),
      timeout: say("home.this_took_too_long_try_again"),
      check_failed: say("home.home_could_not_check_this_file_try_again"),
      get_failed: say("home.home_could_not_get_this_file_try_again"),
      open_failed: say("home.home_could_not_open_this_file_try_again"),
    };
    if (sender && state === "not_contact") showOutside(status, say.parts("home.add_sender_as_a_contact_to_get_this_file", { sender: { name: sender } }));
    else if (sender && state === "sender_offline") showOutside(status, say.parts("home.sender_is_offline_try_again_later", { sender: { name: sender } }));
    else if (sender && state === "not_shared") showOutside(status, say.parts("home.sender_no_longer_shares_this_file", { sender: { name: sender } }));
    else status.textContent = messages[state] || "";
    status.hidden = !status.textContent;
    openButton.textContent = state === "local" ? say("home.open") : state === "available" ? say("home.get")
      : state === "getting" ? say("home.getting") : state === "checking" ? say("home.checking") : say("home.try_again");
    const actionable = ["local", "available", "sender_offline", "timeout", "check_failed", "get_failed", "open_failed"].includes(state);
    openButton.hidden = !actionable && !request.busy;
    openButton.disabled = request.busy || !actionable;
    cancelButton.textContent = actionable || request.busy ? say("home.cancel") : "OK";
  }

  async function activateShared(request) {
    const state = request.state;
    request.busy = true;
    request.controller = new AbortController();
    const current = () => active === request && isLive(request.homeToken) && !request.controller.signal.aborted;
    try {
      if (state === "local") {
        await openSharedFile({ ...request.result, name: request.name }, request.controller.signal);
        if (current()) close();
        return;
      }
      request.state = state === "available" ? "getting" : "checking";
      renderShared(request);
      if (state === "available") {
        const result = await request.get(request.result.check_id, request.controller.signal);
        if (!current()) return;
        if (!result || !hasExactKeys(result, ["state"]) || !GET_STATES.includes(result.state)) throw new Error(say.english("home.invalid_file_result"));
        request.state = result.state;
        if (result.state === "local") {
          await openSharedFile({ ...request.result, name: request.name }, request.controller.signal);
          if (current()) close();
          return;
        }
      } else {
        const result = validatedSharedResult(await request.check(request.controller.signal, request.homeToken), request.uri);
        if (!current()) return;
        if (!result) throw new Error(say.english("home.invalid_file_check"));
        request.result = result;
        request.state = result.state === "sender_offline" ? "available" : result.state;
      }
    } catch {
      if (!current()) return;
      request.state = state === "local" || request.state === "local" ? "open_failed"
        : state === "available" ? "get_failed" : "check_failed";
    }
    if (current()) {
      request.busy = false;
      request.shownAt = now();
      renderShared(request);
    }
  }

  function eligiblePress(event) {
    return event?.isTrusted === true
      && active?.phase === "shown"
      && now() - active.shownAt >= EXTERNAL_LINK_OPEN_GUARD_MS;
  }

  // A press anywhere on the sheet records when the gesture began: iOS may
  // move a tap that lands just outside Open link onto it.
  root.addEventListener("pointerdown", (event) => {
    keyboardPress = null;
    pointerPress = {
      requestId: active?.requestId,
      pointerId: event.pointerId,
      pointerType: event.pointerType,
      eligible: eligiblePress(event) && event.button === 0 && event.isPrimary !== false,
    };
  }, true);
  root.addEventListener("pointercancel", () => { pointerPress = null; }, true);
  openButton.addEventListener("keydown", (event) => {
    if (event.key !== "Enter" && event.key !== " ") return;
    if (event.repeat) {
      // A repeat cannot begin a new gesture; retain an initial Space press.
      event.preventDefault();
      return;
    }
    pointerPress = null;
    keyboardPress = {
      requestId: active?.requestId,
      key: event.key,
      eligible: eligiblePress(event),
    };
    if (!keyboardPress.eligible) event.preventDefault();
  });
  openButton.addEventListener("keyup", (event) => {
    if (event.key !== "Enter" && event.key !== " ") return;
    const press = keyboardPress;
    if (event.key === " " && (
      !press?.eligible || press.key !== event.key || press.requestId !== active?.requestId
    )) event.preventDefault();
  });
  windowRef.addEventListener("keyup", (event) => {
    if (event.key !== "Enter" && event.key !== " ") return;
    const press = keyboardPress;
    // Retain the decision through Space's native keyup click; discard it
    // afterward so a later assistive-technology click can stand on its own.
    windowRef.setTimeout?.(() => { if (keyboardPress === press) keyboardPress = null; }, 0);
  }, true);

  openButton.addEventListener("click", (event) => {
    // Each click consumes the press that began it. A touch tap's click can
    // arrive several tasks after pointerup (iOS), so nothing expires it early.
    const press = pointerPress;
    pointerPress = null;
    // A synthetic click never opens; only the person's own press does, and
    // only once the sheet has been on screen for the guard time.
    if (
      event?.isTrusted !== true ||
      active?.phase !== "shown" ||
      now() - active.shownAt < EXTERNAL_LINK_OPEN_GUARD_MS ||
      ((event.detail > 0 || event.pointerType) && (
        !press?.eligible || press.requestId !== active.requestId ||
        // Only touch ids carry from a touch press to its click: WebKit sends
        // a tap's click as a mouse click, and Chromium gives a pen tap's click
        // a new id.
        (event.pointerType === "touch" && press.pointerType === "touch" && event.pointerId !== press.pointerId)
      )) ||
      (keyboardPress && (
        !keyboardPress.eligible || keyboardPress.requestId !== active.requestId
      ))
    ) {
      return;
    }
    if (active.kind === "shared") {
      if (!active.busy && isLive(active.homeToken)) void activateShared(active);
      return;
    }
    const request = close();
    if (!isLive(request.homeToken)) {
      return;
    }
    if (request.destination === "browser") {
      openInBrowser(request.href);
      return;
    }
    // Synchronous in the click: Safari keeps the user activation.
    windowRef.open(request.href, "_blank", "noopener,noreferrer");
  });
  cancelButton.addEventListener("click", cancel);
  root.addEventListener("click", (event) => {
    if (event?.target === root) {
      cancel();
    }
  });
  windowRef.addEventListener("keydown", (event) => {
    if (active?.phase !== "shown" || !isTopQuestion(root, windowRef.document)) {
      return;
    }
    if (event?.key === "Escape") {
      event.preventDefault?.();
      event.stopImmediatePropagation?.();
      cancel();
    } else if (event?.key === "Tab") {
      // Focus stays on the sheet's two buttons while it is open.
      event.preventDefault?.();
      const next = !openButton.disabled && windowRef.document?.activeElement === cancelButton ? openButton : cancelButton;
      next.focus({ preventScroll: true });
    }
  });
  hide();

  return {
    // Claims the one request slot for this sender. Returns "" while another
    // request is open or being checked, or during the sender's cool-down.
    begin({ homeToken, appId, kind = "web", uri, name = "", check, get }) {
      if (active || !homeToken || !appId || (cooldownUntil.get(appId) || 0) > now()) {
        return "";
      }
      cooldownUntil.delete(appId);
      sequence += 1;
      const requestId = `external-link-${sequence}`;
      active = { requestId, homeToken, appId, kind, uri, name, check, get, phase: "checking", href: "", busy: false };
      return requestId;
    },
    // Shows the Runtime-checked request. Anything stale or malformed, or a
    // request that would stack on another Home sheet, is dropped unshown.
    show(requestId, result) {
      if (active?.requestId !== requestId || active.phase !== "checking") {
        return false;
      }
      const checked = isLive(active.homeToken) && !otherSheetShown()
        ? (active.kind === "shared" ? validatedSharedResult(result, active.uri) : validatedResult(result, active.appId, windowRef.location?.origin))
        : null;
      if (!checked) {
        active = null;
        return false;
      }
      pointerPress = null;
      keyboardPress = null;
      active.phase = "shown";
      active.shownAt = now();
      if (active.kind === "shared") {
        active.result = checked;
        active.state = checked.state === "sender_offline" ? "available" : checked.state;
        renderShared(active);
      } else {
        active.href = checked.href;
        active.destination = typeof openInBrowser === "function" && browserAvailable() === true ? "browser" : "tab";
        const inBrowser = active.destination === "browser";
        if (eyebrow) { eyebrow.hidden = false; eyebrow.textContent = say("home.web_link"); }
        if (title) title.textContent = say("home.open_this_link");
        if (appName.parentElement) appName.parentElement.hidden = false;
        if (asker) asker.textContent = inBrowser ? ` ${say("home.wants_to_open_this_address_in_the_browser_app")}` : ` ${say("home.wants_to_open_this_address_in_your_browser")}`;
        showOutside(appName, [{ name: checked.appTitle }]);
        host.hidden = false;
        host.textContent = checked.host;
        address.hidden = false;
        address.textContent = checked.href;
        if (size) size.hidden = true;
        if (status) status.hidden = true;
        openButton.textContent = inBrowser ? say("home.open_in_browser") : say("home.open_link");
        cancelButton.textContent = say("home.cancel");
        openButton.hidden = false;
        openButton.disabled = false;
      }
      returnFocus = rememberFocus(windowRef.document);
      root.hidden = false;
      root.setAttribute("aria-hidden", "false");
      cancelButton.focus({ preventScroll: true });
      return true;
    },
    checkFailed(requestId) {
      if (active?.requestId !== requestId || active.kind !== "shared" || !isLive(active.homeToken) || otherSheetShown()) {
        if (active?.requestId === requestId) close();
        return;
      }
      active.phase = "shown";
      active.state = "check_failed";
      active.shownAt = now();
      renderShared(active);
      returnFocus = rememberFocus(windowRef.document);
      root.hidden = false;
      root.setAttribute("aria-hidden", "false");
      cancelButton.focus({ preventScroll: true });
    },
    abandon(requestId) {
      if (active?.requestId === requestId) {
        close();
      }
    },
    transfer(oldToken, freshToken) {
      if (active?.homeToken === oldToken) active.homeToken = freshToken;
    },
    // The sender's document ended (closed or reloaded): its request
    // closes without opening anything.
    retire(homeToken) {
      if (active?.homeToken === homeToken) {
        close();
      }
    },
    clear() {
      close();
    },
  };
}
