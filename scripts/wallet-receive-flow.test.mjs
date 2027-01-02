import assert from "node:assert/strict";
import test from "node:test";

import { createWalletReceiveFlow } from "../capsules/wallet/browser/wallet-receive-flow.js";

test("Receive uses the address labels from Wallet, including both ways to get one", () => {
  const shown = [];
  const open = (accounts) => createWalletReceiveFlow({
    buildViewAccounts: () => accounts,
    selectedOrDefaultAccount: () => null,
    openInfoModal: (_, words) => shown.push(words),
    flowRow: (name) => name,
    openFlowModal: (_, words, rows) => shown.push(words, rows),
  }).openReceiveFlow();
  open([]);
  open([{ name: "Savings" }, { name: "Travel" }]);
  assert.deepEqual(shown, [
    `To receive funds, select ${say("wallet.create_address")} or ${say("wallet.connect_a_wallet")}.`,
    "Choose an address", ["Savings", "Travel"],
  ]);
});

test("the empty address list names the same two controls in each language", (t) => {
  const before = elastosWords.language();
  t.after(() => elastosWords.set(before));
  for (const language of ["en", "de"]) {
    elastosWords.set(language);
    for (const key of ["wallet.this_home_account_has_no_wallet_yet_select", "wallet.create_an_account_before_receiving_funds"]) {
      for (const button of ["wallet.create_address", "wallet.connect_a_wallet"]) {
        assert.ok(say(key).includes(say(button)), say(key));
      }
    }
  }
});

function page() {
  const boxes = [];
  const infos = [];
  const addresses = [];
  const copied = [];
  let calls = 0;
  let fail = true;
  let open = true;
  const saved = globalThis.document;
  globalThis.document = {
    createElement(tag) {
      const node = {
        tag,
        className: "",
        style: {},
        innerHTML: "",
        children: [],
        append(...nodes) { this.children.push(...nodes); },
        // What stands where the picture should be.
        replaceChildren(...nodes) {
          this.children = nodes;
          infos.push({ message: nodes[0].text });
        },
      };
      if (tag === "div") boxes.push(node);
      return node;
    },
  };
  const account = {
    address: "0x1234",
    group_key: "savings",
    name: "Savings",
    network: "This Home",
    proof_type: "managed_evm",
    chain_namespace: "eip155:20",
  };
  const flow = createWalletReceiveFlow({
    // Home says that the address is still in Wallet.
    askForAddress: async () => account,
    buildViewAccounts: () => [account],
    closeModal() {},
    currentSheet: () => ({ live: () => open }),
    copyButton: (address) => ({ address, style: {}, replaceWith(next) { copied.push(next.address); } }),
    fetchJson: async () => {
      calls += 1;
      if (fail === true) throw new Error("Home did not answer.");
      return { svg: fail === "empty" ? "" : "<svg></svg>" };
    },
    flowRow: () => ({}),
    modalButton: () => ({}),
    openFlowModal(_title, _name, [picture, address]) {
      picture.parentNode = { previousElementSibling: { lastChild: {} } };
      addresses.push(address);
    },
    openInfoModal: () => assert.fail("the address stays on the screen"),
    selectedOrDefaultAccount: () => account,
    shellHeaders: (headers) => headers,
    textNode: (tag, text) => ({ tag, text, style: {} }),
  });
  return {
    flow,
    infos,
    addresses,
    copied,
    boxes,
    calls: () => calls,
    succeed() { fail = false; },
    answerEmpty() { fail = "empty"; },
    close() { open = false; },
    restore() { globalThis.document = saved; },
  };
}

test("a failed Receive QR is asked again, and the sheet with the address says why", async () => {
  const view = page();
  try {
    await view.flow.renderReceiveAddress({
      address: "0x1234",
      name: "Savings",
      network: "This Home",
      proof_type: "managed_evm",
      chain_namespace: "eip155:20",
    });
    assert.equal(view.calls(), 1);
    assert.equal(view.infos.length, 1, "a failed QR says why");
    // Only the picture is missing.
    assert.deepEqual([view.addresses[0].textContent, view.addresses[0].style.visibility, view.copied], ["0x1234", "", ["0x1234"]]);
    view.succeed();
    await view.flow.renderReceiveAddress({
      address: "0x1234",
      name: "Savings",
      network: "This Home",
      proof_type: "managed_evm",
      chain_namespace: "eip155:20",
    });
    assert.equal(view.calls(), 2, "reopening Receive asks for the QR again");
    assert.equal(view.boxes.at(-1).innerHTML, "<svg></svg>");
  } finally {
    view.restore();
  }
});

const ACCOUNT = { address: "0x1234", name: "Savings", network: "This Home", proof_type: "managed_evm", chain_namespace: "eip155:20" };

test("a QR that fails after Receive was closed opens nothing", async () => {
  const view = page();
  try {
    const shown = view.flow.renderReceiveAddress(ACCOUNT);
    view.close();
    await shown;
    assert.deepEqual(view.infos, []);
  } finally {
    view.restore();
  }
});

test("an answer without a QR is a failure, not a wait", async () => {
  const view = page();
  try {
    view.answerEmpty();
    await view.flow.renderReceiveAddress(ACCOUNT);
    assert.equal(view.infos.length, 1);
    assert.equal(view.infos[0].message, "Home did not answer. Try again.");
  } finally {
    view.restore();
  }
});
