// The Custody app's view: what the draft and summary mean (filled slots,
// fresh checks, whether Review may open) and the markup for every screen.
// No DOM and no requests, so custody.test.mjs can render each screen from a
// state object. Every value from the Runtime or a card passes escapeHtml.
import "../words.js";
import {
  CHAIN_MISSING_LINE,
  COPY_FINGERPRINT,
  COPY_IDENTIFIER,
  COPY_POOL_ADDRESS,
  DAY_MS,
  FIND_BUSY_LINE,
  FIX_CHECKS_LINE,
  HEALTH_CHECKING_LINE,
  HEALTH_FAILED_LINE,
  INSTALL_FAILED_LINE,
  KEY_MISSING_LINE,
  KNOWN_POOLS_LINE,
  NEEDS_UPDATE_LINE,
  NO_CONTACTS_LINE,
  NO_OFFERS_LINE,
  POOL_WAITING_LINE,
  REFUSAL_LINES,
  TERMINAL_POOL_LINE,
  UNAVAILABLE_LINE,
  activeBanner,
  arrayValue,
  askAgainTarget,
  checkLine,
  checkTitle,
  checkedText,
  errorView,
  escapeHtml,
  fingerprintTail,
  formatDate,
  healthChip,
  healthLine,
  installSlots,
  memberHealth,
  middleTruncate,
  noticeLine,
  objectValue,
  ownerContactLine,
  readNodeRequests,
  readPoolNotices,
  readServing,
  readOwnPool,
  PUBLISHER_NOTE,
  servedPoolStatusChip,
  sharesHeldLine,
  SERVING_ATTENTION_LINE,
  readText,
  requestStatus,
  rolesText,
  servedPoolLine,
  servingStatus,
  slotCount,
  slotForContact,
  termChangedLine,
  termEnd,
  termLabel,
  termPresets,
  validLabel,
} from "./model.js?v=custody-20261113e";

const TERM_ENDING_DAYS = 30;
const ONE_POOL_LINE = say("custody.content_you_published_is_bound_to_this_pools_2");
const RULE_CHECKS = ["members", "keys", "homes", "run_by", "location", "this_home", "roles", "copies"];
const RUN_BY_HELP = say("custody.who_runs_this_machine_each_node_should_be_run");
const LOCATION_HELP = say("custody.where_this_machine_runs_each_node_should_be");
const SERVING_TITLE = say("custody.this_home_holds_a_key_share_for");
const ADDRESS_LABEL = say("custody.this_homes_node_address");
const SEND_ADDRESS_LINE = say("custody.send_this_to_the_pool_owner_your_node_gives");
const OWNER_DECIDES_LINE = say("custody.the_pool_owner_decides_the_pool_and_its_term");
// v1 keeps one custody state per Home, and a node Home's state trusts the
// other owner.
// Find nodes: what each contact's status means for this pool.
const FOUND_STATUS_LINES = Object.freeze({
  not_offering: say("custody.not_offering_custody"),
  unreachable: say("custody.not_reachable_right_now"),
  needs_update: NEEDS_UPDATE_LINE,
});
const OFFER_SWITCH_ON = say("custody.turn_off_pool_hosting");
const OFFER_SWITCH_OFF = say("custody.allow_pool_hosting");
const OFFER_PRIVACY_LINE = say("custody.your_contacts_can_see_that_this_home_offers");
const MESSAGES_OFF_LINE = say("custody.custody_messages_are_off_contacts_cannot_send");

// The view reads `state` as the app holds it; it never changes it.
export function createView(state) {
  function prepareReady() {
    const summary = objectValue(state.summary);
    return summary.signing_key?.present === true && summary.chain?.ready === true;
  }

  // This Home's node is set up but its provider is not serving yet. Read from
  // the summary, so it survives a reload.
  function homeNeedsRestart() {
    const local = objectValue(state.summary?.local_node);
    return local.provisioned === true && local.running === false;
  }

  function slotNeedsRestart(slot) {
    return slot.kind === "home" && (slot.restart === true || homeNeedsRestart());
  }

  function homeSlotIndex() {
    return state.slots.findIndex((slot) => ["home", "include", "setup"].includes(slot.kind));
  }

  // What one slot sends to check and install, or null while it is not filled.
  function slotInput(slot) {
    if (slot.kind === "home") {
      return { this_home: true };
    }
    if (slot.kind === "card") {
      return { card: slot.text };
    }
    return null;
  }

  function filledCount() {
    return state.slots.filter((slot) => slotInput(slot)).length;
  }

  function checkKey() {
    return JSON.stringify(state.slots.map(slotInput));
  }

  function freshChecks() {
    return state.checks && state.checks.key === checkKey() && !state.checking ? state.checks.results : null;
  }

  function ruleResults() {
    const results = freshChecks() || [];
    return RULE_CHECKS.map((id) => results.find((result) => result?.id === id)).filter(Boolean);
  }

  // Failed rules shown as failures. While slots are empty the member count is
  // still to come, not a failure.
  function failedRules() {
    const partial = filledCount() < slotCount(state.summary?.threshold);
    return ruleResults().filter((result) => result.result === "fail" && !(partial && result.id === "members"));
  }

  function reviewReady() {
    return Boolean(installSlots(state.slots)) && Boolean(freshChecks()) && failedRules().length === 0;
  }

  // A slot named by a failed rule: names are Run by, or Locations for run_by.
  function slotFailsCheck(slot) {
    const runBy = slot.kind === "card" ? readText(slot.card?.run_by) : (slot.kind === "home" ? slot.runBy : "");
    const location = slot.kind === "card" ? readText(slot.card?.location) : (slot.kind === "home" ? slot.location : "");
    if (!runBy) {
      return false;
    }
    return failedRules().some((result) => result.id !== "members"
      && arrayValue(result.names).includes(result.id === "run_by" ? location : runBy));
  }

  function shareName(share) {
    const member = arrayValue(state.summary?.pool?.members).find((entry) => entry?.share === share);
    const slot = state.slots[share - 1];
    return readText(member?.run_by)
      || readText(slot?.card?.run_by)
      || (slot?.kind === "home" ? slot.runBy : "")
      || say("custody.share_share", { share });
  }

  // Every Pools screen ends with served and known pools in separate cards.
  function poolsMarkup() {
    const main = ownPoolMarkup();
    if (!state.summary) {
      return main;
    }
    return `${main}${servedPoolsOverviewMarkup()}${knownPoolsMarkup()}`;
  }

  function summaryBadge() {
    if (!state.summary || typeof state.summary !== "object" || Array.isArray(state.summary)) {
      return { text: say("custody.loading"), tone: "pending", servingCount: 0 };
    }
    const summary = state.summary;
    const servings = arrayValue(summary.serving);
    const servingCount = servings.length;
    if (summary.pool_installed === true) {
      if (summary.pool_problem) {
        return { text: say("custody.attention"), tone: "pending", servingCount };
      }
      const health = state.health;
      if (health?.status === "down") {
        return { text: say("custody.down"), tone: "danger", servingCount };
      }
      if (health?.status === "at_risk") {
        return { text: say("custody.at_risk"), tone: "pending", servingCount };
      }
      const pool = summary.pool && typeof summary.pool === "object" ? summary.pool : null;
      const term = objectValue(pool?.term);
      const endMs = Number(term?.end) * 1000;
      if (endMs > 0 && endMs <= Date.now()) {
        return { text: say("custody.expired"), tone: "danger", servingCount };
      }
      if (servingCount > 0) {
        const word = servingCount === 1 ? "pool" : "pools";
        return { text: say("custody.serving_serving_count_word", { servingCount, word }), tone: "ok", servingCount };
      }
      if (homeNeedsRestart()) {
        return { text: say("custody.needs_setup"), tone: "pending", servingCount };
      }
      return { text: say("custody.ready"), tone: "ok", servingCount };
    }
    const key = summary.signing_key?.present === true;
    const chain = summary.chain?.ready === true;
    if (!key || !chain) {
      return { text: say("custody.needs_setup"), tone: "pending", servingCount };
    }
    if (state.step === "sign") {
      return { text: say("custody.signing"), tone: "pending", servingCount };
    }
    return { text: say("custody.needs_setup"), tone: "pending", servingCount };
  }

  function ownPoolMarkup() {
    const summary = state.summary;
    if (!summary) {
      return bannerMarkup(state.notice);
    }
    if (summary.pool_installed === true && state.step !== "sign") {
      return activeMarkup(summary);
    }
    switch (state.step) {
      case "nodes":
        return nodesMarkup(summary);
      case "review":
        return reviewMarkup(summary);
      case "sign":
        return signMarkup(summary);
      default:
        return prepareMarkup(summary);
    }
  }

  function bannerMarkup(banner) {
    if (!banner?.line) {
      return "";
    }
    const tone = banner.tone ? ` data-tone="${escapeHtml(banner.tone)}"` : "";
    const head = banner.strong ? `<strong>${escapeHtml(banner.strong)}</strong> ` : "";
    const reason = banner.reason ? `<span class="cp-banner-reason">${escapeHtml(banner.reason)}</span>` : "";
    return `<p class="cp-banner" role="status"${tone}>${head}${escapeHtml(banner.line)}${reason}</p>`;
  }

  function stepperMarkup(current, { blocked = false, subs = {} } = {}) {
    const steps = [
      ["prepare", say("custody.prepare")],
      ["nodes", say("custody.add_nodes")],
      ["review", say("custody.review")],
      ["sign", say("custody.sign")],
      ["active", say("custody.active")],
    ];
    const currentIndex = steps.findIndex(([id]) => id === current);
    return `<ol class="cp-steps" aria-label="${say("custody.pool_setup")}">${steps.map(([id, label], index) => {
      const stepState = index < currentIndex ? "done" : index > currentIndex ? "todo" : (blocked ? "blocked" : "current");
      const sub = subs[id] ? `<span class="cp-step-sub">${escapeHtml(subs[id])}</span>` : "";
      const aria = index === currentIndex ? ' aria-current="step"' : "";
      return `<li class="cp-step" data-state="${stepState}"${aria}><span class="cp-step-bar"></span><span class="cp-step-label">${escapeHtml(label)}</span>${sub}</li>`;
    }).join("")}</ol>`;
  }

  function stepSubs(summary) {
    const total = slotCount(summary.threshold);
    const failed = failedRules().length;
    return {
      prepare: summary.signing_key?.present === true ? say("custody.key_ready") : say("custody.key_not_created"),
      nodes: failed ? say("custody.failed_check_failed", { failed }) : say("custody.filled_count_of_total_filled", { filledCount: filledCount(), total }),
      review: reviewReady() ? say("custody.all_checks_passed") : "",
    };
  }

  // Copy always sends the full value; only the display is truncated. `copy`
  // is that value when it differs from the shown one, such as a fingerprint's
  // whole digest; without it there is no Copy, never a copy of the short form.
  function keyFieldMarkup(value, label, { tail = 8, purpose = COPY_IDENTIFIER, copy = value } = {}) {
    const text = readText(value);
    if (!text) {
      return "";
    }
    const full = readText(copy);
    const button = full
      ? `<button class="cp-copy" type="button" data-action="copy" data-value="${escapeHtml(full)}" data-purpose="${escapeHtml(purpose)}" aria-label="${say("custody.copy_label", { label: escapeHtml(label) })}"></button>`
      : "";
    return `<span class="cp-key" title="${escapeHtml(full || text)}"${full ? ` data-value="${escapeHtml(full)}"` : ""}><code>${escapeHtml(middleTruncate(text, 12, tail))}</code>${button}</span>`;
  }

  // A fingerprint shows its short form and copies its whole digest.
  function fingerprintFieldMarkup(short, full, label) {
    return keyFieldMarkup(short, label, { purpose: COPY_FINGERPRINT, copy: readText(full) });
  }

  function chipMarkup(text, tone = "", stale = false) {
    const toneAttr = tone ? ` data-tone="${escapeHtml(tone)}"` : "";
    return `<span class="cp-chip"${toneAttr}${stale ? ' data-stale="true"' : ""}>${escapeHtml(text)}</span>`;
  }

  function prepareMarkup(summary) {
    const threshold = objectValue(summary.threshold);
    const key = objectValue(summary.signing_key);
    const chain = objectValue(summary.chain);
    const keyReady = key.present === true;
    const chainReady = chain.ready === true;
    const issuerReady = Boolean(readText(summary.runtime_issuer));
    const help = !keyReady ? KEY_MISSING_LINE : (!chainReady ? CHAIN_MISSING_LINE : "");
    const statusAvatar = (letter, presence) => `<span class="cp-avatar" aria-hidden="true" data-presence="${escapeHtml(presence)}"><span class="cp-avatar-mark">${escapeHtml(letter)}</span></span>`;
    const keyRow = keyReady
      ? `<div class="cp-row">${statusAvatar("K", "online")}<div><p class="cp-prep-title">${say("custody.pool_signing_key_chip_markup", { chipMarkup: chipMarkup(say("custody.ready"), "ok") })}</p><p class="cp-prep-line">${say("custody.kept_on_this_home_only_losing_it_blocks")}</p>${key.fingerprint ? `<p class="cp-prep-value">${fingerprintFieldMarkup(key.fingerprint, key.fingerprint_full, say("custody.pool_signing_key_fingerprint"))}</p>` : ""}</div><div></div></div>`
      : `<div class="cp-row">${statusAvatar("K", "refused")}<div><p class="cp-prep-title">${say("custody.pool_signing_key_chip_markup", { chipMarkup: chipMarkup(say("custody.not_created"), "pending") })}</p><p class="cp-prep-line">${say("custody.signs_your_pool_it_is_kept_on_this_home_only")}</p></div><button class="cp-btn cp-btn-primary" type="button" data-action="create-key"${state.keyBusy ? " disabled" : ""}>${say("custody.create_pool_signing_key")}</button></div>`;
    const chainRow = chainReady
      ? `<div class="cp-row">${statusAvatar("B", "online")}<div><p class="cp-prep-title">${say("custody.chain_network_chip_markup", { chipMarkup: chipMarkup(readText(chain.network) || "Base", "ok") })}</p><p class="cp-prep-line">${escapeHtml(say("custody.proof_sources_proof_sources", { proof_sources: Number(chain.proof_sources) || 0 }))}</p></div><div></div></div>`
      : `<div class="cp-row">${statusAvatar("B", "refused")}<div><p class="cp-prep-title">${say("custody.chain_network_chip_markup", { chipMarkup: chipMarkup(say("custody.not_set_up"), "pending") })}</p><p class="cp-prep-line">${escapeHtml(CHAIN_MISSING_LINE)}</p></div><div></div></div>`;
    const issuerRow = `<div class="cp-row">${statusAvatar("I", issuerReady ? "online" : "refused")}<div><p class="cp-prep-title">${say("custody.runtime_issuer")}</p><p class="cp-prep-line">${say("custody.node_operators_enter_this_when_they_set_up_a")}</p><p class="cp-prep-value">${keyFieldMarkup(summary.runtime_issuer, say("custody.runtime_issuer"))}</p></div><div></div></div>`;
    return `${bannerMarkup(state.notice)}
      ${stepperMarkup("prepare", { subs: stepSubs(summary) })}
      <div class="cp-list cp-prep">
        ${keyRow}
        ${chainRow}
        ${issuerRow}
      </div>
      <div class="cp-footer cp-footer-bar">${help ? `<p class="cp-help">${escapeHtml(help)}</p>` : `<p class="cp-help">${escapeHtml(say("custody.pool_requires_slot_count_independent_homes", { slotCount: slotCount(threshold), required: threshold.required }))}</p>`}<button class="cp-btn${prepareReady() ? " cp-btn-primary" : ""}" type="button" data-action="go" data-step="nodes"${prepareReady() ? "" : " disabled"}>${say("custody.add_nodes")}</button></div>`;
  }

  // Before install a slot is a node: the signed epoch numbers shares by node
  // key, so a slot's place is not its share.
  function slotMarkup(slot, index) {
    const coord = `<span class="cp-slot-coord">${say("custody.node_index", { index: index + 1 })}</span>`;
    const top = (chip) => `<div class="cp-slot-top">${coord}${chip}</div>`;
    const failAttr = slotFailsCheck(slot) ? ' data-check="fail"' : "";
    const actions = (buttons) => (buttons ? `<div class="cp-slot-actions">${buttons}</div>` : "");
    const remove = `<button class="cp-btn cp-btn-sm" type="button" data-action="remove" data-slot="${index}"${slot.busy ? " disabled" : ""}>${say("custody.remove")}</button>`;
    switch (slot.kind) {
      case "reading":
        return `<div class="cp-slot" data-state="reading">${top(chipMarkup(say("custody.reading"), "pending"))}<p class="cp-slot-line">${slot.address ? say("custody.fetching_the_node_card_from_the_node") : say("custody.reading_the_node_card")}</p></div>`;
      case "card": {
        const card = objectValue(slot.card);
        const runBy = readText(card.run_by);
        const homeId = readText(card.home_id);
        const termLine = slot.requestId ? termChangedLine(slot.termDays, state.termDays) : "";
        const asked = slot.requestId && slot.termDays ? `<p class="cp-slot-line">${escapeHtml(say("custody.asked_for_term_label", { termLabel: termLabel(slot.termDays) }))}</p>` : "";
        return `<div class="cp-slot" data-state="filled"${failAttr}>${top(cardChip(slot))}
          <p class="cp-slot-name">${escapeHtml(runBy)}</p>
          <p class="cp-slot-where">${escapeHtml([readText(card.location), rolesText(card.provides)].filter(Boolean).join(" · "))}</p>
          ${homeId ? `<p class="cp-slot-id">${say("custody.home")} <code title="${escapeHtml(homeId)}">${escapeHtml(middleTruncate(homeId))}</code></p>` : ""}
          <p class="cp-slot-fp">${say("custody.confirm_with_run_by_that_their_card_ends_in", { runBy: escapeHtml(runBy), fingerprintTail: `<code>${escapeHtml(fingerprintTail(card.fingerprint))}</code>` })}</p>
          ${asked}
          ${termLine ? `<p class="cp-slot-reason" role="alert">${escapeHtml(termLine)}</p>` : ""}
          ${actions(`${termLine ? askAgainMarkup(slot, index) : ""}${remove}`)}</div>`;
      }
      case "request": {
        // Bound to a request sent to a contact; the chip follows its record.
        const record = objectValue(slot.record);
        const status = requestStatus(record);
        const live = record.state === "waiting" || record.state === "approved";
        const termLine = live ? termChangedLine(record.termDays, state.termDays) : "";
        const release = status.action
          ? `<button class="cp-btn cp-btn-sm${status.action === "cancel" ? " cp-btn-quiet" : ""}" type="button" data-action="request-release" data-slot="${index}">${status.action === "cancel" ? say("custody.cancel") : say("custody.find_another")}</button>`
          : "";
        return `<div class="cp-slot" data-state="${status.tone === "danger" ? "refused" : "reading"}">${top(chipMarkup(status.word, status.tone))}
          <p class="cp-slot-name">${escapeHtml(record.name)}</p>
          <p class="cp-slot-where">${escapeHtml(say("custody.asked_for_term_label", { termLabel: termLabel(record.termDays) }))}</p>
          ${status.line ? `<p class="cp-slot-reason">${escapeHtml(status.line)}</p>` : ""}
          ${termLine ? `<p class="cp-slot-reason" role="alert">${escapeHtml(termLine)}</p>` : ""}
          ${actions(`${termLine ? askAgainMarkup(slot, index) : ""}${release}`)}</div>`;
      }
      case "home": {
        const restart = slotNeedsRestart(slot);
        const chip = restart ? chipMarkup(say("custody.restart_needed"), "pending") : chipMarkup(say("custody.this_home"), "accent");
        const line = restart
          ? say("custody.this_homes_node_is_set_up_restart_this_home")
          : say("custody.local_route_only_one_slot_can_be_this_home");
        return `<div class="cp-slot" data-state="${restart ? "restart" : "local"}"${failAttr}>${top(chip)}
          <p class="cp-slot-name">${say("custody.this_home")}</p>
          <p class="cp-slot-where">${escapeHtml(say("custody.run_by_run_by_location_custody_and_chain", { runBy: slot.runBy, location: slot.location }))}</p>
          <p class="cp-slot-line">${escapeHtml(line)}</p>
          ${slot.error ? `<p class="cp-slot-reason" role="alert">${escapeHtml(slot.error)}</p>` : ""}
          ${actions(remove)}</div>`;
      }
      case "setup":
        return `<div class="cp-slot" data-state="reading">${top(chipMarkup(say("custody.setting_up"), "pending"))}<p class="cp-slot-name">${say("custody.this_home")}</p><p class="cp-slot-line">${say("custody.creating_this_homes_node_keys_they_stay_on")}</p></div>`;
      case "include": {
        const invalid = slot.invalid ? ' aria-invalid="true"' : "";
        const busy = slot.busy ? " disabled" : "";
        const problem = slot.invalid ? REFUSAL_LINES.bad_labels : slot.error;
        return `<div class="cp-slot" data-state="local">${top(chipMarkup(say("custody.this_home"), "accent"))}
          <div class="cp-field"><label for="run-by-${index}">${say("custody.run_by")}</label><input class="cp-input" id="run-by-${index}" type="text" autocomplete="off" data-field="run_by" data-slot="${index}" data-focus="run_by-${index}" aria-describedby="run-by-help-${index}" value="${escapeHtml(slot.runBy)}"${invalid}${busy}><p class="cp-help" id="run-by-help-${index}">${escapeHtml(RUN_BY_HELP)}</p></div>
          <div class="cp-field"><label for="location-${index}">${say("custody.location")}</label><input class="cp-input" id="location-${index}" type="text" autocomplete="off" data-field="location" data-slot="${index}" data-focus="location-${index}" aria-describedby="location-help-${index}" value="${escapeHtml(slot.location)}"${invalid}${busy}><p class="cp-help" id="location-help-${index}">${escapeHtml(LOCATION_HELP)}</p></div>
          ${problem ? `<p class="cp-slot-reason" role="alert">${escapeHtml(problem)}</p>` : ""}
          <div class="cp-slot-actions"><button class="cp-btn cp-btn-sm" type="button" data-action="include-confirm" data-slot="${index}"${busy}>${say("custody.include_this_home")}</button><button class="cp-btn cp-btn-sm cp-btn-quiet" type="button" data-action="include-cancel" data-slot="${index}"${busy}>${say("custody.cancel")}</button></div></div>`;
      }
      case "refused": {
        // A node that was down or refused may answer later: fetch it again.
        const again = slot.retry === true && slot.address
          ? `<button class="cp-btn cp-btn-sm" type="button" data-action="retry-fetch" data-slot="${index}" data-focus="refetch-${index}">${say("custody.try_again")}</button>`
          : "";
        return `<div class="cp-slot" data-state="refused">${top(chipMarkup(say("custody.refused"), "danger"))}<p class="cp-slot-reason">${escapeHtml(slot.line)}</p>${slot.reason ? `<p class="cp-slot-line">${escapeHtml(slot.reason)}</p>` : ""}${actions(`${again}<button class="cp-btn cp-btn-sm${again ? " cp-btn-quiet" : ""}" type="button" data-action="retry-card" data-slot="${index}" data-focus="retry-${index}">${say("custody.try_another_card")}</button>`)}</div>`;
      }
      default: {
        // A request that never reached Runtime: send the kept text again.
        const again = slot.retry === true && readText(slot.text)
          ? `<button class="cp-btn cp-btn-sm" type="button" data-action="retry-read" data-slot="${index}" data-focus="reread-${index}">${say("custody.try_again")}</button>`
          : "";
        const include = homeSlotIndex() < 0
          ? `<button class="cp-btn cp-btn-sm cp-btn-quiet" type="button" data-action="include-open" data-slot="${index}">${say("custody.include_this_home")}</button>`
          : "";
        const find = `<button class="cp-btn cp-btn-sm" type="button" data-action="find-open" data-slot="${index}"${state.finder?.busy ? " disabled" : ""}>${say("custody.find_a_node")}</button>`;
        const advanced = `<details class="cp-details"><summary>${say("custody.advanced_paste_node_address_or_card")}</summary><textarea class="cp-paste" aria-label="${say("custody.node_address_or_node_card_for_node_index", { index: index + 1 })}" placeholder="${say("custody.node_address")}" spellcheck="false" data-field="card" data-slot="${index}" data-focus="paste-${index}">${escapeHtml(slot.text)}</textarea></details>`;
        return `<div class="cp-slot" data-state="drop" data-slot="${index}">${coord}
          <p class="cp-slot-line">${escapeHtml(slot.note || say("custody.ask_a_contact_in_people_or_use_find_a_node"))}</p>
          <div class="cp-slot-actions">${again}${find}${include}<button class="cp-btn cp-btn-sm cp-btn-quiet" type="button" data-action="choose-file" data-slot="${index}">${say("custody.upload_card_file")}</button></div>
          ${advanced}
          ${slot.error ? `<p class="cp-slot-reason" role="alert">${escapeHtml(slot.error)}</p>` : ""}</div>`;
      }
    }
  }

  // A node that approved another term can be asked again for this one.
  function askAgainMarkup(slot, index) {
    if (!askAgainTarget(slot)) {
      return "";
    }
    const busy = state.askingAgain?.has(index) ? " disabled" : "";
    return `<button class="cp-btn cp-btn-sm" type="button" data-action="ask-again" data-slot="${index}"${busy}>${escapeHtml(say("custody.ask_again_for_term_label", { termLabel: termLabel(state.termDays) }))}</button>`;
  }

  // One Review row per node slot, in the Active member list's row markup.
  // Review opens only when every slot holds a read card or this Home.
  function reviewMemberMarkup(slot, index) {
    const failAttr = slotFailsCheck(slot) ? ' data-check="fail"' : "";
    const row = (name, chips, lines) => `<div class="cp-row" role="listitem"${failAttr}><span class="cp-avatar" aria-hidden="true">${escapeHtml(name.slice(0, 1).toUpperCase())}</span><div><h4 class="cp-row-title">${escapeHtml(name)}</h4><div class="cp-row-meta">${chipMarkup(say("custody.node_index", { index: index + 1 }))}${chips}</div>${lines}</div></div>`;
    if (slot.kind === "card") {
      const card = objectValue(slot.card);
      const runBy = readText(card.run_by);
      const location = readText(card.location);
      const roles = rolesText(card.provides);
      const homeId = readText(card.home_id);
      const termLine = slot.requestId ? termChangedLine(slot.termDays, state.termDays) : "";
      return row(runBy, [
        location ? chipMarkup(location) : "",
        roles ? chipMarkup(roles) : "",
        cardChip(slot),
      ].join(""), `${homeId ? `<p class="cp-row-line cp-row-id">${say("custody.home_key_field_markup", { keyFieldMarkup: keyFieldMarkup(homeId, say("custody.home_id"), { tail: 6 }) })}</p>` : ""}
        <p class="cp-row-line">${say("custody.confirm_with_run_by_that_their_card_ends_in", { runBy: escapeHtml(runBy), fingerprintTail: `<code>${escapeHtml(fingerprintTail(card.fingerprint))}</code>` })}</p>
        ${termLine ? `<p class="cp-row-note" data-tone="pending">${escapeHtml(termLine)}</p>` : ""}`);
    }
    if (slot.kind === "home") {
      const restart = slotNeedsRestart(slot);
      const line = restart
        ? say("custody.this_homes_node_is_set_up_restart_this_home")
        : say("custody.local_route_only_one_slot_can_be_this_home");
      return row(say("custody.this_home"), [
        chipMarkup(say("custody.run_by_run_by", { runBy: slot.runBy })),
        chipMarkup(slot.location),
        chipMarkup(say("custody.custody_and_chain")),
        chipMarkup(say("custody.this_home"), "accent"),
        restart ? chipMarkup(say("custody.restart_needed"), "pending") : "",
      ].join(""), `<p class="cp-row-line">${escapeHtml(line)}</p>`);
    }
    return "";
  }

  function slotsMarkup() {
    return `<div class="cp-quorum-slots" data-slot-count="${state.slots.length}">${state.slots.map(slotMarkup).join("")}</div>${finderMarkup()}`;
  }

  // A card from an approval names who approved it; a pasted one says read.
  function cardChip(slot) {
    return slot.approvedBy ? chipMarkup(say("custody.approved_by_approved_by", { approvedBy: slot.approvedBy }), "ok") : chipMarkup(say("custody.card_read"), "ok");
  }

  // Find a node: the contacts the finder asked, for one empty slot at a time.
  function finderMarkup() {
    const finder = state.finder;
    if (!finder || state.slots[finder.slot]?.kind !== "empty") {
      return "";
    }
    const title = say("custody.find_node_slot", { slot: finder.slot + 1 });
    const alert = (shown) => (shown?.line
      ? `<p class="cp-slot-reason" role="alert">${escapeHtml(shown.line)}</p>${shown.reason ? `<p class="cp-help">${escapeHtml(shown.reason)}</p>` : ""}`
      : "");
    let body = "";
    if (finder.busy) {
      body = `<p class="cp-help" role="status">${escapeHtml(FIND_BUSY_LINE)}</p>`;
    } else if (finder.failed) {
      body = `${alert(finder.failed)}<div><button class="cp-btn cp-btn-sm" type="button" data-action="find-retry">${say("custody.try_again")}</button></div>`;
    } else if (finder.contacts) {
      const records = readNodeRequests(state.summary?.node_requests);
      const contacts = arrayValue(finder.contacts);
      let none = "";
      if (!contacts.length) {
        none = NO_CONTACTS_LINE;
      } else if (!contacts.some((contact) => contact.status === "offering")) {
        none = NO_OFFERS_LINE;
      }
      none = none ? `<p class="cp-help">${escapeHtml(none)}</p>` : "";
      const rows = contacts.map((contact) => contactRowMarkup(contact, finder.slot + 1, records)).join("");
      body = `${none}${rows ? `<div class="cp-list" role="list">${rows}</div>` : ""}${alert(finder.askError)}`;
    }
    return `<section class="cp-card cp-card-raised cp-finder" aria-label="${escapeHtml(title)}">
        <div class="cp-card-head"><h3 class="cp-group-label">${escapeHtml(title)}</h3><button class="cp-btn cp-btn-sm cp-btn-quiet" type="button" data-action="find-close">${say("custody.close")}</button></div>
        ${body}
      </section>`;
  }

  // One contact: an offering contact can be asked unless it already fills
  // another slot or has a request the node may still act on. A node that
  // approved holds a custody state and stops offering: it reads as approved.
  function contactRowMarkup(contact, share, records) {
    const name = contact.name || middleTruncate(contact.profileDid);
    let meta = "";
    let line = "";
    let action = "";
    if (contact.status === "offering") {
      const roles = rolesText(contact.provides);
      meta = [
        contact.runBy ? chipMarkup(say("custody.run_by_run_by", { runBy: contact.runBy })) : "",
        contact.location ? chipMarkup(contact.location) : "",
        roles ? chipMarkup(roles) : "",
      ].join("");
      const filled = slotForContact(state.slots, contact.profileDid, records);
      if (filled && filled !== share) {
        action = chipMarkup(say("custody.in_node_filled", { filled }));
      } else if (contact.request === "approved" && !filled) {
        action = `<button class="cp-btn cp-btn-sm" type="button" data-action="use-approval" data-profile="${escapeHtml(contact.profileDid)}"${state.finder?.asking ? " disabled" : ""}>${say("custody.use_approval")}</button><button class="cp-btn cp-btn-sm cp-btn-quiet" type="button" data-action="dismiss-approval" data-profile="${escapeHtml(contact.profileDid)}"${state.finder?.asking ? " disabled" : ""}>${say("custody.dismiss")}</button>`;
      } else if (contact.request === "waiting" || contact.request === "approved") {
        const status = requestStatus({ state: contact.request, name });
        action = chipMarkup(status.word, status.tone);
      } else {
        action = `<button class="cp-btn cp-btn-sm" type="button" data-action="find-ask" data-profile="${escapeHtml(contact.profileDid)}"${state.finder?.asking ? " disabled" : ""}>${say("custody.ask_to_be_a_node")}</button>`;
      }
    } else if (contact.request === "approved") {
      const filled = slotForContact(state.slots, contact.profileDid, records);
      action = filled
        ? chipMarkup(say("custody.approved_in_node_filled", { filled }), "ok")
        : `<button class="cp-btn cp-btn-sm" type="button" data-action="use-approval" data-profile="${escapeHtml(contact.profileDid)}"${state.finder?.asking ? " disabled" : ""}>${say("custody.use_approval")}</button><button class="cp-btn cp-btn-sm cp-btn-quiet" type="button" data-action="dismiss-approval" data-profile="${escapeHtml(contact.profileDid)}"${state.finder?.asking ? " disabled" : ""}>${say("custody.dismiss")}</button>`;
    } else {
      line = FOUND_STATUS_LINES[contact.status] || FOUND_STATUS_LINES.unreachable;
    }
    return `<div class="cp-row" role="listitem"><span class="cp-avatar" aria-hidden="true">${escapeHtml(name.slice(0, 1).toUpperCase())}</span><div><h4 class="cp-row-title">${escapeHtml(name)}</h4>${meta ? `<div class="cp-row-meta">${meta}</div>` : ""}${line ? `<p class="cp-row-line">${escapeHtml(line)}</p>` : ""}</div><div class="cp-row-actions">${action}</div></div>`;
  }

  function checksMarkup(threshold) {
    const filled = filledCount();
    const partial = filled < slotCount(threshold);
    return `<ul class="cp-checks">${ruleResults().map((result) => {
      let rowState = result.result === "pass" ? "pass" : "fail";
      let title = checkTitle(result.id, threshold, filled);
      let why = result.result === "pass" ? "" : checkLine(result, threshold);
      let word = result.result === "pass" ? say("custody.passed") : say("custody.failed");
      if (result.id === "copies") {
        title = checkLine(result, threshold);
        why = "";
        if (result.result !== "pass") {
          rowState = "wait";
          word = say("custody.advice");
        }
      } else if (result.result === "advice") {
        rowState = "wait";
        word = say("custody.advice");
        why = checkLine(result, threshold);
      } else if (result.id === "members" && partial && result.result !== "pass") {
        rowState = "wait";
        word = say("custody.max_to_go", { max: Math.max(slotCount(threshold) - filled, 0) });
      }
      return `<li class="cp-check" data-state="${rowState}"><span class="cp-check-mark" aria-hidden="true"></span><div><p class="cp-check-text">${escapeHtml(title)}</p>${why ? `<p class="cp-check-why">${escapeHtml(why)}</p>` : ""}</div><span class="cp-check-state">${escapeHtml(word)}</span></li>`;
    }).join("")}</ul>`;
  }

  function nodesMarkup(summary) {
    const threshold = objectValue(summary.threshold);
    const total = slotCount(threshold);
    const filled = filledCount();
    const failed = failedRules().length;
    const banner = state.notice
      || (failed ? { tone: "danger", strong: say("custody.failed_check_failed_2", { failed }), line: say("custody.fix_it_before_you_review_the_pool") } : null)
      || (state.slots.some(slotNeedsRestart)
        ? { tone: "pending", strong: say("custody.this_homes_node_is_set_up"), line: say("custody.restart_this_home_to_start_it_you_can_sign") }
        : null);
    const checks = filled >= 2 && ruleResults().length
      ? `<div class="cp-section-head"><h3 class="cp-group-label">${filled < total ? say("custody.checks_so_far") : say("custody.checks")}</h3><span class="cp-count">${escapeHtml(say("custody.filled_of_total_filled", { filled, total }))}</span></div>${checksMarkup(threshold)}`
      : "";
    const help = filled < total
      ? say("custody.fill_all_total_slots_to_review_the_pool", { total })
      : (failed ? FIX_CHECKS_LINE : "");
    return `${bannerMarkup(banner)}
      ${stepperMarkup("nodes", { blocked: failed > 0, subs: stepSubs(summary) })}
      <p class="cp-desc cp-lead">${say("custody.ask_contacts_in_people_or_use_find_a_node_in")}</p>
      ${slotsMarkup()}
      <p class="cp-quorum-rule">${escapeHtml(say("custody.any_required_of_total_shares_open_your_2", { required: threshold.required, total }))}</p>
      ${checks}
      <div class="cp-footer">${help ? `<p class="cp-help">${escapeHtml(help)}</p>` : ""}<button class="cp-btn cp-btn-quiet" type="button" data-action="go" data-step="prepare">${say("custody.back")}</button><button class="cp-btn" type="button" data-action="go" data-step="review"${reviewReady() ? "" : " disabled"}>${say("custody.review")}</button></div>`;
  }

  function reviewMarkup(summary) {
    const threshold = objectValue(summary.threshold);
    const total = slotCount(threshold);
    const ready = reviewReady();
    const remote = state.slots.filter((slot) => slot.kind === "card").length;
    const ends = formatDate(termEnd(Date.now(), state.termDays));
    return `${bannerMarkup(state.notice)}
      ${stepperMarkup("review", { subs: stepSubs(summary) })}
      <p class="cp-desc cp-lead">${say("custody.check_your_pool_then_sign_it")}</p>
      <div class="cp-list cp-review-members" role="list" aria-label="${say("custody.members")}">${state.slots.map(reviewMemberMarkup).join("")}</div>
      <div class="cp-review-split">
        <div class="cp-stack">
          ${checksMarkup(threshold)}
          <div class="cp-footer"><button class="cp-btn cp-btn-quiet" type="button" data-action="go" data-step="nodes">${say("custody.back")}</button></div>
        </div>
        <aside class="cp-stack">
          <section class="cp-card cp-card-raised">
            <div class="cp-field"><span class="cp-field-label" id="term-label">${say("custody.pool_term")}</span>
              <div class="cp-seg" role="radiogroup" aria-labelledby="term-label">${termPresets(summary.term_presets_days).map((days) => `<button type="button" role="radio" aria-checked="${days === state.termDays}" data-action="term" data-days="${days}" data-focus="term-${days}">${escapeHtml(termLabel(days))}</button>`).join("")}</div>
              <p class="cp-help">${escapeHtml(say("custody.ends_ends", { ends }))}</p></div>
            <div class="cp-field"><span class="cp-field-label">${say("custody.rule")}</span><p class="cp-rule">${escapeHtml(say("custody.any_required_of_total_shares_open_your", { required: threshold.required, total }))}</p></div>
          </section>
          <section class="cp-card cp-card-raised">
            <p class="cp-group-label">${say("custody.what_signing_does")}</p>
            <ul class="cp-bullets"><li>${say("custody.signs_the_pool_with_this_homes_pool_signing")}</li><li>${say("custody.installs_it_on_this_home_and_checks_it_with")}</li><li>${escapeHtml(say("custody.registers_the_remote_other_nodes_and_their", { remote }))}</li></ul>
            <button class="cp-btn cp-btn-primary" type="button" data-action="sign"${ready ? "" : " disabled"}>${say("custody.sign_and_install_pool")}</button>
            <p class="cp-help">${escapeHtml(ready ? say("custody.asks_for_your_passkey") : FIX_CHECKS_LINE)}</p>
          </section>
        </aside>
      </div>`;
  }

  function signStepsMarkup(states, remote) {
    const labels = [say("custody.sign_the_pool"), say("custody.install_on_this_home"), say("custody.check_with_the_runtime"), say("custody.register_remote_nodes", { remote })];
    const words = { pass: say("custody.done"), fail: say("custody.failed"), wait: say("custody.running") };
    return `<ul class="cp-checks">${labels.map((label, index) => {
      const [rowState, word] = Array.isArray(states[index]) ? states[index] : [states[index], words[states[index]] || ""];
      return `<li class="cp-check" data-state="${rowState}"><span class="cp-check-mark" aria-hidden="true"></span><div><p class="cp-check-text">${escapeHtml(label)}</p></div><span class="cp-check-state">${escapeHtml(word)}</span></li>`;
    }).join("")}</ul>`;
  }

  function signMarkup(summary) {
    const sign = objectValue(state.sign);
    const remote = state.slots.filter((slot) => slot.kind === "card").length;
    const subs = stepSubs(summary);
    const card = (title, chip, body, label = title) => `<section class="cp-card cp-card-raised cp-sign" aria-label="${escapeHtml(label)}"><div class="cp-card-head"><h2 class="cp-section-title cp-card-title">${escapeHtml(title)}</h2>${chip}</div>${body}</section>`;
    const fingerprint = sign.fingerprint
      ? `<dl class="cp-kv"><dt>${say("custody.pool_fingerprint")}</dt><dd>${fingerprintFieldMarkup(sign.fingerprint, sign.fingerprintFull, say("custody.pool_fingerprint_2"))}</dd></dl>`
      : "";
    const openPool = `<div class="cp-footer"><button class="cp-btn cp-btn-inverse" type="button" data-action="open-pool">${say("custody.open_pool")}</button></div>`;
    const back = `<div class="cp-footer"><button class="cp-btn" type="button" data-action="go" data-step="review">${say("custody.back_to_review")}</button></div>`;
    const signAgain = `<div class="cp-footer"><button class="cp-btn cp-btn-quiet" type="button" data-action="go" data-step="review">${say("custody.back_to_review")}</button><button class="cp-btn cp-btn-primary" type="button" data-action="sign"${reviewReady() ? "" : " disabled"}>${say("custody.sign_and_install_pool")}</button></div>`;
    let banner = state.notice;
    let body = "";
    let blocked = false;
    switch (sign.phase) {
      case "confirm":
        subs.sign = say("custody.confirm");
        body = card(say("custody.signing_your_pool"), chipMarkup(say("custody.confirm"), "pending"),
          `<p class="cp-desc cp-lead">${say("custody.confirm_with_your_passkey_to_sign_the_pool")}</p><div class="cp-footer"><button class="cp-btn cp-btn-quiet" type="button" data-action="sign-cancel">${say("custody.cancel")}</button></div>`);
        break;
      case "progress":
        subs.sign = say("custody.signing");
        body = card(say("custody.signing_your_pool"), chipMarkup(say("custody.signing"), "pending"),
          `${signStepsMarkup(["wait", "wait", "wait", "wait"].map((rowState) => [rowState, ""]), remote)}<p class="cp-help">${say("custody.keep_this_window_open_it_takes_a_few_seconds")}</p>`);
        break;
      case "success":
        subs.sign = say("custody.verified");
        banner = banner || { tone: "ok", strong: say("custody.your_pool_is_installed_and_verified") };
        body = card(say("custody.pool_signed"), chipMarkup(say("custody.verified"), "ok"),
          `${signStepsMarkup(["pass", "pass", "pass", "pass"], remote)}${fingerprint}${openPool}`);
        break;
      case "registration": {
        subs.sign = say("custody.installed");
        const failures = arrayValue(sign.failed).map((entry) => {
          const share = Number(entry?.share);
          const reason = readText(entry?.reason);
          const busy = state.registering.has(share) ? " disabled" : "";
          return `<div class="cp-row-flex cp-register"><p class="cp-desc">${escapeHtml(say("custody.your_pool_is_installed_and_verified_share", { shareName: shareName(share), reason: reason.replace(/\.$/, "") }))}</p><button class="cp-btn cp-btn-sm" type="button" data-action="register" data-share="${share}"${busy}>${say("custody.register_again")}</button></div>`;
        }).join("");
        body = card(say("custody.pool_signed"), chipMarkup(say("custody.installed"), "pending"),
          `${signStepsMarkup(["pass", "pass", "pass", ["fail", say("custody.failed")]], remote)}${failures}${fingerprint}${openPool}`);
        break;
      }
      case "failed":
        subs.sign = say("custody.not_installed");
        blocked = true;
        banner = banner || { tone: "danger", strong: say("custody.the_pool_was_not_installed"), line: say("custody.nothing_changed") };
        body = card(say("custody.the_runtime_check_failed"), chipMarkup(say("custody.not_installed"), "danger"),
          `${signStepsMarkup(["pass", ["todo", say("custody.rolled_back")], "fail", ["todo", say("custody.skipped")]], remote)}<p class="cp-desc cp-lead">${escapeHtml(INSTALL_FAILED_LINE)}</p>${sign.reason ? `<p class="cp-reason">${escapeHtml(say("custody.reason_reason", { reason: sign.reason }))}</p>` : ""}${back}`,
          say("custody.not_installed"));
        break;
      case "already":
        subs.sign = say("custody.not_installed");
        body = card(say("custody.pool_not_signed"), "",
          `<p class="cp-desc cp-lead">${say("custody.this_home_already_has_a_pool_nothing_changed")}</p>${openPool}`);
        break;
      case "stopped": {
        const view = objectValue(sign.view);
        body = card(say("custody.pool_not_signed"), "",
          `<p class="cp-desc cp-lead">${escapeHtml(view.line || UNAVAILABLE_LINE)}</p>${view.reason ? `<p class="cp-reason">${escapeHtml(view.reason)}</p>` : ""}${signAgain}`);
        break;
      }
      default:
        body = card(say("custody.pool_not_signed"), "",
          `<p class="cp-desc cp-lead">${say("custody.signing_cancelled_nothing_changed")}</p>${sign.message ? `<p class="cp-help">${escapeHtml(sign.message)}</p>` : ""}${signAgain}`);
    }
    return `${bannerMarkup(banner)}${stepperMarkup("sign", { blocked, subs })}${body}`;
  }

  function activeMarkup(summary) {
    const threshold = objectValue(summary.threshold);
    const total = slotCount(threshold);
    const pool = summary.pool && typeof summary.pool === "object" ? summary.pool : null;
    const members = arrayValue(pool?.members);
    const term = objectValue(pool?.term);
    const now = Date.now();
    const startMs = Number(term.start) * 1000;
    const endMs = Number(term.end) * 1000;
    const daysLeft = Math.ceil((endMs - now) / DAY_MS);
    const unregistered = members.filter((member) => member?.registered !== true);
    const cardsKept = pool?.cards_kept === true;
    const problem = state.verify?.ok === false
      ? state.verify.view
      : (summary.pool_problem ? errorView(summary.pool_problem) : null);
    const banner = state.notice || activeBanner({
      problem,
      pool: Boolean(pool),
      termEndedAt: daysLeft <= 0 ? endMs : 0,
      health: state.health,
      checking: state.healthChecking === true,
      failed: state.healthFailed === true,
      restart: homeNeedsRestart(),
      unregistered: unregistered.length ? readText(unregistered[0].run_by) || say("custody.share_share", { share: unregistered[0].share }) : "",
      termDaysLeft: daysLeft <= TERM_ENDING_DAYS ? daysLeft : null,
      threshold,
    });
    const health = state.health;
    // A check that runs or failed leaves the last result on screen, greyed.
    const stale = Boolean(health) && (state.healthChecking === true || state.healthFailed === true);
    const rows = members.map((member) => {
      const share = Number(member?.share);
      const name = readText(member?.run_by) || say("custody.share_share", { share });
      const registered = member?.registered === true;
      const busy = state.registering.has(share) ? " disabled" : "";
      const answer = health ? health.members.find((entry) => entry.share === share) : null;
      const presence = answer ? memberHealth(answer) : null;
      const chips = [
        chipMarkup(say("custody.share_share", { share })),
        readText(member?.location) ? chipMarkup(readText(member.location)) : "",
        rolesText(member?.provides) ? chipMarkup(rolesText(member.provides)) : "",
        member?.this_home === true ? chipMarkup(say("custody.this_home"), "accent") : "",
        registered ? "" : chipMarkup(say("custody.not_registered"), "pending"),
        presence ? chipMarkup(presence.word, presence.tone, stale) : "",
      ].join("");
      const healthNote = presence?.note ? `<p class="cp-row-note">${escapeHtml(presence.note)}</p>` : "";
      const note = registered ? "" : `<p class="cp-row-note" data-tone="pending">${escapeHtml(say("custody.name_is_not_registered_on_this_home_yet", { name }))}</p>`;
      // Without kept cards Register again can only answer no_card.
      const actions = registered || !cardsKept ? "" : `<button class="cp-btn cp-btn-sm" type="button" data-action="register" data-share="${share}"${busy}>${say("custody.register_again")}</button>`;
      const presenceAttr = presence ? ` data-presence="${escapeHtml(presence.presence)}"` : "";
      return `<div class="cp-row" role="listitem"><span class="cp-avatar" aria-hidden="true"${presenceAttr}>${escapeHtml(name.slice(0, 1).toUpperCase())}</span><div><h4 class="cp-row-title">${escapeHtml(name)}</h4><div class="cp-row-meta">${chips}</div></div><div class="cp-row-actions">${actions}</div>${note}${healthNote}</div>`;
    }).join("");
    const memberList = members.length
      ? `<div class="cp-section-head"><div class="cp-row-flex"><h3 class="cp-group-label">${say("custody.members")}</h3>${healthChipMarkup(stale)}</div><span class="cp-count">${escapeHtml(say("custody.count_members", { count: members.length }))}</span></div>
        ${healthLineMarkup(threshold, total)}
        <div class="cp-list" role="list"${stale ? ' data-stale="true"' : ""}>${rows}</div>
        ${unregistered.length && !cardsKept ? `<p class="cp-help">${escapeHtml(TERMINAL_POOL_LINE)}</p>` : ""}`
      : "";
    const used = endMs > startMs ? Math.min(100, Math.max(1, Math.round(((now - startMs) / (endMs - startMs)) * 100))) : 100;
    const epochState = daysLeft <= 0 ? "expired" : (daysLeft <= TERM_ENDING_DAYS ? "renew" : "active");
    const epochTone = daysLeft <= 0 ? "danger" : (daysLeft <= TERM_ENDING_DAYS ? "pending" : "ok");
    const epoch = pool
      ? `<section class="cp-card cp-card-raised" aria-label="${say("custody.pool_term")}"><div class="cp-epoch" data-state="${epochState}"><div><p class="cp-eyebrow">${say("custody.pool_term_ends")}</p><p class="cp-epoch-big">${escapeHtml(formatDate(endMs))}</p></div>${chipMarkup(say("custody.max_days", { max: Math.max(daysLeft, 0) }), epochTone)}<div class="cp-epoch-track"><span data-used="${used}"></span></div><p class="cp-epoch-facts"><span>${say("custody.term_label_term", { termLabel: `<b>${escapeHtml(termLabel(Number(term.days)))}</b>` })}</span><span>${say("custody.value_to_open", { value: `<b>${escapeHtml(say("custody.required_of_total", { required: threshold.required, total }))}</b>` })}</span></p></div></section>`
      : "";
    const checked = state.verify?.ok === true ? state.verify.at : state.loadedAt;
    const checkRow = problem
      ? `<dd class="cp-row-flex">${chipMarkup(say("custody.failed"), "danger")}</dd>`
      : `<dd class="cp-row-flex">${chipMarkup(say("custody.passed"), "ok")}<span class="cp-mute">${escapeHtml(checkedText(checked))}</span></dd>`;
    const details = `<section class="cp-card cp-card-raised"><dl class="cp-kv cp-kv-single">
        ${pool ? `<dt>${say("custody.pool_fingerprint")}</dt><dd>${fingerprintFieldMarkup(pool.fingerprint, pool.fingerprint_full, say("custody.pool_fingerprint_2"))}</dd><dt>${say("custody.signed")}</dt><dd>${escapeHtml(say("custody.start_ms_by_this_homes_pool_signing_key", { startMs: formatDate(startMs) }))}</dd>` : ""}
        ${readText(summary.pool_address) ? `<dt>${say("custody.pool_address")}</dt><dd>${keyFieldMarkup(summary.pool_address, say("custody.pool_address_2"), { tail: 10, purpose: COPY_POOL_ADDRESS })}</dd>` : ""}
        <dt>${say("custody.runtime_check")}</dt>${checkRow}</dl>
        <button class="cp-btn" type="button" data-action="verify"${state.verifying ? " disabled" : ""}>${say("custody.verify_again")}</button>
        ${state.verify?.ok === true ? `<p class="cp-help" role="status">${say("custody.checked_just_now_the_installed_pool_passed")}</p>` : ""}</section>`;
    return `${bannerMarkup(banner)}
      <div class="cp-stack">
        ${memberList}
        ${(epoch || details) ? `<div class="cp-meta-grid">${epoch}${details}</div>` : ""}
        ${noticesMarkup(summary)}
        <p class="cp-note">${escapeHtml(ONE_POOL_LINE)}</p>
      </div>`;
  }

  // Read-only list of pools this Home serves, on the Pools tab.
  function servedPoolsOverviewMarkup() {
    const summary = objectValue(state.summary);
    const servings = arrayValue(summary.serving).map(readServing).filter(Boolean);
    if (!servings.length) {
      if (state.servedPools?.failed === true) {
        return `<section class="cp-card cp-card-raised" aria-labelledby="served-pools-title">
            <h2 class="cp-section-title" id="served-pools-title">${say("custody.pools_this_home_serves")}</h2>
            <p class="cp-help" data-tone="danger">${say("custody.the_served_pools_could_not_be_read")}</p>
          </section>`;
      }
      return "";
    }
    const rows = servings.map((serving) => {
      const status = servingStatus(serving);
      const name = serving.ownerName
        ? escapeHtml(serving.ownerName)
        : (serving.ownerDid ? `<code>${escapeHtml(middleTruncate(serving.ownerDid, 12, 8))}</code>` : say("custody.another_home_2"));
      const chips = [
        chipMarkup(status.word, status.tone),
        serving.runBy ? chipMarkup(say("custody.run_by_run_by", { runBy: serving.runBy })) : "",
        serving.location ? chipMarkup(serving.location) : "",
      ].join("");
      return `<div class="cp-row" role="listitem"><div><h4 class="cp-row-title">${name}</h4><div class="cp-row-meta">${chips}</div></div></div>`;
    }).join("");
    return `<section class="cp-card cp-card-raised" aria-labelledby="served-pools-title">
        <h2 class="cp-section-title" id="served-pools-title">${say("custody.pools_this_home_serves")}</h2>
        <p class="cp-desc">${say("custody.open_the_hosting_tab_to_manage_hosting_offers")}</p>
        <div class="cp-list" role="list">${rows}</div>
      </section>`;
  }

  // The pools this Home uses to buy and play, and Add a pool.
  function knownPoolsMarkup() {
    const known = objectValue(state.knownPools);
    const add = objectValue(state.poolAdd);
    const pools = arrayValue(known.pools);
    const rows = pools.map((pool) => {
      const servers = Number(pool.servers);
      const chips = [
        chipMarkup(`${servers} ${servers === 1 ? "server" : "servers"}`),
        pool.expiresAt > 0 ? chipMarkup(say("custody.until_expires_at", { expiresAt: formatDate(pool.expiresAt * 1000) })) : "",
      ].join("");
      return `<div class="cp-row" role="listitem"><div><h4 class="cp-row-title"><code>${escapeHtml(middleTruncate(readText(pool.pool), 12, 8))}</code></h4><div class="cp-row-meta">${chips}</div></div></div>`;
    }).join("");
    let list = `<p class="cp-help">${say("custody.this_home_uses_no_other_pool_yet")}</p>`;
    if (pools.length) {
      list = `<div class="cp-list" role="list">${rows}</div>`;
    } else if (known.failed === true) {
      list = `<p class="cp-help" data-tone="danger">${say("custody.the_pools_this_home_uses_could_not_be_read")}</p>`;
    }
    const busy = add.busy === true ? " disabled" : "";
    const error = add.error ? `<p class="cp-help" data-tone="danger" role="alert">${escapeHtml(add.error)}</p>` : "";
    const added = add.added ? `<p class="cp-help" role="status">${escapeHtml(add.added)}</p>` : "";
    return `<section class="cp-card cp-card-raised" aria-labelledby="known-pools-title">
        <h2 class="cp-section-title" id="known-pools-title">${say("custody.pools_this_home_uses_for_content")}</h2>
        <p class="cp-desc">${escapeHtml(KNOWN_POOLS_LINE)}</p>
        ${list}
        <div class="cp-field cp-inline-field"><label for="pool-address">${say("custody.pool_address")}</label><input class="cp-input" id="pool-address" type="text" autocomplete="off" spellcheck="false" data-field="pool-address" data-focus="pool-address" value="${escapeHtml(readText(add.address))}"${add.error ? ' aria-invalid="true"' : ""}${busy}><button class="cp-btn" type="button" data-action="add-pool"${busy}>${say("custody.add_a_pool")}</button></div>
        ${error}${added}
      </section>`;
  }

  // Who of the members was told they are in the pool, and Notify members
  // again. Empty until Runtime recorded whom to tell.
  function noticesMarkup(summary) {
    const notices = readPoolNotices(summary.pool_notices);
    if (!notices) {
      return "";
    }
    // Only a Hosting offer read that says so counts as messages off.
    const messagesOff = objectValue(state.offer).view?.messagesEnabled === false;
    const rows = notices.members.map((member) => {
      const line = noticeLine(member, { messagesOff });
      const title = member.name ? say("custody.share_share_name", { share: member.share, name: member.name }) : say("custody.share_share", { share: member.share });
      const hint = line.hint ? `<p class="cp-help">${escapeHtml(line.hint)}</p>` : "";
      return `<div class="cp-row" role="listitem"><div><h4 class="cp-row-title">${escapeHtml(title)}</h4><div class="cp-row-meta">${chipMarkup(line.word, line.tone)}</div>${hint}</div></div>`;
    }).join("");
    const busy = state.notifying === true ? " disabled" : "";
    return `<div class="cp-section-head"><h3 class="cp-group-label">${say("custody.told_about_the_pool")}</h3></div>
        <div class="cp-list" role="list">${rows}</div>
        <div><button class="cp-btn cp-btn-sm" type="button" data-action="notify-members"${busy}>${say("custody.notify_members_again")}</button></div>`;
  }

  // The signed pool this served node is in, once its owner confirmed it.
  function servedPoolMarkup(pool) {
    if (!pool) {
      return `<p class="cp-help">${escapeHtml(POOL_WAITING_LINE)}</p>`;
    }
    const rows = pool.members.map((member) => {
      const chips = [
        chipMarkup(say("custody.share_share", { share: member.share })),
        member.location ? chipMarkup(member.location) : "",
        member.share === pool.share ? chipMarkup(say("custody.this_home"), "accent") : "",
      ].join("");
      return `<div class="cp-row" role="listitem"><div><h4 class="cp-row-title">${escapeHtml(member.runBy || say("custody.share_share", { share: member.share }))}</h4><div class="cp-row-meta">${chips}</div></div></div>`;
    }).join("");
    return `<p class="cp-help">${escapeHtml(servedPoolLine(pool))}</p>
        <p class="cp-help">${escapeHtml(say("custody.until_term_end", { termEnd: formatDate(pool.termEnd) }))}</p>
        <div class="cp-list" role="list">${rows}</div>`;
  }

  function healthChipMarkup(stale) {
    if (state.healthChecking === true) {
      return chipMarkup(say("custody.checking"), "pending");
    }
    if (!state.health) {
      return "";
    }
    const chip = healthChip(state.health.status);
    return chipMarkup(chip.word, chip.tone, stale);
  }

  // The status line under Members, with the time of the result it describes,
  // and Check nodes. Each check writes an audit line on every node, so it
  // runs only when asked.
  function healthLineMarkup(threshold, total) {
    const health = state.health;
    let line = `<p class="cp-help" role="status">${escapeHtml(say("custody.releases_need_required_of_total_nodes_online", { required: threshold.required, total }))}</p>`;
    if (state.healthChecking === true) {
      line = `<p class="cp-help" role="status">${escapeHtml(HEALTH_CHECKING_LINE)}</p>`;
    } else if (state.healthFailed === true) {
      const last = health ? ` <span class="cp-mute">${escapeHtml(say("custody.last_checked_checked_text", { checkedText: checkedText(health.checkedAt) }))}</span>` : "";
      line = `<p class="cp-help" role="status" data-tone="danger">${escapeHtml(HEALTH_FAILED_LINE)}${last}</p>`;
    } else if (health) {
      line = `<p class="cp-help" role="status">${escapeHtml(healthLine(health))} <span class="cp-mute">${escapeHtml(say("custody.checked_checked_text", { checkedText: checkedText(health.checkedAt) }))}</span></p>`;
    }
    const busy = state.healthChecking === true ? " disabled" : "";
    return `<div class="cp-health cp-help-tight">${line}<button class="cp-btn cp-btn-sm" type="button" data-action="check-health"${busy}>${say("custody.check_nodes")}</button></div>`;
  }

  // Plan B T2.3: Hosting, below its note: the offer, then one card per pool
  // this Home serves, each with Stop serving. Empty before the summary.
  function hostingMarkup() {
    const summary = objectValue(state.summary);
    const servings = arrayValue(summary.serving).map(readServing).filter(Boolean);
    const address = readText(objectValue(summary.local_node).address);
    const addressRows = address
      ? `<dt>${escapeHtml(ADDRESS_LABEL)}</dt><dd>${keyFieldMarkup(address, ADDRESS_LABEL)}</dd>`
      : "";
    const sendLine = address ? `<p class="cp-help">${escapeHtml(SEND_ADDRESS_LINE)}</p>` : "";
    // The v1 orphans, by pool fingerprint (user 10:35); an older Runtime
    // answered a flag.
    const attentionList = summary.serving_needs_attention;
    const needsAttention = Array.isArray(attentionList) ? attentionList.length > 0 : attentionList === true;
    const attention = needsAttention
      ? `<p class="cp-slot-reason" role="alert">${escapeHtml(SERVING_ATTENTION_LINE)}</p>`
      : "";
    // S2-R3-F1: this Home's own pool asks for its publisher above the cards.
    const ownPool = readOwnPool(summary.own_pool);
    const ownPublisher = ownPool && !ownPool.publisherConfirmed
      ? `<section class="cp-card cp-card-raised cp-hosting" aria-label="${say("custody.your_pools_publisher")}"><p class="cp-help">${escapeHtml(PUBLISHER_NOTE)}</p>${confirmPublisherButton(ownPool.poolFingerprint)}</section>`
      : "";
    const stopped = state.hostingNotice ? bannerMarkup(state.hostingNotice) : "";
    // The offer stays on below eight pools (Plan B T2.2).
    const offer = state.summary ? offerMarkup() : "";
    if (!servings.length) {
      const node = address
        ? `<section class="cp-card cp-card-raised cp-hosting cp-serving" aria-label="${say("custody.this_homes_node")}"><dl class="cp-kv">${addressRows}</dl>${sendLine}</section>`
        : "";
      return `${stopped}${attention}${ownPublisher}${offer}${node}`;
    }
    return `${stopped}${attention}${ownPublisher}${offer}<div class="cp-stack" role="list" aria-label="${say("custody.served_pools")}">${servings
      .map((serving) => servingCardMarkup(serving, addressRows, sendLine))
      .join("")}</div>`;
  }

  // One served pool: who it is for, its node, its status from
  // `custody/pools/served` once read, and Stop serving.
  function servingCardMarkup(serving, addressRows, sendLine) {
    // Name the person; without a People name the owner's DID goes in a key field.
    let owner = say("custody.another_home");
    if (serving.ownerName) {
      owner = escapeHtml(serving.ownerName);
    } else if (serving.ownerDid) {
      owner = keyFieldMarkup(serving.ownerDid, say("custody.pool_owners_runtime_issuer"));
    }
    const item = arrayValue(state.servedPools?.items)
      .find((entry) => serving.poolFingerprint && entry.poolFingerprint === serving.poolFingerprint);
    // STAB-15: a Stop that did not finish reads as stopping, whatever the list says.
    const status = (!serving.stopping && item && servedPoolStatusChip(item.status)) || servingStatus(serving);
    const roles = rolesText(serving.provides);
    const chips = [
      serving.runBy ? chipMarkup(say("custody.run_by_run_by", { runBy: serving.runBy })) : "",
      serving.location ? chipMarkup(serving.location) : "",
      roles ? chipMarkup(roles) : "",
      chipMarkup(status.word, status.tone),
    ].join("");
    const fingerprint = serving.fingerprint
      ? `<dt>${say("custody.fingerprint")}</dt><dd>${fingerprintFieldMarkup(serving.fingerprint, serving.fingerprintFull, say("custody.node_fingerprint"))}</dd>`
      : "";
    const shares = item && item.sharesHeld !== null
      ? `<p class="cp-help">${escapeHtml(sharesHeldLine(item.sharesHeld))}</p>`
      : "";
    const handoffs = [
      item?.pendingMintHandoffs ? say("custody.reduced_redundancy_at_mint_this_home_is", { pendingMintHandoffs: item.pendingMintHandoffs }) : "",
      item?.deliveredMintHandoffs ? say("custody.this_home_recorded_delivered_mint_handoffs", { deliveredMintHandoffs: item.deliveredMintHandoffs }) : "",
      item?.handoffStatusUnavailable ? say("custody.custody_delivery_status_is_unavailable") : "",
    ].filter(Boolean).map((line) => `<p class="cp-help">${escapeHtml(line)}</p>`).join("");
    const busy = state.stoppingPool === serving.poolFingerprint ? " disabled" : "";
    const confirming = state.stopConfirmPool === serving.poolFingerprint;
  const ownerLabel = serving.ownerName || say("custody.this_pool_owner");
    const stop = serving.poolFingerprint
      ? (confirming
        ? `<div class="cp-stack cp-stop-confirm"><p class="cp-help">${say("custody.stop_hosting_owner_s_pool_on_this_home_this", { owner: `<strong>${owner}</strong>` })}</p><div class="cp-slot-actions"><button class="cp-btn cp-btn-sm" type="button" data-action="stop-serving" data-pool="${escapeHtml(serving.poolFingerprint)}"${busy}>${say("custody.leave_hosted_pool")}</button><button class="cp-btn cp-btn-sm cp-btn-quiet" type="button" data-action="stop-serving-cancel" data-pool="${escapeHtml(serving.poolFingerprint)}"${busy}>${say("custody.cancel")}</button></div></div>`
        : `<div><button class="cp-btn cp-btn-sm" type="button" data-action="stop-serving-confirm" data-pool="${escapeHtml(serving.poolFingerprint)}" data-owner="${escapeHtml(ownerLabel)}"${busy}>${say("custody.leave_hosted_pool")}</button></div>`)
      : "";
    // Offered only while no publisher is kept for this pool (S2-A3).
    const publisher = !serving.stopping && item && !item.publisherConfirmed
      ? `<p class="cp-help">${escapeHtml(PUBLISHER_NOTE)}</p>${confirmPublisherButton(serving.poolFingerprint)}`
      : "";
    return `<section class="cp-card cp-card-raised cp-hosting cp-serving" role="listitem" aria-label="${say("custody.serving")}">
        <div><h2 class="cp-section-title cp-card-title">${escapeHtml(SERVING_TITLE)} ${owner}</h2><div class="cp-row-meta">${chips}</div></div>
        ${fingerprint || addressRows ? `<dl class="cp-kv">${fingerprint}${addressRows}</dl>` : ""}
        ${sendLine}
        ${servedPoolMarkup(serving.pool)}
        ${shares}
        ${handoffs}
        ${item?.recoveryMintHandoffs?.length ? `<details><summary>${say("custody.deliveries_that_need_operator_recovery_count", { count: item.recoveryMintHandoffs.length })}</summary><p class="cp-help">${say("custody.automatic_delivery_has_expired_give_the_pool")}</p><dl class="cp-kv">${item.recoveryMintHandoffs.map((entry) => `<dt>${say("custody.operation_id")}</dt><dd>${keyFieldMarkup(entry.operation, say("custody.delivery_operation"))}</dd>${entry.listingCid ? `<dt>${say("custody.listing_cid")}</dt><dd>${keyFieldMarkup(entry.listingCid, say("custody.listing_cid_2"))}</dd>` : ""}`).join("")}</dl></details>` : ""}
        <p class="cp-help">${escapeHtml(ownerContactLine(serving.lastContact))}</p>
        <p class="cp-note">${escapeHtml(OWNER_DECIDES_LINE)}</p>
        ${publisher}
        ${stop}
      </section>`;
  }

  // Confirm publisher for one pool, behind the admin's passkey.
  function confirmPublisherButton(poolFingerprint) {
    const busy = state.confirmingPublisher === poolFingerprint ? " disabled" : "";
    return `<div><button class="cp-btn cp-btn-sm" type="button" data-action="confirm-publisher" data-pool="${escapeHtml(poolFingerprint)}"${busy}>${say("custody.confirm_publisher")}</button></div>`;
  }

  // The Hosting offer: a switch, the labels contacts see, and whether custody
  // messages can reach this Home. Empty until the offer is read or fails to.
  function offerMarkup() {
    const offer = objectValue(state.offer);
    const view = offer.view;
    const card = (body) => `<section class="cp-card cp-card-raised cp-hosting cp-offer" aria-label="${say("custody.offer_custody")}">${body}</section>`;
    const problem = (shown) => (shown?.line
      ? `<p class="cp-slot-reason" role="alert">${escapeHtml(shown.line)}</p>${shown.reason ? `<p class="cp-help">${escapeHtml(shown.reason)}</p>` : ""}`
      : "");
    const unread = offer.failed
      ? `${problem(offer.failed)}<div><button class="cp-btn cp-btn-sm" type="button" data-action="offer-reload">${say("custody.try_again")}</button></div>`
      : "";
    if (!view) {
      return unread ? card(unread) : "";
    }
    const busy = offer.busy === true;
    const switchOff = busy ? " disabled" : "";
    // The fields show what contacts see while the offer is on.
    const fieldsOff = view.enabled || busy ? " disabled" : "";
    const runBy = String(offer.runBy ?? "");
    const location = String(offer.location ?? "");
    // Mark the field whose label breaks the rule; a Runtime refusal of labels
    // that pass it here marks both.
    const runByBad = offer.invalid === true && !validLabel(runBy);
    const locationBad = offer.invalid === true && !validLabel(location);
    const bothBad = offer.invalid === true && !runByBad && !locationBad;
    const field = (id, label, key, value, help, bad) => `<div class="cp-field"><label for="${id}">${escapeHtml(label)}</label><input class="cp-input" id="${id}" type="text" autocomplete="off" data-field="${key}" data-focus="${id}" aria-describedby="${id}-help" value="${escapeHtml(value)}"${bad || bothBad ? ' aria-invalid="true"' : ""}${fieldsOff}><p class="cp-help" id="${id}-help">${escapeHtml(help)}</p></div>`;
    const roles = rolesText(view.provides);
    // A Home that cannot offer has no use for custody messages.
    const messages = view.messagesEnabled
      ? ""
      : `<div class="cp-stack cp-offer-messages"><p class="cp-help" data-tone="pending">${escapeHtml(MESSAGES_OFF_LINE)}</p><div><button class="cp-btn cp-btn-sm" type="button" data-action="offer-messages"${busy ? " disabled" : ""}>${say("custody.enable_custody_messages")}</button></div></div>`;
    const switchLabel = view.enabled ? OFFER_SWITCH_ON : OFFER_SWITCH_OFF;
    return card(`<div><button class="cp-switch" type="button" role="switch" aria-checked="${view.enabled}" aria-describedby="offer-privacy" data-action="offer-switch" data-focus="offer-switch"${switchOff}><span class="cp-switch-label">${escapeHtml(switchLabel)}</span><span class="cp-switch-track" aria-hidden="true"></span></button>
        <p class="cp-help" id="offer-privacy">${escapeHtml(OFFER_PRIVACY_LINE)}</p></div>
        <div class="cp-form-grid">${field("offer-run-by", say("custody.run_by"), "offer_run_by", runBy, RUN_BY_HELP, runByBad)}${field("offer-location", say("custody.location"), "offer_location", location, LOCATION_HELP, locationBad)}</div>
        ${roles ? `<div class="cp-field"><span class="cp-field-label">${say("custody.roles")}</span><p class="cp-rule">${escapeHtml(roles)}</p></div>` : ""}
        ${offer.invalid ? problem({ line: REFUSAL_LINES.bad_labels }) : ""}
        ${problem(offer.notice)}
        ${unread}
        ${messages}`);
  }

  return {
    prepareReady,
    homeNeedsRestart,
    homeSlotIndex,
    slotInput,
    filledCount,
    checkKey,
    freshChecks,
    ruleResults,
    failedRules,
    reviewReady,
    slotFailsCheck,
    shareName,
    poolsMarkup,
    hostingMarkup,
    summaryBadge,
  };
}
