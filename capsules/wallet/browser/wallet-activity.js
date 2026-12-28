import { chainLabel, readText, relativeTime, requestTitle, requestOrigin, requestOutcomeName, requestingAppName, shortAddress } from "./wallet-format.js?v=wallet-20261225a";
import { coinAmount } from "./transaction-text.js?v=transaction-text-1";

const ROWS = 12;

const LOOKED = Object.freeze({
  asking: "Home looks at the chain.",
  none: "The chain does not have this request yet. If your wallet still asks you about it, say no there first.",
  one: "This address has sent something since then. It may be this request. Look for it in your wallet.",
  failed: "Home could not look at the chain. Nothing changed. Try again.",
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
      button("Look at the chain", "look", () => { void look(id); }),
      button("It was not sent", "not-sent", () => sayNotSent(request, said === LOOKED.one)),
    );
    const news = textNode("p", said || "", "wallet-activity-payment");
    news.setAttribute("role", "status");
    news.hidden = !said;
    return [
      textNode("p", "Your wallet got a request from Home, and nobody knows how it ended. If it was a payment and you pay again before you know, you could pay twice.", "wallet-activity-payment"),
      news, actions,
    ];
  }

  function renderActivity(requests) {
    drawn = requests;
    const top = activityNode.scrollTop;
    // A new drawing leaves the keyboard on the button it was on.
    const held = globalThis.document?.activeElement?.dataset?.walletPayment;
    activityNode.replaceChildren();
    if (requests.length === 0) {
      activityNode.append(textNode("p", "No wallet activity yet.", "wallet-state"));
      return;
    }
    // What waits for the person stands first.
    const recent = [...requests].sort((a, b) => unansweredPayment(b) - unansweredPayment(a) || activityTime(b) - activityTime(a));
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
        ...(unanswered ? unansweredNodes(request) : []),
      );
      if (hash) {
        const copy = textNode("button", "Copy transaction hash", "wallet-copy-button");
        copy.type = "button";
        copy.dataset.walletCopyAddress = hash;
        body.append(copy);
      }
      row.append(body);
      activityNode.append(row);
    }
    if (recent.length > shown) {
      const more = textNode("button", "Show more", "wallet-button wallet-button-secondary");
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

export function activityTime(request) {
  return Number(request.completed_at || request.created_at || 0);
}

function decisionWasDismissed(request) {
  return request.wallet_outcome !== "declined" && (Boolean(request.approved_at) || request.localDecisionKind === "dismissed");
}

// Home signed this payment, and neither the chain nor another wallet said what
// became of it.
function signedOnly(request) {
  return readText(request.status) === "completed" && request.intent === "transaction_intent" && !request.transaction_hash && request.wallet_outcome !== "number_used";
}

/** Another wallet got this request, to pay or for an allowance, and nobody knows whether it sent it. */
export function unansweredPayment(request) {
  return request.intent === "transaction_intent" && Boolean(readText(request.connector_id)) && Boolean(request.approved_at)
    && ["approved", "expired", "rejected"].includes(readText(request.status))
    && !request.wallet_outcome && !activityHash(request);
}

/** The chain has not said yet what became of this payment. */
export function unconfirmedPayment(request) {
  return signedOnly(request) && request.wallet_outcome !== "number_used";
}

export function activityIcon(request) {
  const status = readText(request.status);
  if (request.wallet_outcome === "number_used") return "×";
  if (signedOnly(request)) return "!";
  if (request.transaction_hash || status === "completed") return "✓";
  if (request.wallet_outcome === "not_asked") return "×";
  if (unansweredPayment(request) && status !== "rejected") return "!";
  if (status === "rejected" && decisionWasDismissed(request)) return "·";
  if (status === "rejected" || status === "expired") return "×";
  return "!";
}

export function activityTitle(request) {
  const status = readText(request.status);
  const capsule = requestingAppName(request);
  if (request.transaction_hash && status === "rejected" && decisionWasDismissed(request)) {
    return `${capsule} · ${request.wallet_outcome === "owner_not_sent" ? "You said it was not sent" : "Dismissed"}, but your wallet reported it as sent`;
  }
  if (request.transaction_hash) {
    return `${capsule} · Sent transaction`;
  }
  if (request.wallet_outcome === "number_used") {
    return `${capsule} · Not sent. Another payment used its number.`;
  }
  if (signedOnly(request)) {
    return `${capsule} · Signed. Home cannot confirm it was sent.`;
  }
  if (status === "completed") {
    return `${capsule} · Approved ${requestOutcomeName(request)}`;
  }
  if (unansweredPayment(request) && status !== "rejected") {
    return `${capsule} · Home does not know whether your wallet sent this`;
  }
  if (status === "rejected") {
    if (request.wallet_outcome === "not_asked") return `${capsule} · Not sent. Your wallet was not asked.`;
    if (request.wallet_outcome === "owner_not_sent") return `${capsule} · You said this was not sent`;
    if (request.wallet_outcome === "declined") return `${capsule} · Wallet declined ${requestOutcomeName(request)}`;
    if (request.intent === "transaction_intent" && decisionWasDismissed(request) && readText(request.connector_id)) {
      return `${capsule} · Dismissed transaction request`;
    }
    return `${capsule} · Rejected ${requestOutcomeName(request)}`;
  }
  if (status === "expired") {
    return `${capsule} · Expired ${requestOutcomeName(request)}`;
  }
  return `${capsule} · ${requestTitle(request)}`;
}

/** The hash that finds this payment on its chain, or "". */
function activityHash(request) {
  return readText(request.transaction_hash)
    || (signedOnly(request) ? readText(request.signed_transaction_hash) : "");
}

/** How much a payment sent, on which chain and to whom, or "" until somebody said that it was sent. */
export function activityPayment(request) {
  // The row that this page adds right after Send has Home's own record.
  const known = request.transaction_hash || unansweredPayment(request);
  const transaction = known && request.intent === "transaction_intent" && (request.review?.transaction || request.payload);
  if (!transaction) return "";
  try {
    const chain = `eip155:${transaction.chain_id}`;
    const amount = coinAmount(BigInt(transaction.value), chain);
    const to = readText(transaction.to);
    if (!to) return "";
    return transaction.data === "0x"
      ? `${amount} on ${chainLabel(chain)} to ${to}`
      : `Instruction to the contract ${to} on ${chainLabel(chain)}, sent with ${amount}`;
  } catch (_) {
    return "";
  }
}

function activityDate(value) {
  const ago = relativeTime(value);
  return ago && `${new Date(value * 1000).toLocaleString(undefined, { dateStyle: "medium", timeStyle: "short" })} (${ago})`;
}

export function activitySubtitle(request) {
  const parts = [];
  if (request.address) {
    parts.push(shortAddress(request.address));
  }
  const hash = activityHash(request);
  if (hash) {
    parts.push(`Transaction hash: ${hash}`);
  } else if (request.reason && request.intent !== "browser_account_access") {
    parts.push(readText(request.reason));
  }
  const when = activityDate(activityTime(request));
  if (when) {
    parts.push(when);
  }
  return parts.join(" · ");
}
