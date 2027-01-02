// The Custody app's pure model: the states.md wording, the check lines built
// from the Runtime's check results, and the small readers the app renders
// with. No DOM; custody.test.mjs pins it through custody.js.

import "../words.js";
export const DAY_MS = 86_400_000;
// The terms themselves come from `summary.term_presets_days`; only their
// words live here.
const TERM_LABELS = Object.freeze({
  182: say("custody.6_months"),
  365: say("custody.1_year"),
  730: say("custody.2_years"),
  65535: say("custody.no_expiry_evergreen"),
});
export const DEFAULT_TERM_DAYS = 365;
const MAX_LABEL_BYTES = 64;
const MONTHS = [say("custody.jan"), say("custody.feb"), say("custody.mar"), say("custody.apr"), say("custody.may"), say("custody.jun"), say("custody.jul"), say("custody.aug"), say("custody.sep"), say("custody.oct"), say("custody.nov"), say("custody.dec")];

export const UNAVAILABLE_LINE = say("custody.custody_is_temporarily_unavailable_runtime");
export const CHAIN_MISSING_LINE = say("custody.turn_on_protected_content_for_this_home");
export const KEY_MISSING_LINE = say("custody.create_the_pool_signing_key_first");
export const FIX_CHECKS_LINE = say("custody.fix_the_failed_checks_first");
export const INSTALL_FAILED_LINE = say("custody.the_pool_did_not_pass_the_runtime_check_and");
export const RESTART_NEEDED_LINE = say("custody.this_homes_node_is_set_up_but_not_started");
export const TERMINAL_POOL_LINE = say("custody.this_pool_was_formed_from_the_terminal");
// A slot's request that never reached Runtime: nothing retries it on its own.
export const SLOT_UNAVAILABLE_LINE = say("custody.custody_is_temporarily_unavailable_try_again");
export const HOLDS_CUSTODY_LINE = say("custody.this_home_already_holds_a_custody_state_so_it");
export const OFFER_UNREAD_LINE = say("custody.this_home_could_not_read_its_custody_offer");
// #388 A1: only a WCI-operated host takes custody, pool or seal roles.
export const HOST_TRUST_REQUIRED_LINE =
  say("custody.this_home_is_not_set_up_as_a_wci_operated_2");
export const STORAGE_MAX_UNSET_LINE =
  say("custody.this_home_has_no_storage_maximum_for_hosted");
const MESSAGES_OFF_REFUSED_LINE = say("custody.custody_messages_are_off_on_this_home_enable");
const NO_PROFILE_LINE = say("custody.save_your_profile_before_you_enable_custody");
const PASSKEY_FAILED_LINE = say("custody.passkey_verification_failed");
export const MESSAGES_ENABLE_OPERATION = "custody.messages.enable";
export const LOCAL_NODE_REMOVE_OPERATION = "custody.local_node.remove";
// Plan B T4.3: Add a pool, approved with the admin's passkey.
export const KNOWN_POOL_ADD_OPERATION = "custody.known_pool.add";
// Plan B T2.3: Stop serving one pool needs the admin's passkey.
export const SERVED_POOL_REMOVE_OPERATION = "custody.served_pool.remove";
// Plan B T2.3 (S2-A3): Confirm publisher for a served pool or this Home's own.
export const SERVED_POOL_CONFIRM_PUBLISHER_OPERATION = "custody.served_pool.confirm_publisher";
export const PUBLISHER_NOTE = say("custody.confirm_your_admin_profile_so_this_home_can");
export const PUBLISHER_CONFIRMED_LINE = say("custody.sealed_items_for_this_pool_are_now_published");
export const HOSTING_POOLS_LINE = say("custody.this_home_stores_encrypted_copies_and_key");
export const SERVING_ATTENTION_LINE = say("custody.a_hosting_pool_this_home_served_before_this");
export const KNOWN_POOLS_LINE = say("custody.add_a_hosting_pool_to_mint_into_it_and_to_buy");
export const NEEDS_UPDATE_LINE = say("custody.this_contacts_home_cannot_receive_custody");
export const TERM_CHANGED_LINE = say("custody.a_node_agreed_to_a_different_term_ask_it");
export const FIND_BUSY_LINE = say("custody.asking_your_contacts");
export const NO_OFFERS_LINE = say("custody.none_of_your_contacts_offers_custody_yet");
export const NO_CONTACTS_LINE = say("custody.you_have_no_contacts_yet_add_contacts_in");

// Sending a node request and finding nodes: refusals the owner can act on.
const NODE_REQUEST_REFUSAL_LINES = Object.freeze({
  already_requested: say("custody.you_already_asked_this_home_wait_for_its"),
  too_many_requests: say("custody.too_many_open_requests_wait_for_some_answers"),
  pool_installed: say("custody.the_pool_is_already_installed"),
  no_signing_key: KEY_MISSING_LINE,
  messages_not_enabled: say("custody.enable_custody_messages_in_hosting_first"),
  not_contact: say("custody.this_profile_is_not_one_of_your_contacts"),
  needs_update: NEEDS_UPDATE_LINE,
  bad_term: say("custody.choose_a_pool_term_first"),
  term_changed: TERM_CHANGED_LINE,
});

// A node's own reasons for a decline. Any other code is this Home failing to
// deliver the request, never the node's decision.
const NODE_DECLINE_LINES = Object.freeze({
  not_offering: say("custody.no_longer_offers_custody"),
  already_serving: say("custody.already_serves_another_pool_owner"),
  not_admin: say("custody.only_that_homes_admin_can_approve_custody"),
  declined: say("custody.the_nodes_admin_declined"),
  expired: say("custody.the_request_expired_before_the_node_answered"),
});
const REQUEST_STATES = ["waiting", "approved", "declined", "expired", "dismissed"];
const FOUND_STATUSES = ["offering", "not_offering", "unreachable", "needs_update"];
// A request the node may still act on binds its Home and its term.
const LIVE_REQUEST_STATES = ["waiting", "approved"];

export const REFUSAL_LINES = Object.freeze({
  not_a_card: say("custody.this_is_not_a_node_card_ask_the_node_operator"),
  newer_version: say("custody.this_node_card_comes_from_a_newer_elastos"),
  changed: say("custody.this_card_was_changed_after_the_node_made_it"),
  unsupported: say("custody.this_node_uses_a_format_this_home_cannot_read"),
  ticket_mismatch: say("custody.this_cards_connection_details_belong_to_a"),
  storage_without_id: say("custody.this_card_says_the_node_keeps_copies_but_has"),
  bad_labels: say("custody.run_by_or_location_is_empty_has_extra_spaces"),
  local_card: say("custody.this_card_is_for_a_node_inside_its_owners_own"),
  own_card: say("custody.this_is_this_homes_own_card_use_include_this"),
});

// Fetching a card from its node: refusals with no states.md row. The node
// refuses for more than ownership (clock skew, a replayed request), so
// not_owner names no cause; the node's reason follows as "Reason: …".
export const FETCH_REFUSAL_LINES = Object.freeze({
  bad_address: say("custody.this_is_not_a_node_address_ask_the_node"),
  unreachable: say("custody.this_home_could_not_reach_the_node_check_that"),
  not_owner: say("custody.the_node_did_not_give_its_card_to_this_home"),
  no_card: say("custody.the_node_has_no_node_card_yet_ask_the"),
});
const CARD_PREFIX = "elastos-node-card:";

// Card refusals the slot shows that states.md has no row for.
const SLOT_REFUSED_LINES = Object.freeze({
  local_node_missing: say("custody.this_homes_node_could_not_be_found_nothing"),
  local_node_unreadable: say("custody.this_homes_node_could_not_be_read_nothing"),
  local_node_no_keys: say("custody.this_homes_node_has_no_keys_so_it_cannot_join"),
});
const CARD_REFUSED_LINE = say("custody.runtime_refused_this_card_nothing_changed");

// Permanent refusals with no states.md row: what failed, then that nothing
// changed. The Runtime's detail follows as "Reason: …".
const REFUSED_LINES = Object.freeze({
  provision_failed: say("custody.setting_up_this_homes_node_failed_nothing"),
  local_node_unreadable: SLOT_REFUSED_LINES.local_node_unreadable,
  local_node_missing: SLOT_REFUSED_LINES.local_node_missing,
  register_failed: say("custody.registering_the_node_failed_nothing_changed"),
  no_card: say("custody.this_home_has_no_node_card_for_that_member"),
  no_pool: say("custody.this_home_has_no_pool_nothing_changed"),
  unknown_share: say("custody.that_share_is_not_in_the_pool_nothing_changed"),
  bad_request: say("custody.runtime_refused_the_request_nothing_changed"),
  bad_slot: say("custody.runtime_refused_a_node_slot_nothing_changed"),
  bad_term: say("custody.runtime_refused_the_pool_term_nothing_changed"),
  pool_installed: say("custody.the_pool_is_installed_so_this_homes_node"),
  already_serving: say("custody.this_home_serves_another_homes_pool_nothing"),
  no_local_node: say("custody.this_home_has_no_node_to_remove_nothing"),
});
// A removal that stopped part way left this Home's node half removed.
const REMOVE_FAILED_LINE = say("custody.this_homes_node_could_not_be_fully_removed");
const LOCAL_NODE_REMOVED_LINE = say("custody.this_homes_node_is_removed_this_home_can");
const REFUSED_LINE = say("custody.runtime_refused_this_action_nothing_changed");

// The design names roles in this order; `ipfs` is "storage" in the UI.
const ROLE_WORDS = [
  ["custody", "custody"],
  ["chain", "chain"],
  ["ipfs", "storage"],
];

// Cards travel by chat and email, which wrap long lines. The Runtime parser
// strips ASCII whitespace too, so the duplicate check here sees what it sees.
export function normalizeCardText(text) {
  return typeof text === "string" ? text.replace(/[\t\n\f\r ]+/g, "") : "";
}

// What a slot was given: card text (the fallback), or else the node's
// address, which Runtime fetches the card from.
export function slotEntry(text) {
  const trimmed = readText(text);
  if (!trimmed) {
    return null;
  }
  const value = normalizeCardText(trimmed);
  return trimmed.startsWith(CARD_PREFIX) ? { card: value } : { address: value };
}

export function refusalLine(code, slot) {
  if (code === "duplicate") {
    return say("custody.this_card_is_already_in_node_slot", { slot });
  }
  if (Object.hasOwn(REFUSAL_LINES, code)) {
    return REFUSAL_LINES[code];
  }
  return Object.hasOwn(SLOT_REFUSED_LINES, code) ? SLOT_REFUSED_LINES[code] : CARD_REFUSED_LINE;
}

export function slotCount(threshold) {
  const total = threshold?.total;
  return Number.isInteger(total) && total > 0 && total <= 255 ? total : 0;
}

// The rule as a plain sentence, for the check row. While slots are still
// empty a count would claim more than the cards prove, so it is left out.
export function checkTitle(id, threshold, filled) {
  const total = slotCount(threshold);
  const partial = filled < total;
  switch (id) {
    case "members":
      return say("custody.total_members", { total });
    case "keys":
      return say("custody.every_node_has_its_own_keys");
    case "homes":
      return partial ? say("custody.different_homes") : say("custody.total_different_homes", { total });
    case "run_by":
      return partial ? say("custody.different_people_run_them") : say("custody.total_different_people_run_them", { total });
    case "location":
      return partial ? say("custody.different_places") : say("custody.total_different_places", { total });
    case "this_home":
      return say("custody.at_most_one_slot_is_this_home");
    case "roles":
      return say("custody.every_node_provides_custody_and_chain");
    default:
      return "";
  }
}

// The states.md line for one check result, built from the names and detail
// the Runtime sent. `run_by` names Locations (the shared operator is the
// detail); every other rule names the Run by.
export function checkLine(result, threshold) {
  const total = slotCount(threshold);
  const names = arrayValue(result?.names).filter((name) => typeof name === "string" && name);
  const who = listWords(names);
  const detail = readText(result?.detail);
  const passed = result?.result === "pass";
  switch (result?.id) {
    case "members":
      return passed
        ? say("custody.total_members", { total })
        : say("custody.add_max_more_a_pool_needs_exactly_total", { max: Math.max(total - names.length, 0), total });
    case "keys":
      return passed
        ? say("custody.every_node_has_its_own_keys")
        : say("custody.who_use_the_same_node_keys_one_card_was", { who });
    case "homes":
      return passed
        ? say("custody.total_different_homes", { total })
        : say("custody.who_are_the_same_home_a_home_holds_one_share", { who });
    case "run_by":
      return passed
        ? say("custody.total_different_people_run_them", { total })
        : say("custody.who_are_both_run_by_sentence_swap_one_of_them", { who, sentence: sentence(detail) });
    case "location":
      return passed
        ? say("custody.total_different_places", { total })
        : say("custody.who_both_run_in_sentence_pools_need_different", { who, sentence: sentence(detail) });
    case "this_home":
      return passed ? say("custody.at_most_one_slot_is_this_home") : say("custody.only_one_slot_can_be_this_home");
    case "roles": {
      if (passed) {
        return say("custody.every_node_provides_custody_and_chain");
      }
      const missing = listWords(detail.split(",").map((role) => role.trim()).filter(Boolean));
      return names.length > 1
        ? say("custody.who_do_not_provide_missing_ask_who_to_set_up", { who, missing })
        : say("custody.who_does_not_provide_missing_ask_who_to_set", { who, missing });
    }
    case "copies":
      // The creator's Home serves the protected copy; pool members keep key
      // shares only until the pool redesign brings copies back.
      return COPIES_LINE;
    default:
      return "";
  }
}

export const COPIES_LINE = say("custody.custody_homes_keep_encrypted_copies_and_key");

export function termEnd(startMs, termDays) {
  return startMs + termDays * DAY_MS;
}

export function formatDate(ms) {
  const date = new Date(ms);
  return `${date.getDate()} ${MONTHS[date.getMonth()]} ${date.getFullYear()}`;
}

export function termLabel(days) {
  return Object.hasOwn(TERM_LABELS, days) ? TERM_LABELS[days] : say("custody.days_days", { days });
}

// The terms Runtime accepts, in its order.
export function termPresets(days) {
  return arrayValue(days).filter((day) => Number.isInteger(day) && day > 0);
}

// The term to select: the one chosen if Runtime still offers it, else the
// default, else Runtime's first.
export function termChoice(presets, chosen) {
  if (presets.length === 0 || presets.includes(chosen)) {
    return chosen;
  }
  return presets.includes(DEFAULT_TERM_DAYS) ? DEFAULT_TERM_DAYS : presets[0];
}

// The Runtime's label rule: 1..=64 UTF-8 bytes, no surrounding whitespace.
export function validLabel(value) {
  return typeof value === "string"
    && value.length > 0
    && value.trim() === value
    && new TextEncoder().encode(value).byteLength <= MAX_LABEL_BYTES;
}

export function rolesText(provides) {
  const roles = arrayValue(provides);
  const text = listWords(ROLE_WORDS.filter(([role]) => roles.includes(role)).map(([, word]) => word));
  return text ? text[0].toUpperCase() + text.slice(1) : "";
}

// Fingerprints arrive as "1A2B 3C4D … 4F2A 91C0"; a slot quotes the end.
export function fingerprintTail(fingerprint) {
  const groups = readText(fingerprint).split(/\s+/).filter(Boolean);
  return groups.length >= 2 ? groups.slice(-2).join(" ") : groups.join(" ");
}

export function middleTruncate(value, head = 12, tail = 8) {
  const text = readText(value);
  return text.length > head + tail + 1 ? `${text.slice(0, head)}…${text.slice(-tail)}` : text;
}

// The install body: one entry per share, in share order. Null until every
// slot holds a read card or this Home.
export function installSlots(slots) {
  const entries = arrayValue(slots).map((slot) => {
    if (slot?.kind === "home") {
      return { this_home: true };
    }
    if (slot?.kind === "card" && slot.text) {
      return { card: slot.text };
    }
    return null;
  });
  return entries.length > 0 && entries.every(Boolean) ? entries : null;
}

// What to say for a failed request. Coded refusals map to their states.md
// line, or a "Nothing changed." line where states.md has none; a Runtime
// `detail` is shown as "Reason: …"; plain text is shown as is. Only a network
// failure or an uncoded 5xx is transient and says Runtime will retry.
export function errorView(error) {
  const code = readText(error?.code);
  const detail = readText(error?.detail);
  const fix = readText(error?.fix);
  const fixReason = fix ? say("custody.fix_fix", { fix }) : "";
  const reason = [detail ? say("custody.reason_detail", { detail }) : "", fixReason].filter(Boolean).join(" ");
  switch (code) {
    case "already_installed":
      return { line: say("custody.this_home_already_has_a_pool_nothing_changed"), reason: "" };
    case "verify_failed":
      return {
        line: detail
          ? say("custody.the_installed_pool_did_not_pass_the_runtime", { detail: detail.replace(/\.$/, "") })
          : say("custody.the_installed_pool_did_not_pass_the_runtime_2"),
        reason: "",
      };
    case "install_failed":
      return { line: INSTALL_FAILED_LINE, reason };
    case "bad_labels":
      return { line: REFUSAL_LINES.bad_labels, reason: "" };
    case "no_signing_key":
      return { line: KEY_MISSING_LINE, reason: "" };
    case "checks_failed":
      return { line: FIX_CHECKS_LINE, reason: "" };
    case "protected_content_off":
      return { line: CHAIN_MISSING_LINE, reason: "" };
    case "term_changed":
      return { line: TERM_CHANGED_LINE, reason: "" };
    case "already_holds_custody":
      return { line: HOLDS_CUSTODY_LINE, reason: "" };
    case "host_trust_required":
      return { line: HOST_TRUST_REQUIRED_LINE, reason };
    case "storage_max_unset":
      return { line: STORAGE_MAX_UNSET_LINE, reason };
    case "too_many_pools":
      return { line: say("custody.this_home_already_uses_as_many_pools_as_it"), reason };
    case "messages_not_enabled":
      return { line: MESSAGES_OFF_REFUSED_LINE, reason: "" };
    case "no_profile":
      return { line: NO_PROFILE_LINE, reason: "" };
    case "remove_failed":
      return { line: REMOVE_FAILED_LINE, reason };
    case "":
      break;
    default:
      return { line: Object.hasOwn(REFUSED_LINES, code) ? REFUSED_LINES[code] : REFUSED_LINE, reason };
  }
  const text = readText(error?.text);
  return { line: text || UNAVAILABLE_LINE, reason: "" };
}

// A refused fetch, as the slot shows it, or null when the failure is about
// the request rather than the node or its card (errorView words those). A
// fetched card is refused for the same reasons as a pasted one.
export function fetchRefusal(error) {
  const code = readText(error?.code);
  const detail = readText(error?.detail);
  const reason = detail ? say("custody.reason_detail", { detail }) : "";
  if (Object.hasOwn(FETCH_REFUSAL_LINES, code)) {
    return { line: FETCH_REFUSAL_LINES[code], reason, retry: code !== "bad_address" };
  }
  if (Object.hasOwn(REFUSAL_LINES, code)) {
    return { line: refusalLine(code), reason, retry: false };
  }
  return null;
}

// The slot a failed card fetch or read leaves. The node's refusals show as
// refused. A bad address or a request that failed keeps the text in an empty
// slot to edit or send again; one that never reached Runtime offers Try again.
export function failedSlot(error, text, address = "") {
  const refused = address ? fetchRefusal(error) : null;
  if (refused && error?.code !== "bad_address") {
    return { kind: "refused", ...refused, address };
  }
  const unavailable = !refused && error?.unavailable === true;
  const line = refused?.line || (unavailable ? SLOT_UNAVAILABLE_LINE : errorView(error).line);
  return { kind: "empty", text, error: line, note: "", retry: unavailable };
}

// A failed Verify again: only the Runtime's verify_failed verdict marks the
// installed pool as failed. Any other refusal or an unreachable Runtime is a
// notice about the request, and leaves the last check as it was.
export function verifyFailure(error) {
  return error?.code === "verify_failed"
    ? { verify: { ok: false, view: errorView(error) }, notice: null }
    : { verify: null, notice: { tone: "danger", ...errorView(error) } };
}

// Live member health, from `pool/health`. The Runtime decides each state and
// the pool status; the numbers in every line come from its answer.
const HEALTH_STATUSES = Object.freeze({
  healthy: { word: say("custody.healthy"), tone: "ok" },
  at_risk: { word: say("custody.at_risk"), tone: "pending" },
  down: { word: say("custody.down"), tone: "danger" },
});
const MEMBER_STATES = Object.freeze({
  online: { word: say("custody.online"), tone: "ok" },
  not_answering: { word: say("custody.not_answering"), tone: "danger" },
  different_node: { word: say("custody.different_node"), tone: "danger" },
  refused: { word: say("custody.refused"), tone: "pending" },
});
// The only stable detail codes; any other detail is the node's own text.
const MEMBER_DETAIL_LINES = Object.freeze({
  no_address: say("custody.no_address_for_this_node_on_this_home"),
  not_running: say("custody.this_homes_node_is_not_running_restart_this"),
});
const DIFFERENT_NODE_LINE = say("custody.this_node_answers_with_different_keys_than");
const MAX_DETAIL_CHARS = 200;
export const HEALTH_FAILED_LINE = say("custody.node_health_could_not_be_checked_try_again");
export const HEALTH_CHECKING_LINE = say("custody.checking_each_node_it_takes_a_few_seconds");

// The health answer, or null when it is not one this app can show.
export function readHealth(value) {
  const health = objectValue(value);
  const { required, total, online } = health;
  // Without its time an answer cannot say when the nodes were checked.
  const checkedAt = health.checked_at;
  if (!Object.hasOwn(HEALTH_STATUSES, health.status)
    || ![required, total, online, checkedAt].every(Number.isInteger)
    || required < 1 || required > total || online < 0 || online > total || checkedAt <= 0) {
    return null;
  }
  return {
    status: health.status,
    online,
    required,
    total,
    checkedAt: checkedAt * 1000,
    members: arrayValue(health.members)
      .filter((member) => Number.isInteger(member?.share))
      .map((member) => ({ share: member.share, state: readText(member.state), detail: readText(member.detail) })),
  };
}

export function healthChip(status) {
  return HEALTH_STATUSES[status];
}

export function healthLine(health) {
  switch (health.status) {
    case "healthy":
      return say("custody.all_total_nodes_are_online", { total: health.total });
    case "at_risk": {
      // Refused and different-node members answered, but are not online.
      const missing = health.total - health.online;
      return say("custody.releases_work_with_no_spare_missing_of_total", { missing, total: health.total });
    }
    default:
      return say("custody.buyers_cannot_open_content_in_this_pool_until", { required: health.required });
  }
}

export function healthBanner(health) {
  if (health.status === "healthy") {
    return { tone: "ok", strong: say("custody.pool_active"), line: say("custody.any_required_of_total_shares_open_your", { required: health.required, total: health.total }) };
  }
  return { tone: healthChip(health.status).tone, line: healthLine(health) };
}

// The one banner the Active view shows, highest first: a pool the Runtime
// refused, an ended term, a down pool, this Home's restart, an unregistered
// member, a term ending soon, then health. Only a fresh healthy answer shows
// the ok "Pool active." banner; a check that runs or failed never reads as
// healthy. Null when there is no pool.
export function activeBanner({
  problem = null,
  pool = false,
  termEndedAt = 0,
  health = null,
  checking = false,
  failed = false,
  restart = false,
  unregistered = "",
  termDaysLeft = null,
  threshold = {},
} = {}) {
  if (problem) {
    return { tone: "danger", ...problem };
  }
  if (!pool) {
    return null;
  }
  if (termEndedAt) {
    return { tone: "danger", line: say("custody.pool_term_ended_on_term_ended_at", { termEndedAt: formatDate(termEndedAt) }) };
  }
  // A last-known down pool stays danger, even when the re-check failed.
  if (health?.status === "down") {
    return failed ? { ...healthBanner(health), line: staleLine(health) } : healthBanner(health);
  }
  if (restart) {
    return { tone: "pending", line: RESTART_NEEDED_LINE };
  }
  if (unregistered) {
    return { tone: "pending", line: say("custody.unregistered_is_not_registered_on_this_home", { unregistered }) };
  }
  if (termDaysLeft !== null) {
    return { tone: "pending", line: say("custody.pool_term_ends_in_term_days_left_days_2", { termDaysLeft }) };
  }
  if (!health) {
    if (failed) {
      return { tone: "pending", line: HEALTH_FAILED_LINE };
    }
    return { line: checking ? HEALTH_CHECKING_LINE : say("custody.releases_need_required_of_slot_count_nodes", { required: threshold.required, slotCount: slotCount(threshold) }) };
  }
  if (failed) {
    // The last answer, no longer confirmed: its line and time, never green.
    return { tone: "pending", line: staleLine(health) };
  }
  return healthBanner(health);
}

function staleLine(health) {
  return say("custody.health_line_last_checked_checked_text", { healthLine: healthLine(health), checkedText: checkedText(health.checkedAt) });
}

// When a check ran: the time today, else the date.
export function checkedText(ms) {
  const date = new Date(ms);
  if (date.toDateString() === new Date().toDateString()) {
    return say("custody.today_hours_minutes", { hours: String(date.getHours()).padStart(2, "0"), minutes: String(date.getMinutes()).padStart(2, "0") });
  }
  return formatDate(ms);
}

// One member's dot, word and note. A state this app does not know reads as
// not answering, so it never claims a node is online.
export function memberHealth(member) {
  const state = Object.hasOwn(MEMBER_STATES, member.state) ? member.state : "not_answering";
  const detail = readText(member.detail);
  const reason = clipDetail(detail);
  let note = reason ? say("custody.reason_reason", { reason }) : "";
  if (state === "different_node") {
    note = DIFFERENT_NODE_LINE;
  } else if (state === "online") {
    note = "";
  } else if (state === "not_answering" && Object.hasOwn(MEMBER_DETAIL_LINES, detail)) {
    note = MEMBER_DETAIL_LINES[detail];
  }
  return { presence: state, ...MEMBER_STATES[state], note };
}

// A node's reason is free text from another Home: keep it to one short line.
// Controls become word breaks, and bidi marks and overrides go, so the text
// cannot reorder the "Reason:" line it sits in.
const DETAIL_CONTROLS = /[\u0000-\u001F\u007F-\u009F]+/g;
const DETAIL_BIDI = /[\u200E\u200F\u202A-\u202E\u2066-\u2069]/g;

export function clipDetail(value) {
  const text = typeof value === "string" ? value.replace(DETAIL_BIDI, "").replace(DETAIL_CONTROLS, " ").replace(/ {2,}/g, " ") : "";
  const chars = [...text.trim()];
  return chars.length > MAX_DETAIL_CHARS ? `${chars.slice(0, MAX_DETAIL_CHARS - 1).join("")}…` : chars.join("");
}

// This Home as a node in another Home's pool, from `summary.serving`, or null
// when it serves none. Only a true provider_running reads as running, and a
// contact time that is not whole positive seconds reads as never.
export function readServing(value) {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return null;
  }
  const contact = value.last_owner_contact;
  return {
    ownerName: readText(value.owner_name),
    ownerDid: readText(value.owner_did),
    runBy: readText(value.run_by),
    location: readText(value.location),
    provides: arrayValue(value.provides),
    fingerprint: readText(value.fingerprint),
    fingerprintFull: readText(value.fingerprint_full),
    running: value.provider_running === true,
    // Running is not serving yet while the Chain plane trusts a stale issuer.
    needsRestart: value.needs_restart === true,
    lastContact: Number.isInteger(contact) && contact > 0 ? contact * 1000 : 0,
    pool: readServedPool(value.pool),
    // Plan B T2.3: the served pool's key, which Stop serving names.
    poolFingerprint: POOL_FINGERPRINT_HEX.test(readText(value.pool_fingerprint)) ? readText(value.pool_fingerprint) : "",
    // STAB-15: a Stop that did not finish; Stop serving finishes it.
    stopping: value.stopping === true,
  };
}

const POOL_FINGERPRINT_HEX = /^[0-9a-f]{64}$/;
const SERVED_POOL_STATUSES = Object.freeze({
  waiting_for_pool: { tone: "pending", word: say("custody.waiting_for_the_owners_pool") },
  serving: { tone: "ok", word: say("custody.serving") },
  needs_restart: { tone: "pending", word: say("custody.restart_this_home_to_serve_this_pool") },
  consent_ending: { tone: "pending", word: say("custody.consent_ends_in_under_7_days") },
  consent_ended: { tone: "danger", word: say("custody.term_ended") },
});

function handoffCount(value) {
  return Number.isSafeInteger(value) && value >= 0 ? value : null;
}

// Plan B T2.3: the served pools from `custody/pools/served`, one per pool. An
// item without a pool key or a known status is dropped.
export function readServedPools(answer) {
  return arrayValue(answer)
    .filter((item) => POOL_FINGERPRINT_HEX.test(readText(item?.pool_fingerprint)) && Object.hasOwn(SERVED_POOL_STATUSES, item?.status))
    .map((item) => ({
      poolFingerprint: item.pool_fingerprint,
      ownerName: readText(item.owner_name),
      roles: arrayValue(item.roles).filter((role) => typeof role === "string"),
      status: item.status,
      termEnd: Number.isInteger(item.term_end) && item.term_end > 0 ? item.term_end * 1000 : 0,
      sharesHeld: Number.isInteger(item.shares_held) && item.shares_held >= 0 ? item.shares_held : null,
      pendingMintHandoffs: handoffCount(item.pending_mint_handoffs),
      recoveryMintHandoffs: arrayValue(item.recovery_mint_handoffs)
        .filter((entry) => POOL_FINGERPRINT_HEX.test(readText(entry?.operation)))
        .map((entry) => ({ operation: entry.operation, listingCid: readText(entry.listing_cid) })),
      deliveredMintHandoffs: handoffCount(item.delivered_mint_handoffs),
      handoffStatusUnavailable: Object.hasOwn(item, "pending_mint_handoffs") && handoffCount(item.pending_mint_handoffs) === null,
      publisherConfirmed: item.publisher_confirmed === true,
    }));
}

// This Home's own pool from `summary.own_pool` (S2-R3-F1), or null.
export function readOwnPool(value) {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return null;
  }
  const poolFingerprint = readText(value.pool_fingerprint);
  if (!POOL_FINGERPRINT_HEX.test(poolFingerprint)) {
    return null;
  }
  return { poolFingerprint, publisherConfirmed: value.publisher_confirmed === true };
}

// What Confirm publisher sends, and what the passkey approves: the pool again.
export function confirmPublisherRequest(poolFingerprint) {
  return { pool: poolFingerprint };
}

const CONFIRM_PUBLISHER_LINES = Object.freeze({
  unknown_pool: say("custody.this_home_no_longer_holds_that_pool_nothing"),
  bad_pool: say("custody.runtime_refused_the_pool_nothing_changed"),
});

export function confirmPublisherRefusalLine(code) {
  return CONFIRM_PUBLISHER_LINES[code] || say("custody.the_publisher_was_not_confirmed_nothing");
}

export function servedPoolStatusChip(status) {
  return SERVED_POOL_STATUSES[status] || null;
}

export function sharesHeldLine(count) {
  return say("custody.holds_count_shares", { count });
}

// What Stop serving sends, and what the passkey approves: the pool again.
export function stopServingRequest(poolFingerprint) {
  return { pool: poolFingerprint };
}

const STOP_SERVING_LINES = Object.freeze({
  unknown_pool: say("custody.this_home_no_longer_serves_that_pool_nothing"),
  bad_pool: say("custody.runtime_refused_the_pool_nothing_changed"),
  stop_failed: say("custody.the_pool_could_not_be_fully_stopped_try_again"),
});

export function stopServingRefusalLine(code) {
  return STOP_SERVING_LINES[code] || say("custody.stop_serving_failed_nothing_changed");
}

export const STOPPED_SERVING_LINE = say("custody.this_home_no_longer_serves_that_pool_its");

export const POOL_WAITING_LINE = say("custody.waiting_for_the_owner_to_confirm_the_pool");

// The signed pool a served node is in, from `summary.serving.pool`, or null
// until its owner confirms one. A share outside the threshold, or a time
// that is not whole positive seconds, reads as no pool.
export function readServedPool(value) {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return null;
  }
  const { share, total, required } = value;
  const whole = (number) => Number.isInteger(number) && number > 0;
  if (![share, total, required, value.pool_start, value.term_end].every(whole) || share > total || required > total) {
    return null;
  }
  return {
    share,
    total,
    required,
    poolStart: value.pool_start * 1000,
    termEnd: value.term_end * 1000,
    members: arrayValue(value.members)
      .filter((member) => Number.isInteger(member?.share))
      .map((member) => ({ share: member.share, runBy: readText(member.run_by), location: readText(member.location) })),
  };
}

export function servedPoolLine(pool) {
  return say("custody.share_share_of_total_required_needed", { share: pool.share, total: pool.total, required: pool.required });
}

const NOTICE_STATES = ["pending", "delivered", "refused", "skipped"];

// Who of the installed pool's members was told they are in it, from
// `summary.pool_notices`, or null when there is no set.
export function readPoolNotices(value) {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return null;
  }
  return {
    fingerprintFull: readText(value.fingerprint_full),
    members: arrayValue(value.members)
      .filter((member) => Number.isInteger(member?.share) && NOTICE_STATES.includes(member?.state))
      .map((member) => ({
        share: member.share,
        name: readText(member.recipient_name),
        state: member.state,
        code: readText(member.code),
      })),
  };
}

export const NOTICE_MESSAGES_OFF_LINE = say("custody.waiting_custody_messages_are_off_on_this_home");

// `messagesOff` is true only when the Hosting offer read says this Home's
// custody messages are off: its notices wait until they are on.
export function noticeLine({ state, code }, { messagesOff = false } = {}) {
  switch (state) {
    case "delivered":
      return { word: say("custody.told"), tone: "ok" };
    case "pending":
      return messagesOff
        ? {
          word: NOTICE_MESSAGES_OFF_LINE,
          tone: "pending",
          hint: NODE_REQUEST_REFUSAL_LINES.messages_not_enabled,
        }
        : { word: say("custody.not_told_yet"), tone: "pending" };
    case "refused":
      return { word: code ? say("custody.could_not_tell_code", { code }) : say("custody.could_not_tell"), tone: "danger" };
    default:
      return code === "this_home" ? { word: say("custody.this_home"), tone: "accent" } : { word: say("custody.not_a_contact"), tone: "" };
  }
}

// Notify members again, one request at a time: a press while one runs sends
// nothing and returns null.
export function notifyOnce(post) {
  let running = null;
  return () => {
    if (running) {
      return null;
    }
    running = (async () => {
      try {
        return { notices: readPoolNotices(await post({})) };
      } catch (error) {
        return { notice: errorView(error) };
      } finally {
        running = null;
      }
    })();
    return running;
  };
}

export function servingStatus({ running, needsRestart, stopping = false }) {
  if (stopping) {
    return { tone: "pending", word: say("custody.stopping_leave_hosted_pool_again_to_finish") };
  }
  if (!running) {
    return { tone: "pending", word: say("custody.node_not_running_restart_this_home") };
  }
  return needsRestart
    ? { tone: "pending", word: say("custody.restart_this_home_to_finish_serving") }
    : { tone: "ok", word: say("custody.node_running") };
}

// The Hosting offer, from `custody/offer`, or null when it is not one. Only
// a true flag reads as set. The labels stay as Runtime sent them: switching
// off sends them back unchanged.
export function readOffer(value) {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return null;
  }
  return {
    enabled: value.enabled === true,
    runBy: typeof value.run_by === "string" ? value.run_by : "",
    location: typeof value.location === "string" ? value.location : "",
    provides: arrayValue(value.provides),
    holdsCustody: value.holds_custody_state === true,
    messagesEnabled: value.messages_enabled === true,
  };
}

// What the offer switch sends, or null when an edited label is bad. Runtime
// checks the labels even when the offer goes off, so off sends the stored
// ones and leaves any edit behind.
export function offerBody(offer, draft, enabled) {
  if (!enabled) {
    return { enabled: false, run_by: offer.runBy, location: offer.location };
  }
  if (!validLabel(draft.runBy) || !validLabel(draft.location)) {
    return null;
  }
  return { enabled: true, run_by: draft.runBy, location: draft.location };
}

// Switches the offer through `post(body)`: the new offer, a bad label (never
// sent when it is caught here), or the refusal to show.
export async function switchOffer(post, offer, draft, enabled) {
  const body = offerBody(offer, draft, enabled);
  if (!body) {
    return { invalid: true };
  }
  try {
    return { offer: readOffer(await post(body)) };
  } catch (error) {
    return error?.code === "bad_labels" ? { invalid: true } : { notice: errorView(error) };
  }
}

// Enabling custody messages changes the admin's Profile, so the passkey comes
// first; a step-up that fails or is cancelled sends nothing.
export function enableMessages(stepUp, post) {
  return withStepUp(MESSAGES_ENABLE_OPERATION, stepUp, post);
}

// Removing this Home's node before install deletes its keys, so the passkey
// comes first, as for Include this Home. A node already gone clears the slot
// too; `note` says which.
export async function removeLocalNode(stepUp, remove) {
  let note = LOCAL_NODE_REMOVED_LINE;
  const outcome = await withStepUp(LOCAL_NODE_REMOVE_OPERATION, stepUp, async (body) => {
    try {
      await remove(body);
    } catch (error) {
      if (error?.code !== "no_local_node") {
        throw error;
      }
      note = errorView(error).line;
    }
  });
  return outcome.ok ? { ok: true, note } : outcome;
}

async function withStepUp(operation, stepUp, send) {
  let stepUpToken = "";
  try {
    stepUpToken = await stepUp(operation, {});
  } catch (error) {
    return { ok: false, line: say.again(readText(error?.message)) || PASSKEY_FAILED_LINE, reason: "" };
  }
  try {
    await send({ step_up_token: stepUpToken });
    return { ok: true };
  } catch (error) {
    return { ok: false, ...errorView(error) };
  }
}

/* ---------- Find nodes: requests to contacts ---------- */

// The owner's sent requests from `summary.node_requests`, newest first. A
// record without an id or a known state is left out.
export function readNodeRequests(value) {
  return arrayValue(value)
    .filter((record) => readText(record?.request_id) && REQUEST_STATES.includes(record?.state))
    .map((record) => ({
      requestId: readText(record.request_id),
      profileDid: readText(record.recipient_profile_did),
      recipientHome: readText(record.recipient_home),
      name: readText(record.recipient_name),
      termDays: Number.isInteger(record.term_days) ? record.term_days : 0,
      createdAt: Number.isInteger(record.created_at) ? record.created_at : 0,
      state: record.state,
      code: readText(record.code),
      card: record.state === "approved" ? normalizeCardText(record.card) : "",
    }))
    .sort((left, right) => right.createdAt - left.createdAt);
}

// The contacts `nodes/find` answered with. A status this app does not know
// reads as not reachable, so it never offers Ask.
export function readFoundContacts(value) {
  return arrayValue(objectValue(value).contacts)
    .filter((contact) => readText(contact?.profile_did))
    .map((contact) => ({
      profileDid: readText(contact.profile_did),
      name: readText(contact.name),
      status: FOUND_STATUSES.includes(contact.status) ? contact.status : "unreachable",
      runBy: readText(contact.run_by),
      location: readText(contact.location),
      provides: arrayValue(contact.provides),
      request: REQUEST_STATES.includes(contact.request) ? contact.request : "",
    }));
}

export function requestErrorView(error) {
  const code = readText(error?.code);
  return Object.hasOwn(NODE_REQUEST_REFUSAL_LINES, code)
    ? { line: NODE_REQUEST_REFUSAL_LINES[code], reason: "" }
    : errorView(error);
}

// A slot bound to a sent request; its state comes from the record.
export function requestSlot(record) {
  return { kind: "request", requestId: record.requestId, record };
}

// The contact an approved node in a slot came from, which can be asked again
// for another term; "" for anything else. A waiting request answers first.
export function askAgainTarget(slot) {
  if (slot?.kind === "card" && slot.requestId) {
    return readText(slot.profileDid);
  }
  if (slot?.kind === "request" && slot.record?.state === "approved") {
    return readText(slot.record.profileDid);
  }
  return "";
}

// Where to bind a node asked again: the slot `asked` was in, or the slot that
// holds its request now (a summary can read the same approval into a new
// slot meanwhile); -1 when the owner removed it.
export function askAgainIndex(slots, index, asked) {
  const list = arrayValue(slots);
  if (list[index] === asked) {
    return index;
  }
  return asked?.requestId ? list.findIndex((slot) => slot?.requestId === asked.requestId) : -1;
}

// A read card's slot: `{card}` is what check and install send. `view` is the
// card as `node-cards/read` gave it; a card from an approval keeps the
// request it came from.
export function cardSlot(text, view, approval = {}) {
  return { kind: "card", text, card: objectValue(view), ...approval };
}

// What a slot filled from an approval carries while it is read and after.
export function approvalFields(record) {
  return {
    requestId: record.requestId,
    profileDid: record.profileDid,
    recipientHome: record.recipientHome,
    approvedBy: record.name,
    termDays: record.termDays,
  };
}

// The chip, line and action of a request: Cancel while it waits; Find another
// once it can no longer fill the slot.
export function requestStatus(record) {
  switch (record.state) {
    case "waiting":
      return { word: say("custody.waiting_for_name", { name: record.name }), tone: "pending", line: "", action: "cancel" };
    case "approved":
      // An approval without a card cannot fill the slot; it can only be let go.
      return { word: say("custody.approved_by_name", { name: record.name }), tone: "ok", line: "", action: record.card ? "" : "find-another" };
    case "declined":
      if (Object.hasOwn(NODE_DECLINE_LINES, record.code)) {
        return { word: say("custody.declined"), tone: "danger", line: NODE_DECLINE_LINES[record.code], action: "find-another" };
      }
      return {
        word: say("custody.not_sent"),
        tone: "danger",
        line: record.code
          ? say("custody.this_request_could_not_be_delivered_code", { code: record.code })
          : say("custody.this_request_could_not_be_delivered"),
        action: "find-another",
      };
    default:
      return { word: say("custody.expired"), tone: "pending", line: "", action: "find-another" };
  }
}

// The request a slot holds or came from, while the node may still act on it.
function liveRequest(slot) {
  if (slot?.kind === "request") {
    return LIVE_REQUEST_STATES.includes(slot.record?.state) ? slot.record : null;
  }
  return slot?.requestId ? { recipientHome: slot.recipientHome, profileDid: slot.profileDid, termDays: slot.termDays } : null;
}

// The node Home a slot holds: a request's recipient, or a read card's node.
// A card's node is its sender's Home, so it matches `recipient_home`.
function slotHomes(slot) {
  return [liveRequest(slot)?.recipientHome, slot?.kind === "card" ? readText(slot.card?.home_id) : ""]
    .filter(Boolean);
}

// The share (1-based) a contact already fills, or 0. A pasted card counts
// when its node is a Home that contact's requests went to, or it is the
// card an approval from that contact carried.
export function slotForContact(slots, profileDid, records = []) {
  const theirs = records.filter((record) => record.profileDid === profileDid);
  const homes = new Set(theirs.map((record) => record.recipientHome).filter(Boolean));
  const index = arrayValue(slots).findIndex((slot) => {
    if (liveRequest(slot)?.profileDid === profileDid) {
      return true;
    }
    return slot?.kind === "card" && !slot.requestId
      && (slotHomes(slot).some((home) => homes.has(home))
        || theirs.some((record) => record.card && record.card === slot.text));
  });
  return index + 1;
}

// Waiting and approved requests no slot holds, each with the empty slot it
// fills: newest first, for the chosen term only, never a Home twice. An empty
// slot with typed text is the owner's, and released requests stay out.
export function restorePlacements(slots, records, termDays, released) {
  const homes = new Set();
  const bound = new Set();
  const cards = new Set();
  for (const slot of arrayValue(slots)) {
    for (const home of slotHomes(slot)) {
      homes.add(home);
    }
    if (slot?.requestId) {
      bound.add(slot.requestId);
    }
    if (slot?.text) {
      cards.add(slot.text);
    }
  }
  const free = arrayValue(slots)
    .map((slot, index) => (slot?.kind === "empty" && !readText(slot.text) && !slot.requestId ? index : -1))
    .filter((index) => index >= 0);
  const placements = [];
  for (const record of records) {
    if (!free.length) {
      break;
    }
    if (!LIVE_REQUEST_STATES.includes(record.state) || record.termDays !== termDays
      || bound.has(record.requestId) || released.has(record.requestId)
      || homes.has(record.recipientHome) || (record.card && cards.has(record.card))
      || (record.state === "approved" && !record.card)) {
      continue;
    }
    homes.add(record.recipientHome);
    placements.push({ index: free.shift(), record });
  }
  return placements;
}

// A slot's node agreed to, or was asked for, a term other than the chosen
// one: install would be refused, so it is refused before the passkey.
export function termMismatch(slots, termDays) {
  return arrayValue(slots).some((slot) => {
    const live = liveRequest(slot);
    return Boolean(live) && live.termDays !== termDays;
  });
}

export function termChangedLine(agreedDays, termDays) {
  return agreedDays && agreedDays !== termDays
    ? say("custody.this_node_agreed_to_term_label_ask_again_for", { termLabel: termLabel(agreedDays) })
    : "";
}

// Refresh the summary while a node may still answer and the owner can see it.
export function shouldPollRequests(slots, { shown, visible }) {
  return shown === true && visible === true
    && arrayValue(slots).some((slot) => slot?.kind === "request" && slot.record?.state === "waiting");
}

// How long until the next poll: one interval after the last summary began.
// Arming the poll again (a section, step or visibility change) never pushes
// the refresh back, and a view shown again after an interval refreshes now.
export function pollDelay(lastAt, now, interval) {
  return Math.min(interval, Math.max(0, lastAt + interval - now));
}

// A failed offer read. Nothing reads it again on its own, so the line asks
// for Try again; Runtime's reason or its plain-text refusal follows.
export function offerReadFailure(error) {
  const detail = readText(error?.detail);
  return { line: OFFER_UNREAD_LINE, reason: detail ? say("custody.reason_detail", { detail }) : readText(error?.text) };
}

export function ownerContactLine(ms) {
  return ms > 0 ? say("custody.last_checked_by_the_owner_checked_text", { checkedText: checkedText(ms) }) : say("custody.the_owner_has_not_checked_this_node_yet");
}

// `summary.local_node` mixes two nodes: `address` belongs to the node this
// Home serves for another owner, the rest to the Include this Home node. The
// include route answers for its node only, with a null address.
const INCLUDED_NODE_FIELDS = ["provisioned", "run_by", "location", "fingerprint", "running"];

export function mergeLocalNode(current, included) {
  const merged = { ...objectValue(current) };
  const answer = objectValue(included);
  for (const field of INCLUDED_NODE_FIELDS) {
    if (Object.hasOwn(answer, field)) {
      merged[field] = answer[field];
    }
  }
  return merged;
}

// A new Include this Home slot. Run by starts as this Home's Profile name
// when the summary carries one; it stays editable.
export function includeDraft(summary) {
  return {
    kind: "include",
    runBy: readText(objectValue(summary).local_profile_name),
    location: "",
    invalid: false,
    error: "",
    busy: false,
  };
}

// Home's clipboard purposes for Custody: one token such as a DID or a node
// address, or a whole fingerprint digest ("sha256:" and 64 hex).
export const COPY_IDENTIFIER = "custody.identifier";
export const COPY_FINGERPRINT = "custody.fingerprint";
// The owner's pool address, for another Home to add the pool.
export const COPY_POOL_ADDRESS = "custody.pool_address";

// What Runtime says when a pool was not added, in Custody's own words.
const KNOWN_POOL_REFUSALS = {
  bad_address: say("custody.this_is_not_a_pool_address_ask_the_pool_owner"),
  pool_unreachable: say("custody.the_pool_did_not_answer_check_that_its_owners"),
  pool_invalid: say("custody.the_pools_answer_could_not_be_checked_so_the"),
  too_many_pools: say("custody.this_home_already_uses_as_many_pools_as_it"),
};

export function knownPoolRefusalLine(code) {
  const key = readText(code);
  return Object.hasOwn(KNOWN_POOL_REFUSALS, key)
    ? KNOWN_POOL_REFUSALS[key]
    : say("custody.the_pool_was_not_added_try_again");
}

// The known pools as Runtime lists them; rows it cannot read are left out.
export function readKnownPools(answer) {
  return arrayValue(objectValue(answer).pools)
    .map((pool) => ({
      pool: readText(pool?.pool),
      address: readText(pool?.address),
      sequence: Number(pool?.sequence),
      members: Number(pool?.members),
      servers: Number(pool?.servers),
      expiresAt: Number(pool?.expires_at),
    }))
    .filter((pool) => pool.pool && pool.address && Number.isSafeInteger(pool.servers));
}

// Copies one value through Home's clipboard bridge. "fallback" means the
// bridge is missing or never answered, so the caller selects the value for a
// keyboard copy; "cancelled" means the person declined Home's prompt.
export async function copyThroughHome(clipboard, value, purpose) {
  if (!clipboard) {
    return "fallback";
  }
  try {
    await clipboard.writeText(value, { purpose });
    return "copied";
  } catch (error) {
    const code = readText(error?.code);
    if (code === "cancelled") {
      return "cancelled";
    }
    return !code || code === "unavailable" ? "fallback" : "failed";
  }
}

// A name such as "Jo." already ends the sentence.
function sentence(text) {
  return text.endsWith(".") ? text : `${text}.`;
}

export function listWords(words) {
  if (words.length <= 1) {
    return words.join("");
  }
  return say("custody.words_and_words2", { words: words.slice(0, -1).join(", "), words2: words[words.length - 1] });
}

export function arrayValue(value) {
  return Array.isArray(value) ? value : [];
}

export function objectValue(value) {
  return value && typeof value === "object" && !Array.isArray(value) ? value : {};
}

export function readText(value) {
  return typeof value === "string" ? value.trim() : "";
}

export function escapeHtml(value) {
  return String(value ?? "")
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;")
    .replaceAll("'", "&#039;");
}
