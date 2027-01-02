// Wallet asks for an address only when Home refused it. Home names the
// addresses; this page only puts them in a sentence and carries the owner's yes.
import "./words.js";
export const WEB_ACCESS_REFUSED = "carrier_www_unavailable";
const PATH = "/api/apps/wallet/web-access";

const LIST_FULL = say("wallet.the_list_of_allowed_addresses_is_full_remove");
const NOT_A_NAME = say("wallet.home_can_allow_names_like_example_com_but_not");
const PUBLISHERS_FULL = say("wallet.home_can_use_16_publisher_addresses_remove");
const SAVE_FAILED = say("server.home_could_not_save_the_choice_check_home");

/// What to say when an address was not added.
export function notAllowedText(error) {
  return [LIST_FULL, NOT_A_NAME, PUBLISHERS_FULL, SAVE_FAILED].includes(error?.message)
    ? error.message
    : say("wallet.nothing_was_changed_confirm_with_an_owners");
}

/// Throws unless Home now allows every address that was asked for.
export function requireSaved(response) {
  if (response.status === 400) throw new Error(NOT_A_NAME);
  if (response.status === 409) throw new Error(LIST_FULL);
  if (response.status === 422) throw new Error(PUBLISHERS_FULL);
  if (response.status === 503) throw new Error(SAVE_FAILED);
  if (!response.ok) throw new Error(say.english("wallet.not_saved"));
}

export function joinNames(names) {
  const unique = [...new Set(names)];
  return unique.length < 2
    ? unique.join("")
    : say("wallet.unique_and_at", { unique: unique.slice(0, -1).join(", "), at: unique.at(-1) });
}

/// What to ask for, or null. `refusedNetworks` are the ones whose balance check
/// was refused, so Wallet never asks for a network this person does not use.
/// `oldPrices`: Wallet still shows prices from before.
/// `title` and `text` are the question. `where` names every address in `hosts`.
export function webAccessRequest(answer, refusedNetworks, oldPrices = false) {
  const needs = Array.isArray(answer?.needs) ? answer.needs : [];
  const balances = needs.filter((need) => need.purpose === "balances" && refusedNetworks.has(need.network));
  const prices = needs.filter((need) => need.purpose === "prices");
  const hosts = [...new Set([...balances, ...prices].map((need) => need.host))];
  if (!hosts.length) return null;
  const canAllow = answer.can_allow === true;
  const what = joinNames([...(balances.length ? [say("wallet.your_balance")] : []), ...(prices.length ? [say("wallet.prices")] : [])]);
  const where = [
    ...(balances.length ? [say("wallet.balance_join_names", { joinNames: joinNames(balances.map((need) => need.host)) })] : []),
    ...(prices.length ? [say("wallet.prices_join_names", { joinNames: joinNames(prices.map((need) => need.host)) })] : []),
  ];
  const sent = balances.length ? ` ${say("wallet.each_time_you_open_wallet_it_sends_your")}` : "";
  return {
    hosts,
    canAllow,
    title: balances.length ? say("wallet.see_when_money_arrives") : oldPrices ? say("wallet.get_new_prices") : say("wallet.see_prices"),
    text: canAllow
      ? say("wallet.wallet_looks_up_what_on_the_web_sent", { what, sent })
      : say("wallet.an_owner_of_this_home_can_allow_it_in_wallet"),
    where: canAllow ? `${where.join(". ")}.` : "",
  };
}

export function bindWebAccess({ section, fetchJson, shellHeaders, requestPasskeyStepUp, showStatus, refresh }) {
  const title = section.querySelector("strong");
  const text = section.querySelector("p");
  const where = section.querySelector("small");
  const button = section.querySelector("button");
  let request = null;
  let saves = 0;

  function render() {
    section.hidden = !request;
    title.textContent = request?.title || "";
    text.textContent = request?.text || "";
    where.textContent = request?.where || "";
    button.hidden = !request?.canAllow;
  }

  async function update(rows, prices) {
    const refused = new Set(rows.filter((row) => row.refused).map((row) => row.network));
    if (!refused.size && !prices.unavailable && !prices.stale) {
      request = null;
      return render();
    }
    const before = saves;
    try {
      const answer = await fetchJson(PATH, { headers: shellHeaders() });
      // An answer from before the last saved yes still names what was allowed.
      if (before !== saves) return;
      request = webAccessRequest(answer, refused, prices.stale && !prices.unavailable);
    } catch (_) {
      // Keep the last answer: a failed read is not a permission.
    }
    render();
  }

  button.addEventListener("click", async () => {
    const hosts = request?.hosts;
    if (!hosts || button.disabled) return;
    button.disabled = true;
    let saved = false;
    try {
      const stepUpToken = await requestPasskeyStepUp("web-access.allow", { hosts });
      const response = await fetch(PATH, {
        method: "POST",
        headers: shellHeaders({ "content-type": "application/json" }),
        body: JSON.stringify({ hosts, step_up_token: stepUpToken }),
      });
      requireSaved(response);
      saved = true;
      // Home saved it: the old refusal is over, even if the next reads fail.
      request = null;
      saves += 1;
      render();
      await refresh();
    } catch (error) {
      showStatus(saved ? say("wallet.web_access_saved_refresh_failed") : notAllowedText(error), "error");
    } finally {
      button.disabled = false;
    }
  });

  return { update };
}
