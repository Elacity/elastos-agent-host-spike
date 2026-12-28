// Wallet asks for an address only when Home refused it. Home names the
// addresses; this page only puts them in a sentence and carries the owner's yes.
export const WEB_ACCESS_REFUSED = "carrier_www_unavailable";
const PATH = "/api/apps/wallet/web-access";

const LIST_FULL = "The list of allowed addresses is full. Remove one in System > Models > Web access, then try again.";
const NOT_A_NAME = "Home can allow names like example.com, but not an address with brackets or colons. Nothing was changed.";
const PUBLISHERS_FULL = "Home can use 16 publisher addresses. Remove one first, in System > Models > Web access.";

/// What to say when an address was not added.
export function notAllowedText(error) {
  return [LIST_FULL, NOT_A_NAME, PUBLISHERS_FULL].includes(error?.message)
    ? error.message
    : "Nothing was changed. Confirm with an owner's passkey to allow this.";
}

/// Throws unless Home now allows every address that was asked for.
export function requireSaved(response) {
  if (response.status === 400) throw new Error(NOT_A_NAME);
  if (response.status === 409) throw new Error(LIST_FULL);
  if (response.status === 422) throw new Error(PUBLISHERS_FULL);
  if (!response.ok) throw new Error("not saved");
}

export function joinNames(names) {
  const unique = [...new Set(names)];
  return unique.length < 2
    ? unique.join("")
    : `${unique.slice(0, -1).join(", ")} and ${unique.at(-1)}`;
}

/// What to ask for, or null. `refusedNetworks` are the ones whose balance check
/// was refused, so Wallet never asks for a network this person does not use.
/// `oldPrices`: Wallet still shows prices from before.
/// `title` and `text` are the question. `where` names every address in `hosts`.
/// It stands small below the question, and Home shows the same list in its own
/// box before the passkey.
export function webAccessRequest(answer, refusedNetworks, oldPrices = false) {
  const needs = Array.isArray(answer?.needs) ? answer.needs : [];
  const balances = needs.filter((need) => need.purpose === "balances" && refusedNetworks.has(need.network));
  const prices = needs.filter((need) => need.purpose === "prices");
  const hosts = [...new Set([...balances, ...prices].map((need) => need.host))];
  if (!hosts.length) return null;
  const canAllow = answer.can_allow === true;
  const what = joinNames([...(balances.length ? ["your balance"] : []), ...(prices.length ? ["prices"] : [])]);
  const where = [
    ...(balances.length ? [`Balance: ${joinNames(balances.map((need) => need.host))}`] : []),
    ...(prices.length ? [`Prices: ${joinNames(prices.map((need) => need.host))}`] : []),
  ];
  const sent = balances.length ? " Each time you open Wallet, it sends your wallet addresses there to check balances." : "";
  return {
    hosts,
    canAllow,
    title: balances.length ? "See when money arrives" : oldPrices ? "Get new prices" : "See prices",
    text: canAllow
      ? `Wallet looks up ${what} on the web.${sent}`
      : "An owner of this Home can allow it in Wallet.",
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
    try {
      const stepUpToken = await requestPasskeyStepUp("web-access.allow", { hosts });
      const response = await fetch(PATH, {
        method: "POST",
        headers: shellHeaders({ "content-type": "application/json" }),
        body: JSON.stringify({ hosts, step_up_token: stepUpToken }),
      });
      requireSaved(response);
      // Home saved it: the old refusal is over, even if the next reads fail.
      request = null;
      saves += 1;
      render();
      await refresh();
    } catch (error) {
      showStatus(notAllowedText(error), "error");
    } finally {
      button.disabled = false;
    }
  });

  return { update };
}
