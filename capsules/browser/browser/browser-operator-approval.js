import "./words.js";
const schema = "elastos.browser.operator-request/v1";
const validId = value => typeof value === "string" && /^[a-f0-9]{32}$/.test(value);
const safeId = value => typeof value === "string" && /^[a-zA-Z0-9:_-]{1,256}$/.test(value);

export function operatorApprovalSummary(record) {
  const request = record?.request;
  if (!safeId(record?.request_id) || !safeId(record?.operator_session_id) || request?.schema !== schema ||
    !validId(request.document_generation) || !Array.isArray(request.actions) || !request.actions.length ||
    request.actions.length > 2 || new Set(request.actions).size !== request.actions.length ||
    request.actions.some(a => !["click", "type", "fill"].includes(a)) ||
    (request.inspect !== undefined && typeof request.inspect !== "boolean") ||
    !Number.isInteger(request.duration_ms) || request.duration_ms < 2000 || request.duration_ms > 30000 ||
    !Number.isInteger(request.max_actions) || request.max_actions < 1 || request.max_actions > 16 ||
    typeof request.reason !== "string" || !request.reason.trim() || request.reason.length > 240) {
    throw new Error(say.english("browser.the_agent_request_is_invalid"));
  }
  const actions = request.actions.map(a => a === "click" ? say("browser.click_page_controls") : a === "fill" ? say("browser.replace_or_clear_the_selected_field") : say("browser.insert_text_into_the_focused_field")).reduce((first, second) => say("browser.first_and_second", { first, second }));
  return { title: request.inspect ? say("browser.allow_page_inspection_and_control") : say("browser.allow_page_control"),
    inspection: request.inspect ? say("browser.read_page_text_labels_and_form_values") : say("browser.page_inspection_is_outside_this_request"),
    control: say("browser.allow_this_agent_to_actions_for_up_to_max", { actions, max_actions: request.max_actions, duration_ms: request.duration_ms / 1000 }),
    reason: request.reason, operator: record.operator_session_id,
    scope: say("browser.this_approval_applies_to_the_current_document") };
}

export function createOperatorApprovalController({ fetchJson, getOwner, sameOwner, runtimeOrigin, now = Date.now }) {
  const capture = () => {
    const owner = getOwner(); if (!owner || !safeId(owner.page_id)) throw new Error(say.english("browser.open_a_browser_page_first")); return owner;
  };
  const current = owner => { if (!sameOwner(owner, getOwner())) throw new Error(say.english("browser.the_browser_page_changed_check_requests_again")); };
  const route = owner => `/api/apps/browser/pages/${encodeURIComponent(owner.page_id)}/operator-requests`;
  const checked = new Map(); let active = null;
  async function bounded(path, options = {}) {
    return fetchJson(path, { ...options, signal: AbortSignal.timeout(5000) });
  }
  async function invite() {
    const owner = capture(), started = now();
    const result = await bounded(`/api/apps/browser/pages/${encodeURIComponent(owner.page_id)}/inspect`, {
      method: "POST", body: { schema: "elastos.browser.inspect-request/v1", limit: 1, cursor: null } });
    current(owner);
    if (result?.schema !== "elastos.browser.inspect-result/v1" || result.page_id !== owner.page_id ||
      !validId(result.document_generation) || now() - started >= 30000) throw new Error(say.english("browser.create_a_new_page_invitation"));
    return { schema: "elastos.browser.operator-invitation/v1", runtime_origin: runtimeOrigin, page_id: owner.page_id,
      document_generation: result.document_generation, expires_at_ms: started + 30000 };
  }
  async function pending() {
    checked.clear(); const owner = capture(); const result = await bounded(route(owner)); current(owner);
    if (result?.schema !== "elastos.browser.operator-pending/v1" || !Array.isArray(result.requests) || result.requests.length > 128)
      throw new Error(say.english("browser.browser_could_not_read_agent_requests"));
    for (const record of result.requests) {
      operatorApprovalSummary(record); checked.set(record.request_id, { owner, record: structuredClone(record) });
    }
    return result.requests;
  }
  async function decide(id, approve) {
    const saved = checked.get(id); if (!saved) throw new Error(say.english("browser.check_requests_before_deciding")); current(saved.owner);
    // Re-read the exact request shown to the owner. The click cannot approve a
    // different scope, document or operator substituted after rendering.
    const latest = await bounded(route(saved.owner)); current(saved.owner);
    if (latest?.schema !== "elastos.browser.operator-pending/v1" || !Array.isArray(latest.requests) ||
      JSON.stringify(latest.requests.find(r => r.request_id === id)) !== JSON.stringify(saved.record))
      throw new Error(say.english("browser.the_agent_request_changed_check_requests"));
    const result = await bounded(`${route(saved.owner)}/${encodeURIComponent(id)}`, { method: approve ? "POST" : "DELETE" });
    current(saved.owner);
    if (result?.schema !== "elastos.browser.operator-admission/v1" || result.request_id !== id ||
      result.status !== (approve ? "active" : "revoked") || result.writer_acquired !== approve)
      throw new Error(say.english("browser.runtime_could_not_confirm_the_decision_check"));
    checked.delete(id);
    if (approve) active = { id, owner: saved.owner };
    return result;
  }
  async function revoke() {
    if (!active) throw new Error(say.english("browser.select_an_approved_agent_first")); current(active.owner);
    const result = await bounded(`${route(active.owner)}/${encodeURIComponent(active.id)}`, { method: "DELETE" });
    if (result?.status !== "revoked" || result.writer_acquired !== false) throw new Error(say.english("browser.runtime_could_not_confirm_release"));
    active = null; return result;
  }
  return { invite, pending, decide, revoke };
}

export function mountOperatorApproval({ container, controller }) {
  if (!container) return;
  const doc = container.ownerDocument;
  const make = (tag, text) => { const node = doc.createElement(tag); node.textContent = text; return node; };
  const section = make("section", ""); section.setAttribute("aria-label", say("browser.agent_access"));
  section.append(make("h3", say("browser.agent_access")), make("p", say("browser.create_a_page_invitation_give_its_metadata_to")));
  const output = make("textarea", ""); output.readOnly = true; output.rows = 5; output.setAttribute("aria-label", say("browser.page_invitation_metadata")); output.hidden = true;
  const status = make("p", ""); status.setAttribute("role", "status");
  const requests = make("div", "");
  let busy = false;
  const button = (text, action) => {
    const node = make("button", text); node.type = "button"; node.className = "browser-settings-action";
    node.addEventListener("click", async () => {
      if (busy) return; busy = true; node.disabled = true;
      try { await action(); } catch { status.textContent = say("browser.browser_could_not_confirm_this_operation"); }
      finally { busy = false; node.disabled = false; }
    }); return node;
  };
  section.append(button(say("browser.create_page_invitation"), async () => {
    output.value = JSON.stringify(await controller.invite()); output.hidden = false;
    status.textContent = say("browser.give_this_metadata_to_your_agent_review_its");
  }), output, button(say("browser.check_agent_requests"), async () => {
    const rows = await controller.pending(); requests.replaceChildren();
    for (const row of rows) {
      const summary = operatorApprovalSummary(row), card = make("div", "");
      card.append(make("strong", summary.title), make("p", say("browser.agent_session_operator", { operator: summary.operator })),
        make("p", summary.inspection), make("p", summary.control), make("p", say("browser.agent_reason_reason", { reason: summary.reason })), make("p", summary.scope));
      card.append(button(summary.title, async () => { await controller.decide(row.request_id, true); card.remove(); status.textContent = say("browser.agent_access_approved_you_can_revoke_it_below"); }),
        button(say("browser.deny_request"), async () => { await controller.decide(row.request_id, false); card.remove(); status.textContent = say("browser.agent_request_denied"); }));
      requests.append(card);
    }
    status.textContent = rows.length ? say("browser.review_the_access_requested_below") : say("browser.there_are_no_pending_agent_requests");
  }), requests, button(say("browser.revoke_agent_access"), async () => { await controller.revoke(); status.textContent = say("browser.runtime_confirmed_that_the_agent_released"); }), status);
  container.append(section);
}
