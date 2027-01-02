import "./words.js";
import {
  HIDDEN_AMOUNT,
  accountDisplayBalance,
  assetColor,
  formatAmount,
  shortAddress,
  walletDisplay,
  accountDisplayName,
  isPasskeyManagedAccount,
} from "./wallet-format.js?v=wallet-20261225a";

const METHOD_ICON_SRC = Object.freeze({
  metamask: "./icons/metamask.png",
  btc: "./icons/unisat.png",
  wc: "./icons/walletconnect.png",
  ethereum: "./icons/ethereum.png",
  bitcoin: "./icons/bitcoin.png",
  passkey: "./icons/passkey.png",
});

export function createWalletRender({ statusNode }) {
  let statusClearTimer = 0;

  /** `told`: a sheet in front of the person says the same. */
  function showStatus(message, tone = "muted", { safe = false, told = false } = {}) {
    if (!statusNode) {
      return;
    }
    if (statusClearTimer) {
      window.clearTimeout(statusClearTimer);
      statusClearTimer = 0;
    }
    const raw = typeof message === "string" ? message.trim() : String(message ?? "").trim();
    if (!raw) {
      statusNode.hidden = true;
      statusNode.textContent = "";
      delete statusNode.dataset.tone;
      return;
    }
    const text = safe ? raw : publicWalletText(raw);
    statusNode.hidden = text.length === 0;
    statusNode.textContent = text;
    statusNode.dataset.tone = tone || "muted";
    statusNode.classList?.toggle("is-away", !told && placeIsOutOfSight());
    if (!text) {
      return;
    }
    const dismissMs = tone === "error" ? 8000 : tone === "success" ? 3200 : 4000;
    statusClearTimer = window.setTimeout(() => {
      if (statusNode.textContent === text) {
        statusNode.hidden = true;
        statusNode.textContent = "";
        delete statusNode.dataset.tone;
      }
      statusClearTimer = 0;
    }, dismissMs);
  }

  // The line's own place is at the top of the page. A person who has scrolled
  // down, or reads a sheet that covers it, gets the sentence where they are.
  function placeIsOutOfSight() {
    const place = statusNode.parentElement?.getBoundingClientRect?.();
    return Boolean(place) && (place.top < 0 || place.bottom > window.innerHeight
      || Boolean(document.querySelector("#wallet-modal-backdrop:not([hidden]), #wallet-drawer-backdrop:not([hidden])")));
  }

  return {
    showStatus,
    setBusy,
  };
}

// Words of a helper, a chain source or a program. Wallet's own words have none.
const NOT_FOR_PEOPLE = /\b(schema|projection|provider|adapter|capability|affordance|runtime-owned|launch token|hostcall|request failed|failed to fetch|unauthorized|forbidden|[45]\d\d|upstream|bad gateway|https?|json.?rpc|stack trace|internal error)\b|engine_[a-z_]+/i;

/** What Home answers to a payment that it refuses, word for word. */
export const SAFE_RUNTIME_WALLET_HTTP_ERRORS = new Set([
  say("wallet.not_enough_funds_to_cover_this_amount_and_its"),
  say("wallet.home_could_not_work_out_the_fee_try_a_smaller"),
  say("wallet.a_pending_transaction_is_already_in_progress"),
  say("wallet.wallet_send_currently_supports_evm_accounts"),
  say("wallet.enter_a_valid_destination_address"),
  say("wallet.amount_is_too_large"),
  say("wallet.amount_supports_at_most_18_decimal_places"),
  say("wallet.enter_a_valid_amount_greater_than_zero"),
  say("wallet.selected_wallet_address_is_not_linked_on_this"),
  say("wallet.this_address_requires_passkey_signing_on_this"),
  say("wallet.home_cannot_reach_the_chain_right_now_try"),
  say("wallet.wallet_action_could_not_be_completed"),
]);

export function publicWalletText(value, fallback = say("wallet.wallet_action_could_not_be_completed")) {
  const input = String(value || "").trim();
  const httpMatch = input.match(/^request failed:\s*\d{3}(?:\s+([\s\S]*))?$/i);
  const raw = httpMatch ? String(httpMatch[1] || "").trim() : input;
  if (!raw) {
    return fallback;
  }
  if (SAFE_RUNTIME_WALLET_HTTP_ERRORS.has(raw)) {
    return say.again(raw);
  }
  if (/\b(?:out ?of ?funds|insufficient funds|insufficient balance|exceeds balance)\b/i.test(raw)) {
    return say("wallet.not_enough_funds_to_cover_this_amount_and_its");
  }
  if (/\bamount is too large\b/i.test(raw)) {
    return say("wallet.amount_is_too_large");
  }
  if (/\b(?:amount must be greater than zero|amount must be a positive decimal|invalid decimal|invalid native amount|too many decimal|amount supports at most)\b/i.test(raw)) {
    return say("wallet.enter_a_valid_amount_greater_than_zero");
  }
  if (/\b(?:address must start with 0x|20-byte EVM address)\b/i.test(raw)) {
    return say("wallet.enter_a_valid_destination_address");
  }
  if (/\b(?:gas required exceeds allowance|transaction underpriced|replacement transaction underpriced|max fee per gas less than block base fee)\b/i.test(raw)) {
    return say("wallet.home_could_not_work_out_the_fee_try_a_smaller");
  }
  if (/\b(?:nonce too low|replacement underpriced|already known)\b/i.test(raw)) {
    return say("wallet.a_pending_transaction_is_already_in_progress");
  }
  if (/\bpasskey verification timed out\b/i.test(raw)) {
    return say("wallet.passkey_verification_timed_out");
  }
  // What Home did before the cancelled passkey stays, when the sentence begins with it.
  if (/\b(?:user rejected|user denied|notallowederror)\b/i.test(raw) || /^[^.]*\bpasskey\b[^.]*\b(?:cancelled|canceled)\b/i.test(raw)) {
    return say("wallet.passkey_confirmation_was_cancelled");
  }
  // After a status only the sentences above are for the person.
  return httpMatch || NOT_FOR_PEOPLE.test(raw) ? fallback : say.again(raw);
}

export function textNode(tag, text, className = "") {
  const node = document.createElement(tag);
  if (className) {
    node.className = className;
  }
  node.textContent = text;
  return node;
}

export function accountCard(account, displayedAccountId = "", { privacyMode, prices, displayCurrency }) {
  const card = document.createElement("article");
  card.className = "wallet-account";
  card.classList.toggle("is-selected", account.account_id === displayedAccountId);
  card.tabIndex = 0;
  card.dataset.walletAccountDetail = account.account_id;
  card.setAttribute("aria-label", `${accountDisplayName(account)}, ${shortAddress(account.address)}`);
  card.setAttribute("aria-description", say("wallet.enter_shows_more"));

  const top = document.createElement("div");
  top.className = "wallet-account-top";
  const identity = document.createElement("div");
  identity.className = "wallet-account-identity";
  const title = document.createElement("div");
  title.className = "wallet-card-title";
  const addressText = account.network
    ? `${shortAddress(account.address)} (${account.network})`
    : shortAddress(account.address);
  const accountLabel = textNode("strong", accountDisplayName(account), "wallet-card-name");
  accountLabel.dir = "auto";
  title.append(
    accountLabel,
    textNode("span", addressText, "wallet-card-address"),
  );
  const display = walletDisplay(account);
  if (!isPasskeyManagedAccount(account) && display.name !== accountDisplayName(account)) {
    const name = textNode("span", display.name, "wallet-display-name");
    name.dir = "auto";
    title.append(name);
  }
  const mark = isPasskeyManagedAccount(account)
    ? methodMark(account.method, account.monogram, false, account.chain_namespace)
    : walletDisplayMark(display.mark);
  identity.append(
    mark,
    title,
  );

  const balance = document.createElement("div");
  balance.className = "wallet-card-balance";
  balance.textContent = privacyMode ? HIDDEN_AMOUNT : accountDisplayBalance(account, prices, displayCurrency);

  const more = document.createElement("button");
  more.className = "wallet-more-button";
  more.type = "button";
  more.textContent = "⋯";
  more.dataset.walletAccountMenu = account.account_id;
  more.setAttribute("aria-label", say("wallet.address_actions_for_account_display_name", { accountDisplayName: accountDisplayName(account) }));

  top.append(identity, balance, more);

  const assets = account.assets.slice(0, 3);
  if (assets.length === 0) {
    card.append(top);
    return card;
  }
  const meta = document.createElement("div");
  meta.className = "wallet-account-meta";
  for (const asset of assets) {
    meta.append(assetChip(asset, privacyMode));
  }
  card.append(top, meta);
  return card;
}

/// Give `node` the content of `next` and keep the elements both have: a button
/// that leaves the page under a finger gets no click.
export function updateInPlace(node, next) {
  if (node.isEqualNode(next)) {
    return;
  }
  for (const { name } of [...node.attributes]) {
    if (!next.hasAttribute(name)) {
      node.removeAttribute(name);
    }
  }
  for (const { name, value } of next.attributes) {
    if (node.getAttribute(name) !== value) {
      node.setAttribute(name, value);
    }
  }
  const wanted = [...next.childNodes];
  for (const extra of [...node.childNodes].slice(wanted.length)) {
    extra.remove();
  }
  wanted.forEach((child, index) => {
    const current = node.childNodes[index];
    if (!current) {
      node.append(child);
    } else if (current.nodeName !== child.nodeName) {
      current.replaceWith(child);
    } else if (child.nodeType === Node.ELEMENT_NODE) {
      updateInPlace(current, child);
    } else if (current.data !== child.data) {
      current.data = child.data;
    }
  });
}

/// Show exactly `next` in `parent`. What is already in place is not touched.
export function showChildren(parent, next) {
  const current = [...parent.children];
  if (current.length === next.length && current.every((node, index) => node === next[index])) {
    return;
  }
  const kept = current.filter((node) => next.includes(node));
  if (kept.length === 0) {
    parent.replaceChildren();
    parent.append(...next);
    return;
  }
  for (const node of current) {
    if (!kept.includes(node)) {
      node.remove();
    }
  }
  next.forEach((node, index) => {
    if (parent.children[index] !== node) {
      parent.insertBefore(node, parent.children[index] || null);
    }
  });
}

export function walletDisplayMark(key) {
  const mark = document.createElement("span");
  mark.className = "wallet-method-mark wallet-method-mark-icon";
  mark.setAttribute("aria-hidden", "true");
  const image = document.createElement("img");
  image.src = ({ wallet: "./icons/icon-64.png", metamask: "./icons/metamask.png", unisat: "./icons/unisat.png" })[key] || "./icons/icon-64.png";
  image.alt = "";
  image.width = 32;
  image.height = 32;
  mark.append(image);
  return mark;
}

export function emptyHero() {
  const empty = document.createElement("div");
  empty.className = "wallet-empty";
  empty.innerHTML = `
    <p class="wallet-state">${say("wallet.this_home_account_has_no_wallet_yet_select")}</p>
  `;
  return empty;
}

export function assetChip(asset, privacyMode = false) {
  const chip = document.createElement("span");
  chip.className = "wallet-chip";
  chip.append(assetGlyph(asset.symbol), document.createTextNode(`${privacyMode ? HIDDEN_AMOUNT : formatAmount(asset.amount)} ${asset.symbol}`));
  return chip;
}

export function assetGlyph(symbol) {
  const glyph = document.createElement("span");
  glyph.className = "wallet-asset-glyph";
  glyph.textContent = symbol === "BTC" ? "₿" : symbol.slice(0, 1);
  glyph.style.color = assetColor(symbol);
  return glyph;
}

export function methodMarkIconSrc(method, chainNamespace = "") {
  if (method === "metamask") {
    return METHOD_ICON_SRC.metamask;
  }
  if (method === "btc") {
    return METHOD_ICON_SRC.btc;
  }
  if (method === "wc") {
    return METHOD_ICON_SRC.wc;
  }
  if (method === "passkey") {
    const namespace = String(chainNamespace || "");
    if (namespace.startsWith("eip155:")) {
      return METHOD_ICON_SRC.ethereum;
    }
    if (namespace.startsWith("bip122:")) {
      return METHOD_ICON_SRC.bitcoin;
    }
    return METHOD_ICON_SRC.passkey;
  }
  return "";
}

export function methodMark(method, monogram, large = false, chainNamespace = "") {
  const mark = document.createElement("span");
  const iconSrc = methodMarkIconSrc(method, chainNamespace);
  const markKind = iconSrc
    ? method === "passkey" && String(chainNamespace).startsWith("bip122:")
      ? "bitcoin"
      : method === "passkey" && String(chainNamespace).startsWith("eip155:")
        ? "ethereum"
        : method
    : method;
  mark.className = [
    "wallet-method-mark",
    `wallet-method-${markKind}`,
    large ? "wallet-method-mark-large" : "",
    iconSrc ? "wallet-method-mark-icon" : "",
  ].filter(Boolean).join(" ");
  mark.setAttribute("aria-hidden", "true");
  if (iconSrc) {
    const img = document.createElement("img");
    img.src = iconSrc;
    img.alt = "";
    img.draggable = false;
    mark.append(img);
  } else {
    mark.textContent = monogram || "?";
  }
  return mark;
}

export const COPY_ICON_SVG =
  '<svg viewBox="0 0 16 16" width="14" height="14" aria-hidden="true"><rect x="5.5" y="5.5" width="8" height="8" rx="1.5" fill="none" stroke="currentColor" stroke-width="1.4"/><path d="M3.5 10.5V3.5A1 1 0 0 1 4.5 2.5h7" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/></svg>';

export const CHECK_ICON_SVG =
  '<svg viewBox="0 0 16 16" width="14" height="14" aria-hidden="true"><path d="M3.25 8.25l3 3 6.5-6.5" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/></svg>';

export function copyButton(value) {
  const button = document.createElement("button");
  button.className = "wallet-copy-button";
  button.type = "button";
  button.textContent = shortAddress(value);
  button.dataset.walletCopyAddress = value;
  return button;
}

export function copyIconButton(address, ariaLabel = say("wallet.copy_address")) {
  const copy = document.createElement("button");
  copy.className = "wallet-copy-icon";
  copy.type = "button";
  copy.setAttribute("aria-label", ariaLabel);
  copy.title = say("wallet.copy_address");
  copy.dataset.walletCopyAddress = address;
  copy.innerHTML = COPY_ICON_SVG;
  return copy;
}

export function pulseCopied(button) {
  button.classList.add("is-copied");
  if (button.classList.contains("wallet-copy-icon")) {
    const previousLabel = button.getAttribute("aria-label") || say("wallet.copy_address");
    const previousTitle = button.title || say("wallet.copy_address");
    const previousHtml = button.innerHTML;
    button.innerHTML = CHECK_ICON_SVG;
    button.setAttribute("aria-label", say("wallet.copied"));
    button.title = say("wallet.copied");
    window.setTimeout(() => {
      button.classList.remove("is-copied");
      button.innerHTML = previousHtml || COPY_ICON_SVG;
      button.setAttribute("aria-label", previousLabel);
      button.title = previousTitle;
    }, 1200);
    return;
  }
  const previous = button.textContent;
  button.textContent = say("wallet.copied");
  window.setTimeout(() => {
    button.textContent = previous;
    button.classList.remove("is-copied");
  }, 1200);
}

export function actionButton(label, dataKey, dataValue, secondary = false) {
  const button = document.createElement("button");
  button.className = secondary ? "wallet-button wallet-button-secondary" : "wallet-button";
  button.type = "button";
  button.textContent = label;
  button.dataset[dataKey] = dataValue;
  return button;
}

export function setBusy(button, busy) {
  if (button) {
    button.disabled = Boolean(busy);
  }
}
