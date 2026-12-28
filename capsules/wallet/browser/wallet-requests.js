import "./yes-no-sheet.js?v=yes-no-sheet-1";
import { homeAnswered, readHomeOrigin } from "./wallet-api.js?v=wallet-20261224e";
import { pendingRequests } from "./wallet-activity.js?v=wallet-20261224e";
import {
  isBitcoinProofRequest,
  isManagedRequest,
  readText,
  requestOrigin,
  requestTiming,
  requestTitle,
  shortAddress,
  chainLabel,
  requestingAppName,
} from "./wallet-format.js?v=wallet-20261225a";
import { metamaskPayment } from "./transaction-text.js?v=transaction-text-1";
import { couldTakeMoney, hasReviewHash, signingReview } from "./wallet-signing-review.js?v=wallet-20261224e";
import { actionButton, setBusy, showChildren, textNode } from "./wallet-render.js?v=wallet-20261225a";

export function createWalletRequests({
  fetchJson,
  notifyHomeSummaryChanged,
  openApprovalMethod,
  requestPasskeyStepUp,
  refreshWalletState,
  requestsNode,
  requestsPanelNode,
  returnToAsker = () => {},
  shellHeaders,
  showStatus,
  showMayHaveLeft = (_title, message) => showStatus(message, "error"),
  clearRequestSelection = () => {},
}) {
  let acknowledgement = null;
  let focusAcknowledgement = false;
  let lastFocusedRequestId = "";
  // Acknowledgements last until the person works outside that request.
  function clearAcknowledgementOutside(event) {
    if (!acknowledgement || event.target?.closest?.("[data-wallet-request-id]")?.dataset.walletRequestId === acknowledgement.request_id) return;
    const id = acknowledgement.request_id;
    acknowledgement = null;
    for (const card of requestsNode?.children || []) {
      if (card.dataset.walletRequestId === id) card.remove();
    }
    if (requestsNode && !requestsNode.children.length) {
      requestsNode.hidden = true;
      if (requestsPanelNode) requestsPanelNode.hidden = true;
    }
  }
  globalThis.document?.addEventListener?.("pointerdown", clearAcknowledgementOutside, true);
  globalThis.document?.addEventListener?.("focusin", clearAcknowledgementOutside);
  const decisions = new Map();
  let visibleRequests = [];
  // The cards by request. A refresh keeps a card only while its request is the same.
  let shownCards = new Map();

  function renderRequests(requests, focusRequestId = "") {
    if (!requestsNode) {
      return false;
    }
    visibleRequests = requests;
    const displayed = acknowledgement
      ? [...requests.filter(r => readText(r.request_id) !== acknowledgement.request_id), acknowledgement]
      : requests;
    if (requestsPanelNode) {
      requestsPanelNode.hidden = displayed.length === 0;
    }
    requestsNode.hidden = displayed.length === 0;
    let focused = null;
    const cards = new Map();
    const next = [];
    const homeToken = shellHeaders?.()?.["x-elastos-home-token"];
    for (const request of displayed) {
      const requestId = readText(request.request_id);
      const isFocused = requestId === focusRequestId;
      const content = JSON.stringify([request, isFocused, homeToken]);
      let entry = shownCards.get(requestId);
      if (entry?.content === content && !entry.stale && !cards.has(requestId) && entry.card.parentNode === requestsNode) {
        if (entry.time) entry.time.textContent = requestTiming(request);
      } else {
        entry = { content, stale: false, time: null, card: null };
        entry.card = requestCard(request, isFocused, entry);
      }
      if (isFocused) {
        focused = entry.card;
      }
      cards.set(requestId, entry);
      next.push(entry.card);
    }
    shownCards = cards;
    showChildren(requestsNode, next);
    if (acknowledgement && focusAcknowledgement) {
      focusAcknowledgement = false;
      const result = requestsNode.querySelector?.('[role="status"]');
      result?.focus({ preventScroll: true });
      result?.closest?.(".wallet-request")?.scrollIntoView({ block: "nearest" });
    }
    if (focused && focusRequestId !== lastFocusedRequestId) {
      // The start: what a request signs can be long, and its warning stands above that.
      window.setTimeout(() => focused.scrollIntoView({ behavior: "smooth", block: "start" }), 0);
    }
    lastFocusedRequestId = focusRequestId;
    return Boolean(focused);
  }

  function requestCard(request, focused, entry) {
    const requestId = readText(request.request_id);
    const approvedTransaction = request.status === "approved" && request.intent === "transaction_intent";
    const accountAccess = readText(request.intent) === "browser_account_access";
    const accountAccessReview = accountAccess ? requestAccountAccessReview(request.review) : null;
    const signing = !accountAccess && isManagedRequest(request) && request.status === "pending" ? signingReview(request) : null;
    const answered = typeof request.localAcknowledgement === "string";
    const card = document.createElement("article");
    card.className = "wallet-request";
    card.classList.toggle("wallet-request-focused", focused);
    card.dataset.walletRequestId = requestId;
    const main = document.createElement("div");
    main.className = "wallet-request-main";
    const purpose = requestTitle(request);
    const detail = accountAccess ? "A site in Browser asks to see your account address." : readText(request.reason) || "Approval requested.";
    const chainNamespace=readText(request.chain_namespace)||(accountAccess?readText(request.review?.requested_chain_namespace):"");
    const site = requestSite(requestOrigin(request));
    const asks = textNode("span", "");
    elastosSheet.fill(asks, [
      ...(site ? [] : [{ name: requestingAppName(request) }, " · "]),
      `${shortAddress(request.address)} · ${chainLabel(chainNamespace.slice(0, 64))}`,
    ]);
    main.append(textNode("strong", purpose), asks);
    if (detail !== purpose && !accountAccessReview) {
      const reason = textNode("small", "");
      elastosSheet.fill(reason, [{ name: detail }]);
      main.append(reason);
    }
    if (site) main.append(site);
    if (!answered) {
      entry.time = textNode("small", requestTiming(request), "wallet-request-time");
      main.append(entry.time);
    }
    if (accountAccessReview) {
      main.append(accountAccessReview);
    }
    if (signing && !answered) main.append(signing);
    // The danger is the headline, no is the large button, and Approve stands below the full text.
    const danger = Boolean(signing) && !answered && couldTakeMoney(request);
    if (danger) {
      card.classList.toggle("wallet-request-danger", true);
      card.append(dangerNotice(request, site));
    }
    if (approvedTransaction && !answered) {
      main.append(textNode("small", "This transaction may already have been sent. Check your wallet before sending again. Dismiss closes this request but does not cancel the transaction in your wallet."));
    }
    card.append(main);

    const actions = document.createElement("div");
    actions.className = "wallet-request-actions";
    if (answered) {
      const outcome = textNode("p", request.localAcknowledgement, "wallet-request-outcome");
      outcome.setAttribute?.("role", "status");
      outcome.setAttribute?.("tabindex", "-1");
      actions.append(outcome);
      card.append(actions);
      return card;
    }
    const connectorId = readText(request.connector_id);
    if (approvedTransaction) {
      // Keep an unfinished external send visible without offering another handoff.
    } else if (isManagedRequest(request) && !(accountAccessReview && hasReviewHash(request)) && !signing) {
      main.append(textNode("p", "Wallet cannot show what this would sign. This kind of request is not supported, so you can only reject it.", "wallet-signing-warning"));
    } else if (isManagedRequest(request)) {
      const approve = actionButton(
        accountAccess ? "Allow" : "Approve",
        "walletRequestManagedApprove",
        requestId,
        danger,
      );
      approve.dataset.walletRequestIntent = readText(request.intent);
      // The passkey stands for exactly what this card shows.
      approve.dataset.walletRequestReviewHash = readText(request.review_hash);
      actions.append(approve);
    } else if (isBitcoinProofRequest(request)) {
      actions.append(actionButton("Open UniSat", "walletOpenMethod", "wallet-unisat"));
    } else if (connectorId === "wallet-metamask" && request.intent === "transaction_intent") {
      const button = Object.assign(actionButton("Continue", "walletReview", requestId), {disabled:true});
      actions.append(button);
      const headers = shellHeaders(), homeToken = headers["x-elastos-home-token"];
      const current = () => card.isConnected && card.dataset.walletRequestId === requestId && homeToken && homeToken === shellHeaders()["x-elastos-home-token"];
      fetchJson(`/api/apps/wallet/wallet/approvals/${encodeURIComponent(requestId)}/review`, { headers, cache: "no-store" })
        .then(({request_id, requesting_app, transaction:t, payload_hash:payloadHash, expires_at}) => {
          if (!current() || request_id !== requestId || !/^0x[0-9a-f]{64}$/.test(payloadHash) || expires_at*1000 <= Date.now()) throw Error();
          const review = textNode("div", "", "wallet-transaction");
          elastosSheet.fill(review, ["App ", { name: requesting_app }, metamaskPayment(t, payloadHash)]);
          main.append(review);
          button.disabled = false;
          button.onclick = () => current() && window.top.postMessage({type:"home:review-transaction",homeToken,requestId,payloadHash},readHomeOrigin());
        }).catch(() => { entry.stale = true; if (current()) main.append(textNode("small", "Review unavailable. Refresh Wallet or reject this request.")); });
    } else if (connectorId === "wallet-metamask") {
      actions.append(actionButton("Open MetaMask", "walletOpenMethod", connectorId));
    }
    const reject = actionButton(approvedTransaction ? "Dismiss" : danger ? "Don’t sign" : "Reject", "walletRequestReject", requestId, !danger);
    if (approvedTransaction) reject.dataset.walletApprovedTransaction = "true";
    actions.append(reject);
    card.append(actions);
    return card;
  }

  function dangerNotice(request, site) {
    const requestId = readText(request.request_id);
    const notice = document.createElement("div");
    notice.className = "wallet-danger";
    const sign = textNode("span", "!", "wallet-danger-sign");
    sign.setAttribute?.("aria-hidden", "true");
    const asker = textNode("p", "", "wallet-danger-asker");
    elastosSheet.fill(asker, ["Asked by ", { name: site ? new URL(request.requesting_origin).host : requestingAppName(request) }]);
    const read = actionButton("Read all of it first", "walletReadAll", requestId, true);
    read.className = "wallet-danger-read";
    notice.append(sign, textNode("h2", "This could take your money"),
      textNode("p", `${site ? "A website" : "An app"} wants you to sign something Wallet cannot explain. If you did not expect this, say no.`),
      asker, actionButton("Don’t sign", "walletRequestReject", requestId), read);
    return notice;
  }

  function requestAccountAccessReview(review) {
    if (!review || typeof review !== "object" || readText(review.kind) !== "account_access") {
      return null;
    }
    const details = document.createElement("section");
    details.className = "wallet-request-review";
    details.append(textNode("h3", "Account access"));
    const fields = document.createElement("dl");
    const appendField = (label, value) => {
      const text = Array.isArray(value)
        ? value.join(", ")
        : typeof value === "number"
        ? String(value)
        : readText(value);
      if (!text) return;
      fields.append(textNode("dt", label), textNode("dd", text));
    };
    appendField("The site can see", "Your wallet address");
    appendField("Address", review.address);
    const chainName = value => { const name=chainLabel(value); return name===value ? "Other chain" : name; };
    appendField("Chain", chainName(review.requested_chain_namespace));
    if (Array.isArray(review.chain_namespaces))appendField("Allowed chains", review.chain_namespaces.map(chainName));
    if (Number.isSafeInteger(review.grant_expires_at))appendField("Access until", new Date(review.grant_expires_at * 1000).toLocaleDateString(undefined, {year:"numeric",month:"short",day:"numeric"}));
    details.append(fields);
    return details;
  }

  function requestSite(origin) {
    if (!origin) return null;
    const row = document.createElement("div");
    row.className = "wallet-request-site";
    const value = textNode("span", new URL(origin).host, "wallet-request-origin");
    value.dir = "auto";
    // Assignment remains compatible with the lightweight DOM used by unit tests.
    value.setAttribute?.("dir", "auto");
    row.append(value, textNode("span", " in Browser"));
    return row;
  }

  function requestsWithDecisions(requests) {
    if (!decisions.size) return requests;
    const merged = [...requests];
    for (const [id, decision] of decisions) {
      const known = { ...decision };
      delete known.localAcknowledgement;
      const index = merged.findIndex(request => readText(request.request_id) === id);
      if (index < 0) merged.push(known);
      else if (!merged[index].transaction_hash && !["completed", "rejected"].includes(merged[index].status)) merged[index] = known;
    }
    return merged;
  }

  function openPendingReview() {
    (requestsNode || requestsPanelNode)?.scrollIntoView({ behavior: "smooth", block: "nearest" });
  }

  // The answer is given, and the app that waits for it lies behind Wallet. Wallet
  // stays in front while somebody else waits, too.
  function leaveWhenAnswered(request) {
    const asker = readText(request?.capsule_id);
    if (asker && asker !== "wallet" && !visibleRequests.length) returnToAsker(asker);
  }

  async function onRequestClick(event) {
    const managedApprove = event.target && event.target.closest("[data-wallet-request-managed-approve]");
    if (managedApprove) {
      await approveManagedRequest(managedApprove);
      return;
    }
    const readAll = event.target && event.target.closest("[data-wallet-read-all]");
    if (readAll) {
      const text = readAll.closest(".wallet-request")?.querySelector(".wallet-request-review");
      text?.scrollIntoView({ block: "start" });
      text?.focus({ preventScroll: true });
      return;
    }
    const reject = event.target && event.target.closest("[data-wallet-request-reject]");
    if (reject) {
      await rejectRequest(reject);
      return;
    }
    const openMethod = event.target && event.target.closest("[data-wallet-open-method]");
    if (openMethod) {
      event.stopPropagation();
      openApprovalMethod(readText(openMethod.dataset.walletOpenMethod));
    }
  }

  async function approveManagedRequest(button) {
    const requestId = readText(button.dataset.walletRequestManagedApprove);
    if (!requestId) {
      return;
    }
    const accountAccess = readText(button.dataset.walletRequestIntent) === "browser_account_access";
    setBusy(button, true);
    showStatus(
      accountAccess
        ? "Confirm with your passkey to allow account access."
        : "Confirm with your passkey to sign.",
      "muted",
    );
    let asked = false;
    try {
      const intent = { request_id: requestId, reason: "Approved in Wallet",
        review_hash: readText(button.dataset.walletRequestReviewHash) };
      const stepUpToken = await requestPasskeyStepUp("wallet.approve", intent);
      asked = true;
      await fetchJson(`/api/apps/wallet/wallet/managed-approvals/${encodeURIComponent(requestId)}/approve`, {
        method: "POST",
        headers: shellHeaders({ "content-type": "application/json" }),
        body: JSON.stringify({ reason: intent.reason, review_hash: intent.review_hash, step_up_token: stepUpToken }),
      });
      const done = accountAccess ? "Account access allowed." : "Request signed.";
      showStatus(done, "success");
      // The answered request leaves, so the refresh shows the waiting ones.
      const request = visibleRequests.find(r => readText(r.request_id) === requestId);
      if (request) decisions.set(requestId, { ...request, status: "completed" });
      renderRequests(visibleRequests.filter(r => readText(r.request_id) !== requestId));
      clearRequestSelection();
      notifyHomeSummaryChanged();
      try {
        await refreshWalletState();
      } catch (_) {
        showStatus(`${done} Wallet could not refresh other requests.`, "error");
        return;
      }
      leaveWhenAnswered(request);
    } catch (error) {
      if (asked && !homeAnswered(error)) {
        showMayHaveLeft("No answer from Home", accountAccess
          ? "Access may have been allowed. Check Activity before you start a new request."
          : "This request may have been signed. Check Activity before you start a new one.");
        return;
      }
      showStatus(String(error.message || error), "error");
    } finally {
      setBusy(button, false);
    }
  }

  async function rejectRequest(button) {
    const requestId = readText(button.dataset.walletRequestReject);
    if (!requestId) {
      return;
    }
    const request = visibleRequests.find(r => readText(r.request_id) === requestId);
    setBusy(button, true);
    showStatus(button.dataset.walletApprovedTransaction === "true" ? "Dismissing request." : "Rejecting request.", "muted");
    try {
      const result = await fetchJson(`/api/apps/wallet/wallet/approvals/${encodeURIComponent(requestId)}/reject`, {
        method: "POST",
        headers: shellHeaders({ "content-type": "application/json" }),
        body: JSON.stringify({ reason: button.dataset.walletApprovedTransaction === "true" ? "Dismissed in Wallet" : "Rejected in Wallet" }),
      });
      const message = result?.receipt_status === "dismissed"
        ? "Request dismissed. This does not cancel the transaction in your wallet. Check your wallet before making a new request."
        : "Request rejected.";
      if (request) {
        acknowledgement = { ...request, request_id: requestId, status:"rejected",
          localDecisionKind:result?.receipt_status === "dismissed" ? "dismissed" : "rejected", localAcknowledgement:message };
        decisions.set(requestId, acknowledgement);
        focusAcknowledgement = true;
        renderRequests(visibleRequests.filter(r => readText(r.request_id) !== requestId));
      }
      clearRequestSelection();
      notifyHomeSummaryChanged();
      try {
        await refreshWalletState();
      } catch (_) {
        showStatus("Wallet could not refresh other requests.", "error");
        return;
      }
      showStatus(acknowledgement ? "" : message, "success");
      // What a dismissed request may still do in another wallet is read here.
      if (isManagedRequest(request || {})) leaveWhenAnswered(request);
    } catch (error) {
      showStatus(String(error.message || error), "error");
    } finally {
      setBusy(button, false);
    }
  }

  return {
    onRequestClick,
    openPendingReview,
    requestsWithDecisions,
    pendingWalletRequests: requests => pendingRequests(requestsWithDecisions(requests)),
    renderRequests,
  };
}
