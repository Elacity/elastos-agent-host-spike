// Marketplace asks for an address only when Home refuses it. Home names the
// addresses; this page only puts them in a sentence and carries the owner's yes.
import "./words.js";
const PATH = "/api/apps/marketplace/web-access";

const LIST_FULL = say("marketplace.the_list_of_allowed_addresses_is_full_remove");
const NOT_A_NAME = say("marketplace.home_can_allow_names_like_example_com_but_not");
const PUBLISHERS_FULL = say("marketplace.home_can_use_16_publisher_addresses_remove");

/// What to say when an address was not added.
export function notAllowedText(error) {
  return [LIST_FULL, NOT_A_NAME, PUBLISHERS_FULL].includes(error?.message)
    ? error.message
    : say("marketplace.nothing_was_changed_confirm_with_an_owners");
}

/// Throws unless Home now allows every address that was asked for.
export function requireSaved(response) {
  if (response.status === 400) throw new Error(NOT_A_NAME);
  if (response.status === 409) throw new Error(LIST_FULL);
  if (response.status === 422) throw new Error(PUBLISHERS_FULL);
  if (!response.ok) throw new Error(say.english("marketplace.not_saved"));
}

export function joinNames(names) {
  const unique = [...new Set(names)];
  return unique.length < 2
    ? unique.join("")
    : say("marketplace.unique_and_at", { unique: unique.slice(0, -1).join(", "), at: unique.at(-1) });
}

/// What to ask for, or null when Home allows everything Marketplace needs.
export function webAccessRequest(answer) {
  const needs = Array.isArray(answer?.needs) ? answer.needs : [];
  const items = needs.filter((need) => need.purpose === "items").map((need) => need.host);
  const purchases = needs.filter((need) => need.purpose === "purchases").map((need) => need.host);
  const apps = needs.filter((need) => need.purpose === "apps").map((need) => need.host);
  const hosts = [...new Set([...items, ...purchases, ...apps])];
  if (!hosts.length) return null;
  const canAllow = answer.can_allow === true;
  const wants = [
    ...(items.length ? [say("marketplace.show_other_peoples_items_from_join_names", { joinNames: joinNames(items) })] : []),
    ...(purchases.length ? [say("marketplace.check_prices_and_purchases_at_join_names", { joinNames: joinNames(purchases) })] : []),
    ...(apps.length ? [say("marketplace.get_apps_from_join_names", { joinNames: joinNames(apps) })] : []),
  ];
  // Titles and covers come from Homes that hold them, not from these addresses.
  const seen = items.length ? ` ${say("marketplace.homes_that_offer_these_items_and_the_elastos")}` : "";
  return {
    hosts,
    canAllow,
    // Whether the items and the channel list wait for this permission. If not, a failed read can be tried again.
    items: items.length > 0,
    text: canAllow
      ? say("marketplace.marketplace_needs_your_permission_to_wants_2", { wants: wants.reduce((first, second) => say("marketplace.first_and_to_second", { first, second })), seen })
      : say("marketplace.marketplace_cannot_check_items_and_purchases"),
  };
}

export function createWebAccess({ getHomeToken, parentOrigin }) {
  // Home renews the token while the page is open, so it is read for each use.
  const headers = () => ({ accept: "application/json", "x-elastos-home-token": getHomeToken() });

  async function load() {
    const response = await fetch(PATH, { headers: headers() });
    if (!response.ok) throw new Error("unavailable");
    return webAccessRequest(await response.json());
  }

  async function allow(hosts) {
    const stepUpToken = await requestPasskey("web-access.allow", { hosts });
    const response = await fetch(PATH, {
      method: "POST",
      headers: { ...headers(), "content-type": "application/json" },
      body: JSON.stringify({ hosts, step_up_token: stepUpToken }),
    });
    requireSaved(response);
  }

  function requestPasskey(operation, request) {
    const homeToken = getHomeToken();
    if (!homeToken || window.top === window || !parentOrigin) {
      return Promise.reject(new Error(say.english("marketplace.open_marketplace_from_home_to_verify_your")));
    }
    const requestId = window.crypto?.randomUUID?.()
      || `passkey-${Date.now()}-${Math.random().toString(16).slice(2)}`;
    return new Promise((resolve, reject) => {
      const finish = (settle, value) => {
        window.clearTimeout(timeout);
        window.removeEventListener("message", onResult);
        settle(value);
      };
      const timeout = window.setTimeout(
        () => finish(reject, new Error(say.english("marketplace.passkey_verification_timed_out"))), 120_000);
      const onResult = (event) => {
        const result = event.data;
        if (event.source !== window.top || event.origin !== parentOrigin
          || result?.type !== "elastos.home.passkey-step-up.result/v1" || result.requestId !== requestId) return;
        if (typeof result.stepUpToken === "string" && result.stepUpToken) finish(resolve, result.stepUpToken);
        else finish(reject, new Error(say.english("marketplace.passkey_verification_failed")));
      };
      window.addEventListener("message", onResult);
      window.top.postMessage({
        type: "elastos.home.passkey-step-up.request/v1", requestId, homeToken, operation, request,
      }, parentOrigin);
    });
  }

  return { load, allow };
}
