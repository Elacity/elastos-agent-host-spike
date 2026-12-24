// A browser wallet of a test: one key, made anew each time, that signs what Home asks a wallet to sign. Its signatures are
// real, so an installed Home checks them as it checks any wallet's. It holds nothing and speaks to no chain.
import { randomBytes } from "node:crypto";

const P = 2n ** 256n - 2n ** 32n - 977n;
const N = 0xfffffffffffffffffffffffffffffffebaaedce6af48a03bbfd25e8cd0364141n;
const G = [0x79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798n,
  0x483ada7726a3c4655da4fbfc0e1108a8fd17b448a68554199c47d08ffb10d4b8n];
const mod = (value, by) => ((value % by) + by) % by;
const inverse = (value, by) => {
  let [a, b, x, y] = [mod(value, by), by, 1n, 0n];
  while (a) [a, b, x, y] = [b % a, a, y - (b / a) * x, x];
  return mod(y, by);
};
const add = (one, two) => {
  if (!one || !two) return one ?? two;
  if (one[0] === two[0] && one[1] !== two[1]) return null;
  const slope = one[0] === two[0]
    ? mod(3n * one[0] * one[0] * inverse(2n * one[1], P), P)
    : mod((two[1] - one[1]) * inverse(two[0] - one[0], P), P);
  const x = mod(slope * slope - one[0] - two[0], P);
  return [x, mod(slope * (one[0] - x) - one[1], P)];
};
const times = (point, number) => {
  let total = null;
  for (let left = number, base = point; left; left >>= 1n, base = add(base, base)) if (left & 1n) total = add(total, base);
  return total;
};
const bytes = (value) => Buffer.from(value.toString(16).padStart(64, "0"), "hex");
const number = (value) => BigInt(`0x${Buffer.from(value).toString("hex") || "0"}`);

// Keccak-256, as these wallets use it: like SHA-3, with another first byte of padding.
export function keccak256(input) {
  const word = (1n << 64n) - 1n;
  const turn = (value, by) => by ? ((value << by) | (value >> (64n - by))) & word : value;
  const state = new Array(25).fill(0n);
  const whole = Buffer.alloc((Math.floor(input.length / 136) + 1) * 136);
  Buffer.from(input).copy(whole);
  whole[input.length] ^= 1;
  whole[whole.length - 1] ^= 0x80;
  for (let at = 0; at < whole.length; at += 136) {
    for (let lane = 0; lane < 17; lane += 1) state[lane] ^= whole.readBigUInt64LE(at + lane * 8);
    let seed = 1;
    for (let round = 0; round < 24; round += 1) {
      const column = [0, 1, 2, 3, 4].map((x) => state[x] ^ state[x + 5] ^ state[x + 10] ^ state[x + 15] ^ state[x + 20]);
      for (let lane = 0; lane < 25; lane += 1) state[lane] ^= column[(lane + 4) % 5] ^ turn(column[(lane + 1) % 5], 1n);
      let [x, y, moved] = [1, 0, state[1]];
      for (let step = 1; step <= 24; step += 1) {
        [x, y] = [y, (2 * x + 3 * y) % 5];
        [moved, state[x + 5 * y]] = [state[x + 5 * y], turn(moved, BigInt((step * (step + 1) / 2) % 64))];
      }
      for (let row = 0; row < 25; row += 5) {
        const old = state.slice(row, row + 5);
        for (let lane = 0; lane < 5; lane += 1) state[row + lane] = old[lane] ^ (~old[(lane + 1) % 5] & word & old[(lane + 2) % 5]);
      }
      for (let bit = 0; bit <= 6; bit += 1) {
        if (seed & 1) state[0] ^= 1n << ((1n << BigInt(bit)) - 1n);
        seed = seed & 0x80 ? ((seed << 1) ^ 0x171) & 0xff : seed << 1;
      }
    }
  }
  const out = Buffer.alloc(32);
  for (let lane = 0; lane < 4; lane += 1) out.writeBigUInt64LE(state[lane], lane * 8);
  return out;
}

export function testWallet(secret = mod(number(randomBytes(32)), N - 1n) + 1n) {
  const point = times(G, secret);
  const address = `0x${keccak256(Buffer.concat(point.map(bytes))).subarray(12).toString("hex")}`;
  return {
    address,
    // What a wallet does when a page asks it for `personal_sign`: the message comes as hex.
    personalSign(hex) {
      const text = Buffer.from(hex.slice(2), "hex");
      const digest = number(keccak256(Buffer.concat([Buffer.from(`\x19Ethereum Signed Message:\n${text.length}`), text])));
      for (;;) {
        const once = mod(number(randomBytes(32)), N - 1n) + 1n;
        const [x, y] = times(G, once);
        const r = mod(x, N);
        let s = mod(inverse(once, N) * (digest + r * secret), N);
        if (!r || !s || x >= N) continue;
        const flip = s > N / 2n;
        if (flip) s = N - s;
        const side = Number(y & 1n) ^ Number(flip);
        return `0x${Buffer.concat([bytes(r), bytes(s), Buffer.from([27 + side])]).toString("hex")}`;
      }
    },
  };
}

// Puts this wallet into every page of the browser, under the name that Home knows it by.
export async function installTestWallet(context, wallet, chain = 20) {
  await context.exposeFunction("testWalletSigns", (hex) => wallet.personalSign(hex));
  await context.addInitScript(({ address, chainId }) => {
    const provider = {
      on() {}, removeListener() {},
      async request({ method, params }) {
        if (["eth_requestAccounts", "eth_accounts"].includes(method)) return [address];
        if (method === "eth_chainId") return chainId;
        if (method === "personal_sign") return window.testWalletSigns(params[0]);
        throw Object.assign(new Error(`this wallet does not know ${method}`), { code: 4200 });
      },
    };
    const announce = () => window.dispatchEvent(new CustomEvent("eip6963:announceProvider", { detail: Object.freeze({
      info: Object.freeze({ uuid: "7a1d2c5e-0000-4000-8000-000000000001", name: "MetaMask", rdns: "io.metamask",
        icon: "data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg'/>" }), provider }) }));
    window.addEventListener("eip6963:requestProvider", announce);
    announce();
  }, { address: wallet.address, chainId: `0x${chain.toString(16)}` });
}
