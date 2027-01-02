import "./words.js";
import {
  BALANCE_NETWORKS,
  parseBalanceValue,
  readText,
  servesAllEvmChains,
  unitsToNumber,
} from "./wallet-format.js?v=wallet-20261225a";
import { WEB_ACCESS_REFUSED } from "./wallet-web-access.js?v=wallet-20261222a";

const REAL_ADDRESS_HIDDEN = "real_address_unavailable";

export function createWalletStateLoader({ fetchJson, shellHeaders }) {
  // Prices that nobody has allowed yet are a question on Wallet's own page
  // (wallet-web-access.js). Reading them asks nobody.
  async function loadPrices() {
    try {
      const payload = await fetchJson("/api/wallet/prices", { headers: shellHeaders() });
      return {
        stale: Boolean(payload.stale),
        prices: payload.prices || {},
        unavailable: Boolean(payload.unavailable),
      };
    } catch (_) {
      return { stale: true, prices: {}, unavailable: true };
    }
  }

  async function loadBalanceRows(accounts) {
    const balanceTargets = balanceTargetsForAccounts(accounts);
    if (balanceTargets.length === 0) {
      return [];
    }
    return Promise.all(balanceTargets.map(loadAccountBalance));
  }

  function balanceTargetsForAccounts(accounts) {
    const targets = new Map();
    for (const account of accounts) {
      const address = readText(account.address);
      if (!address) {
        continue;
      }
      const namespaces = servesAllEvmChains(account)
        ? Object.keys(BALANCE_NETWORKS).filter((namespace) => namespace.startsWith("eip155:"))
        : [account.chain_namespace];
      for (const namespace of namespaces) {
        if (!BALANCE_NETWORKS[namespace]) {
          continue;
        }
        const key = `${namespace}:${address.toLowerCase()}`;
        if (!targets.has(key)) {
          targets.set(key, { ...account, chain_namespace: namespace });
        }
      }
    }
    return [...targets.values()];
  }

  async function loadAccountBalance(account) {
    const config = BALANCE_NETWORKS[account.chain_namespace];
    if (!config) {
      return {
        account,
        symbol: "",
        decimals: 0,
        amount: 0,
        rawValue: 0n,
        available: false,
        note: say("wallet.home_cannot_look_up_balances_on_this_chain"),
      };
    }
    let refused = false;
    let hidden = false;
    try {
      const payload = await fetchJson("/api/provider/chain/balance", {
        method: "POST",
        headers: shellHeaders({ "content-type": "application/json" }),
        body: JSON.stringify({
          network: config.network,
          address: account.address,
        }),
      });
      if (payload.status !== "ok") {
        refused = payload.code === WEB_ACCESS_REFUSED;
        hidden = payload.code === REAL_ADDRESS_HIDDEN;
        throw new Error(readText(payload.message) || say.english("wallet.balance_unavailable"));
      }
      const data = payload.data || {};
      const rawValue = parseBalanceValue(data.balance_hex ?? data.balance_sats);
      return {
        account,
        balance_key: balanceKey(account.chain_namespace, account.address),
        symbol: config.symbol,
        decimals: config.decimals,
        amount: unitsToNumber(rawValue, config.decimals),
        rawValue,
        available: true,
        note: "",
      };
    } catch (error) {
      return {
        account,
        balance_key: balanceKey(account.chain_namespace, account.address),
        symbol: config.symbol,
        decimals: config.decimals,
        amount: 0,
        rawValue: 0n,
        available: false,
        refused,
        hidden,
        network: config.network,
        note: say.again(String(error.message || error)),
      };
    }
  }

  function balanceKey(namespace, address) {
    return `${readText(namespace)}:${readText(address).toLowerCase()}`;
  }

  return {
    loadBalanceRows,
    loadPrices,
  };
}
