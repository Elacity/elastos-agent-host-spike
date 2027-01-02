import "./words.js";
import { formatBytes } from "./byte-format.js?v=download-progress-20261112";
import { createTransferProgress, announceTransferProgress } from "./transfer-progress.js?v=download-progress-20261112";
/* Shared model presentation. Runtime owns admission, execution and retention. */

  const CID = /^bafybei[a-z2-7]{52}$/;
  const STATES = new Set(["capacity_pending", "reserved", "preparing", "verifying", "admission_pending", "admitted", "reclaimed", "failed", "uncertain", "cancelled", "expired"]);
  const active = p => p && ["capacity_pending", "reserved", "preparing", "verifying", "admission_pending", "uncertain"].includes(p.state);
  // Keep the same named fields for validation and translate only when read.
  function labels(entries) {
    const table = {};
    for (const [name, get] of Object.entries(entries)) Object.defineProperty(table, name, { get, enumerable: true });
    return Object.freeze(table);
  }
  const MEMORY_FIT_TEXT = labels({
    fits: () => say("shared.the_computer_that_runs_home_has_enough_memory"),
    insufficient: () => say("shared.the_computer_that_runs_home_has_less_memory"),
    unavailable: () => say("shared.this_home_could_not_check_the_device_memory"),
  });
  // The Marketplace detail shows one short memory line under the model's status.
  const COMPACT_MEMORY_FIT_TEXT = labels({
    fits: () => say("shared.fits_the_memory_of_the_computer_that_runs"),
    insufficient: () => say("shared.needs_more_memory_than_the_computer_that_runs"),
    unavailable: () => say("shared.couldnt_check_the_memory_of_the_computer_that"),
  });
  // Runtime names what on this computer keeps a downloaded model from starting.
  const START_BLOCKED_TEXT = labels({
    unprivileged_user_namespaces: () => say("shared.this_linux_keeps_a_model_from_starting_until"),
  });
  const FAILURE_TEXT = labels({
    authorization_unavailable: () => say("shared.preparation_stopped_open_models_again_to"),
    policy_unavailable: () => say("shared.preparation_stopped_model_policy_is"),
    capacity_unavailable: () => say("shared.not_enough_free_disk_space_for_this_model"),
    download_interrupted: () => say("shared.the_download_stopped_before_it_finished_retry"),
    storage_service_unavailable: () => say("shared.the_storage_service_is_unavailable_retry_when"),
    cache_budget_unavailable: () => say("shared.this_model_does_not_fit_the_local_cache"),
    memory_budget_unavailable: () => say("shared.this_model_exceeds_the_local_model_memory"),
    model_memory_insufficient: () => MEMORY_FIT_TEXT.insufficient,
    model_memory_observation_unavailable: () => MEMORY_FIT_TEXT.unavailable,
    request_expired: () => say("shared.this_request_is_no_longer_valid_check_the"),
    content_unavailable: () => say("shared.preparation_failed_model_content_could_not_be"),
    local_storage_unavailable: () => say("shared.preparation_failed_local_storage_could_not_be"),
    verification_failed: () => say("shared.preparation_failed_model_verification_did_not"),
    preparation_unavailable: () => say("shared.preparation_failed"),
    activation_unavailable: () => say("shared.local_ai_could_not_start_the_model_stays_on_2"),
  });
  const failureText = p => FAILURE_TEXT[p.failure_class] || say("shared.preparation_failed");
  const DISPATCH_UNAVAILABLE_TEXT = labels({
    unsupported_host: () => say("shared.local_ai_is_not_supported_on_the_computer"),
    source_engine_required: () => say("shared.this_source_home_needs_its_local_model_engine"),
    catalog_updated: () => say("shared.model_list_updated_press_use_to_keep_using"),
    cache_budget_unavailable: () => FAILURE_TEXT.cache_budget_unavailable,
    memory_budget_unavailable: () => FAILURE_TEXT.memory_budget_unavailable,
  });
  // One phase per Runtime projection. The full view (System) and the compact
  // Marketplace detail read their copy from the same phase.
  function phaseOf(r, p, message, finishingExpired = false) {
    if (message) return "unavailable";
    if (r.dispatch_ready) return "ready";
    // Admitted content whose engine is still being activated is finishing,
    // not broken: Runtime clears activation_pending once dispatch can start.
    // An unresolved finish has a bounded wait before offering Retry.
    if (r.admitted) return activating(r, p) && !finishingExpired ? "finishing" : "service_unavailable";
    if (active(p)) return p.cancel_requested ? "cancelling" : p.state === "capacity_pending" ? "capacity" : p.state === "uncertain" ? "settling" : p.state === "verifying" ? "verifying" : "preparing";
    if (!p) return "absent";
    return p.state;
  }
  const FINISHING_DEADLINE_MS = 120000;
  const activating = (r, p) => Boolean(r.admitted && p?.activation_pending && !p.failure_class && !r.dispatch_unavailable_reason);
  const phases = Object.freeze({
    unavailable: () => say("shared.current_status_unavailable"), ready: () => say("shared.available_on_this_home"),
    service_unavailable: () => say("shared.available_on_this_home_model_service"),
    finishing: () => say("shared.finishing_setup"),
    cancelling: () => say("shared.cancelling_preparation"), settling: () => say("shared.waiting_for_preparation_to_settle"),
    verifying: () => say("shared.checking_model_files"), preparing: () => say("shared.preparing_local_files"), absent: () => say("shared.ready_to_prepare"),
    reclaimed: () => say("shared.model_removed_from_local_cache"), cancelled: () => say("shared.preparation_cancelled"), expired: () => say("shared.preparation_expired"),
  });
  // The compact detail sits under the model's own title, so it speaks about
  // this Home and the Get action instead of the preparation mechanism.
  const PHASE_TEXT = labels(phases);
  const COMPACT_PHASE_TEXT = labels({
    ...phases, absent: () => say("shared.not_on_this_home_yet"), preparing: () => say("shared.getting_the_model"),
    reclaimed: () => say("shared.removed_from_this_home"), cancelled: () => say("shared.stopped_before_finishing"), expired: () => say("shared.not_finished_in_time"),
  });
  const RECLAIM_CONFIRM_TEXT = () => say("shared.this_removes_prepared_model_files_from_the");
  const RECLAIM_REFUSED_TEXT = labels({
    busy: () => say("shared.stop_the_current_reply_in_assistant_then_try"),
    kept: () => say("shared.another_person_on_this_home_keeps_this_model"),
  });
  const text = (v, max = 256) => typeof v === "string" && v.length > 0 && v.length <= max && !/[\u0000-\u001f]/.test(v);
  function check(ok) { if (!ok) throw new Error(say.english("shared.invalid_model_response")); }
  function parseRuntime(r, cid) {
    check(r && [r.admitted, r.kept, r.dispatch_ready].every(v => typeof v === "boolean"));
    check(r.dispatch_ready ? r.admitted && /^model:[0-9a-f]{64}$/.test(r.offer_id) : r.offer_id === null);
    check(r.dispatch_unavailable_reason == null || (r.admitted && !r.dispatch_ready &&
      typeof r.dispatch_unavailable_reason === "string" && Object.hasOwn(DISPATCH_UNAVAILABLE_TEXT, r.dispatch_unavailable_reason)));
    const p = r.preparation;
    if (p !== null) {
      check(p && p.cid === cid && text(p.operation_id, 160) && STATES.has(p.state));
      check([p.total_bytes, p.completed_bytes].every(n => Number.isSafeInteger(n) && n >= 0) && p.completed_bytes <= p.total_bytes);
      check(typeof p.cancel_requested === "boolean" && typeof p.activation_pending === "boolean" && typeof p.admitted === "boolean");
      check(p.admitted === (p.state === "admitted") && r.admitted === p.admitted);
      check(p.failure_class == null || (typeof p.failure_class === "string" && Object.hasOwn(FAILURE_TEXT, p.failure_class)));
    } else check(!r.admitted && !r.kept && !r.dispatch_ready);
    return r;
  }
  function catalogEntries(catalog) {
    check(catalog.schema === "elastos.capsules.catalog/v1" && Array.isArray(catalog.capsules) && catalog.capsules.length <= 1024);
    check(["verified", "unconfigured", "unavailable"].includes(catalog.model_catalog_state));
    if (catalog.model_catalog_state === "unavailable") throw new Error(say.english("shared.model_trust_unavailable"));
    const entries = catalog.capsules.filter(e => e.source === "signed-model-catalog");
    check(entries.length <= 8);
    if (!entries.length) return [];
    check(catalog.model_catalog_state === "verified");
    const seen = new Set();
    for (const item of entries) {
      check(typeof item.cid === "string" && !seen.has(item.cid));
      seen.add(item.cid);
      check(item.role === "content" && item.installed === false && item.launchable === false
        && CID.test(item.cid) && text(item.title) && text(item.publisher_did, 256)
        && item.publisher_did.startsWith("did:") && item.signature_state === "catalog-signature-verified"
        && Number.isSafeInteger(item.content_size_bytes) && item.content_size_bytes > 0
        && typeof item.model_memory_fit === "string" && Object.hasOwn(MEMORY_FIT_TEXT, item.model_memory_fit));
      parseRuntime(item.model_runtime, item.cid);
    }
    return entries;
  }
  function selectCatalogEntry(entries, selectedCid) {
    if (selectedCid) {
      const matches = entries.filter(item => item.cid === selectedCid);
      return matches.length === 1 ? matches[0] : null;
    }
    return entries.length === 1 ? entries[0] : null;
  }
  // Waiting for space names how much this model still needs, so the user knows what to free.
  const capacityText = p => p.failure_class === "cache_budget_unavailable"
    ? say("shared.waiting_for_room_in_the_local_cache_budget")
    : say("shared.waiting_for_free_space_this_model_needs_total", { total_bytes: formatBytes(p.total_bytes - p.completed_bytes) });
  function element(tag, value, className) {
    const node = document.createElement(tag);
    if (value) node.textContent = value;
    if (className) node.className = className;
    return node;
  }
  // Typed operation outputs are flat. Only catalog rows nest model_runtime.
  function operationRuntime(output, cid, retainedPreparation) {
    const preparation = retainedPreparation || Object.fromEntries([
      "operation_id", "cid", "state", "total_bytes", "completed_bytes", "cancel_requested", "admitted", "activation_pending", "failure_class",
    ].map(key => [key, output[key]]));
    return parseRuntime({ admitted: output.admitted, kept: output.kept,
      dispatch_ready: output.dispatch_ready, dispatch_unavailable_reason: output.dispatch_unavailable_reason,
      offer_id: output.offer_id, preparation }, cid);
  }
  export const ElastosModelManagement = {
    // Compact mode is the Marketplace detail: root is its Status list, so each
    // fact is a list row led by a copy of itemMarker; the actions go to
    // actionsRoot (the detail footer) and Refresh appears only when a read failed.
    // The consumer owns announceRoot: the element that holds the live region
    // outside the rows this view replaces, and outside structure it must match.
    // document, window and fetch are those of the page that this view stands in,
    // also where that is only a part of Home's page: the view ends with it.
    create({ root, capsule, token, buttonClass = "pc2-btn pc2-btn-secondary", primaryButtonClass = buttonClass,
      cid: requiredCid = null, compact = false, onReadyOpen = null, actionsRoot = null, itemMarker = null,
      announceRoot = root.parentElement, document = globalThis.document, window = globalThis.window,
      fetch = (...asked) => globalThis.fetch(...asked) }) {
      let visible = false, closed = false, generation = 0, actionGeneration = 0, busy = false, timer, reader;
      let selectedCid = requiredCid, choices = [], model = null, methods = new Map(), message = "", loading = false;
      let unresolvedUse = null, reconcileRequired = false, refusal = "";
      let pendingFocus = null;
      let reclaimStep = "idle";
      // Consecutive failed status reads while a preparation is pending. A short
      // run keeps polling with backoff; only a long run gives up to Refresh.
      let statusFailures = 0, statusFailingSince = 0;
      // When this view first saw the current operation finishing setup.
      let finishingOperation = "", finishingSince = 0;
      // The full view brings its own styles; compact rows use the host's list styles.
      if (!compact) root.classList.add("model-management");
      root.tabIndex = -1;
      // A screen reader reads a live region that already exists when its text
      // changes, so this view opens the region empty.
      announceTransferProgress(announceRoot, null, null);
      const show = () => visible && !closed && !document.hidden;
      function stopRead() { clearTimeout(timer); reader?.abort(); reader = null; }
      async function request(path, body, signal) {
        const response = await fetch(path, { method: body ? "POST" : "GET", headers: {
          "x-elastos-home-token": token, ...(body ? { "content-type": "application/json" } : {}),
        }, ...(body ? { body: JSON.stringify(body) } : {}), signal });
        const raw = await response.text();
        check(raw.length <= 2 * 1024 * 1024);
        const result = JSON.parse(raw);
        if (!response.ok) {
          // Only the exact invoked operation can return a final typed denial.
          const bound = body && result?.schema === "elastos.capsules.invoke-result/v1" && result.status === "error"
            && ["capsule", "interface", "method", "request_id"].every(key => result[key] === body[key]);
          let denial = bound && ["cache_budget_unavailable", "memory_budget_unavailable", "model_memory_insufficient", "model_memory_observation_unavailable", "request_expired"].includes(result.code)
            ? FAILURE_TEXT[result.code] : "";
          if (bound && result.code === "not_enough_free_space" && text(result.message, 300)
            && /^Not enough free disk space on this Home: this needs \d+(?:\.\d)? GB plus 2 GB kept free\. Free some space, then select Get again\.$/.test(result.message)) denial = result.message;
          if (denial) throw Object.assign(new Error(denial), { refusal: denial, code: result.code });
          throw Object.assign(new Error(say.english("shared.model_request_failed")), { kept: bound && result.code === "kept_by_another_person", code: bound ? result.code : "" });
        }
        return result;
      }
      async function invoke(operation, input, signal, requestId) {
        const method = methods.get(operation);
        check(method);
        const body = { capsule, interface: method.interface, method: method.id,
          request_id: requestId || `model-${crypto.randomUUID()}`, input };
        const result = await request("/api/capsules/interfaces/invoke", body, signal);
        check(result.schema === "elastos.capsules.invoke-result/v1" && result.status === "ok"
          && ["capsule", "interface", "method", "request_id"].every(key => result[key] === body[key]));
        return result.output;
      }
      function controller() {
        const value = new AbortController();
        const timeout = setTimeout(() => value.abort(), 35000);
        return { signal: value.signal, abort: () => value.abort(), done: () => clearTimeout(timeout) };
      }
      function parseCatalog(catalog) {
        const entries = catalogEntries(catalog);
        choices = entries;
        if (!entries.length) return null;
        return selectCatalogEntry(entries, requiredCid || selectedCid);
      }
      function bindMethods(registry) {
        check(Array.isArray(registry.interfaces) && registry.interfaces.length <= 1024);
        const found = new Map();
        for (const entry of registry.interfaces.filter(e => e.capsule === capsule)) {
          check(text(entry.interface?.id, 160) && /^[A-Za-z0-9_.:-]+$/.test(entry.interface.id));
          for (const method of entry.interface?.methods || []) {
            if (!["localhost://capsules/*", "elastos://capsules/*"].includes(method.resource)
              || !["use", "status", "cancel", "retention", "reclaim"].includes(method.operation)) continue;
            check(!found.has(method.operation));
            const bindings = entry.bindings?.filter(b => b.method === method.id);
            check(method.id === `content.${method.operation}` && bindings?.length === 1
              && bindings[0].executable === true && method.approval === "runtime_policy"
              && method.risk === (method.operation === "status" ? "read" : "write"));
            found.set(method.operation, { id: method.id, interface: entry.interface.id });
          }
        }
        check(found.size === 5);
        methods = found;
      }
      async function load() {
        if (!show() || busy) return;
        stopRead(); const epoch = ++generation; const io = controller(); reader = io;
        loading = true; message = ""; refusal = ""; statusFailures = 0; render();
        try {
          const [catalog, interfaces] = await Promise.all([
            request("/api/capsules/catalog", null, io.signal), request("/api/capsules/interfaces", null, io.signal),
          ]);
          if (epoch !== generation || !show()) return;
          bindMethods(interfaces); model = parseCatalog(catalog);
          reconcileRequired = false;
          reclaimStep = "idle";
          if (model?.cid !== unresolvedUse?.cid || model?.model_runtime.preparation || unresolvedUse?.expiredConfirmed) unresolvedUse = null;
        } catch {
          if (epoch !== generation || !show()) return;
          model = null; choices = []; message = () => say("shared.models_are_unavailable_check_your_connection");
        } finally {
          io.done();
          if (epoch === generation) { loading = false; render(); schedule(); }
        }
      }
      function schedule() {
        clearTimeout(timer);
        const runtime = model?.model_runtime, preparation = runtime?.preparation;
        const pending = active(preparation) || (preparation && runtime.admitted && !runtime.dispatch_ready);
        if (!show() || busy || message || !pending) return;
        timer = setTimeout(poll, statusFailures ? Math.min(1500 * 2 ** statusFailures, 10000) : 1500);
      }
      async function poll() {
        if (!show() || busy || !model) return;
        const epoch = generation, cid = model.cid, id = model.model_runtime.preparation.operation_id;
        const io = controller(); reader = io;
        try {
          const result = await invoke("status", { operation_id: id }, io.signal);
          if (epoch !== generation || !show() || model?.cid !== cid) return;
          check(result.cid === cid && result.operation_id === id);
          const r = operationRuntime(result, cid);
          check(r.preparation?.operation_id === id);
          model.model_runtime = r;
          statusFailures = 0;
        } catch {
          if (epoch !== generation || !show()) return;
          if (!statusFailures++) statusFailingSince = Date.now();
          if (statusFailures >= 5 && Date.now() - statusFailingSince >= 60000) {
            message = () => say("shared.status_is_unavailable_refresh_to_check_before");
          }
        } finally {
          io.done();
          // A refresh can finish between pointer down and click. A new
          // action or tab change cancels the deferred paint via stopRead.
          const paint = () => {
            if (epoch !== generation || busy || !show()) return;
            if ([root, actionsRoot].some(host => host?.querySelector(":active"))) {
              timer = setTimeout(paint, 100);
              return;
            }
            render();
            schedule();
          };
          paint();
        }
      }
      async function act(operation, keep) {
        if (busy || loading || !show() || !model || reconcileRequired) return;
        if (operation === "use" && !unresolvedUse && model.model_memory_fit !== "fits") return;
        stopRead(); const epoch = ++actionGeneration, cid = model.cid;
        const freshUse = operation === "use" && !unresolvedUse;
        const id = model.model_runtime.preparation?.operation_id;
        busy = true; message = ""; refusal = ""; statusFailures = 0; render();
        const io = controller();
        try {
          const opening = operation === "open";
          const input = opening ? { cid, keep: true } : operation === "retention" ? { cid, keep } : operation === "cancel" ? { operation_id: id } : { cid };
          if (freshUse) unresolvedUse = { cid, id: `model-v1:${Date.now()}:${crypto.randomUUID()}` };
          const result = await invoke(opening ? "retention" : operation, input, io.signal, operation === "use" ? unresolvedUse.id : undefined);
          if (epoch !== actionGeneration || model?.cid !== cid) return;
          check(result.cid === cid);
          if (operation === "retention" || opening) {
            check(result.kept === (opening ? true : keep) && typeof result.admitted === "boolean");
            if (opening) check(result.admitted);
            const catalog = await request("/api/capsules/catalog", null, io.signal);
            if (epoch !== actionGeneration || model?.cid !== cid) return;
            const candidate = parseCatalog(catalog);
            check(candidate?.cid === cid);
            model = candidate;
            if (opening) {
              check(model.model_runtime.kept && model.model_runtime.dispatch_ready);
              onReadyOpen({ cid, offer_id: model.model_runtime.offer_id });
            }
          } else if (operation === "reclaim") {
            check(typeof result.admitted === "boolean");
            const catalog = await request("/api/capsules/catalog", null, io.signal);
            if (epoch !== actionGeneration || model?.cid !== cid) return;
            const candidate = parseCatalog(catalog);
            check(candidate?.cid === cid);
            model = candidate;
          } else {
            const r = operationRuntime(result, cid);
            check(r.preparation?.operation_id === result.operation_id && (operation !== "cancel" || result.operation_id === id));
            model.model_runtime = r;
            if (operation === "use") unresolvedUse = null;
          }
        } catch (error) {
          if (epoch === actionGeneration && operation === "use" && error?.refusal) {
            if (error.code === "request_expired" && !freshUse) {
              unresolvedUse.expiredConfirmed = true;
              reconcileRequired = true;
            }
            else unresolvedUse = null;
            refusal = () => error.code === "not_enough_free_space" ? say.again(error.refusal) : FAILURE_TEXT[error.code];
          } else if (epoch === actionGeneration) {
            if (operation === "reclaim") {
              try {
                const catalog = await request("/api/capsules/catalog", null, io.signal);
                if (epoch === actionGeneration && model?.cid === cid) {
                  const candidate = parseCatalog(catalog);
                  if (candidate?.cid === cid && candidate.model_runtime.admitted) {
                    model = candidate;
                    if (error?.kept) { reclaimStep = "kept"; return; }
                    if (error?.code === "model_busy") { reclaimStep = "busy"; return; }
                  }
                }
              } catch {}
            }
            reconcileRequired = true;
            message = () => operation === "open"
              ? say("shared.could_not_confirm_that_this_model_is_kept")
              : say("shared.model_action_could_not_be_confirmed_refresh");
          }
        } finally {
          io.done(); busy = false;
          if (epoch === actionGeneration) { render(); schedule(); }
          else if (show()) void load();
        }
      }
      function button(label, run, disabled = false, className = buttonClass) {
        const node = element("button", label, className);
        node.type = "button"; node.disabled = disabled || busy || loading; node.addEventListener("click", run); return node;
      }
      // One line of status: a paragraph in the full view, a list row in compact.
      function fact(value, className) {
        if (!compact) return element("p", value, className);
        const item = element("li", "", className);
        if (itemMarker) item.append(itemMarker.cloneNode(true));
        item.append(element("span", value));
        return item;
      }
      function render() {
        const hosts = [root, actionsRoot].filter(Boolean);
        const page = root.getRootNode?.() || document;
        const focused = hosts.some(host => host.contains(page.activeElement)) ? page.activeElement?.dataset.modelControl || pendingFocus : null;
        pendingFocus = focused;
        const restoreFocus = () => {
          if (!focused) return;
          const target = hosts.map(host => host.querySelector(`[data-model-control="${focused}"]`)).find(Boolean);
          if (target && !target.disabled) { target.focus(); pendingFocus = null; }
          else root.focus();
        };
        for (const host of hosts) host.replaceChildren();
        const refresh = button(compact ? say("shared.refresh") : say("shared.refresh_models"), () => void load(), loading);
        refresh.dataset.modelControl = "refresh";
        if (!compact) root.append(refresh);
        else if (message || refusal || statusFailures) (actionsRoot || root).append(refresh);
        const statusText = loading ? say("shared.loading_models") : message ? message() : refusal ? refusal() : (statusFailures ? say("shared.checking_status") : "");
        const status = fact(statusText);
        status.setAttribute("role", "status"); status.hidden = compact && !statusText; root.append(status);
        if (!model) {
          if (!loading && !message && !requiredCid && choices.length > 1) {
            root.append(element("p", say("shared.select_a_verified_model_keep_and_removal")));
            const list = element("ul", "", "model-list");
            for (const item of choices) {
              const row = element("li");
              const pick = button(item.title, () => { selectedCid = item.cid; void load(); });
              pick.dataset.modelControl = `select-${item.cid}`;
              row.append(pick, element("span", formatBytes(item.content_size_bytes), "model-size"));
              list.append(row);
            }
            root.append(list);
            restoreFocus();
            return;
          }
          if (!loading && !message) root.append(fact(say("shared.no_verified_model_is_available_this_version")));
          restoreFocus();
          return;
        }
        const r = model.model_runtime, p = r.preparation;
        const row = compact ? root : element("article", "", "model-row");
        if (!compact) {
          row.append(element("h2", model.title), element("p", formatBytes(model.content_size_bytes), "model-size"));
          const identity = element("details", "", "model-details");
          identity.append(element("summary", say("shared.content_details")), element("p", say("shared.verified_publisher_publisher_did", { publisher_did: model.publisher_did })),
            element("p", say("shared.content_id_cid", { cid: model.cid }), "model-identity"));
          row.append(identity);
        }
        if (!activating(r, p)) finishingOperation = "";
        else if (finishingOperation !== p.operation_id) { finishingOperation = p.operation_id; finishingSince = Date.now(); }
        const phase = phaseOf(r, p, message, Boolean(finishingOperation) && Date.now() - finishingSince >= FINISHING_DEADLINE_MS);
        const label = (phase === "failed" || (["cancelled", "expired"].includes(phase) && p?.failure_class)) ? failureText(p)
          : phase === "settling" && p?.failure_class === "storage_service_unavailable" ? say("shared.the_storage_service_is_unavailable_waiting")
          : phase === "capacity" ? capacityText(p) : phase === "service_unavailable" && r.dispatch_unavailable_reason
          ? DISPATCH_UNAVAILABLE_TEXT[r.dispatch_unavailable_reason] : phase === "service_unavailable" && p?.failure_class
            ? failureText(p) : (compact ? COMPACT_PHASE_TEXT : PHASE_TEXT)[phase];
        row.append(fact(label));
        if (compact) row.append(fact(say("shared.download_size_content_size_bytes", { content_size_bytes: formatBytes(model.content_size_bytes) }), "model-size"));
        row.append(fact((compact ? COMPACT_MEMORY_FIT_TEXT : MEMORY_FIT_TEXT)[model.model_memory_fit], "model-memory-fit"));
        const blockedBy = model.model_start_blocked_by || "";
        if (Object.hasOwn(START_BLOCKED_TEXT, blockedBy)) row.append(fact(START_BLOCKED_TEXT[blockedBy], "model-start-blocked"));
        announceTransferProgress(announceRoot, active(p) ? p.completed_bytes : null, p?.total_bytes, say("shared.model_download"));
        if (active(p)) {
          const progress = createTransferProgress(p.completed_bytes, p.total_bytes, say("shared.model_download_progress"));
          if (compact) { const item = fact(""); item.append(progress); row.append(item); }
          else row.append(progress);
        }
        const controls = actionsRoot || element("div", "", "model-controls");
        const useLabel = r.dispatch_unavailable_reason === "catalog_updated" ? say("shared.use")
          : (p && p.state !== "reclaimed") || unresolvedUse ? say("shared.retry") : compact ? say("shared.get") : say("shared.download");
        const use = button(useLabel, () => void act("use"), active(p) || reconcileRequired
          || (!unresolvedUse && model.model_memory_fit !== "fits"), primaryButtonClass);
        use.dataset.modelControl = "use";
        if (!active(p) && !r.dispatch_ready && phase !== "finishing") controls.append(use);
        if (r.dispatch_ready && typeof onReadyOpen === "function") {
          const open = button(say("shared.open_in_assistant"), () => void act("open"), reconcileRequired, primaryButtonClass);
          open.dataset.modelControl = "open-assistant";
          controls.append(open);
        }
        if (r.admitted && !active(p) && RECLAIM_REFUSED_TEXT[reclaimStep]) {
          row.append(fact(RECLAIM_REFUSED_TEXT[reclaimStep], "model-reclaim-busy"));
        }
        if (!compact && r.admitted && !active(p) && reclaimStep === "confirm") {
          row.append(element("p", RECLAIM_CONFIRM_TEXT(), "model-reclaim-confirm"));
          const decline = button(say("shared.keep_this_model"), () => { reclaimStep = "idle"; render(); }, reconcileRequired);
          decline.dataset.modelControl = "reclaim-decline";
          const confirm = button(say("shared.remove_now"), () => { reclaimStep = "idle"; void act("reclaim"); }, reconcileRequired);
          confirm.dataset.modelControl = "reclaim-confirm";
          controls.append(decline, confirm);
        } else if (!compact && r.admitted && !active(p)) {
          const reclaim = button(say("shared.remove_from_this_home"), () => { reclaimStep = "confirm"; render(); }, reconcileRequired);
          reclaim.dataset.modelControl = "reclaim";
          controls.append(reclaim);
        }
        if (active(p)) { const cancel = button(compact ? say("shared.stop") : say("shared.cancel_preparation"), () => void act("cancel"), p.cancel_requested || reconcileRequired, primaryButtonClass); cancel.dataset.modelControl = "cancel"; controls.append(cancel); }
        if (!compact && reclaimStep !== "confirm") {
          const labelNode = element("label", "", "model-keep"), toggle = element("input");
          toggle.type = "checkbox"; toggle.checked = r.kept; toggle.disabled = !(r.admitted || active(p)) || p?.cancel_requested || busy || loading || reconcileRequired; toggle.dataset.modelControl = "keep";
          toggle.addEventListener("change", () => void act("retention", toggle.checked));
          labelNode.append(toggle, document.createTextNode(say("shared.keep_on_this_home"))); controls.append(labelNode);
        }
        if (!actionsRoot) row.append(controls);
        if (!compact) {
          row.append(element("p", r.kept
            ? (r.admitted ? say("shared.kept_on_this_home_release_this_choice_to") : say("shared.keep_choice_saved_for_this_preparation"))
            : say("shared.prepared_files_can_be_removed_during_cache"), "model-hint"));
          row.append(element("p", say("shared.the_model_loads_into_memory_when_you_use_it"), "model-hint"));
        }
        if (!compact) root.append(row);
        if (!requiredCid && choices.length > 1) {
          const back = button(say("shared.choose_another_model"), () => { selectedCid = null; model = null; void load(); });
          back.dataset.modelControl = "choose-another";
          root.append(back);
        }
        restoreFocus();
      }
      function setVisible(value) {
        if (visible === value) return;
        if (!value) announceTransferProgress(announceRoot, null, null);
        visible = value; root.hidden = !value; ++generation; stopRead();
        if (show() && !busy) void load();
      }
      const onVisibility = () => { ++generation; stopRead(); if (show() && !busy) void load(); };
      const onLanguage = () => { if (show()) render(); };
      function destroy() {
        closed = true; ++generation; ++actionGeneration; stopRead();
        // A live region on a host that outlives this view keeps its last text.
        announceTransferProgress(announceRoot, null, null);
        document.removeEventListener("visibilitychange", onVisibility);
        window.removeEventListener("pagehide", destroy);
        window.removeEventListener("elastos:language", onLanguage);
      }
      // Home renews the frame's token while this view stays open (#532). Each
      // request reads the current token; the model and any operation in
      // progress are kept.
      function setToken(value) {
        if (typeof value === "string" && value.trim()) token = value.trim();
      }
      document.addEventListener("visibilitychange", onVisibility);
      window.addEventListener("pagehide", destroy);
      window.addEventListener("elastos:language", onLanguage);
      return { setVisible, refresh: load, destroy, setToken };
    },
  };

if (typeof window !== "undefined") window.ElastosModelManagement = ElastosModelManagement;
export { capacityText, parseRuntime, operationRuntime, failureText, catalogEntries, selectCatalogEntry, phaseOf, PHASE_TEXT, COMPACT_PHASE_TEXT, DISPATCH_UNAVAILABLE_TEXT };
