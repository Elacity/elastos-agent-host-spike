import "./words.js";
import { rememberFocus } from "./home-focus.js";
import {
  HOME_CLIPBOARD_CANCEL_SCHEMA,
  HOME_CLIPBOARD_CANCEL_TYPE,
  HOME_CLIPBOARD_MIME_TYPE,
  HOME_CLIPBOARD_READY_SCHEMA,
  HOME_CLIPBOARD_READY_TYPE,
  HOME_CLIPBOARD_REQUEST_SCHEMA,
  HOME_CLIPBOARD_REQUEST_TYPE,
  HOME_CLIPBOARD_RESULT_SCHEMA,
  HOME_CLIPBOARD_RESULT_TYPE,
  HOME_CLIPBOARD_RETIRE_SCHEMA,
  HOME_CLIPBOARD_RETIRE_TYPE,
  MAX_HOME_CLIPBOARD_GENERATION_BYTES,
  MAX_HOME_CLIPBOARD_PURPOSE_CODE_UNITS,
  MAX_HOME_CLIPBOARD_REQUEST_ID_BYTES,
  MAX_HOME_CLIPBOARD_TEXT_UTF8_BYTES,
  homeClipboardExactKeys,
  homeClipboardOperationAllowed,
  homeClipboardResultErrorSupported,
  homeClipboardTargetSupported,
  homeClipboardValidToken,
  homeClipboardValidWriteText,
} from "./home-clipboard-protocol.js?v=home-20261111a";
import { isTopQuestion, keepTab } from "./home-top-question.js";

export * from "./home-clipboard-protocol.js?v=home-20261111a";

export const HOME_CLIPBOARD_TIMEOUT_MS = 15_000;
export const HOME_CLIPBOARD_REPLAY_TTL_MS = 5 * 60_000;
export const MAX_HOME_CLIPBOARD_REPLAY_IDS = 64;

// What is secret asks each time, whatever was pressed.
const ALWAYS_ASKED = new Set(["wallet:wallet.recovery-key"]);

/* Whether the person has just pressed in exactly the window that asks. The
   browser itself notes that on the message; an app cannot write it, and a press
   in another window does not count. A browser that does not note it (Safari,
   Firefox) leaves this unsaid, and then Home asks. */
function pressedInAskingWindow(event) {
  return event?.userActivation?.isActive === true;
}

const OPAQUE_CAPSULE_ORIGIN = "null";
const OPAQUE_FRAME_TARGET = "*";

function boundedRequestId(value) {
  return homeClipboardValidToken(value, MAX_HOME_CLIPBOARD_REQUEST_ID_BYTES);
}

function boundedGeneration(value) {
  return homeClipboardValidToken(value, MAX_HOME_CLIPBOARD_GENERATION_BYTES);
}

function validRequestPayload(targetId, data) {
  const expectedKeys = [
    "type",
    "schema",
    "requestId",
    "homeToken",
    "parentOrigin",
    "generation",
    "operation",
    "purpose",
    "mime_type",
  ];
  if (data?.operation === "write") {
    expectedKeys.push("text");
  }
  return Boolean(
    homeClipboardExactKeys(data, expectedKeys) &&
      data.type === HOME_CLIPBOARD_REQUEST_TYPE &&
      data.schema === HOME_CLIPBOARD_REQUEST_SCHEMA &&
      boundedRequestId(data.requestId) &&
      boundedGeneration(data.generation) &&
      data.mime_type === HOME_CLIPBOARD_MIME_TYPE &&
      homeClipboardOperationAllowed(targetId, data.purpose, data.operation) &&
      (data.operation !== "write" ||
        homeClipboardValidWriteText(targetId, data.purpose, data.text))
  );
}

function validContext(event, context) {
  const state = context?.clipboardState;
  return Boolean(
    context?.kind === "app-frame" &&
      homeClipboardTargetSupported(context.targetId) &&
      context.homeToken &&
      context.parentOrigin &&
      context.origin === OPAQUE_CAPSULE_ORIGIN &&
      event?.origin === OPAQUE_CAPSULE_ORIGIN &&
      context.source &&
      context.source === event?.source &&
      state &&
      !state.retired &&
      state.source === event.source &&
      state.targetId === context.targetId &&
      state.homeToken === context.homeToken &&
      state.parentOrigin === context.parentOrigin &&
      boundedGeneration(state.generation)
  );
}

function requestEnvelopeValid(event, context, data) {
  const state = context?.clipboardState;
  return Boolean(
    validContext(event, context) &&
      validRequestPayload(context.targetId, data) &&
      data.homeToken === context.homeToken &&
      data.parentOrigin === context.parentOrigin &&
      data.generation === state.generation
  );
}

function controlEnvelopeValid(event, context, data, { type, schema, keys }) {
  const state = context?.clipboardState;
  return Boolean(
    validContext(event, context) &&
      homeClipboardExactKeys(data, keys) &&
      data.type === type &&
      data.schema === schema &&
      data.homeToken === context.homeToken &&
      data.parentOrigin === context.parentOrigin &&
      data.generation === state.generation &&
      (!Object.hasOwn(data, "requestId") || boundedRequestId(data.requestId))
  );
}

function randomGeneration(cryptoRef = globalThis.crypto) {
  if (typeof cryptoRef?.randomUUID === "function") {
    const value = `clipboard:${cryptoRef.randomUUID()}`;
    if (boundedGeneration(value)) {
      return value;
    }
  }
  if (typeof cryptoRef?.getRandomValues === "function") {
    const bytes = new Uint8Array(16);
    cryptoRef.getRandomValues(bytes);
    return `clipboard:${Array.from(
      bytes,
      (byte) => byte.toString(16).padStart(2, "0"),
    ).join("")}`;
  }
  throw new Error(say.english("home.home_clipboard_requires_browser_crypto"));
}

export function createHomeClipboardFrameState() {
  return {
    generation: "",
    homeToken: "",
    inFlight: null,
    parentOrigin: "",
    replayIds: new Map(),
    retired: true,
    source: null,
    targetId: "",
  };
}

export function createHomeClipboardPrompt({
  root,
  title,
  copy,
  allowButton,
  cancelButton,
  // True while another Home sheet (the web-link sheet) is on screen; the two
  // never stack.
  otherSheetShown = () => false,
} = {}) {
  if (!root || !title || !copy || !allowButton || !cancelButton) {
    throw new TypeError(say.english("home.home_clipboard_prompt_nodes_are_required"));
  }
  let active = null;
  let returnFocus = null;

  function hide() {
    root.hidden = true;
    root.setAttribute("aria-hidden", "true");
    title.textContent = say("home.clipboard_request");
    copy.textContent = "";
    allowButton.textContent = say("home.continue");
    returnFocus?.();
    returnFocus = null;
  }

  function settle(allowed) {
    const request = active;
    if (!request) {
      return;
    }
    active = null;
    hide();
    request.resolve(allowed);
  }

  allowButton.addEventListener("click", () => settle(true));
  cancelButton.addEventListener("click", () => settle(false));
  const windowRef = globalThis.window;
  if (windowRef && typeof windowRef.addEventListener === "function") {
    windowRef.addEventListener("keydown", (event) => {
      if (!active || !isTopQuestion(root)) return;
      keepTab(event, root);
      if (event?.key !== "Escape") return;
      event.preventDefault?.();
      event.stopImmediatePropagation?.();
      settle(false);
    });
  }

  const walletAddress = [
    say("home.copy_wallet_address_2"),
    say("home.this_copies_the_wallet_address_to_this"),
    say("home.copy"),
  ];
  const promptCopy = {
    "browser:browser.text:read": [
      say("home.paste_into_browser"),
      say("home.continue_to_read_plain_text_from_this_device"),
      say("home.paste"),
    ],
    "browser:browser.text:write": [
      say("home.copy_from_browser"),
      say("home.continue_to_copy_the_browser_selected_plain"),
      say("home.copy"),
    ],
    "wallet:wallet.address:write": [
      say("home.copy_wallet_address"),
      say("home.this_copies_the_wallet_address_to_this"),
      say("home.copy"),
    ],
    "wallet:wallet.recovery-key:write": [
      say("home.copy_wallet_recovery_key"),
      say("home.this_is_secret_material_continue_only_if_you"),
      say("home.copy_secret"),
    ],
    "wallet-walletconnect:wallet.address:write": walletAddress,
    "wallet-walletconnect:wallet.connection-link:write": [
      say("home.copy_wallet_connection_link"),
      say("home.copy_the_link_then_paste_it_into_a_wallet_app"),
      say("home.copy_link"),
    ],
    "library:resource.uri:write": [
      say("home.copy_library_resource_link"),
      say("home.continue_to_copy_this_resource_uri_to_this"),
      say("home.copy"),
    ],
    "library:resource.identifier:write": [
      say("home.copy_library_identifier"),
      say("home.continue_to_copy_this_bounded_technical"),
      say("home.copy_identifier"),
    ],
    "assistant:transcript.markdown:write": [
      say("home.copy_assistant_transcript"),
      say("home.continue_to_copy_this_assistant_conversation"),
      say("home.copy"),
    ],
    "assistant:message.text:write": [
      say("home.copy_from_assistant"),
      say("home.continue_to_copy_this_text_from_an_assistant"),
      say("home.copy"),
    ],
    "system:identity.did:write": [
      say("home.copy_the_id_of_the_computer_that_runs_home"),
      say("home.continue_to_copy_the_id_of_the_computer_that"),
      say("home.copy"),
    ],
    "system:connection.address:write": [
      say("home.copy_this_address"),
      say("home.continue_to_copy_the_address_to_this_device"),
      say("home.copy"),
    ],
    "people:profile.id:write": [
      say("home.copy_your_id"),
      say("home.continue_to_copy_your_id_to_this_device"),
      say("home.copy"),
    ],
    "chat-room:profile.id:write": [
      say("home.copy_this_persons_id"),
      say("home.continue_to_copy_this_persons_id_to_this"),
      say("home.copy"),
    ],
    "chat-room:conversation.invite:write": [
      say("home.copy_conversation_invite"),
      say("home.continue_to_copy_this_short_lived"),
      say("home.copy_invite"),
    ],
    "custody:custody.identifier:write": [
      say("home.copy_custody_identifier"),
      say("home.continue_to_copy_this_bounded_technical"),
      say("home.copy_identifier"),
    ],
    "custody:custody.fingerprint:write": [
      say("home.copy_custody_fingerprint"),
      say("home.continue_to_copy_this_fingerprint_to_this"),
      say("home.copy"),
    ],
    "custody:custody.pool_address:write": [
      say("home.copy_pool_address"),
      say("home.continue_to_copy_this_pool_address_to_this"),
      say("home.copy_address"),
    ],
  };

  return {
    // True while Home itself has something on the screen to answer.
    busy: () => Boolean(active || otherSheetShown()),
    request({ requestId, targetId, operation, purpose }) {
      if (active || otherSheetShown()) {
        const error = new Error(say.english("home.home_already_has_an_active_prompt"));
        error.code = "busy";
        return Promise.reject(error);
      }
      const promptKey = `${targetId}:${purpose}:${operation}`;
      const presentation = Object.hasOwn(promptCopy, promptKey)
        ? promptCopy[promptKey]
        : null;
      if (!presentation) {
        const error = new Error(say.english("home.home_denied_the_clipboard_purpose"));
        error.code = "denied";
        return Promise.reject(error);
      }
      returnFocus = rememberFocus();
      root.hidden = false;
      root.setAttribute("aria-hidden", "false");
      [title.textContent, copy.textContent, allowButton.textContent] = presentation;
      cancelButton.focus({ preventScroll: true });
      return new Promise((resolve, reject) => {
        active = { requestId, resolve, reject };
      });
    },
    cancel(requestId, code = "cancelled") {
      if (!active || active.requestId !== requestId) {
        return false;
      }
      const request = active;
      active = null;
      hide();
      const error = new Error(say.english("home.home_clipboard_prompt_was_cancelled"));
      error.code = code;
      request.reject(error);
      return true;
    },
  };
}

// What Home itself copied goes when that person has left (home-copied.js). Until
// then a print of it stays, also for a reload and another tab.
export const COPIED_KEY = "elastos.home.copied/v1";

async function printOf(text) {
  const bytes = new TextEncoder().encode(text.replace(/\r\n?/g, "\n"));
  return String(new Uint8Array(await crypto.subtle.digest("SHA-256", bytes)));
}

/** The text of an app that Home draws, which a person has just copied there. */
export async function noteCopied(text) {
  try {
    window.localStorage.setItem(COPIED_KEY, await printOf(text));
  } catch (_) {}
}

async function put(clipboard, text, noted = true) {
  await clipboard.writeText(text);
  if (noted && text) return noteCopied(text);
  try {
    // What was there is gone, and home-copied.js hears it.
    window.localStorage.removeItem(COPIED_KEY);
    window.dispatchEvent(new Event("storage"));
  } catch (_) {}
}

// False: the text may still be there. Home looks only where the browser allows it
// without a question, and empties nothing else.
export async function takeBackCopied(print, { clipboard, permissions } = globalThis.navigator) {
  try {
    if ((await permissions.query({ name: "clipboard-read" })).state !== "granted") return false;
    if (await printOf(await clipboard.readText()) === print) await clipboard.writeText("");
    return true;
  } catch (_) {
    return false;
  }
}

// A text that Home itself shows, on the person's press. Not `noted`: nobody is signed in.
export async function copyShownText(text, {
  windowRef = globalThis.window,
  clipboard = globalThis.navigator?.clipboard,
  noted,
} = {}) {
  if (!windowRef || windowRef.top !== windowRef || typeof text !== "string" || !text ||
      new TextEncoder().encode(text).length > MAX_HOME_CLIPBOARD_TEXT_UTF8_BYTES ||
      typeof clipboard?.writeText !== "function") {
    throw new Error(say.english("home.home_cannot_copy_this_text"));
  }
  await put(clipboard, text, noted);
}

// The Home sign-in dialog owns this user-initiated copy before an app exists.
export async function copyHomeWalletConnectionLink(text, options) {
  if (!homeClipboardValidWriteText("wallet-walletconnect", "wallet.connection-link", text)) {
    throw new Error(say.english("home.home_cannot_copy_this_connection_link"));
  }
  await copyShownText(text, options);
}

// Home's own question about a recovery key owns this copy. No app is part of it.
export async function copyHomeRecoveryKey(text, options) {
  if (typeof text !== "string" || text.length > 4096
      || JSON.parse(text)?.schema !== "elastos.wallet.recovery-key/v1") {
    throw new Error(say.english("home.home_cannot_copy_this_recovery_key"));
  }
  await copyShownText(text, options);
}

export function createHomeClipboardHost({
  clipboard = globalThis.navigator?.clipboard,
  prompt,
  cryptoRef = globalThis.crypto,
  now = () => Date.now(),
  setTimeoutFn = globalThis.setTimeout?.bind(globalThis),
  clearTimeoutFn = globalThis.clearTimeout?.bind(globalThis),
  timeoutMs = HOME_CLIPBOARD_TIMEOUT_MS,
  replayTtlMs = HOME_CLIPBOARD_REPLAY_TTL_MS,
  maxReplayIds = MAX_HOME_CLIPBOARD_REPLAY_IDS,
} = {}) {
  if (
    !prompt ||
    typeof prompt.request !== "function" ||
    typeof prompt.cancel !== "function"
  ) {
    throw new TypeError(say.english("home.home_clipboard_prompt_is_required"));
  }
  if (
    typeof setTimeoutFn !== "function" ||
    typeof clearTimeoutFn !== "function"
  ) {
    throw new TypeError(say.english("home.home_clipboard_timers_are_required"));
  }

  function pruneReplayIds(state) {
    const cutoff = now();
    for (const [requestId, expiresAt] of state.replayIds) {
      if (expiresAt <= cutoff) {
        state.replayIds.delete(requestId);
      }
    }
  }

  function rememberRequestId(state, requestId) {
    pruneReplayIds(state);
    while (state.replayIds.size >= maxReplayIds) {
      state.replayIds.delete(state.replayIds.keys().next().value);
    }
    state.replayIds.set(requestId, now() + replayTtlMs);
  }

  function reply(source, payload) {
    try {
      source?.postMessage(payload, OPAQUE_FRAME_TARGET);
    } catch (_error) {
      // The exact requester may have retired before its bounded result arrived.
    }
  }

  function readyPayload(state) {
    return {
      type: HOME_CLIPBOARD_READY_TYPE,
      schema: HOME_CLIPBOARD_READY_SCHEMA,
      targetId: state.targetId,
      homeToken: state.homeToken,
      parentOrigin: state.parentOrigin,
      generation: state.generation,
    };
  }

  function resultPayload(record, result) {
    const common = {
      type: HOME_CLIPBOARD_RESULT_TYPE,
      schema: HOME_CLIPBOARD_RESULT_SCHEMA,
      requestId: record.requestId,
      targetId: record.targetId,
      homeToken: record.homeToken,
      parentOrigin: record.parentOrigin,
      generation: record.generation,
      operation: record.operation,
      purpose: record.purpose,
      ok: result.ok === true,
    };
    if (result.ok === true && record.operation === "read") {
      return {
        ...common,
        mime_type: HOME_CLIPBOARD_MIME_TYPE,
        text: result.text,
      };
    }
    if (result.ok === true) {
      return common;
    }
    return {
      ...common,
      error: homeClipboardResultErrorSupported(result.error)
        ? result.error
        : "unavailable",
    };
  }

  function clearRecord(record, result, { sendReply = true } = {}) {
    if (!record || record.settled) {
      return false;
    }
    record.settled = true;
    clearTimeoutFn(record.timeoutId);
    prompt.cancel(record.requestId, result.error || "cancelled");
    if (record.state.inFlight === record) {
      record.state.inFlight = null;
    }
    if (sendReply) {
      reply(record.source, resultPayload(record, result));
    }
    record.source = null;
    record.state = null;
    record.requestId = "";
    record.homeToken = "";
    return true;
  }

  function errorCode(error) {
    return homeClipboardResultErrorSupported(error?.code)
      ? error.code
      : "unavailable";
  }

  // The press on Copy is the yes. When the browser wants the press on Home
  // itself, nothing was copied and Home asks as it does without a press.
  async function copiedOnPress(record, text) {
    if (typeof clipboard?.writeText !== "function" || prompt.busy?.() !== false) {
      return false;
    }
    try {
      await put(clipboard, text);
    } catch (_error) {
      return false;
    }
    clearRecord(record, { ok: true });
    return true;
  }

  async function perform(record, data, pressed) {
    let clipboardText = data.operation === "write" ? data.text : "";
    try {
      if (pressed && await copiedOnPress(record, clipboardText)) {
        return;
      }
      if (record.settled) {
        return;
      }
      const allowed = await prompt.request({
        requestId: record.requestId,
        targetId: record.targetId,
        operation: record.operation,
        purpose: record.purpose,
      });
      if (!allowed) {
        clearRecord(record, { ok: false, error: "cancelled" });
        return;
      }
      if (record.operation === "read") {
        if (typeof clipboard?.readText !== "function") {
          clearRecord(record, { ok: false, error: "unavailable" });
          return;
        }
        clipboardText = await clipboard.readText();
        if (
          !homeClipboardValidWriteText(
            record.targetId,
            record.purpose,
            clipboardText,
          )
        ) {
          clearRecord(record, { ok: false, error: "unavailable" });
          return;
        }
        clearRecord(record, { ok: true, text: clipboardText });
        return;
      }
      if (typeof clipboard?.writeText !== "function") {
        clearRecord(record, { ok: false, error: "unavailable" });
        return;
      }
      await put(clipboard, clipboardText);
      clearRecord(record, { ok: true });
    } catch (error) {
      clearRecord(record, { ok: false, error: errorCode(error) });
    } finally {
      clipboardText = "";
    }
  }

  function replyRequestError(event, context, data, error) {
    if (
      !validContext(event, context) ||
      !data ||
      typeof data !== "object" ||
      Array.isArray(data) ||
      !Object.hasOwn(data, "requestId") ||
      !boundedRequestId(data.requestId)
    ) {
      return;
    }
    const operation =
      Object.hasOwn(data, "operation") &&
      (data.operation === "read" || data.operation === "write")
        ? data.operation
        : "write";
    const purpose =
      Object.hasOwn(data, "purpose") &&
      typeof data.purpose === "string" &&
      data.purpose.length <= MAX_HOME_CLIPBOARD_PURPOSE_CODE_UNITS &&
      homeClipboardOperationAllowed(
        context.targetId,
        data.purpose,
        operation,
      )
        ? data.purpose
        : "invalid";
    reply(event.source, {
      type: HOME_CLIPBOARD_RESULT_TYPE,
      schema: HOME_CLIPBOARD_RESULT_SCHEMA,
      requestId: data.requestId,
      targetId: context.targetId,
      homeToken: context.homeToken,
      parentOrigin: context.parentOrigin,
      generation: context.clipboardState.generation,
      operation,
      purpose,
      ok: false,
      error,
    });
  }

  function handleRequest(event, context, data) {
    if (!requestEnvelopeValid(event, context, data)) {
      replyRequestError(event, context, data, "malformed");
      return true;
    }
    const state = context.clipboardState;
    pruneReplayIds(state);
    if (state.replayIds.has(data.requestId)) {
      replyRequestError(event, context, data, "replay");
      return true;
    }
    rememberRequestId(state, data.requestId);
    if (state.inFlight) {
      replyRequestError(event, context, data, "busy");
      return true;
    }
    const record = {
      generation: state.generation,
      homeToken: context.homeToken,
      operation: data.operation,
      parentOrigin: context.parentOrigin,
      purpose: data.purpose,
      requestId: data.requestId,
      settled: false,
      source: event.source,
      state,
      targetId: context.targetId,
      timeoutId: 0,
    };
    state.inFlight = record;
    record.timeoutId = setTimeoutFn(() => {
      clearRecord(record, { ok: false, error: "timeout" });
    }, timeoutMs);
    void perform(record, data, record.operation === "write" && pressedInAskingWindow(event)
      && !ALWAYS_ASKED.has(`${record.targetId}:${record.purpose}`));
    return true;
  }

  function handleCancel(event, context, data) {
    if (
      !controlEnvelopeValid(event, context, data, {
        type: HOME_CLIPBOARD_CANCEL_TYPE,
        schema: HOME_CLIPBOARD_CANCEL_SCHEMA,
        keys: [
          "type",
          "schema",
          "requestId",
          "homeToken",
          "parentOrigin",
          "generation",
        ],
      })
    ) {
      return true;
    }
    const record = context.clipboardState.inFlight;
    if (record?.requestId === data.requestId) {
      clearRecord(record, { ok: false, error: "cancelled" });
    }
    return true;
  }

  function retireFrame(state) {
    if (!state) {
      return;
    }
    state.retired = true;
    state.source = null;
    state.replayIds.clear();
    if (state.inFlight) {
      clearRecord(
        state.inFlight,
        { ok: false, error: "retired" },
        { sendReply: false },
      );
    }
    state.generation = "";
    state.homeToken = "";
    state.parentOrigin = "";
    state.targetId = "";
  }

  function resetFrame(state, context) {
    if (
      !state ||
      !context?.source ||
      !context.homeToken ||
      !context.parentOrigin ||
      !homeClipboardTargetSupported(context.targetId)
    ) {
      return false;
    }
    if (
      !state.retired &&
      state.source === context.source &&
      state.homeToken === context.homeToken &&
      state.parentOrigin === context.parentOrigin &&
      state.targetId === context.targetId
    ) {
      reply(state.source, readyPayload(state));
      return true;
    }
    retireFrame(state);
    state.retired = false;
    state.source = context.source;
    state.homeToken = context.homeToken;
    state.parentOrigin = context.parentOrigin;
    state.targetId = context.targetId;
    state.generation = randomGeneration(cryptoRef);
    reply(state.source, readyPayload(state));
    return true;
  }

  function handleRetire(event, context, data) {
    if (
      !controlEnvelopeValid(event, context, data, {
        type: HOME_CLIPBOARD_RETIRE_TYPE,
        schema: HOME_CLIPBOARD_RETIRE_SCHEMA,
        keys: [
          "type",
          "schema",
          "homeToken",
          "parentOrigin",
          "generation",
        ],
      })
    ) {
      return true;
    }
    retireFrame(context.clipboardState);
    return true;
  }

  function handle(event, context, data) {
    if (
      !data ||
      typeof data !== "object" ||
      Array.isArray(data) ||
      !Object.hasOwn(data, "type")
    ) {
      return false;
    }
    if (data.type === HOME_CLIPBOARD_REQUEST_TYPE) {
      return handleRequest(event, context, data);
    }
    if (data.type === HOME_CLIPBOARD_CANCEL_TYPE) {
      return handleCancel(event, context, data);
    }
    if (data.type === HOME_CLIPBOARD_RETIRE_TYPE) {
      return handleRetire(event, context, data);
    }
    return false;
  }

  return {
    handle,
    resetFrame,
    retireFrame,
  };
}
