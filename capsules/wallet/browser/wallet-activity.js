import "./words.js";
import { chainLabel, readText, relativeTime, requestTitle, requestOrigin, requestOutcomeName, requestingAppName, shortAddress } from "./wallet-format.js?v=wallet-20261225a";
import { coinAmount } from "./transaction-text.js?v=transaction-text-1";

const ROWS = 12;

const LOOKED = Object.freeze({
  asking: say("wallet.home_looks_at_the_chain"),
  none: say("wallet.the_chain_does_not_have_this_payment_yet_if"),
  one: say("wallet.this_address_has_sent_something_since_then_it"),
  failed: say("wallet.home_could_not_look_at_the_chain_nothing"),
});

/**
 * `lookAtChain(id)` answers true when the address used the payment's number or
 * a later one, false when it did not, and null when nobody could look.
 * `sayNotSent(request, looked)` asks the person and ends the payment.
 */
export function createWalletActivity({ activityNode, textNode, lookAtChain, sayNotSent }) {
  let shown = ROWS;
  // What the last look said, by request. It is news of that moment and is kept nowhere else.
  const looked = new Map();
  let drawn = [];

  async function look(id) {
    looked.set(id, LOOKED.asking);
    renderActivity(drawn);
    const used = await lookAtChain(id).catch(() => null);
    looked.set(id, used === true ? LOOKED.one : used === false ? LOOKED.none : LOOKED.failed);
    renderActivity(drawn);
  }

  const nobodyKnows = () => textNode("p", say("wallet.your_wallet_got_this_payment_and_did_not_say"), "wallet-activity-payment");

  // The two ways out of a payment that nobody knows the end of: look, or say so.
  function unansweredNodes(request) {
    const id = readText(request.request_id), said = looked.get(id);
    const actions = document.createElement("div");
    actions.className = "wallet-activity-actions";
    const button = (label, key, press) => {
      const node = textNode("button", label, "wallet-button wallet-button-secondary");
      node.type = "button";
      node.dataset.walletPayment = `${key}:${id}`;
      node.disabled = said === LOOKED.asking;
      node.addEventListener("click", press);
      return node;
    };
    actions.append(
      button(say("wallet.look_at_the_chain"), "look", () => { void look(id); }),
      button(say("wallet.it_was_not_sent"), "not-sent", () => sayNotSent(request, said === LOOKED.one)),
    );
    const news = textNode("p", said || "", "wallet-activity-payment");
    news.setAttribute("role", "status");
    news.hidden = !said;
    return [nobodyKnows(), news, actions];
  }

  function renderActivity(requests) {
    drawn = requests;
    const top = activityNode.scrollTop;
    // A new drawing leaves the keyboard on the button it was on.
    const held = globalThis.document?.activeElement?.dataset?.walletPayment;
    activityNode.replaceChildren();
    if (requests.length === 0) {
      activityNode.append(textNode("p", say("wallet.no_wallet_activity_yet"), "wallet-state"));
      return;
    }
    const recent = recentFirst(requests);
    for (const request of recent.slice(0, shown)) {
      const row = document.createElement("article");
      row.className = "wallet-activity-row";
      row.innerHTML = `<span class="wallet-activity-icon">${activityIcon(request)}</span>`;
      const body = document.createElement("div");
      const payment = activityPayment(request);
      const unanswered = unansweredPayment(request);
      const hash = activityHash(request);
      const site = textNode("p", requestOrigin(request), "wallet-activity-payment");
      site.dir = "auto";
      body.append(
        textNode("strong", activityTitle(request)),
        ...(site.textContent ? [site] : []),
        ...(payment ? [textNode("p", payment, "wallet-activity-payment")] : []),
        textNode("small", activitySubtitle(request)),
        ...(unanswered ? unansweredNodes(request) : givenUpPayment(request) ? [nobodyKnows()] : []),
      );
      if (hash) {
        const copy = textNode("button", say("wallet.copy_transaction_hash"), "wallet-copy-button");
        copy.type = "button";
        copy.dataset.walletCopyAddress = hash;
        body.append(copy);
      }
      row.append(body);
      activityNode.append(row);
    }
    if (recent.length > shown) {
      const more = textNode("button", say("wallet.show_more"), "wallet-button wallet-button-secondary");
      more.type = "button";
      more.addEventListener("click", () => {
        const next = shown;
        shown += ROWS;
        renderActivity(requests);
        // The keyboard goes on at the first row that is new.
        activityNode.children[next].tabIndex = -1;
        activityNode.children[next].focus({ preventScroll: true });
      });
      activityNode.append(more);
    }
    activityNode.scrollTop = top;
    if (held) [...activityNode.querySelectorAll("[data-wallet-payment]")].find(node => node.dataset.walletPayment === held)?.focus({ preventScroll: true });
  }

  return { renderActivity };
}

export function pendingRequests(requests) {
  // WalletConnect keeps an approved send through its receipt grace period.
  return requests.filter((request) => readText(request.status) === "pending"
    || (readText(request.status) === "approved"
      && readText(request.intent) === "transaction_intent"
      && readText(request.connector_id) === "wallet-walletconnect"));
}

/** What waits for the person first, then what was answered last, with a yes or a no. The requests come in their order, and their times are
 * whole seconds: of two in one second the one that came later is the newer one. */
export function recentFirst(requests) {
  return [...requests].reverse()
    .sort((a, b) => unansweredPayment(b) - unansweredPayment(a) || activityTime(b) - activityTime(a));
}

export function activityTime(request) {
  return Math.max(Number(request.completed_at || request.rejected_at || 0), Number(request.created_at || 0));
}

function decisionWasDismissed(request) {
  return request.wallet_outcome !== "declined" && (Boolean(request.approved_at) || request.localDecisionKind === "dismissed");
}

// Another payment took its number, or Home stopped before it began to send it.
function neverMade(request) {
  return request.wallet_outcome === "number_used" || request.wallet_outcome === "not_sent";
}

// Home signed this payment, and neither the chain nor another wallet said what
// became of it.
function signedOnly(request) {
  return readText(request.status) === "completed" && request.intent === "transaction_intent" && !request.transaction_hash && !neverMade(request);
}

/** Another wallet got this request, to pay or for an allowance, and nobody knows whether it sent it. */
export function unansweredPayment(request) {
  return request.intent === "transaction_intent" && Boolean(readText(request.connector_id)) && Boolean(request.approved_at)
    && ["approved", "expired", "rejected"].includes(readText(request.status))
    && !request.wallet_outcome && !activityHash(request);
}

/** The person says that their wallet did not send this payment. The wallet did not say so, and can still give its hash. */
function givenUpPayment(request) {
  return request.wallet_outcome === "owner_not_sent" && !activityHash(request);
}

/** The chain has not said yet what became of this payment. */
export function unconfirmedPayment(request) {
  return signedOnly(request);
}

export function activityIcon(request) {
  const status = readText(request.status);
  if (neverMade(request)) return "×";
  if (signedOnly(request)) return "!";
  if (request.transaction_hash || status === "completed") return "✓";
  if (request.wallet_outcome === "not_asked") return "×";
  if (givenUpPayment(request) || unansweredPayment(request)) return "!";
  if (status === "rejected" && decisionWasDismissed(request)) return "·";
  if (status === "rejected" || status === "expired") return "×";
  return "!";
}

export function activityTitle(request) {
  const status = readText(request.status);
  const capsule = requestingAppName(request);
  if (request.transaction_hash && status === "rejected" && decisionWasDismissed(request)) {
    return (request.wallet_outcome === "owner_not_sent" ? say("wallet.capsule_you_said_it_was_not_sent_but_your", { capsule }) : say("wallet.capsule_dismissed_but_your_wallet_reported_it", { capsule }));
  }
  if (request.transaction_hash) {
    return say("wallet.capsule_sent_transaction", { capsule });
  }
  if (request.wallet_outcome === "number_used") {
    return say("wallet.capsule_not_sent_another_payment_used_its", { capsule });
  }
  if (request.wallet_outcome === "not_sent") {
    return say("wallet.capsule_not_sent_home_stopped_before_it", { capsule });
  }
  if (signedOnly(request)) {
    return say("wallet.capsule_signed_home_cannot_confirm_it_was", { capsule });
  }
  if (status === "completed") {
    return say("wallet.capsule_approved_request_outcome_name", { capsule, requestOutcomeName: requestOutcomeName(request) });
  }
  if (unansweredPayment(request) && status !== "rejected") {
    return say("wallet.capsule_home_does_not_know_whether_your", { capsule });
  }
  if (status === "rejected") {
    if (request.wallet_outcome === "not_asked") return say("wallet.capsule_not_sent_your_wallet_was_not_asked", { capsule });
    if (request.wallet_outcome === "owner_not_sent") return say("wallet.capsule_you_said_this_was_not_sent", { capsule });
    if (request.wallet_outcome === "declined") return say("wallet.capsule_wallet_declined_request_outcome_name", { capsule, requestOutcomeName: requestOutcomeName(request) });
    if (request.intent === "transaction_intent" && decisionWasDismissed(request) && readText(request.connector_id)) {
      return say("wallet.capsule_dismissed_transaction_request", { capsule });
    }
    return say("wallet.capsule_rejected_request_outcome_name", { capsule, requestOutcomeName: requestOutcomeName(request) });
  }
  if (status === "expired") {
    return say("wallet.capsule_expired_request_outcome_name", { capsule, requestOutcomeName: requestOutcomeName(request) });
  }
  return `${capsule} · ${requestTitle(request)}`;
}

/** The hash that finds this payment on its chain, or "". */
function activityHash(request) {
  return readText(request.transaction_hash)
    || (signedOnly(request) ? readText(request.signed_transaction_hash) : "");
}

/** How much a payment sent, on which chain and to whom, or "" when it surely was not sent. */
export function activityPayment(request) {
  // The row that this page adds right after Send has Home's own record.
  const known = request.transaction_hash || unansweredPayment(request) || givenUpPayment(request);
  const transaction = known && request.intent === "transaction_intent" && (request.review?.transaction || request.payload);
  if (!transaction) return "";
  try {
    const chain = `eip155:${transaction.chain_id}`;
    const amount = coinAmount(BigInt(transaction.value), chain);
    const to = readText(transaction.to);
    if (!to) return "";
    return transaction.data === "0x"
      ? say("wallet.amount_on_chain_label_to_to", { amount, chainLabel: chainLabel(chain), to })
      : say("wallet.instruction_to_the_contract_to_on_chain_label", { to, chainLabel: chainLabel(chain), amount });
  } catch (_) {
    return "";
  }
}

function activityDate(value) {
  // What happened can stand a few seconds ahead of a clock that was put back.
  const ago = relativeTime(Math.min(value, Date.now() / 1000 - 1));
  return ago && `${new Date(value * 1000).toLocaleString(elastosWords.locale(), { dateStyle: "medium", timeStyle: "short" })} (${ago})`;
}

export function activitySubtitle(request) {
  const parts = [];
  if (request.address) {
    parts.push(shortAddress(request.address));
  }
  const hash = activityHash(request);
  if (hash) {
    parts.push(say("wallet.transaction_hash_hash_2", { hash }));
  } else if (request.reason && request.intent !== "browser_account_access") {
    parts.push(readText(request.reason));
  }
  const when = activityDate(activityTime(request));
  if (when) {
    parts.push(when);
  }
  return parts.join(" · ");
}
