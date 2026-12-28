export const MANAGED_CHAIN_NAMESPACES = Object.freeze([
  "eip155:20",
  "eip155:8453",
  "bip122:000000000019d6689c085ae165831e93",
]);

export const DEFAULT_ACCOUNT_NAMES = Object.freeze({
  "eip155:20": "ELA Wallet",
  "eip155:8453": "Spending",
  "bip122:000000000019d6689c085ae165831e93": "Savings",
});

export const BALANCE_NETWORKS = Object.freeze({
  "eip155:20": { network: "esc-mainnet", symbol: "ELA", decimals: 18 },
  "eip155:8453": { network: "base-mainnet", symbol: "ETH", decimals: 18 },
  "bip122:000000000019d6689c085ae165831e93": { network: "btc-mainnet", symbol: "BTC", decimals: 8 },
});

export const CHAIN_LABELS = Object.freeze({
  "eip155:1": "Ethereum",
  "eip155:20": "Elastos Smart Chain",
  "eip155:8453": "Base",
  "bip122:000000000019d6689c085ae165831e93": "Bitcoin",
});

export const METHOD_LABELS = Object.freeze({
  passkey: "Passkey",
  metamask: "MetaMask",
  btc: "Bitcoin",
  wc: "WalletConnect",
});

export const METHOD_MONOGRAMS = Object.freeze({
  passkey: "P",
  metamask: "M",
  btc: "₿",
  wc: "W",
});

/** What stands in the place of an amount while balances are hidden. */
export const HIDDEN_AMOUNT = "••••••";

export function readText(value) {
  return typeof value === "string" ? value.trim() : "";
}

export function accountName(account, index) {
  const label = cleanAccountLabel(account.label);
  if (label) {
    return label;
  }
  if (!isPasskeyManagedAccount(account)) return "Your wallet";
  if (account.chain_namespace === "eip155:8453") {
    return "Spending";
  }
  if (account.chain_namespace === "eip155:20") {
    return "ELA Wallet";
  }
  if (account.chain_namespace === "bip122:000000000019d6689c085ae165831e93") {
    return "Savings";
  }
  return `${chainLabel(account.chain_namespace)} Account`;
}

/**
 * One name for an address of several chains: an earlier Home gave each its own.
 * A name that the person gave counts first.
 */
export function groupName(records, index) {
  const given = ({ label }) => cleanAccountLabel(label) && !Object.values(DEFAULT_ACCOUNT_NAMES).includes(cleanAccountLabel(label));
  const place = ({ chain_namespace: chain }) => (MANAGED_CHAIN_NAMESPACES.indexOf(chain) + MANAGED_CHAIN_NAMESPACES.length + 1) % (MANAGED_CHAIN_NAMESPACES.length + 1);
  const ordered = [...records].sort((a, b) => place(a) - place(b));
  return accountName(ordered.find(given) || ordered[0], index);
}

export function cleanAccountLabel(label) {
  const value = readText(label);
  if (!value || value === "External account") {
    return "";
  }
  const oldManagedPrefix = `${"Pass"}key approval (`;
  if (value.startsWith(oldManagedPrefix) && value.endsWith(")")) {
    return value.slice(oldManagedPrefix.length, -1);
  }
  if (value === "Elastos Smart Chain" || value === "Base" || value === "Bitcoin") {
    return "";
  }
  return value;
}

export function methodForAccount(account) {
  const connectorId = readText(account.connector_id);
  if (connectorId === "wallet-metamask") {
    return "metamask";
  }
  if (connectorId === "wallet-unisat") {
    return "btc";
  }
  if (connectorId === "wallet-walletconnect") {
    return "wc";
  }
  if (!connectorId && account.proof_type === "siwe") {
    return "metamask";
  }
  if (account.proof_type === "managed_btc_p2wpkh" || account.proof_type === "managed_evm") {
    return "passkey";
  }
  return "unknown";
}

export function namesForMethod(accounts, method) {
  return accounts.filter((account) => account.method === method).map((account) => account.name);
}

export function chainLabel(namespace) {
  return CHAIN_LABELS[namespace] || namespace || "Unknown chain";
}

export function isEvmChainNamespace(namespace) {
  const value = readText(namespace);
  return value === "eip155" || value.startsWith("eip155:");
}

/** Whether the address is also this person's on the other EVM chains. A contract wallet is not. */
export function servesAllEvmChains(account) {
  return isEvmChainNamespace(account.chain_namespace) && ["managed_evm", "siwe"].includes(account.proof_type);
}

/** Said wherever Wallet offers an EVM address for coins. */
export const EVM_COINS = "At this address Wallet shows only ELA on Elastos Smart Chain and ETH on Base. Other coins can arrive here, but Wallet cannot show or send them.";

export function accountDisplayBalance(account, prices, displayCurrency) {
  if (!account.balanceAvailable) {
    return "—";
  }
  const held = account.assets.length > 0;
  if (held && (!account.priceAvailable || !Number.isFinite(account.usd) || account.usd === 0)) {
    return coinAmounts(account.assets);
  }
  if (account.priceAvailable || Object.keys(prices).length > 0) {
    return formatMoney(account.usd, displayCurrency, prices);
  }
  return held ? coinAmounts(account.assets) : `0 ${account.symbol}`;
}

/** Said before an address is made and before coins are sent to it. */
export const BITCOIN_STAYS = "Home can receive and show Bitcoin. It cannot send it yet.";

/** Each coin with its own amount. Only amounts of one coin are added. */
export function coinAmounts(assets) {
  const coins = new Map();
  for (const { symbol, rawValue, decimals } of assets) {
    coins.set(symbol, { decimals, units: (coins.get(symbol)?.units || 0n) + rawValue });
  }
  const digits = new Intl.NumberFormat(undefined, { maximumFractionDigits: 6 });
  return [...coins].map(([symbol, { units, decimals }]) => {
    const step = 10n ** BigInt(decimals - 6);
    if (units > 0n && units < step) return `less than ${digits.format(0.000001)} ${symbol}`;
    // Give Intl the exact decimal string, even when the total exceeds Number precision.
    const amount = digits.format(`${units}e-${decimals}`);
    return `${units % step ? "about " : ""}${amount} ${symbol}`;
  }).join(" + ");
}

export function formatMoney(usd, currency, prices) {
  if (!Number.isFinite(usd)) {
    return "—";
  }
  if (currency === "ela") {
    const price = prices.ELA?.usd;
    return price ? `${formatAmount(usd / price, 4)} ELA` : "—";
  }
  if (currency === "btc") {
    const price = prices.BTC?.usd;
    return price ? `₿ ${formatAmount(usd / price, usd / price < 0.001 ? 6 : 4)}` : "—";
  }
  const dollars = new Intl.NumberFormat(undefined, {
    style: "currency",
    currency: "USD",
    maximumFractionDigits: usd > 1000 ? 0 : 2,
  });
  // A few coins are not nothing.
  return usd > 0 && usd < 0.01 ? `< ${dollars.format(0.01)}` : dollars.format(usd);
}

export function formatAmount(value, maxFractionDigits = 6) {
  if (!Number.isFinite(value)) {
    return "0";
  }
  const digits = new Intl.NumberFormat(undefined, {
    maximumFractionDigits: maxFractionDigits,
  });
  // A little is not nothing.
  const least = 10 ** -maxFractionDigits;
  return value > 0 && value < least ? `less than ${digits.format(least)}` : digits.format(value);
}

/** The decimal sign of this device: "," or, in most others, ".". */
function decimalSign(locale) {
  const parts = new Intl.NumberFormat(locale).formatToParts(0.5);
  return parts.find(({ type }) => type === "decimal")?.value === "," ? "," : ".";
}

/**
 * The amount as Home reads it, such as "0.5", or "" when it is not clear. The
 * device's own decimal sign always counts. The other one counts too, unless it
 * can part thousands, as in "1,234" on a device that writes one half as "0.5".
 */
export function typedAmount(text, locale) {
  const amount = readText(text);
  if (!/^(?=.*\d)\d*[.,]?\d*$/.test(amount)) return "";
  const other = decimalSign(locale) === "," ? "." : ",";
  if (amount.includes(other) && /^[1-9]\d{0,2}[.,]\d{3}$/.test(amount)) return "";
  return amount.replace(",", ".");
}

export function amountHint(locale) {
  return `Write the amount like 0${decimalSign(locale)}5.`;
}

export function delta24h(accounts, prices) {
  let nowTotal = 0;
  let prevTotal = 0;
  for (const account of accounts) {
    for (const asset of account.assets) {
      const price = prices[asset.symbol];
      if (!price || !asset.amount) {
        continue;
      }
      nowTotal += asset.amount * price.usd;
      prevTotal += (asset.amount * price.usd) / (1 + ((price.change24h || 0) / 100));
    }
  }
  return prevTotal === 0 ? 0 : ((nowTotal - prevTotal) / prevTotal) * 100;
}

export function shortAddress(value) {
  const address = readText(value);
  if (address.length <= 13) {
    return address || "account";
  }
  return `${address.slice(0, 6)}…${address.slice(-4)}`;
}

export function cardAddressDisplay(value, { privacy = false } = {}) {
  const address = readText(value);
  if (!address) {
    return "—";
  }
  if (address.startsWith("0x") && address.length >= 12) {
    return `${address.slice(0, 6)}  ····  ····  ${address.slice(-4)}`;
  }
  if (privacy && address.length > 10) {
    return `${address.slice(0, 4)}  ····  ${address.slice(-4)}`;
  }
  return shortAddress(address);
}

export function cardNetworkLabel(account) {
  const method = methodForAccount(account);
  const connector =
    method === "passkey"
      ? "Built-in"
      : method === "btc"
        ? "UniSat"
        : METHOD_LABELS[method] || "Wallet";
  const namespace = readText(account?.chain_namespace);
  let chain = "";
  if (servesAllEvmChains(account || {})) {
    chain = "EVM";
  } else if (namespace.startsWith("bip122:")) {
    chain = "BTC";
  } else if (namespace) {
    chain = account.network || chainLabel(namespace);
  }
  return chain ? `${connector} · ${chain}` : connector;
}

export function relativeTime(value) {
  const timestamp = Number(value || 0);
  if (!Number.isFinite(timestamp) || timestamp <= 0) {
    return "";
  }
  const diffSeconds = Math.round(timestamp - Date.now() / 1000);
  const absSeconds = Math.abs(diffSeconds);
  const suffix = diffSeconds < 0 ? "ago" : "";
  const prefix = diffSeconds >= 0 ? "in " : "";
  if (absSeconds < 60) {
    return diffSeconds < 0 ? "just now" : "in <1m";
  }
  const units = [
    [86400, "d"],
    [3600, "h"],
    [60, "m"],
  ];
  const [unitSeconds, unitLabel] = units.find(([seconds]) => absSeconds >= seconds) || units[2];
  const amount = Math.floor(absSeconds / unitSeconds);
  return `${prefix}${amount}${unitLabel}${suffix ? ` ${suffix}` : ""}`;
}

export function requestTiming(request) {
  const parts = [];
  const created = relativeTime(request?.created_at);
  const expires = relativeTime(request?.expires_at);
  if (created) {
    parts.push(`requested ${created}`);
  }
  if (expires && readText(request?.status) === "pending") {
    parts.push(`expires ${expires}`);
  }
  return parts.join(" · ");
}

export function requestTitle(request) {
  return ({
    auth_challenge: "Review sign-in request",
    capability_grant: "Review access request",
    credential: "Sign a credential",
    publish_envelope: "Review publishing request",
    transaction_intent: "Send transaction",
    browser_account_access: "Share your wallet address with this site",
    browser_personal_sign: "Sign a message",
    browser_typed_data_sign: "Sign typed data",
    bitcoin_bip322_proof: "Confirm this Bitcoin account is yours",
    protected_content_rights_signature: "Open paid content",
    revocation: "Review request",
  })[request.intent] || "Review request";
}

/** The site that Browser recorded for a request, whole, or "". */
export function requestOrigin({ capsule_id, requesting_origin: origin }) {
  if (readText(capsule_id) !== "browser" || typeof origin !== "string" || origin.length > 512
    || !/^https?:\/\/[!-~]+$/.test(origin) || /[\/?#@\\]/.test(origin.slice(origin.indexOf("//") + 2))) return "";
  try { return new URL(origin).origin === origin ? origin : ""; } catch (_) { return ""; }
}

export function requestingAppName(request) {
  const name = readText(request.requesting_app_name);
  return name && [...name].length <= 128 ? name : "Requesting app";
}

export function isPasskeyManagedAccount(account) {
  return account.proof_type === "managed_evm" || account.proof_type === "managed_btc_p2wpkh";
}

export function isManagedRequest(request) {
  return !request.connector_id && (request.proof_type === "managed_evm" || request.proof_type === "managed_btc_p2wpkh");
}

// A name that another wallet gave stands only in labels of its own.
export function accountDisplayName(account) {
  return isPasskeyManagedAccount(account) || cleanAccountLabel(account.label)
    ? account.name : walletDisplay(account).name;
}

export function walletDisplay(account) {
  const name = account?.wallet_display_name;
  const valid = typeof name === "string" && name.length > 0
    && [...name].length <= 40 && new TextEncoder().encode(name).length <= 160;
  return { name: valid ? name : "Your wallet", mark: valid && ["wallet", "metamask", "unisat"].includes(account.wallet_mark) ? account.wallet_mark : "wallet" };
}

export function isBitcoinProofRequest(request) {
  const connectorId = readText(request.connector_id);
  const proofType = readText(request.proof_type);
  return (connectorId === "wallet" || connectorId === "wallet-unisat")
    && request.intent === "bitcoin_bip322_proof"
    && (proofType === "bip322_simple" || proofType === "bitcoin_signed_message");
}

export function nextAccountName(chainNamespace, existingNames = []) {
  const baseName = DEFAULT_ACCOUNT_NAMES[chainNamespace] || `${chainLabel(chainNamespace)} Account`;
  const existing = new Set(existingNames);
  if (!existing.has(baseName)) {
    return baseName;
  }
  let index = 2;
  while (existing.has(`${baseName} ${index}`)) {
    index += 1;
  }
  return `${baseName} ${index}`;
}

export function defaultIntentForAccount(account) {
  return account.chain_namespace === "bip122:000000000019d6689c085ae165831e93"
    ? "bitcoin_bip322_proof"
    : "transaction_intent";
}

export function defaultIntentLabel(account) {
  return defaultIntentForAccount(account) === "bitcoin_bip322_proof"
    ? "Bitcoin signing"
    : "transactions";
}

export function parseBalanceValue(raw) {
  if (typeof raw === "string" && raw.startsWith("0x")) {
    return BigInt(raw);
  }
  if (typeof raw === "string" && /^[0-9]+$/.test(raw)) {
    return BigInt(raw);
  }
  if (typeof raw === "number" && Number.isFinite(raw)) {
    return BigInt(Math.trunc(raw));
  }
  throw new Error("balance response is missing");
}

export function unitsToNumber(value, decimals) {
  const whole = value / (10n ** BigInt(decimals));
  const fraction = value % (10n ** BigInt(decimals));
  const raw = fraction.toString().padStart(decimals, "0").replace(/0+$/, "");
  return Number(raw ? `${whole}.${raw}` : whole.toString());
}

export function validateAddress(address, namespace) {
  if (namespace.startsWith("eip155:")) {
    return /^0x[a-fA-F0-9]{40}$/.test(address);
  }
  if (namespace.startsWith("bip122:")) {
    return /^(bc1|[13])[a-zA-HJ-NP-Z0-9]{20,90}$/.test(address);
  }
  return address.length > 3;
}

export function assetColor(symbol) {
  if (symbol === "BTC") return "var(--btc)";
  if (symbol === "ETH") return "var(--eth)";
  if (symbol === "ELA") return "var(--ela)";
  if (symbol === "USDC") return "var(--usdc)";
  return "var(--ink-soft)";
}

export function requestOutcomeName(request) {
  return ({
    auth_challenge: "sign-in request",
    capability_grant: "access request",
    credential: "credential signing request",
    publish_envelope: "publishing request",
    transaction_intent: "transaction request",
    browser_account_access: "address sharing request",
    browser_personal_sign: "message signing request",
    browser_typed_data_sign: "typed data signing request",
    bitcoin_bip322_proof: "Bitcoin account confirmation",
    protected_content_rights_signature: "paid content request",
  })[request.intent] || "request";
}
