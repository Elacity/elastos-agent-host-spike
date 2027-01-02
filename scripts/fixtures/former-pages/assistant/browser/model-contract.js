/* Typed model contract — pure functions, no DOM.

   The Home Agent talks to the model-provider only through the Runtime's
   typed operations: offers_list, runs_create, runs_events, runs_cancel.
   Offers come from the provider; nothing here names an offer. The event page
   is validated the way Assistant validates it: a monotonic cursor, strictly
   increasing sequences, a terminal event ends the run. */

import "./words.js";
export const MODEL_TEXT_INPUT_SCHEMA = "elastos.model.input.text/v1";
export const MODEL_TEXT_INPUT_V2_SCHEMA = "elastos.model.input.text/v2";
export const MODEL_TEXT_OUTPUT_SCHEMA = "elastos.model.output.text/v1";

/** Capture once before persistence or network work; retained retries reuse it. */
export function newModelRequestId(nowMs = Date.now(), cryptoRef = globalThis.crypto) {
  if (!Number.isSafeInteger(nowMs) || nowMs <= 0 || typeof cryptoRef?.randomUUID !== "function") {
    throw contractError("request_id_unavailable", say.english("assistant.a_fresh_request_id_is_unavailable"));
  }
  const nonce = cryptoRef.randomUUID();
  if (typeof nonce !== "string" || !/^[A-Za-z0-9_.:-]{1,128}$/.test(nonce)) {
    throw contractError("request_id_unavailable", say.english("assistant.a_fresh_request_id_is_unavailable"));
  }
  return `model-v1:${nowMs}:${nonce}`;
}

/** This invocation's provider refusal does not settle an earlier lost create. */
export function isExpiredInvocationRefusal(payload, body) {
  const refusal = payload?.refusal;
  return payload?.status === "error"
    && ["model_invocation_refused", "remote_model_invocation_refused"].includes(payload.code)
    && payload.reason === "request_expired"
    && refusal?.schema === "elastos.model.invocation-refusal/v1"
    && refusal.scope === "invocation" && refusal.dispatch === "provider_refused"
    && /^sha256:[0-9a-f]{64}$/.test(refusal.input_hash)
    && ["request_id", "offer_id", "operation"].every(key => refusal[key] === body[key]);
}

const TEXT_MODALITY = "text/plain";

/** Offers that take text and answer with text, exactly as the provider lists them. */
export function eligibleTextOffers(payload) {
  const offers = Array.isArray(payload?.offers)
    ? payload.offers
    : Array.isArray(payload?.data?.offers)
      ? payload.data.offers
      : [];
  return offers.filter(
    (offer) =>
      offer &&
      typeof offer.id === "string" &&
      offer.id.trim() !== "" &&
      typeof offer.title === "string" &&
      typeof offer.operation === "string" &&
      Array.isArray(offer.input_modalities) &&
      Array.isArray(offer.output_modalities) &&
      offer.input_modalities.includes(TEXT_MODALITY) &&
      offer.output_modalities.includes(TEXT_MODALITY),
  );
}

function backendFactText(fact, fallback = "") {
  if (!fact || typeof fact !== "object") {
    return fallback;
  }
  if (fact.status === "unknown") {
    return fallback;
  }
  if (fact.status === "reported") {
    const value = fact.value;
    if (typeof value === "string" && value.trim() !== "") {
      return value.trim();
    }
    if (value && typeof value === "object") {
      const amount = typeof value.value === "string" ? value.value.trim() : "";
      const unit = typeof value.unit === "string" ? value.unit.trim() : "";
      if (amount && unit) {
        return `${amount} ${unit}`;
      }
      if (amount) {
        return amount;
      }
    }
  }
  return fallback;
}

function reportedRunFact(fact) {
  if (!fact || typeof fact !== "object") {
    return "";
  }
  if (fact.status === "unknown") {
    return say("assistant.not_reported");
  }
  return backendFactText(fact, say("assistant.not_reported"));
}

function offerPolicyLimits(policy) {
  if (!policy || typeof policy !== "object") {
    return "";
  }
  const parts = [];
  if (Number.isFinite(Number(policy.concurrency_limit))) {
    const count = Number(policy.concurrency_limit);
    parts.push(say("assistant.count_runs_at_a_time", { count }));
  }
  if (Number.isFinite(Number(policy.input_bytes_limit))) {
    parts.push(say("assistant.prompts_up_to_input_bytes_limit_bytes", { input_bytes_limit: Number(policy.input_bytes_limit) }));
  }
  if (Number.isFinite(Number(policy.runtime_ms_limit))) {
    const ms = Number(policy.runtime_ms_limit);
    parts.push(ms % 1000 === 0 ? say("assistant.ms_seconds", { ms: ms / 1000 }) : say("assistant.ms_ms", { ms }));
  }
  return parts.join("; ");
}

function hostedObject(offer) {
  return offer?.hosted && typeof offer.hosted === "object" ? offer.hosted : null;
}

function remoteServiceName(offer) {
  return typeof offer?.remote_service?.display_name === "string" && offer.remote_service.display_name.trim() !== ""
    ? offer.remote_service.display_name.trim()
    : "";
}

/** Route that will execute the selected offer. */
export function offerRouteKind(offer) {
  const hosted = hostedObject(offer);
  const remote = offer?.remote_service && typeof offer.remote_service === "object";
  if (hosted && remote) {
    return "remote_hosted";
  }
  if (hosted) {
    return "hosted";
  }
  if (remote) {
    return "remote";
  }
  return "local";
}

/** Short route line under an instance name. */
export function offerRouteSubtitle(offer) {
  const hosted = hostedObject(offer);
  const kind = offerRouteKind(offer);
  const remoteName = remoteServiceName(offer);
  const processor =
    typeof hosted?.backend_provider_label === "string" && hosted.backend_provider_label.trim() !== ""
      ? hosted.backend_provider_label.trim()
      : "";
  if (kind === "hosted") {
    return say("assistant.processor_hosted", { processor: processor || say("assistant.hosted") });
  }
  if (kind === "remote") {
    return remoteName ? say("assistant.via_remote_name", { remoteName }) : say("assistant.via_another_home");
  }
  if (kind === "remote_hosted") {
    return remoteName ? say("assistant.via_remote_name", { remoteName }) : say("assistant.via_another_home");
  }
  return say("assistant.this_home_local");
}

function promptDestination(kind, facts) {
  if (kind === "remote_hosted") {
    const home = facts.intermediary || say("assistant.another_home");
    const processor = facts.processor || say("assistant.a_hosted_processor");
    return say("assistant.home_then_processor", { home, processor });
  }
  if (kind === "hosted") {
    return facts.processor || say("assistant.a_hosted_processor");
  }
  if (kind === "remote") {
    return facts.intermediary || say("assistant.another_home");
  }
  return say("assistant.this_home");
}

function privacyLabel(kind, facts) {
  if (kind === "remote_hosted" && !facts.privacy) {
    return say("assistant.the_provider_home_and_processor_receive", { processor: facts.processor || say("assistant.the_hosted_processor") });
  }
  if (kind === "hosted" || kind === "remote_hosted") {
    return facts.privacy || say("assistant.not_reported");
  }
  if (kind === "remote") {
    return say("assistant.the_prompt_leaves_this_home");
  }
  return say("assistant.this_home_keeps_the_prompt");
}

function availabilityLabel(kind, facts) {
  if (kind === "remote_hosted") {
    return facts.intermediary ? say("assistant.through_intermediary", { intermediary: facts.intermediary }) : say("assistant.through_another_home");
  }
  if (kind === "hosted") {
    return say("assistant.hosted");
  }
  if (kind === "remote") {
    return facts.intermediary ? say("assistant.through_intermediary", { intermediary: facts.intermediary }) : say("assistant.through_another_home");
  }
  return say("assistant.on_this_home");
}

function offerDetailRows(kind, facts) {
  const rows = [];
  const push = (term, value) => {
    if (typeof value === "string" && value.trim() !== "") {
      rows.push({ term, value: value.trim() });
    }
  };
  push(say("assistant.processor"), kind === "local" ? say("assistant.this_home") : facts.processor || facts.intermediary);
  push(say("assistant.prompt_destination"), facts.destination);
  push(say("assistant.payer"), facts.payer === say.english("assistant.this_home_2") ? say("assistant.this_home") : facts.payer);
  push(say("assistant.limits"), facts.limits);
  push(say("assistant.privacy"), privacyLabel(kind, facts));
  push(say("assistant.availability"), availabilityLabel(kind, facts));
  push(say("assistant.cost"), facts.cost);
  return rows;
}

/** Selection facts the Assistant model picker must show. */
export function offerSelectionFacts(offer, backendReport = null) {
  const hosted = hostedObject(offer);
  const kind = offerRouteKind(offer);
  const remoteName = remoteServiceName(offer);
  const requestedModel =
    (typeof hosted?.requested_selector === "string" && hosted.requested_selector.trim() !== ""
      ? hosted.requested_selector.trim()
      : "") || (typeof offer?.title === "string" ? offer.title : "");
  const resolvedModel = reportedRunFact(backendReport?.resolved_model);
  const processor = typeof hosted?.backend_provider_label === "string" && hosted.backend_provider_label.trim() !== ""
    ? hosted.backend_provider_label.trim()
    : "";
  const intermediary = remoteName
    || (typeof hosted?.intermediary === "string" && hosted.intermediary.trim() !== ""
      ? hosted.intermediary.trim()
      : "");
  const reportedPayer = typeof hosted?.payer === "string" && hosted.payer.trim() !== ""
    ? say.again(hosted.payer.trim())
    : kind === "remote_hosted"
      ? say("assistant.this_home_2")
      : kind === "hosted"
        ? say("assistant.this_home_2")
        : "";
  const payer = kind === "remote_hosted" && [say("assistant.this_home_2"), say.english("assistant.this_home_2")].includes(reportedPayer)
    ? remoteName ? say("assistant.provider_home_remote_name", { remoteName }) : say("assistant.provider_home")
    : reportedPayer;
  const provider = kind === "remote_hosted"
    ? processor || say("assistant.hosted_provider")
    : kind === "hosted"
      ? processor || say("assistant.hosted_provider")
      : kind === "remote"
        ? remoteName || say("assistant.remote_home")
        : say("assistant.this_home_2");
  const execution = kind === "remote_hosted"
    ? say("assistant.via_intermediary_processor_payer_payer", { intermediary: intermediary || say("assistant.remote_home"), processor: processor || say("assistant.hosted_provider"), payer: payer || say("assistant.this_home_2") })
    : kind === "hosted"
      ? say("assistant.hosted_via_provider", { provider })
      : kind === "remote"
        ? say("assistant.via_remote_name", { remoteName: remoteName || say("assistant.remote_home") })
        : say("assistant.this_home_2");
  const privacy = kind === "hosted" || kind === "remote_hosted"
    ? typeof hosted?.privacy_policy_ref === "string" && hosted.privacy_policy_ref.trim() !== ""
      ? hosted.privacy_policy_ref.trim()
      : ""
    : "";
  const cost = reportedRunFact(backendReport?.cost);
  const fallback = kind === "hosted" || kind === "remote_hosted"
    ? typeof hosted?.upstream_routing_fallback_assertion === "string" &&
      hosted.upstream_routing_fallback_assertion.trim() !== ""
      ? hosted.upstream_routing_fallback_assertion.trim()
      : ""
    : "";
  const limits = offerPolicyLimits(offer?.policy);
  const routeSubtitle = offerRouteSubtitle(offer);
  const facts = {
    requestedModel,
    resolvedModel,
    provider,
    execution,
    limits,
    privacy,
    cost,
    fallback,
    intermediary,
    processor,
    payer,
    routeSubtitle,
    summary: `${typeof offer?.title === "string" ? offer.title : requestedModel}. ${routeSubtitle}`,
  };
  facts.destination = promptDestination(kind, facts);
  facts.detailRows = offerDetailRows(kind, facts);
  return facts;
}

function offerRowDetail(offer, facts) {
  return facts.routeSubtitle || offerRouteSubtitle(offer);
}

/** Menu rows for the composer's model chip; the id carries the offer. */
export function textOfferRows(offers, backendReports = {}) {
  return offers.map((offer) => {
    const facts = offerSelectionFacts(
      offer,
      backendReports && typeof backendReports === "object" ? backendReports[offer.id] : null,
    );
    return {
      id: `live:${offer.id}`,
      offerId: offer.id,
      operation: offer.operation,
      label: offer.title,
      detail: offerRowDetail(offer, facts),
      streamOutput: offer.stream_output === true,
      routeKind: offerRouteKind(offer),
      inputSchemas: Array.isArray(offer.input_schemas) ? [...offer.input_schemas] : [],
      context: offer.context && typeof offer.context === "object" ? { ...offer.context } : null,
      ...(Number.isInteger(offer.policy?.input_bytes_limit) ? { inputBytesLimit: offer.policy.input_bytes_limit } : {}),
      selectionFacts: facts,
    };
  });
}

/**
 * Older offers accept one prompt. Render the compiled conversation as a
 * transcript only for this v1 path.
 */
export function transcriptPrompt(messages) {
  const lines = [];
  for (const message of Array.isArray(messages) ? messages : []) {
    const content = typeof message?.content === "string" ? message.content : "";
    if (!content.trim()) {
      continue;
    }
    const role = String(message?.role || "user");
    if (role === "system") {
      lines.push(content.trim());
    } else if (role === "assistant" || role === "agent") {
      lines.push(say("assistant.assistant_content", { content: content.trim() }));
    } else {
      lines.push(say("assistant.user_content", { content: content.trim() }));
    }
  }
  lines.push(say("assistant.assistant_2"));
  return lines.join("\n\n");
}

export function textRunCreateBody({ offer, messages, requestId, maxOutputTokens = null }) {
  if (!offer || typeof offer.offerId !== "string" || typeof offer.operation !== "string") {
    throw contractError("no_offer", say.english("assistant.no_text_model_offer_selected"));
  }
  if (typeof requestId !== "string" || requestId.trim() === "") {
    throw contractError("no_request_id", say.english("assistant.run_request_needs_a_request_id"));
  }
  const input = offer.inputSchemas?.includes(MODEL_TEXT_INPUT_V2_SCHEMA)
    ? {
        schema: MODEL_TEXT_INPUT_V2_SCHEMA,
        messages: messages.map(({ role, content }) => ({
          role: role === "agent" ? "assistant" : role,
          content,
        })),
      }
    : {
        schema: MODEL_TEXT_INPUT_SCHEMA,
        prompt: transcriptPrompt(messages),
      };
  if (offer.context && Number.isInteger(maxOutputTokens) && maxOutputTokens > 0) {
    input.max_output_tokens = maxOutputTokens;
  }
  return {
    offer_id: offer.offerId,
    operation: offer.operation,
    request_id: requestId,
    input,
  };
}

export function parseCursor(value) {
  const cursor = Number(value);
  return Number.isInteger(cursor) && cursor >= 0 ? cursor : null;
}

/** Studio progress on a `progress` event. Null when the payload is malformed. */
export function parseStudioProgress(data) {
  const phase =
    typeof data?.phase === "string" && data.phase.trim() === data.phase ? data.phase : "";
  const completed = Number(data?.completed);
  const total = Number(data?.total);
  if (
    !phase ||
    !Number.isInteger(completed) ||
    !Number.isInteger(total) ||
    completed < 0 ||
    total < 0 ||
    completed > total
  ) {
    return null;
  }
  return { phase, completed, total };
}

/**
 * Validate a runs_events page against the cursor we hold and reduce it to
 * what Chat and Studio need. The provider may replay events at or below the
 * saved cursor; this function skips those. A new sequence must rise from
 * the last newly applied event. An unseen earlier sequence is rejected. A
 * cursor must not move backwards. Throws on a page the provider should
 * never send.
 * @returns {{ nextCursor: number, hasMore: boolean, textDeltas: string[],
 *             terminal: null | { status: string, output: unknown, error: unknown },
 *             studioProgress: null | { phase: string, completed: number, total: number } }}
 */
export function applyRunEventsPage(page, afterSequence) {
  if (!page || typeof page !== "object" || !Array.isArray(page.events)) {
    throw contractError("bad_events_page", say.english("assistant.run_events_page_is_malformed"));
  }
  const nextCursor = parseCursor(page.next_cursor);
  if (nextCursor === null || nextCursor < afterSequence) {
    throw contractError("bad_cursor", say.english("assistant.run_events_cursor_went_backwards"));
  }
  const textDeltas = [];
  let terminal = null;
  let studioProgress = null;
  let backendReport = null;
  let waiting = null;
  let lastSequence = afterSequence;
  for (const event of page.events) {
    const sequence = parseCursor(event?.sequence);
    if (sequence === null) {
      throw contractError("bad_sequence", say.english("assistant.run_events_are_not_strictly_increasing"));
    }
    if (sequence <= afterSequence) {
      continue;
    }
    if (sequence < lastSequence) {
      throw contractError("bad_sequence", say.english("assistant.run_events_arrived_out_of_order"));
    }
    if (sequence === lastSequence) {
      continue;
    }
    lastSequence = sequence;
    const kind = typeof event.kind === "string" ? event.kind : "";
    if (kind === "text_delta") {
      const text = event.data?.text;
      if (typeof text === "string" && text) {
        textDeltas.push(text);
      }
    } else if (kind === "waiting" || kind === "started") {
      // A local run behind another answer, and then with its turn.
      waiting = kind === "waiting";
    } else if (kind === "progress") {
      const progress = parseStudioProgress(event.data);
      if (!progress) {
        throw contractError("bad_progress", say.english("assistant.studio_progress_event_is_malformed"));
      }
      studioProgress = progress;
    } else if (kind === "output") {
      terminal = { status: "completed", output: event.data ?? null, error: null };
    } else if (kind === "completed") {
      const retained = event.data?.output_retained !== false;
      terminal = {
        status: "completed",
        output: retained ? event.data ?? null : null,
        error: null,
        ...(retained ? {} : { outputRetained: false }),
      };
    } else if (kind === "failed" || kind === "cancelled" || kind === "settlement_unknown") {
      terminal = { status: kind, output: null, error: event.data ?? null };
    }
    if (event.terminal === true && !terminal) {
      terminal = { status: "completed", output: null, error: null };
    }
    if (event.backend_report && typeof event.backend_report === "object") {
      backendReport = event.backend_report;
    }
  }
  if (terminal && page.output_retained === false) {
    terminal.outputRetained = false;
    terminal.output = null;
  }
  if (nextCursor < lastSequence) {
    throw contractError("bad_cursor", say.english("assistant.run_events_cursor_behind_last_sequence"));
  }
  return {
    nextCursor,
    hasMore: page.has_more === true,
    textDeltas,
    // How many questions to the models of this Home are answered before this one.
    ...(Number.isInteger(page.ahead) && page.ahead > 0 ? { ahead: page.ahead } : {}),
    // Words after the last event of this page. The next event begins with them.
    ...(!page.has_more && !terminal && typeof page.live_text === "string" ? { liveText: page.live_text } : {}),
    terminal,
    studioProgress,
    backendReport,
    // Only when this page of events says something about it.
    ...(waiting === null ? {} : { waiting }),
  };
}

/** Final text the provider settles with, when the output is typed text. */
export function terminalOutputText(output) {
  if (output && typeof output === "object" && output.schema === MODEL_TEXT_OUTPUT_SCHEMA) {
    return typeof output.text === "string" ? output.text : "";
  }
  return "";
}

export function contractError(code, message) {
  const error = new Error(message);
  error.code = code;
  return error;
}
