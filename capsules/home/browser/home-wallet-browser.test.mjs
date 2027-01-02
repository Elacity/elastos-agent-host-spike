import assert from "node:assert/strict";
import test from "node:test";
import { readFile } from "node:fs/promises";
import {
  browserWallet,
  connectRetryWords,
  knownWalletAnswer,
} from "./home-wallet-browser.js";

test("MetaMask and UniSat are wallets of this browser; WalletConnect is not", () => {
  assert.equal(browserWallet("wallet-metamask"), true);
  assert.equal(browserWallet("wallet-unisat"), true);
  assert.equal(browserWallet("wallet-walletconnect"), false);
});

test("each ending of a wallet of this browser has its words", () => {
  const cases = [
    ["Home could not find a browser wallet in this browser.", /no such wallet/],
    ["UniSat was not found in this browser profile.", /no UniSat/],
    ["The selected browser wallet is not available.", /not there any more/],
    ["Wallet account changed before signing.", /another address now/],
    ["UniSat account changed before signing.", /another address now/],
    ["Switch UniSat to Bitcoin mainnet.", /Bitcoin/],
    ["Wallet did not switch to the Runtime-selected chain.", /address and chain/],
    ["Your wallet declined to connect.", /declined to connect/],
    ["Connection cancelled.", /You said no/],
  ];
  for (const [message, words] of cases) {
    assert.match(connectRetryWords(message), words, message);
  }
  assert.equal(knownWalletAnswer("The selected browser wallet is not available."), true);
  assert.equal(knownWalletAnswer("Wallet account changed before signing."), false);
  assert.equal(knownWalletAnswer("evm link provider failed: 500"), false);
  assert.match(connectRetryWords("evm link provider failed: 500"), /could not be connected/);
  assert.doesNotMatch(connectRetryWords("evm link provider failed: 500"), /500/);
});

test("Home's page that talks to these wallets holds no key of them", async () => {
  const files = [
    "home-wallet-browser.js",
    "home-wallet-connector-host.js",
  ];
  for (const name of files) {
    const source = await readFile(new URL(`./${name}`, import.meta.url), "utf8");
    assert.doesNotMatch(source, /private_key|privateKey|secret_key/, name);
  }
});
