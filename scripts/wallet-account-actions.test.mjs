import assert from "node:assert/strict";
import test from "node:test";
const {createWalletAccountActions} = await import(process.env.WALLET_ACTIONS_TEST_MODULE || new URL('../capsules/wallet/browser/wallet-account-actions.js', import.meta.url).href);

for (const [name, label, expected] of [
  ["Holiday wallet", "External account", "Holiday wallet"],
  ["Your wallet", "External account", "Your wallet"],
  [undefined, "Savings wallet", "Savings wallet"],
  [undefined, "External account", "Your wallet"],
]) {
  test(`default confirmation identifies the grouped address: ${expected} (${name})`, async () => {
    const first = { account_id: "esc", chain_namespace: "eip155:20", address: "0x1234", label,
      connector_id: "wallet-walletconnect" };
    const second = { ...first, account_id: "base", chain_namespace: "eip155:8453" };
    const view = { ...first, name, account_records: [first, second] };
    let rows, body, status, refreshed = 0;
    const actions = createWalletAccountActions({
      buildViewAccounts: () => [view], getSelectedAccountId: () => "esc",
      flowRow: (title, detail, action) => ({ title, detail, action }),
      openFlowModal: (_title, _detail, next) => { rows = next; },
      fetchJson: async (url, options) => { assert.equal(url, "/api/apps/wallet/wallet/default"); body = JSON.parse(options.body); },
      shellHeaders: headers => headers, closeModal() {},
      showStatus: (message, kind) => { status = { message, kind }; },
      refreshWalletState: async () => { refreshed++; },
    });
    await actions.onAccountClick({ target: { closest: () => ({ dataset: { walletAccountMenu: "esc" } }) }, stopPropagation() {} });
    await rows.find(row => row.title === "Use by default").action();
    await rows.find(row => row.title === "Base").action();
    assert.deepEqual(body, { account_id: "base", chain_namespace: "eip155:8453", intent: "transaction_intent" });
    assert.deepEqual(status, { message: `${expected} is now the default for transactions.`, kind: "success" });
    assert.equal(refreshed, 1);
  });
}

for (const namespace of ['eip155:20', 'eip155:8453']) {
  test(`grouped recovery key keeps a wallet and network label for ${namespace}`, async () => {
    const records = ['eip155:20', 'eip155:8453'].map((chain_namespace, index) => ({
      account_id: `built-${index}`, chain_namespace, address: '0x1234', proof_type: 'managed_evm',
    }));
    const view = {...records[0], name: 'Home address', account_records: records};
    let rows, details;
    const savedDocument = globalThis.document;
    globalThis.document = {createElement: () => ({})};
    try {
      const actions = createWalletAccountActions({
        buildViewAccounts: () => [view], getSelectedAccountId: () => '',
        flowRow: (title, detail, action) => ({title, detail, action}),
        flowStaticRow: (label, value) => ({label, value}), modalButton: () => ({}),
        openFlowModal: (title, _subtitle, nodes) => {if (title === 'Recovery key' && nodes.some(n => n.label)) details = nodes; else rows = nodes;},
        requestPasskeyStepUp: async () => 'fixture-approval',
        fetchJson: async () => ({account_id:'fixture', chain_namespace:namespace, address:'0x1234'}),
        shellHeaders: headers => headers,
      });
      await actions.onAccountClick({target:{closest:()=>({dataset:{walletAccountMenu:view.account_id}})}, stopPropagation(){}});
      await rows.find(row => row.title === 'Show recovery key').action();
      await rows.find(row => row.title === (namespace === 'eip155:20' ? 'Elastos Smart Chain' : 'Base')).action();
      assert.equal(details.find(row => row.label === 'Chain').value, namespace === 'eip155:20' ? 'Elastos Smart Chain' : 'Base');
      assert.equal(typeof details.find(row => row.label === 'Address')?.value, 'string', 'recovery has a wallet label instead of undefined');
      assert(details.find(row => row.label === 'Address').value.length > 0);
      assert.equal(details.filter(row => row.label).some(row => row.value === undefined || row.value === 'undefined'), false);
    } finally {globalThis.document = savedDocument;}
  });
}

test("Delete address isolates the outside account name", async () => {
  const account = {
    account_id: "acct",
    chain_namespace: "eip155:20",
    address: "0x1234",
    name: "invoice_\u202Efdp.exe",
    network: "This Home",
  };
  let opened;
  const savedDocument = globalThis.document;
  globalThis.document = {
    createElement(tag) {
      return {
        tag,
        className: "",
        style: {},
        textContent: "",
        children: [],
        attributes: new Map(),
        setAttribute(name, value) { this.attributes.set(name, String(value)); },
        append(...nodes) { this.children.push(...nodes); },
      };
    },
  };
  try {
    const actions = createWalletAccountActions({
      buildViewAccounts: () => [account],
      getSelectedAccountId: () => "acct",
      flowRow: (title, detail, action) => ({ title, detail, action }),
      openFlowModal: (title, _detail, nodes) => { opened = { title, nodes }; },
      modalButton: () => ({}),
      shellHeaders: (headers) => headers,
      closeModal() {},
    });
    await actions.onAccountClick({
      target: { closest: () => ({ dataset: { walletAccountMenu: "acct" } }) },
      stopPropagation() {},
    });
    await opened.nodes.find((row) => row.title === "Delete address").action();
    const warning = opened.nodes[0];
    const isolated = warning.children.find((child) => child.tag === "bdi");
    assert.equal(opened.title, "Delete address");
    assert.equal(isolated.textContent, "invoice_\uFFFDfdp.exe");
    assert.equal(isolated.attributes.get("dir"), "auto");
    assert.equal(isolated.style.unicodeBidi, "isolate");
    assert.equal(account.name.includes("\u202E"), true, "the stored name keeps its marks");
  } finally {
    globalThis.document = savedDocument;
  }
});

test("a new or imported address asks for a new Recovery Kit until the person closes it", async (t) => {
  const { createWalletCreateAccountFlow } = await import("../capsules/wallet/browser/wallet-create-account-flow.js");
  const previous = { document: globalThis.document, FormData: globalThis.FormData };
  t.after(() => Object.assign(globalThis, previous));
  const forms = [];
  globalThis.document = { createElement: () => {
    const form = { addEventListener: (_type, submit) => { form.submit = submit; } };
    forms.push(form);
    return form;
  } };
  globalThis.FormData = class { get(name) {
    return { label: "Savings", recovery_key: '{"schema":"elastos.wallet.recovery-key/v1"}' }[name];
  } };
  const open = [];
  let refused = false;
  const flow = createWalletCreateAccountFlow({
    MANAGED_CHAIN_NAMESPACES: ["eip155:20"], buildViewAccounts: () => [],
    closeModal: () => { open.length = 0; },
    openFlowModal: (title, detail, rows, actions) => { open.splice(0, 1, { title, detail, rows, actions }); },
    fetchJson: async () => { if (refused) throw new Error("Wallet is closed."); return {}; },
    flowRow: (_title, _detail, action) => action, modalButton: (label, action) => ({ label, action }),
    flowHost: () => ({ querySelector: () => null }), nextAccountName: () => "Savings", notifyHomeSummaryChanged() {},
    readText: (value) => String(value || "").trim(), refreshWalletState: async () => {},
    requestPasskeyStepUp: async () => "step-up", setBusy() {}, shellHeaders: (headers) => headers, showStatus() {},
  });
  const submit = async () => {
    forms.at(-1).submit({ preventDefault() {} });
    for (let i = 0; i < 20; i += 1) await new Promise((resolve) => setImmediate(resolve));
  };
  for (const [begin, holds] of [
    [() => { flow.openCreateAccountFlow(); open[0].rows[0](); }, "does not hold"],
    [() => flow.openImportRecoveryKeyFlow(), "may not hold"],
  ]) {
    begin();
    refused = true;
    await submit();
    assert.notEqual(open[0].title, "Save a new Recovery Kit", "nothing was made, so nothing is asked");
    refused = false;
    await submit();
    assert.equal(open[0]?.title, "Save a new Recovery Kit");
    assert.ok(open[0].detail.startsWith(`A Recovery Kit you saved before ${holds} this address.`), open[0].detail);
    assert.match(open[0].detail, /Open This Home and download the kit now\.$/);
    assert.deepEqual(open[0].actions.map(({ label }) => label), ["Done"]);
    open[0].actions[0].action();
    assert.equal(open.length, 0);
  }
});

function visibleButton() {
  return { disabled: false };
}

test("Save on a flipped address sheet ignores a second press while Home answers", async () => {
  const account = {
    account_id: "acct",
    chain_namespace: "eip155:20",
    address: "0x1234",
    name: "Savings",
    network: "This Home",
  };
  const hidden = { querySelector: () => null };
  const save = visibleButton();
  const host = {
    querySelector: (selector) => selector.includes("wallet-button-danger") ? null : save,
  };
  let opened;
  let puts = 0;
  let release;
  const held = new Promise((resolve) => { release = resolve; });
  const statuses = [];
  const savedDocument = globalThis.document;
  const savedFormData = globalThis.FormData;
  globalThis.document = {
    createElement(tag) {
      return {
        tag,
        className: "",
        name: "",
        value: "",
        children: [],
        append(...nodes) { this.children.push(...nodes); },
        addEventListener(_type, submit) { this.submit = submit; },
        focus() {},
        select() {},
      };
    },
    createTextNode: (text) => ({ text }),
  };
  globalThis.FormData = class {
    get() { return "Holiday"; }
  };
  try {
    const actions = createWalletAccountActions({
      buildViewAccounts: () => [account],
      getSelectedAccountId: () => "acct",
      flowRow: (title, detail, action) => ({ title, detail, action }),
      openFlowModal: (title, _detail, nodes, buttons) => { opened = { title, nodes, buttons }; },
      modalButton: (label, action) => ({ label, action }),
      modalNode: hidden,
      flowHost: () => host,
      currentSheet: () => ({ live: () => true }),
      fetchJson: async () => {
        puts += 1;
        await held;
        return {};
      },
      shellHeaders: (headers) => headers,
      closeModal() {},
      showStatus: (message, kind) => { statuses.push({ message, kind }); },
      refreshWalletState: async () => {},
    });
    await actions.onAccountClick({
      target: { closest: () => ({ dataset: { walletAccountMenu: "acct" } }) },
      stopPropagation() {},
    });
    await opened.nodes.find((row) => row.title === "Rename").action();
    const form = opened.nodes[0];
    form.submit({ preventDefault() {} });
    form.submit({ preventDefault() {} });
    await Promise.resolve();
    assert.equal(save.disabled, true, "Save is disabled on the visible sheet");
    release();
    for (let i = 0; i < 20; i += 1) await new Promise((resolve) => setImmediate(resolve));
    assert.equal(puts, 1, "a second Save does not send another rename");
  } finally {
    globalThis.document = savedDocument;
    globalThis.FormData = savedFormData;
  }
});

test("Delete on a flipped address sheet keeps the success after a second press", async () => {
  const account = {
    account_id: "acct",
    chain_namespace: "eip155:20",
    address: "0x1234",
    name: "Savings",
    network: "This Home",
  };
  const hidden = { querySelector: () => null };
  const remove = visibleButton();
  const host = {
    querySelector: (selector) => selector.includes("wallet-button-danger") ? remove : null,
  };
  let opened;
  let deletes = 0;
  let live = true;
  let release;
  const held = new Promise((resolve) => { release = resolve; });
  const statuses = [];
  const savedDocument = globalThis.document;
  globalThis.document = {
    createElement(tag) {
      return {
        tag,
        className: "",
        style: {},
        textContent: "",
        children: [],
        attributes: new Map(),
        setAttribute(name, value) { this.attributes.set(name, String(value)); },
        append(...nodes) { this.children.push(...nodes); },
      };
    },
  };
  try {
    const actions = createWalletAccountActions({
      buildViewAccounts: () => [account],
      getSelectedAccountId: () => "acct",
      flowRow: (title, detail, action) => ({ title, detail, action }),
      openFlowModal: (title, _detail, nodes, buttons) => { opened = { title, nodes, buttons }; },
      modalButton: (label, action) => ({ label, action }),
      modalNode: hidden,
      flowHost: () => host,
      currentSheet: () => ({ live: () => live }),
      requestPasskeyStepUp: async () => {
        await held;
        return "step-up";
      },
      fetchJson: async () => {
        deletes += 1;
        return {};
      },
      shellHeaders: (headers) => headers,
      closeModal() { live = false; },
      clearAccountSelection() {},
      notifyHomeSummaryChanged() {},
      showStatus: (message, kind) => { statuses.push({ message, kind }); },
      refreshWalletState: async () => {},
    });
    await actions.onAccountClick({
      target: { closest: () => ({ dataset: { walletAccountMenu: "acct" } }) },
      stopPropagation() {},
    });
    await opened.nodes.find((row) => row.title === "Delete address").action();
    const press = opened.buttons.find((button) => button.label === "Delete").action;
    const first = press();
    const second = press();
    await Promise.resolve();
    assert.equal(remove.disabled, true, "Delete is disabled on the visible sheet");
    release();
    await Promise.all([first, second]);
    assert.equal(deletes, 1, "a second Delete does not send another delete");
    assert.equal(statuses.at(-1).message, "Savings deleted.");
    assert.notEqual(statuses.at(-1).message, "Nothing was deleted.");
  } finally {
    globalThis.document = savedDocument;
  }
});
