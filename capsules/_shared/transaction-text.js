// What a payment moves, in coins: Wallet's own review, Wallet's card for a
// MetaMask payment and Home's question before MetaMask opens say it alike.
import "./words.js";
const COINS = Object.freeze({ "eip155:20": "ELA", "eip155:8453": "ETH" });

export const coinOf = chain => COINS[chain];

/** The exact amount. An unknown chain has no coin name to show it in. */
export const coinAmount = (units, chain) => exactAmount(units, COINS[chain]);

export function exactAmount(units, coin, decimals = 18) {
  if (!coin) return say("shared.units_of_the_smallest_unit", { units });
  const digits = units.toString().padStart(decimals + 1, "0");
  const whole = digits.slice(0, digits.length - decimals);
  const part = digits.slice(digits.length - decimals).replace(/0+$/, "");
  return `${whole}${part ? `.${part}` : ""} ${coin}`;
}

/** Base charges a part for the main chain on top of units times price. */
export const feeName = chain => chain === "eip155:8453" ? say("shared.highest_fee_without_bases_extra_charge") : say("shared.highest_fee");

/** What stands after the app's name when MetaMask is asked to send. */
export function metamaskPayment(transaction, hash) {
  const { chain_id, from, to, value, nonce, gas_limit, gas_price, data } = transaction;
  const chain = `eip155:${chain_id}`;
  const units = BigInt(gas_limit), price = BigInt(gas_price);
  return ` ${say("shared.chain_chain_id_from_from_to_to_amount_coin", { chain_id, from, to, coinAmount: coinAmount(BigInt(value), chain), bigInt: BigInt(nonce), feeName: feeName(chain), coinAmount2: coinAmount(units * price, chain), units, price, data, hash })}`;
}
