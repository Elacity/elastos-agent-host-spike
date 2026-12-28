import { chainLabel, readText, relativeTime, requestTitle, requestOutcomeName, requestingAppName, shortAddress } from "./wallet-format.js?v=wallet-20261225a";
import { coinAmount } from "./transaction-text.js?v=transaction-text-1";

const ROWS = 12;

export function createWalletActivity({ activityNode, textNode }) {
  let shown = ROWS;

  function renderActivity(requests) {
    const top = activityNode.scrollTop;
    activityNode.replaceChildren();
    if (requests.length === 0) {
      activityNode.append(textNode("p", "No wallet activity yet.", "wallet-state"));
      return;
    }
    const recent = [...requests].sort((a, b) => activityTime(b) - activityTime(a));
    for (const request of recent.slice(0, shown)) {
      const row = document.createElement("article");
      row.className = "wallet-activity-row";
      row.innerHTML = `<span class="wallet-activity-icon">${activityIcon(request)}</span>`;
      const body = document.createElement("div");
      const payment = activityPayment(request);
      const hash = activityHash(request);
      body.append(
        textNode("strong", activityTitle(request)),
        ...(payment ? [textNode("p", payment, "wallet-activity-payment")] : []),
        textNode("small", activitySubtitle(request)),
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

/** The chain has not said yet what became of this payment. */
export function unconfirmedPayment(request) {
  return signedOnly(request) && request.wallet_outcome !== "number_used";
}

export function activityIcon(request) {
  const status = readText(request.status);
  if (request.wallet_outcome === "number_used") return "×";
  if (signedOnly(request)) return "!";
  if (request.transaction_hash || status === "completed") return "✓";
  if (status === "rejected" && decisionWasDismissed(request)) return "·";
  if (status === "rejected" || status === "expired") return "×";
  return "!";
}

export function activityTitle(request) {
  const status = readText(request.status);
  const capsule = requestingAppName(request);
  if (request.transaction_hash && status === "rejected" && decisionWasDismissed(request)) {
    return `${capsule} · Dismissed, but your wallet reported it as sent`;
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
  if (status === "rejected") {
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

/** How much a payment sent, on which chain and to whom, or "" until the chain or
 * another wallet said that it was sent. */
export function activityPayment(request) {
  // The row that this page adds right after Send has Home's own record.
  const transaction = request.transaction_hash && request.intent === "transaction_intent" && (request.review?.transaction || request.payload);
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
  } else if (request.reason) {
    parts.push(readText(request.reason));
  }
  const when = activityDate(activityTime(request));
  if (when) {
    parts.push(when);
  }
  return parts.join(" · ");
}
