/* Live inference bridge — contract era. Chat runs go through the
   model-provider (elastos://model/*, runs_create + runs_events cursor-poll);
   readiness = offers_list (an offer is advertised only when its backend is
   configured — never advertise what we can't serve). Chat carries no tool,
   grant, or capsule authority (Principle 16).
   Tip: home-20260814a */

import "./words.js";
import { getHomeGuiLaunchToken } from "./harness-host.js";
import { catalogModels, selectedModelOffer, readyModelChoices, downloadingModel } from "./model-selection.js";
import { yieldToBrowser, YIELD_EVENT_SLICE, YIELD_MS } from "./agent-stream-qos.js";
import {
  eligibleTextOffers,
  textOfferRows,
  textRunCreateBody,
  applyRunEventsPage,
  terminalOutputText,
  contractError,
  newModelRequestId,
  isExpiredInvocationRefusal,
} from "./model-contract.js";
import {
  compileContext,
  capabilitiesForOffer,
  attachProviderPayload,
  splitSessionMessages,
  makeBudget,
  logContextManifest,
  resolveReasoningPolicy,
  TEXT_CONTRACT_CAPABILITIES,
  EMERGENCY_HISTORY_MESSAGE_LIMIT,
  transcriptCharCount,
  assertProviderPayloadUnchanged,
  turnStorePut,
  turnStorePatch,
  TurnState,
  createTurnManifest,
  newTurnId,
} from "./agent-context.js";

/** Re-probe at most this often unless forced (online event, harness open). */
const PROBE_TTL_MS = 15000;

/** Runtime derives an admitted local model's offer ID from its verified content
   binding; such an offer is a choice only through its catalog row. */
const ADMITTED_OFFER_ID = /^model:[0-9a-f]{64}$/;

/** While Assistant is open, the catalog is read again this often when a model
   downloads or activates and nothing is selectable yet, or when an admitted
   model's offer and ready catalog row have not joined yet (just after Get,
   or after a failed catalog read). The second case is bounded. */
const LIVE_REFRESH_MS = 3000;
const CATALOG_JOIN_RETRIES = 10;

/** PRINCIPLES-safe default — no tools, no capsule authority (UI ≠ authority). */
export const DEFAULT_LIVE_SYSTEM_PROMPT =
  "You are the ElastOS Home Agent, a helpful assistant running privately on " +
  "this machine. Help with any request you can answer in text: writing " +
  "stories, counting, maths, explanations and advice. This chat has no tools " +
  "and no capsule authority: you cannot read files, open websites, send " +
  "messages or act in Home. Only if a request needs one of those, say plainly " +
  "that you need a tool or permission for it (you may still offer to draft " +
  "the text); otherwise just do the task.";

/** True of a model on this Home only. For any other these words are left out. */
const RUNS_HERE = /,? running privately on this machine/g;

export const DEFAULT_LIVE_MAX_TOKENS = 8192;
export const MAX_LIVE_SYSTEM_PROMPT_CHARS = 8_000;
export const MAX_AGENT_NOTES_CHARS = 4_000;

export function normalizeAgentNotes(value) {
  const text = String(value ?? "").trim();
  if (!text) {
    return "";
  }
  return text.length > MAX_AGENT_NOTES_CHARS
    ? text.slice(0, MAX_AGENT_NOTES_CHARS)
    : text;
}

export function clampLiveMaxTokens(value) {
  const n = Number(value);
  if (!Number.isFinite(n)) {
    return DEFAULT_LIVE_MAX_TOKENS;
  }
  return Math.min(8192, Math.max(16, Math.round(n)));
}

export function normalizeLiveSystemPrompt(value) {
  const text = String(value ?? "").trim();
  if (!text) {
    return DEFAULT_LIVE_SYSTEM_PROMPT;
  }
  return text.length > MAX_LIVE_SYSTEM_PROMPT_CHARS
    ? text.slice(0, MAX_LIVE_SYSTEM_PROMPT_CHARS)
    : text;
}

let liveState = {
  checking: false,
  model: "",
  endpointState: "",
  reason: "unprobed",
  checkedAt: 0,
  /** Live model rows (from advertised model offers). */
  models: [],
  catalogModels: [],
  catalogRead: false,
};

let probePromise = null;
let probeEpoch = 0;
let probedAt = -Infinity;

/** The page looks when it loads, and mostly it is opened right then. The look
   that is still on its way, or came a moment ago, is as good as a second one. */
export function lookAtModelsOnOpening() {
  if (!liveState.checking && performance.now() - probedAt > 2000) void probeLiveInference({ force: true });
}
let watchingLiveModels = false;
let liveRefreshTimer = null;
let catalogJoinRetries = 0;

/** Assistant open: re-read as described at LIVE_REFRESH_MS. Closed: no timer
   runs and a probe still in flight schedules none when it lands. */
export function watchLiveModels(on) {
  watchingLiveModels = Boolean(on);
  catalogJoinRetries = 0;
  scheduleLiveRefresh();
}

/** One timer for preparation and catalog joins. */
function scheduleLiveRefresh() {
  clearTimeout(liveRefreshTimer);
  liveRefreshTimer = null;
  const pending = liveCatalogPending();
  if (!pending) catalogJoinRetries = 0;
  if (!watchingLiveModels) return;
  const preparing = !selectedLiveOffer() && (liveDownloadingModel() || liveState.catalogModels.some(model => model.activating));
  const joining = pending && catalogJoinRetries < CATALOG_JOIN_RETRIES;
  if (!preparing && !joining) return;
  if (pending) catalogJoinRetries += 1;
  liveRefreshTimer = setTimeout(() => {
    liveRefreshTimer = null;
    if (watchingLiveModels && !liveState.checking) void probeLiveInference({ force: true });
  }, LIVE_REFRESH_MS);
}

/** Every probe result is published: the chip, an open menu and a new chat's
   line follow it, as they follow every choice (`selectLiveOffer`). */
function publishLiveState(next) {
  liveState = next;
  scheduleLiveRefresh();
  window.dispatchEvent(new CustomEvent("assistant:live-models"));
}

/** False when this Home's release leaves out the models that run on it, and until Home has said what it has.
    A look that fails keeps what is known. */
let localModels = false, onlineOnly = false, homeHasSaid = false;

/** `live` is asked anew each time. A kept answer stayed "no" for a model chosen
   while the list was being read, and the message sent to it was dropped. */
export function getLiveInferenceState() {
  return { ...liveState, localModels, live: Boolean(selectedLiveOffer()), models: liveState.models.slice() };
}

/** Chat offers → model-menu rows. An offer exists only when its backend is
 * configured (readiness-honest provider), so listing is the truth probe. */
const lastBackendReports = Object.create(null);
let backendReportRunId = "";

function chatOfferRows(offers) {
  const reports = Object.create(null);
  for (const [offerId, entry] of Object.entries(lastBackendReports)) {
    if (entry && entry.runId === backendReportRunId && entry.report) {
      reports[offerId] = entry.report;
    }
  }
  return textOfferRows(eligibleTextOffers(offers), reports);
}

function forgetBackendReport(offerId) {
  if (typeof offerId === "string" && offerId.trim() !== "") {
    delete lastBackendReports[offerId];
  }
  if (offersCache) {
    liveState.models = chatOfferRows(offersCache);
  }
}

function rememberBackendReport(offerId, report, runId) {
  if (
    typeof offerId !== "string" ||
    offerId.trim() === "" ||
    typeof runId !== "string" ||
    runId.trim() === "" ||
    !report ||
    typeof report !== "object"
  ) {
    return;
  }
  if (runId !== backendReportRunId) {
    return;
  }
  lastBackendReports[offerId] = { runId, report };
  if (offersCache) {
    liveState.models = chatOfferRows(offersCache);
  }
}

/** A new chat or offer run must not inherit another run's backend facts. */
export function clearBackendReports() {
  for (const key of Object.keys(lastBackendReports)) {
    delete lastBackendReports[key];
  }
  backendReportRunId = "";
  if (offersCache) {
    liveState.models = chatOfferRows(offersCache);
  }
}

/* CID intent uses its current verified offer. Service intent stays exact.
   A workspace with no choice uses the first model on this Home. Any other
   model sends the messages away, so only the person chooses it. */
let selectedLiveOfferId = "";
let selectedContentCid = null;
let selectionEpoch = 0;

/* While Home is asked to keep the model just chosen, the one chosen before gets
   nothing more: no model is selected until Home has answered. */
export const KEEPING_MODEL_STATUS = say("assistant.keeping_this_model_on_this_home");
export const KEEP_FAILED_STATUS = say("assistant.could_not_keep_this_model_on_this_home_select");
export const CHECKING_MODELS_STATUS = say("assistant.checking_models_on_this_home");
export const MODELS_UNREAD_STATUS = say("assistant.could_not_read_the_models_try_again");
export const MODEL_ACTIVATING_STATUS = say("assistant.getting_the_model_ready");
export const MODEL_NOT_READY_STATUS = say("assistant.the_model_is_not_ready_yet_try_again");
let keep = { epoch: -1, word: "" };
/** How the last wish to keep a model stands; "" once there is a newer choice. */
export function modelKeepWord() { return keep.epoch === selectionEpoch ? keep.word : ""; }
export function keepingModel() { return modelKeepWord() === KEEPING_MODEL_STATUS; }

/** Why Assistant cannot say whether the chosen model is there, or "" when it can.
   Asked where no model is selected: not known is not the same as not there. */
export function modelUnknownWord() {
  if (keepingModel()) return KEEPING_MODEL_STATUS;
  if (!liveState.endpointState) return CHECKING_MODELS_STATUS;
  if (liveState.endpointState === "unreachable") return MODELS_UNREAD_STATUS;
  // It is on this Home already, and Assistant looks again by itself.
  if (liveState.catalogModels.some(model => model.activating && (model.cid === selectedContentCid || !liveState.models.length))) {
    return MODEL_ACTIVATING_STATUS;
  }
  const pending = liveCatalogPending();
  // After its last look by itself, Assistant checks no more.
  const looking = liveState.checking || liveRefreshTimer !== null || catalogJoinRetries < CATALOG_JOIN_RETRIES
    ? CHECKING_MODELS_STATUS : MODEL_NOT_READY_STATUS;
  if (!liveState.models.length) return pending ? looking : homeHasSaid ? "" : MODELS_UNREAD_STATUS;
  if (!liveState.catalogRead && (selectedContentCid != null || pending)) return MODELS_UNREAD_STATUS;
  return pending && !liveMenuOffers().length && !liveContentModels().length ? looking : "";
}

export function selectLiveOffer(offerId, modelCid = null) {
  ++selectionEpoch;
  selectedLiveOfferId = typeof offerId === "string" ? offerId : "";
  selectedContentCid = modelCid;
  if (liveState.models.length) liveState.model = choiceLabel(liveState.models, liveState.catalogModels);
  window.dispatchEvent(new CustomEvent("assistant:live-models"));
}

// Explicit user selection retains verified local content. Workspace restore and
// launch hydration continue to use selectLiveOffer without changing retention.
export async function selectLiveOfferForUse(offerId, modelCid = null) {
  const local = liveContentModels().find(model => model.offerId === offerId && (modelCid == null || model.cid === modelCid));
  // A missing catalog mapping cannot turn an admitted offer into an operator choice.
  if (modelCid == null && !local && !ADMITTED_OFFER_ID.test(offerId)) {
    selectLiveOffer(offerId);
    return true;
  }
  const failure = () => new Error(KEEP_FAILED_STATUS);
  const epoch = selectionEpoch;
  const token = getHomeGuiLaunchToken();
  const controller = new AbortController();
  const timeout = setTimeout(() => controller.abort(), 35000);
  keep = { epoch, word: KEEPING_MODEL_STATUS };
  window.dispatchEvent(new CustomEvent("assistant:live-models"));
  try {
    if (!local || !token) throw failure();
    const body = { capsule: "assistant", interface: "elastos.assistant.model", method: "content.retention",
      request_id: newRequestId(), input: { cid: local.cid, keep: true } };
    const response = await fetch(new URL("/api/capsules/interfaces/invoke", window.location.href).href, {
      method: "POST", headers: { "content-type": "application/json", "x-elastos-home-token": token },
      body: JSON.stringify(body), signal: controller.signal,
    });
    const result = await response.json();
    if (!response.ok || result.schema !== "elastos.capsules.invoke-result/v1" || result.status !== "ok"
        || !["capsule", "interface", "method", "request_id"].every(key => result[key] === body[key])
        || result.output?.cid !== local.cid || result.output.kept !== true || result.output.admitted !== true) throw failure();
    if (epoch !== selectionEpoch) return false;
    if (!liveContentModels().some(model => model.cid === local.cid && model.offerId === offerId)) throw failure();
    selectLiveOffer(offerId, local.cid);
    return true;
  } catch {
    // A newer choice stands; that this one failed says nothing about it.
    if (epoch !== selectionEpoch) return false;
    keep = { epoch, word: KEEP_FAILED_STATUS };
    throw failure();
  } finally {
    clearTimeout(timeout);
    window.dispatchEvent(new CustomEvent("assistant:live-models"));
  }
}

export function liveContentChoice() { return selectedContentCid; }
export function liveContentModels() {
  return readyModelChoices(liveState.catalogModels || [], liveState.models.map(m => ({ ...m, id: m.offerId })));
}
/** Offers the menu lists by their offer title. An admitted model is listed only
   through its catalog row (title and CID), never by its raw offer name. */
export function liveMenuOffers() {
  const content = liveContentModels();
  return liveState.models.filter(m => !ADMITTED_OFFER_ID.test(m.offerId) && !content.some(c => c.offerId === m.offerId));
}
/** The admitted model's advertised offer and ready catalog row have not joined. */
export function liveCatalogPending() {
  const content = liveContentModels();
  return liveState.models.some(m => ADMITTED_OFFER_ID.test(m.offerId) && !content.some(c => c.offerId === m.offerId)) ||
    liveState.catalogModels.some(model => model.ready && !liveState.models.some(offer => offer.offerId === model.offerId));
}
/** The catalog model a running preparation is downloading, or null. */
export function liveDownloadingModel() {
  return downloadingModel(liveState.catalogModels || []);
}
function currentChoice(models, content) {
  const offers = models.map(m => ({ ...m, id: m.offerId }));
  // Without a CID, an admitted model waits for its ready catalog row, as in the menu.
  const joined = selectedContentCid != null ? offers : offers.filter(m => !ADMITTED_OFFER_ID.test(m.id)
    || readyModelChoices(content || [], offers).some(row => row.offerId === m.id));
  // An empty workspace may use the first model on this Home; saved CID and service intent stay exact.
  const id = selectedLiveOfferId || (selectedContentCid == null ? joined.find(m => m.routeKind === "local")?.id : "");
  return selectedModelOffer(joined, id, selectedContentCid, content || []);
}
function choiceLabel(models, content) {
  return currentChoice(models, content)?.label ||
    (selectedLiveOfferId || selectedContentCid != null ? say("assistant.chosen_model_unavailable") : say("assistant.choose_a_model"));
}

export function liveOfferChoice() {
  return selectedContentCid != null
    ? currentChoice(liveState.models, liveState.catalogModels)?.offerId || selectedLiveOfferId
    : selectedLiveOfferId;
}

export function selectedLiveOffer() {
  return keepingModel() ? null : currentChoice(liveState.models, liveState.catalogModels) || null;
}
/** The chosen model's name as the menu shows it: the catalog's title for a model of this Home. */
export function selectedModelName() {
  const offer = selectedLiveOffer();
  return liveContentModels().find(model => model.offerId === offer?.offerId)?.title || offer?.label || "";
}

/** Cached offers_list — model menu + Configure panel + probe share it. */
let offersCache = null;
let offersPromise = null;

export async function fetchModelOffers({ force = false } = {}) {
  if (!force && offersCache) {
    return offersCache;
  }
  if (!force && offersPromise) {
    return offersPromise;
  }
  const request = (async () => {
    const data = await modelRunCall("offers_list");
    // No list is not a list without models.
    if (!Array.isArray(data?.offers)) throw contractError("bad_offers", say.english("assistant.the_list_of_models_is_malformed"));
    if (offersPromise === request) {
      offersCache = data;
      // Mode controls follow the same read the chat picker uses (boot, "Refresh models", probes).
      window.dispatchEvent(new CustomEvent("assistant:model-offers", { detail: data }));
    }
    return data;
  })()
    .finally(() => {
      if (offersPromise === request) offersPromise = null;
    });
  offersPromise = request;
  return request;
}

/**
 * A current successful offers read must contain the exact chosen text offer.
 * Refresh ownership applies only to readiness, never to accepted run settlement.
 */
export async function probeLiveInference({ force = false } = {}) {
  const now = Date.now();
  if (!force && (liveState.checking || now - liveState.checkedAt < PROBE_TTL_MS)) {
    return probePromise ? probePromise.then(getLiveInferenceState) : getLiveInferenceState();
  }
  const epoch = ++probeEpoch;
  liveState.checking = true;
  probePromise = (async () => {
    try {
      /* Reachability and offers in one call: the 0.7.1 model-provider contract
         is offers_list / runs_*; it has no ping. */
      const [offers, content] = await Promise.all([
        fetchModelOffers({ force: true }),
        fetch(new URL("/api/capsules/catalog", window.location.href).href, {
          headers: { "x-elastos-home-token": getHomeGuiLaunchToken() },
        }).then(async response => {
          const catalog = response.ok ? await response.json() : null;
          // Only Home's own answer says that it offers no models that run on it.
          if (catalog) {
            homeHasSaid = true;
            onlineOnly = catalog.model_catalog_state === "unconfigured";
            localModels = !catalog.policy?.left_out?.includes("models");
          }
          return catalog?.model_catalog_state === "unavailable" ? null : catalogModels(catalog);
        }).catch(() => null),
      ]);
      if (epoch !== probeEpoch) return;
      probedAt = performance.now();
      const models = chatOfferRows(offers);
      if (!models.length) {
        publishLiveState({
          checking: false,
          model: "",
          endpointState: "no-model-offers",
          reason: "no-model-offers",
          onlineOnly,
          checkedAt: Date.now(),
          models: [],
          catalogModels: content || [],
          catalogRead: Boolean(content),
        });
        return;
      }
      publishLiveState({
        checking: false,
        model: choiceLabel(models, content || []),
        endpointState: "model-offers",
        reason: "ready",
        checkedAt: Date.now(),
        models,
        catalogModels: content || [],
        catalogRead: Boolean(content),
      });
    } catch (error) {
      if (epoch !== probeEpoch) return;
      publishLiveState({
        checking: false,
        model: "",
        endpointState: "unreachable",
        reason: String(error?.code || error?.message || "unreachable"),
        checkedAt: Date.now(),
        models: [],
        catalogModels: [],
        catalogRead: false,
      });
    } finally {
      if (epoch === probeEpoch) probePromise = null;
    }
  })();
  await probePromise;
  return getLiveInferenceState();
}

/** Home counts the bytes of the whole input and refuses one over the offer's limit. */
function inputFits(offer, compiled) {
  if (!offer?.inputBytesLimit) return true;
  const { input } = textRunCreateBody({ offer, messages: compiled.messages, requestId: "size",
    maxOutputTokens: compiled.manifest.outputReserve });
  return new TextEncoder().encode(JSON.stringify(input)).length <= offer.inputBytesLimit;
}

/** Gather → compile → serialize. This is the only live context-policy owner. */
export function compileLiveContext({
  session = null,
  sessionMessages = null,
  currentInput = null,
  systemPrompt,
  notes,
  maxTokens,
  capabilities = TEXT_CONTRACT_CAPABILITIES,
  degradedFallback = false,
  debug = false,
} = {}) {
  const offer = selectedLiveOffer();
  const effectiveCapabilities = capabilitiesForOffer(offer, capabilities);
  // What a new reply replaces is no part of the question for it.
  const raw = (sessionMessages || session?.messages || []).filter((message) => !message?.replaced);
  let { history, currentInput: splitCurrent } = splitSessionMessages(raw);
  const current = currentInput || splitCurrent;
  if (degradedFallback) {
    history = history.slice(-EMERGENCY_HISTORY_MESSAGE_LIMIT);
  }
  const onThisHome = offer?.routeKind === "local";
  const instruction = normalizeLiveSystemPrompt(systemPrompt);
  const system = onThisHome ? instruction : instruction.replace(RUNS_HERE, "");
  const constraints = [
    {
      id: "system",
      kind: "system_policy",
      role: "system",
      authority: "system",
      content: system,
      sourceRef: "systemPrompt",
      mustInclude: true,
      reason: "mandatory",
    },
  ];
  // The notes are for models on this Home. No other model gets them.
  const noteText = onThisHome ? normalizeAgentNotes(notes) : "";
  if (noteText) {
    constraints.push({
      id: "runtime-notes",
      kind: "runtime_context",
      role: "system",
      authority: "runtime",
      content: `On-Home notes (runtime · host-persisted; not a user message):\n${noteText}`,
      sourceRef: "agentNotes",
      mustInclude: true,
      reason: "mandatory",
    });
  }
  const thinkingChars = (Array.isArray(raw) ? raw : []).reduce(
    (n, m) => n + String(m?.thinking || "").length,
    0,
  );
  const earlier = history;
  let compiled;
  for (;;) {
    compiled = attachProviderPayload(compileContext({
      history,
      leftOut: earlier.slice(0, earlier.length - history.length),
      currentInput: current,
      constraints,
      intent: "",
      budget: makeBudget(effectiveCapabilities.context, clampLiveMaxTokens(maxTokens)),
      capabilities: effectiveCapabilities,
      transcriptChars: transcriptCharCount(raw),
      thinkingChars,
    }));
    if (inputFits(offer, compiled)) break;
    // The oldest messages make room for the newer ones.
    if (!history.length) throw contractError("message_too_long", say.english("assistant.this_message_is_too_long_for_this_model"));
    history = history.slice(history.length > EMERGENCY_HISTORY_MESSAGE_LIMIT ? -EMERGENCY_HISTORY_MESSAGE_LIMIT : 1);
  }
  compiled.manifest.offerId = offer?.offerId || "";
  logContextManifest(compiled.manifest, compiled.invariants, { debug });
  return compiled;
}

let liveStreamEpoch = 0;
let activeRun = null;

export function abortLiveChatStream() {
  const run = activeRun;
  if (!run) return Promise.resolve();
  run.cancelRequested = true;
  run.onStop?.();
  if (run.endPause) {
    run.endPause();
    return Promise.resolve();
  }
  if (run.cancelPromise) return run.cancelPromise;
  run.patch({ state: TurnState.CANCEL_PENDING, completedAt: null });
  if (!run.id) return Promise.resolve();
  const runId = run.id;
  run.cancelPromise = modelRunCall("runs_cancel", { run_id: runId, request_id: newRequestId() }, AbortSignal.timeout(LOOK_PATIENCE_MS))
    .catch(() => {
      // The next press asks Home again.
      run.cancelPromise = null;
      if (activeRun === run) {
        run.patch({ state: TurnState.SETTLEMENT_UNKNOWN, completedAt: null });
      }
    });
  return run.cancelPromise;
}

/** Per turn, the id of the run this page began for it, once Home names it. */
const newRunIds = new Map();

/** Stop the run of a turn whose chat goes away, whether the page still follows
    it or not. A run without an id yet is stopped when the id arrives. */
export function cancelModelTurn(turn) {
  if (!unresolvedModelTurn(turn)) return;
  if (turn.providerRunId) cancelLeftRun(turn.providerRunId);
  else void newRunIds.get(turn.turnId)?.then(cancelLeftRun);
}

function cancelLeftRun(runId) {
  modelRunCall("runs_cancel", { run_id: runId, request_id: newRequestId() }).catch(() => {});
}

/* Detach the UI from the in-flight run WITHOUT cancelling it. The model contract
   runs server-side (runs_events is a client cursor-poll, not a held connection),
   so the run continues; the UI simply stops consuming its events. Navigation-away
   uses this so a long generation isn't killed; explicit Stop still uses
   abortLiveChatStream (runs_cancel). */
export function detachLiveChatStream() {
  // Between two askings nothing runs, and the turn is saved as refused.
  if (activeRun?.endPause) activeRun.endPause();
  else activeRun?.patch({ state: TurnState.SETTLEMENT_UNKNOWN, completedAt: null });
  liveStreamEpoch += 1;
  activeRun = null;
}

export function unresolvedModelTurn(turn) {
  return turn?.attachmentAllowed !== false && (!turn?.actorCapsule || turn.actorCapsule === "assistant") && Boolean(turn?.providerRunId || turn?.createRequestId) && !turn.completedAt && ![TurnState.COMPLETED, TurnState.FAILED, TurnState.STOPPED].includes(turn.state);
}

export async function modelRunCall(op, body = {}, signal = undefined) {
  const token = getHomeGuiLaunchToken();
  if (!token) {
    const error = new Error(say.english("assistant.missing_home_launch_token_in_home_gui_shell"));
    error.code = "missing-home-launch-token";
    error.preDispatchRefusal = true;
    throw error;
  }
  const res = await fetch(
    new URL(`/api/provider/model/${op}`, window.location.href).href,
    {
      method: "POST",
      headers: {
        "content-type": "application/json",
        "x-elastos-home-token": token,
      },
      body: JSON.stringify(body),
      signal,
    },
  );
  const data = await res.json().catch((error) => {
    // An answer that broke off on its way says nothing. Of a Stop, Home's yes is enough.
    if (res.ok && op !== "runs_cancel") throw error;
    return {};
  });
  if (!res.ok || data?.status === "error") {
    const error = new Error(data?.message || data?.code || say.english("assistant.model_op_failed_status", { op, status: res.status }));
    error.code = data?.code || "model_error";
    error.status = res.status;
    if (typeof data?.reason === "string" && data.reason) error.reason = data.reason;
    if (data?.code === "approval_required") error.approvalOfferId = body.offer_id;
    const expiredRefusal = op === "runs_create" && res.status === 409 && isExpiredInvocationRefusal(data, body);
    if (expiredRefusal) {
      error.reason = "request_expired";
      error.message = say("assistant.this_request_is_no_longer_valid_check_the");
    }
    error.preDispatchRefusal =
      data?.code === "approval_required" || data?.code === "approval_denied"
      || expiredRefusal
      // Home's own refusal before it asks any model.
      || (op === "runs_create" && res.status === 403 && data?.code === "hosted_run_admin_only")
      || (op === "runs_create" && res.status === 409
        && /^remote:[A-Za-z0-9_-]{1,128}:[A-Za-z0-9_.:-]{1,160}$/.test(body.offer_id)
        && data?.code === "remote_model_invocation_refused"
        && data?.refusal?.schema === "elastos.model.invocation-refusal/v1"
        && data.refusal.scope === "invocation" && data.refusal.dispatch === "not_started"
        && data.refusal.request_id === body.request_id && data.refusal.offer_id === body.offer_id);
    throw error;
  }
  return data?.data ?? data;
}

const CONTRACT_POLL_MS = 250;
/* While words come, and at the beginning, when the first are expected. On the
   computer that runs Home a look costs 3 ms of its processor and nothing on the
   line. From anywhere else it costs 3 kB of data, so there the pace stays. */
const QUICK_LOOKS = 50;
/* A phone changes its network, or a tunnel is away for a moment. The answer goes
   on in Home, and a look only reads. So the page looks again before it says that
   it lost the answer. */
const MISSED_LOOK_PAUSES_MS = [250, 500, 1000, 2000, 4000, 8000];
const LOOK_PATIENCE_MS = 20000;
/* Home takes a question or refuses it within half a minute. After a whole one the
   page says that it does not know, and is free again. The request stays open:
   when Home names the run after all, the answer goes on in its chat. */
const CREATE_PATIENCE_MS = 60000;
const lookIsMissed = (error) => error?.code === undefined && error?.status === undefined || error?.name === "TimeoutError"
  || [502, 504].includes(error?.status);
const QUICK_POLL_MS = /^(localhost|127\.0\.0\.1|\[::1\])$/.test(globalThis.window?.location?.hostname ?? "") ? 100 : CONTRACT_POLL_MS;

/* A local model gives one answer at a time. Some questions wait for it in line,
   and one more is refused before it begins. The page then asks again by itself.
   Home keeps a record of every asking for an hour, so the pauses grow, and after
   five minutes the person decides. */
const BUSY_PAUSES_MS = [3000, 5000, 8000, 12000, 20000];
const BUSY_PATIENCE_MS = 5 * 60 * 1000;

/** The time since now. While the computer sleeps one of these clocks can stand
    still, and the other can be put back. */
function stopwatch() {
  const [day, page] = [Date.now(), performance.now()];
  return () => Math.max(Date.now() - day, performance.now() - page);
}

function newRequestId() {
  return globalThis.crypto?.randomUUID
    ? globalThis.crypto.randomUUID()
    : `req-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 10)}`;
}

/**
 * Stream a chat turn through the typed model contract: runs_create on the
 * selected text offer, then runs_events cursor-poll by after_sequence.
 * onDelta({ reasoningDelta, contentDelta, done, seq }) is called as text_delta
 * events arrive; Stop requests cancellation and keeps reading Runtime settlement.
 * onWaiting(waiting, ahead, refused): the question is in line behind others, or
 * the line had no room for it and the page asks again. onNamedLate(): Home named
 * the run when this page did not wait for that any more.
 * Full strings are joined once after unlock — not on every poll.
 */
export function streamChatViaContract(messages, options = {}) {
  // The page can stop waiting while the turn still waits for its run.
  return new Promise((resolve, reject) => {
    followTurn(messages, { ...options, giveUp: reject }).then(resolve, reject);
  });
}

async function followTurn(
  messages,
  {
    onDelta,
    onAccepted,
    onState,
    onWaiting,
    onStop,
    onMissed,
    onNamedLate,
    giveUp,
    maxTokens = DEFAULT_LIVE_MAX_TOKENS,
    requestedEffort = "medium",
    contextManifest = null,
    turnManifest = null,
    inputParts = [],
  } = {},
) {
  detachLiveChatStream();
  const epoch = liveStreamEpoch;
  if (contextManifest) {
    assertProviderPayloadUnchanged(messages, contextManifest.providerPayloadHash);
  }
  let startedAt = Date.now();
  /* Reasoning effort is recorded on the manifest, never faked via prompt text. */
  const reasoning = resolveReasoningPolicy(requestedEffort);
  const manifest = contextManifest
    ? {
        ...contextManifest,
        requestedEffort: reasoning.requested,
        effectiveEffort: reasoning.effective,
        effortDegraded: reasoning.degraded,
      }
    : { requestedEffort: reasoning.requested, effectiveEffort: reasoning.effective, effortDegraded: reasoning.degraded };
  const turn =
    turnManifest ||
    turnStorePut(
      createTurnManifest({
        turnId: newTurnId(),
        inputParts,
        reasoning,
        contextManifest: manifest,
        startedAt,
      }),
    );
  turnStorePut(turn);
  const patch = (fields) => {
    const next = turnStorePatch(turn.turnId, fields) || turn;
    onState?.(next);
    return next;
  };
  const run = { id: turn.providerRunId || null, patch, cancelRequested: false, cancelPromise: null, endPause: null, onStop };
  activeRun = run;
  if (turn.createRequestId && !turn.providerRunId) {
    activeRun = null;
    throw contractError("run_acceptance_unknown", say.english("assistant.run_acceptance_is_unknown_start_a_new_chat"));
  }
  /* The typed text input has no sampling knobs; the offer's policy owns them.
     maxTokens shaped the context budget upstream and stays on the manifest. */
  void clampLiveMaxTokens(maxTokens);
  const offer = selectedLiveOffer();
  if (!offer && !turn.providerRunId) {
    activeRun = null;
    throw contractError("no_model_offers", say.english("assistant.no_text_model_offer_on_this_home"));
  }
  if (!turn.providerRunId && manifest.offerId && offer?.offerId !== manifest.offerId) {
    activeRun = null;
    throw contractError("model_selection_changed", say.english("assistant.selected_model_changed_while_context_was"));
  }
  const resuming = Boolean(turn.providerRunId);
  let waiting = false;
  let ahead;
  /** A question to Home that only reads, so it can be asked again. Null: the
      person has left the chat. */
  const look = async (op, body) => {
    for (let missed = 0; ; missed += 1) {
      try {
        const answer = await modelRunCall(op, { ...body, request_id: newRequestId() }, AbortSignal.timeout(LOOK_PATIENCE_MS));
        if (missed && activeRun === run && !run.cancelRequested) {
          onMissed?.(false);
          if (waiting) onWaiting?.(true, ahead);
        }
        return answer;
      } catch (error) {
        const pause = MISSED_LOOK_PAUSES_MS[missed];
        // Who has pressed Stop waits for nothing more.
        if (!pause || run.cancelRequested || !lookIsMissed(error)) throw error;
        if (activeRun !== run) return null;
        onMissed?.(true);
        await new Promise((resolve) => setTimeout(resolve, pause));
        if (activeRun !== run) return null;
      }
    }
  };
  let created;
  let runId;
  let named = null;
  // One promise for the turn: who stops it meanwhile stops the run that began last.
  if (!resuming) newRunIds.set(turn.turnId, new Promise((resolve) => { named = resolve; }));
  const waited = stopwatch();
  for (let asked = 0; ; asked += 1) {
    const createRequestId = resuming ? null : newModelRequestId();
    if (!resuming) {
      backendReportRunId = "";
      forgetBackendReport(offer?.offerId);
      // The turn keeps which model answers it: after a reload the list may come later than the answer.
      patch({ createRequestId, providerRunId: null, state: TurnState.SUBMITTED, completedAt: null, error: null,
        model: offer.label, onThisHome: offer.routeKind === "local" });
    }
    const unanswered = !resuming && setTimeout(() => {
      if (activeRun !== run) return;
      activeRun = null;
      patch({ state: TurnState.SETTLEMENT_UNKNOWN, error: "run_acceptance_unknown", completedAt: null });
      giveUp(contractError("run_acceptance_unknown", say.english("assistant.run_acceptance_is_unknown_start_a_new_chat")));
    }, CREATE_PATIENCE_MS);
    try {
      created = resuming
        ? await look("runs_get", { run_id: turn.providerRunId })
        : await modelRunCall("runs_create", textRunCreateBody({
            offer, messages, requestId: createRequestId,
            maxOutputTokens: manifest.outputReserve,
          }));
      if (resuming && !created) return { detached: true, turnManifest: turn };
      runId = typeof created?.run_id === "string" ? created.run_id : "";
      if (!runId || runId.trim() !== runId || runId.length > 80 || (resuming && runId !== turn.providerRunId)) {
        throw contractError("no_run_id", say.english("assistant.contract_returned_no_run_id"));
      }
    } catch (error) {
      if (activeRun === run) activeRun = null;
      if (!resuming) {
        const refused = error.preDispatchRefusal === true;
        patch({ state: refused ? TurnState.FAILED : TurnState.SETTLEMENT_UNKNOWN,
          error: refused ? error.code : "run_acceptance_unknown", completedAt: refused ? Date.now() : null,
          ...(error.approvalOfferId ? { approvalOfferId: error.approvalOfferId } : {}) });
        if (!refused) throw contractError("run_acceptance_unknown", say.english("assistant.run_acceptance_is_unknown_start_a_new_chat"));
      }
      throw error;
    } finally {
      clearTimeout(unanswered);
    }
    const pause = BUSY_PAUSES_MS[Math.min(asked, BUSY_PAUSES_MS.length - 1)];
    if (resuming || activeRun !== run || run.cancelRequested
        || created.terminal?.error?.code !== "model_busy" || offer.routeKind !== "local"
        || waited() + pause > BUSY_PATIENCE_MS) {
      break;
    }
    patch({ providerRunId: runId, state: TurnState.FAILED, error: "model_busy", completedAt: Date.now() });
    onWaiting?.(true, undefined, true);
    await new Promise((resolve) => {
      const timer = setTimeout(resolve, pause);
      run.endPause = () => { clearTimeout(timer); resolve(); };
    });
    run.endPause = null;
    if (activeRun !== run) return { detached: true, turnManifest: turn };
    // Stop ends the wait, and so does a computer that slept: the refusal stands.
    if (run.cancelRequested || waited() > BUSY_PATIENCE_MS) break;
    startedAt = Date.now();
  }
  if (resuming && activeRun !== run) {
    return { detached: true, turnManifest: turn };
  }
  let afterSequence = !resuming && Number.isInteger(Number(created?.sequence_cursor))
    ? Number(created.sequence_cursor)
    : 0;
  run.id = runId;
  // The menu may show another model by now; Home says which one a run it kept was given to.
  const runOfferId = resuming ? created.offer_id : offer.offerId;
  named?.(runId);
  if (activeRun === run) backendReportRunId = runId;
  patch({
    providerRunId: runId,
    state: TurnState.SUBMITTED,
    error: null,
  });

  let seq = 0;
  let streamedChars = 0;
  /* Of the shown words, those that Home has on record. The others were shown
     from `live_text`, and the next event on record begins with them. */
  let recordedChars = 0;
  let looks = 0;
  const emit = (reasoningDelta, contentDelta, done = false) =>
    onDelta?.({ reasoningDelta, contentDelta, done, seq });
  const finish = (extra = {}) => {
    const next = extra.detached ? turn : patch({
      state: extra.settlementUnknown ? TurnState.SETTLEMENT_UNKNOWN : extra.aborted ? TurnState.STOPPED : TurnState.COMPLETED,
      completedAt: Date.now(),
      ...(extra.outputUnretained ? { outputRetained: false } : {}),
    });
    return {
      usage: null,
      latencyMs: Date.now() - startedAt,
      aborted: false,
      seq,
      reasoning,
      contextHash: manifest.semanticContextHash || manifest.contextHash,
      providerPayloadHash: manifest.providerPayloadHash,
      ...extra,
      turnManifest: next,
    };
  };
  const settleFromTerminal = (terminal) => {
    if (!terminal || typeof terminal !== "object") {
      return null;
    }
    if (terminal.status === "completed") {
      if (terminal.outputRetained === false) {
        return finish({ outputUnretained: true });
      }
      const finalText = terminalOutputText(terminal.output);
      if (finalText && streamedChars === 0) {
        seq += 1;
        emit("", finalText, false);
      }
      return finish();
    }
    if (terminal.status === "cancelled") {
      return finish({ aborted: true, homeLocked: terminal.error?.code === "home_locked" });
    }
    if (terminal.status === "settlement_unknown") {
      return finish({ settlementUnknown: true });
    }
    const detail = terminal.error && typeof terminal.error === "object" ? terminal.error : {};
    const code = String(detail.code || terminal.status || "run_failed");
    patch({ state: TurnState.FAILED, completedAt: Date.now(), error: code.slice(0, 120) });
    throw contractError(
      code,
      String(detail.message || say("assistant.run_status", { status: terminal.status })),
    );
  };
  const createdTerminal = created.terminal && typeof created.terminal === "object" ? created.terminal : null;
  rememberBackendReport(runOfferId, createdTerminal?.backend_report, runId);
  if (createdTerminal && created.output_retained === false) {
    createdTerminal.outputRetained = false;
  }
  // Whoever opens the chat again reads the answer. Here nobody would see it.
  const unread = activeRun !== run && createdTerminal?.status === "completed";
  if (!createdTerminal || unread) {
    patch({ state: activeRun === run ? TurnState.STREAMING : TurnState.SETTLEMENT_UNKNOWN, completedAt: null });
  }
  if (activeRun === run) onAccepted?.({ run_id: runId, turnId: turn.turnId });
  if (!createdTerminal && run.cancelRequested) {
    if (activeRun === run) void abortLiveChatStream();
    else cancelLeftRun(runId);
  }
  // After what is settled below.
  if (activeRun !== run) queueMicrotask(() => onNamedLate?.());
  if (unread) return finish({ detached: true });

  try {
    if (createdTerminal) {
      return settleFromTerminal(createdTerminal);
    }
    for (;;) {
      if (epoch !== liveStreamEpoch || activeRun !== run) {
        return finish({ detached: true });
      }
      const page = await look("runs_events", { run_id: runId, after_sequence: afterSequence });
      if (epoch !== liveStreamEpoch || activeRun !== run) {
        return finish({ detached: true });
      }
      const applied = applyRunEventsPage(page, afterSequence);
      rememberBackendReport(runOfferId, applied.backendReport, runId);
      if (applied.waiting !== undefined) waiting = applied.waiting;
      if (applied.waiting !== undefined || (waiting && applied.ahead !== ahead)) onWaiting?.(waiting, applied.ahead);
      ahead = applied.ahead;
      afterSequence = applied.nextCursor;
      let eventsInSlice = 0;
      let sliceStart = Date.now();
      for (const delta of applied.textDeltas) {
        if (epoch !== liveStreamEpoch || activeRun !== run) {
          return finish({ detached: true });
        }
        const fresh = delta.slice(Math.max(0, streamedChars - recordedChars));
        recordedChars += delta.length;
        if (!fresh) continue;
        seq += 1;
        streamedChars += fresh.length;
        emit("", fresh, false);
        eventsInSlice += 1;
        if (eventsInSlice >= YIELD_EVENT_SLICE || Date.now() - sliceStart >= YIELD_MS) {
          await yieldToBrowser();
          eventsInSlice = 0;
          sliceStart = Date.now();
        }
      }
      if (epoch !== liveStreamEpoch || activeRun !== run) {
        return finish({ detached: true });
      }
      const live = (applied.liveText || "").slice(streamedChars - recordedChars);
      if (live) {
        seq += 1;
        streamedChars += live.length;
        emit("", live, false);
      }
      const terminal = applied.terminal || (!applied.hasMore ? created.terminal : null);
      const settled = settleFromTerminal(terminal);
      if (settled) {
        return settled;
      }
      if (applied.hasMore) {
        continue;
      }
      looks += 1;
      const quick = looks < QUICK_LOOKS || live || applied.textDeltas.length;
      await new Promise((resolve) => setTimeout(resolve, quick ? QUICK_POLL_MS : CONTRACT_POLL_MS));
    }
  } finally {
    if (activeRun === run) {
      activeRun = null;
    }
  }
}
