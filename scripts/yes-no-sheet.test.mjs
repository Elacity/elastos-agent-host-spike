// Every yes-or-no sheet uses the one shared helper. This test reads the page
// files, so a new sheet that does not use it fails here by name.
import assert from "node:assert/strict";
import { existsSync, readFileSync, readdirSync } from "node:fs";
import test from "node:test";
import "../capsules/_shared/yes-no-sheet.js";
import { createWalletFlows } from "../capsules/wallet/browser/wallet-flows.js";
import { createWalletAccountActions } from "../capsules/wallet/browser/wallet-account-actions.js";
import { createWalletCreateAccountFlow } from "../capsules/wallet/browser/wallet-create-account-flow.js";
import { createWalletSendFlow } from "../capsules/wallet/browser/wallet-send-flow.js";
import { createWalletRequests } from "../capsules/wallet/browser/wallet-requests.js";
import { createWalletRender } from "../capsules/wallet/browser/wallet-render.js";
import { spoken } from "./words.mjs";

const capsules = new URL("../capsules/", import.meta.url);
const former = new URL("./fixtures/former-pages/", import.meta.url);
const read = (path) => spoken(readFileSync(new URL(path, /^(inbox|chat-room|library|assistant|marketplace)\//.test(path) ? former : capsules), "utf8"));
const RLO = "‮";
const SPOOF = `invoice_${RLO}fdp.exe`;
const SHOWN = "invoice_�fdp.exe";

const pageFiles = [capsules, former].flatMap((root) => readdirSync(root, { recursive: true })).map(String).filter((path) =>
  /^[a-z-]+\/browser\/.*\.m?js$/.test(path) && !/\.test\.|\/vendor\/|\/yes-no-sheet\.js$|\/words\.js$|\/mgba\.js$/.test(path));

// What the page code of a sheet with an answer looks like.
const SHEET = /showModal\(|openFlowModal\(|data-dialog-confirm|modal-footer-actions|person-confirm|service-confirm-actions|wallet-request-actions|"entry-actions"|"Trust publisher"|home-cli-mint-approve|(?:open|allow)Button\.addEventListener|"confirm-delete"/;
const USES = /\belastosSheet\.|\bcurrentSheet\b/;
// Sheets that show no word from outside and start nothing Escape must end.
const NO_OUTSIDE_WORDS = new Map([
  ["assistant/browser/assistant.js", "asks about the person's own conversation"],
  ["chat-room/browser/friend-chat.js", "Home takes the direction marks out of the name of a file before Chat has it"],
  ["custody/browser/main.js", "Custody's own words before it leaves its tab; Escape and Stay change nothing"],
  ["home/browser/documents-open-refusal.js", "one OK button and Home's own words"],
  ["home/browser/home-clipboard-host.js", "Home's own words for each app"],
  ["home/browser/home-frame.js", "the app draws the whole document, question and all"],
  ["home/browser/home-shell-host.js", "the question before Lock Screen and Sign Out, in Home's own words"],
  ["home/browser/tab-client.js", "Home's own words over an app in a tab: where to go on, or that it has ended"],
  ["home/browser/web-access-confirm.js", "addresses are held to plain letters before they show"],
  ["home/browser/settings/agents-section.js", "a settings switch with Home's own words"],
  ["home/browser/settings/notices.mjs", "no question: the list of licences that comes with Home"],
]);

const withoutHelper = (files) => files.filter(([, source]) => SHEET.test(source) && !USES.test(source)).map(([path]) => path);

test("every page that asks yes or no uses the shared sheet helper", () => {
  assert.equal(pageFiles.length > 100, true, "the search reads the page files");
  const found = withoutHelper(pageFiles.map((path) => [path, read(path)]));
  assert.deepEqual(found.sort(), [...NO_OUTSIDE_WORDS.keys()].sort());
  assert.deepEqual(withoutHelper([["planted.js", "dialog.showModal();"]]), ["planted.js"], "the search fires");
});

test("only the shared helper decides what a direction mark looks like", () => {
  const own = pageFiles.filter((path) => /\\u202A-\\u202E/i.test(read(path)));
  // The first and the last remove the marks from a name before any page shows it. Home's frame only compares: whether a
  // field is given back what a person sent, which the app shows with a sign of its own for each mark.
  assert.deepEqual(own.sort(), ["custody/browser/src/model.js", "home/browser/home-frame.js", "wallet-walletconnect/browser/walletconnect-window-state.mjs"]);
});

test("every page that uses the helper loads it, at one version", () => {
  const source = read("_shared/yes-no-sheet.js");
  const users = pageFiles.filter((path) => /\belastosSheet\./.test(read(path)));
  assert.equal(users.length > 10, true);
  const pins = new Set();
  for (const path of users) {
    const app = path.split("/")[0];
    // Home's own page for System is a page of its own in Home's package.
    const folder = path.startsWith("home/browser/settings/") ? "home/browser/settings" : `${app}/browser`;
    const loads = [read(path), read(`${folder}/index.html`)]
      .map((text) => /(?:import |src=)["'](?:\.\.?\/)+yes-no-sheet\.js(\?v=[\w-]+)["']/.exec(text)).find(Boolean);
    // Home's host page gets it from the sign-in module it always loads.
    if (path === "home/browser/home-shell-host.js") assert.match(read(path), /from "\.\/shell-auth\.js/);
    // Library modules get it from the model they all share.
    else if (path === "library/browser/src/dialog.js") assert.match(read(path), /from "\.\/model\.js/);
    else {
      assert.ok(loads, `${path} loads the helper`);
      pins.add(loads[1]);
    }
    assert.equal(read(`${folder}/yes-no-sheet.js`), source, `${folder} has the current copy`);
  }
  assert.equal(pins.size, 1, "one version of the helper");
});

test("nothing loads a second copy of Home's sheet modules", () => {
  const scripts = new URL("./", import.meta.url);
  const texts = [
    ...pageFiles.filter((path) => path.startsWith("home/")).map(read), read("home/browser/index.html"),
    ...["home-shell-auth-gate-smoke.mjs", "home-wallpaper-headless-smoke.mjs"].map((name) => {
      const text = spoken(readFileSync(new URL(name, scripts), "utf8"));
      const version = /const moduleVersion = "([^"]+)"/.exec(text)?.[1];
      return version ? text.replace(/home-shell-host\.js\?v=\$\{moduleVersion\}/g, "").replaceAll("${moduleVersion}", version) : text;
    }),
  ];
  for (const name of ["shell-auth.js", "home-publisher-trust.js", "home-external-link.js", "wallet-signin-view.mjs", "wallet-signin-flow.mjs"]) {
    const pins = new Set(texts.flatMap((text) => [...text.matchAll(new RegExp(`/${name.replaceAll(".", "\\.")}\\?v=([\\w-]+)`, "g"))].map((match) => match[1])));
    assert.equal(pins.size, 1, `${name}: ${[...pins].join(", ")}`);
  }
});

test("Home can end every passkey question it asks a signed-in person", () => {
  const source = read("home/browser/shell-auth.js");
  const asked = [...source.matchAll(/navigator\.credentials\.(?:get|create)\(([\s\S]{0,140}?)\);/g)].map((match) => match[1]);
  assert.equal(asked.length, 6);
  const noEnd = asked.filter((options) => !options.includes("signal"));
  assert.deepEqual(noEnd, []);
  // One of them has it only for a recovery. Otherwise it makes a new account on the sign-in page: nobody is signed in.
  const sometimes = asked.filter((options) => options.includes("&&"));
  assert.deepEqual(sometimes, ["{ ...toCreationOptions(begin.options), ...(recovers && { signal: homeLockSignal() }) }"]);
});

class Node {
  constructor(tag = "div") {
    Object.assign(this, { tagName: String(tag).toUpperCase(), children: [], dataset: {}, style: {}, hidden: false, disabled: false,
      attributes: new Map(), listeners: new Map(), isConnected: true, own: "", elements: { amount: {}, to: {} }, offsetWidth: 1, scrollHeight: 1 });
    this.classList = { add() {}, remove() {}, toggle() {}, contains: () => false };
  }
  set textContent(value) { this.own = String(value ?? ""); this.children = []; }
  get textContent() { return this.own + this.children.map((child) => typeof child === "string" ? child : child.textContent).join(""); }
  get firstChild() { return this.children[0]; }
  append(...nodes) { this.children.push(...nodes); }
  appendChild(node) { this.children.push(node); return node; }
  replaceChildren(...nodes) { this.own = ""; this.children = nodes; }
  setAttribute(name, value) { this.attributes.set(name, String(value)); }
  addEventListener(type, callback) { this.listeners.set(type, callback); }
  all() { return [this, ...this.children.flatMap((child) => child.all?.() || [])]; }
  querySelector() { return this.all().find((node) => /wallet-button-danger/.test(node.className)) || new Node(); }
  querySelectorAll() { return []; }
  getBoundingClientRect() { return { height: 1 }; }
  focus() {}
  requestSubmit() { this.listeners.get("submit")({ preventDefault() {} }); }
}

const settle = async () => { for (let i = 0; i < 10; i += 1) await new Promise((resolve) => setImmediate(resolve)); };

async function walletPage(run) {
  const saved = { document: globalThis.document, window: globalThis.window, HTMLElement: globalThis.HTMLElement,
    FormData: globalThis.FormData, requestAnimationFrame: globalThis.requestAnimationFrame };
  globalThis.HTMLElement = Node;
  globalThis.requestAnimationFrame = () => 1;
  globalThis.FormData = class { constructor(form) { this.form = form; } get(name) { return this.form.values?.[name] ?? ""; } };
  globalThis.document = { documentElement: { dataset: {} }, activeElement: null, addEventListener() {},
    createElement: (tag) => new Node(tag), createTextNode: (value) => Object.assign(new Node("#text"), { own: value }) };
  globalThis.window = { matchMedia: () => ({ matches: true }), setTimeout: () => 1, clearTimeout() {} };
  const calls = [], said = [], proofs = [];
  const statusNode = new Node(), render = createWalletRender({ statusNode });
  // What the person reads: the page puts some words in public ones first.
  const showStatus = (...words) => { render.showStatus(...words); said.push(statusNode.textContent); };
  const modalNode = new Node(), account = { account_id: "a", account_ids: ["a", "b"], name: SPOOF, network: "Home", address: "0x1234",
    chain_namespace: "eip155:20", proof_type: "managed_evm", signing_available: true, method: "passkey", assets: [{ amount: 1, symbol: "ELA" }, { amount: 1, symbol: "ETH" }] };
  const flows = createWalletFlows({ modalNode, modalBackdropNode: new Node(), showStatus });
  const shared = {
    ...flows, modalNode, showStatus,
    fetchJson: async (path, options = {}) => { calls.push([options.method || "GET", path]); return page.reply?.(path) ?? {}; },
    requestPasskeyStepUp: (operation) => new Promise((resolve, reject) => proofs.push({ operation, resolve, reject })),
    shellHeaders: (headers) => headers, buildViewAccounts: () => [account], getSelectedAccountId: () => "a",
    refreshWalletState: async () => { page.refreshed += 1; if (page.listFails) throw new Error("request failed: 500 fixture"); }, notifyHomeSummaryChanged() { page.notified += 1; }, clearAccountSelection() {}, setBusy() {},
    readText: (value) => typeof value === "string" ? value.trim() : "", nextAccountName: () => "x", MANAGED_CHAIN_NAMESPACES: ["eip155:20"],
    METHOD_LABELS: { passkey: "Passkey" }, accountDisplayBalance: () => "1", formatAmount: String, getCurrentPrices: () => ({}),
    getCurrentRequests: () => [], setCurrentRequests() {}, getDisplayCurrency: () => "USD", isPasskeyManagedAccount: () => true,
    renderActivity() {}, selectedOrDefaultAccount: () => account, shortAddress: String, validateAddress: () => true,
    textNode: (tag, text) => Object.assign(new Node(tag), { own: text }),
  };
  const page = { flows, shared, modalNode, calls, said, proofs, account, refreshed: 0, notified: 0,
    button: (label) => modalNode.all().find((node) => node.tagName === "BUTTON" && node.textContent.startsWith(label)),
    press: async (label) => { page.button(label).listeners.get("click")(); await settle(); } };
  try { await run(page); } finally { Object.assign(globalThis, saved); }
}

async function openDelete(page) {
  const actions = createWalletAccountActions(page.shared);
  await actions.onAccountClick({ stopPropagation() {}, target: { closest: (key) => key === "[data-wallet-account-menu]" ? { dataset: { walletAccountMenu: "a" } } : null } });
  await page.press("Delete address");
  await page.press("Delete");
}

test("closing Delete address while the passkey waits deletes nothing", () => walletPage(async (page) => {
  await openDelete(page);
  assert.deepEqual(page.proofs.map((proof) => proof.operation), ["wallet.account.delete"]);
  page.flows.closeModal();
  page.proofs[0].resolve("late");
  await settle();
  assert.deepEqual(page.calls, [], "the late passkey deletes nothing");
  assert.equal(page.proofs.length, 1, "no second passkey is asked");
  assert.equal(page.said.at(-1), "Nothing was deleted.");
}));

test("closing Delete address part way says what Home did delete", () => walletPage(async (page) => {
  await openDelete(page);
  page.proofs[0].resolve("first");
  await settle();
  assert.equal(page.proofs.length, 2);
  page.flows.closeModal();
  page.proofs[1].resolve("late");
  await settle();
  assert.deepEqual(page.calls, [["DELETE", "/api/apps/wallet/wallet/accounts/a"]]);
  assert.equal(page.said.at(-1), "1 of 2 addresses deleted.");
}));

for (const closed of [true, false]) {
  const when = closed ? "after closing" : "on";
  test(`a cancelled second passkey ${when} Delete address says what Home did delete`, () => walletPage(async (page) => {
    await openDelete(page);
    page.proofs[0].resolve("first");
    await settle();
    if (closed) {
      page.flows.closeModal();
      page.flows.openInfoModal("Next", "Another sheet.");
    }
    page.proofs[1].reject(new Error("Passkey verification was cancelled."));
    await settle();
    assert.deepEqual(page.calls, [["DELETE", "/api/apps/wallet/wallet/accounts/a"]]);
    assert.equal(page.said.at(-1), `1 of 2 addresses deleted.${closed ? "" : " Passkey confirmation was cancelled."}`);
    assert.deepEqual([page.refreshed, page.notified], [1, 1], "the deleted address leaves the page");
    assert.equal(page.modalNode.hidden, !closed, "the sheet that counts the deleted address closes, and no other");
  }));

  test(`a cancelled first passkey ${when} Delete address deletes nothing`, () => walletPage(async (page) => {
    await openDelete(page);
    if (closed) page.flows.closeModal();
    page.proofs[0].reject(new Error("Passkey verification was cancelled."));
    await settle();
    assert.deepEqual(page.calls, []);
    assert.equal(page.said.at(-1), closed ? "Nothing was deleted." : "Passkey confirmation was cancelled.");
    assert.equal(page.refreshed, 0);
  }));
}

test("a delete that fails after closing says so, not that nothing was deleted", () => walletPage(async (page) => {
  let fail;
  page.reply = () => new Promise((_done, reject) => { fail = reject; });
  await openDelete(page);
  page.proofs[0].resolve("first");
  await settle();
  assert.equal(page.calls.length, 1);
  page.flows.closeModal();
  fail(new Error("Home is unavailable."));
  await settle();
  assert.equal(page.said.at(-1), "Home is unavailable.");
}));

for (const listFails of [false, true]) {
  const list = listFails ? " Wallet could not refresh the list." : "";
  test(`a second delete that Home refuses keeps the count${listFails ? ", also when the list read fails" : ""}`, () => walletPage(async (page) => {
    page.listFails = listFails;
    page.reply = (path) => { if (path.endsWith("/b")) throw new Error("request failed: 500 fixture"); };
    await openDelete(page);
    page.proofs[0].resolve("first");
    await settle();
    page.proofs[1].resolve("second");
    await settle();
    assert.deepEqual(page.calls.map(([, path]) => path.at(-1)), ["a", "b"]);
    assert.equal(page.said.at(-1), `1 of 2 addresses deleted. Wallet action could not be completed.${list}`);
    assert.deepEqual([page.refreshed, page.notified], [1, 1]);
  }));

  test(`a whole delete after closing is said as done${listFails ? ", also when the list read fails" : ""}`, () => walletPage(async (page) => {
    page.listFails = listFails;
    page.account.account_ids = ["a"];
    let deleted;
    page.reply = () => new Promise((done) => { deleted = done; });
    await openDelete(page);
    page.proofs[0].resolve("first");
    await settle();
    page.flows.closeModal();
    page.flows.openInfoModal("Next", "Another sheet.");
    deleted({});
    await settle();
    assert.equal(page.said.at(-1), `${SPOOF} deleted.${list}`);
    assert.equal(page.modalNode.hidden, false, "the next sheet stays open");
  }));
}

test("a late passkey does not open a recovery key the person closed", () => walletPage(async (page) => {
  page.account.account_ids = ["a"];
  const actions = createWalletAccountActions(page.shared);
  await actions.onAccountClick({ stopPropagation() {}, target: { closest: (key) => key === "[data-wallet-account-menu]" ? { dataset: { walletAccountMenu: "a" } } : null } });
  await page.press("Show recovery key");
  assert.deepEqual(page.proofs.map((proof) => proof.operation), ["wallet.recovery-key.export"]);
  page.flows.closeModal();
  page.proofs[0].resolve("late");
  await settle();
  assert.deepEqual(page.calls, [], "the key is not asked for");
  assert.equal(page.modalNode.hidden, true, "no sheet opens again");
}));

// From the form to the passkey. `sent` is what Home answers to the payment.
async function signSend(page, sent) {
  const review = { address: "0x1234", review_hash: `0x${"ab".repeat(32)}`, review: { kind: "payment", transaction: {
    chain_id: 20, to: "0x5678", value: "0x1", data: "0x", gas_limit: "0x1", gas_price: "0x1", nonce: "0x1" } } };
  page.reply = (path) => path.endsWith("/review") ? review : sent;
  createWalletSendFlow(page.shared).openSendFlow();
  await page.press("1 ELA");
  page.modalNode.all().find((node) => node.tagName === "FORM").values = { amount: "1", to: "0x5678" };
  await page.press("Review");
  await page.press("Send 0.000000000000000001 ELA");
}

for (const leaves of [true, false]) {
  test(`a payment that Home sends ${leaves ? "leaves the next sheet open" : "closes its own sheet"}`, () => walletPage(async (page) => {
    let answer;
    await signSend(page, new Promise((done) => { answer = done; }));
    page.proofs[0].resolve("proof");
    await settle();
    assert.equal(page.calls.at(-1)[1], "/api/apps/wallet/wallet/send");
    if (leaves) {
      page.flows.closeModal();
      page.flows.openInfoModal("Next", "Another sheet.");
    }
    answer({ transaction_hash: "0xcd" });
    await settle();
    assert.equal(page.said.at(-1), "Transaction sent: 0xcd");
    assert.equal(page.modalNode.hidden, !leaves);
  }));
}

for (const leave of ["Close", "Back"]) {
  test(`${leave} on Review send while the passkey waits sends nothing`, () => walletPage(async (page) => {
    // Home prepares the payment that the review shows. That sends nothing.
    const prepared = [["POST", "/api/apps/wallet/wallet/send/review"]];
    page.reply = () => ({ address: "0x1234", review_hash: `0x${"ab".repeat(32)}`, review: { kind: "payment", transaction: {
      chain_id: 20, to: "0x5678", value: "0x1", data: "0x", gas_limit: "0x1", gas_price: "0x1", nonce: "0x1" } } });
    createWalletSendFlow(page.shared).openSendFlow();
    await page.press("1 ELA");
    const form = page.modalNode.all().find((node) => node.tagName === "FORM");
    form.values = { amount: "1", to: "0x5678" };
    await page.press("Review");
    assert.equal(page.modalNode.textContent.includes(RLO), false, "the review shows the account name without its marks");
    await page.press("Send 0.000000000000000001 ELA");
    assert.deepEqual(page.proofs.map((proof) => proof.operation), ["wallet.send"]);
    if (leave === "Close") page.flows.closeModal(); else await page.press("Back");
    page.proofs[0].resolve("late");
    await settle();
    assert.deepEqual(page.calls, prepared, "the late passkey sends nothing");
    assert.equal(page.said.at(-1), "Nothing was sent.");
  }));
}

test("closing Import recovery key while the passkey waits imports nothing", () => walletPage(async (page) => {
  createWalletCreateAccountFlow(page.shared).openImportRecoveryKeyFlow();
  page.modalNode.all().find((node) => node.tagName === "FORM").values = { recovery_key: '{"schema":"elastos.wallet.recovery-key/v1"}' };
  await page.press("Import");
  assert.deepEqual(page.proofs.map((proof) => proof.operation), ["wallet.recovery-key.import"]);
  page.flows.closeModal();
  page.proofs[0].resolve("late");
  await settle();
  assert.deepEqual(page.calls, []);
  assert.equal(page.said.at(-1), "Nothing was imported.");
}));

test("Wallet gives its open sheet to each flow that waits for a passkey", () => {
  const source = read("wallet/browser/wallet.js");
  for (const flow of ["createWalletCreateAccountFlow", "createWalletSendFlow", "createWalletAccountActions"]) {
    // Create address comes with its first press.
    const start = source.search(new RegExp(`(?:= |=> it\\.)${flow}\\(\\{`));
    assert.equal(source.slice(start, source.indexOf("});", start)).includes("\n  currentSheet,\n"), true, flow);
  }
});

test("a Wallet request isolates the app name, its reason and its reviewed name", () => walletPage(async (page) => {
  const requestsNode = new Node("section"), hash = `0x${"a".repeat(64)}`;
  page.reply = () => ({ request_id: "one", requesting_app: SPOOF, payload_hash: hash, expires_at: 4e9,
    transaction: { chain_id: 20, from: "0x1", to: "0x2", value: "0x1", data: "0x", gas_limit: "0x1", gas_price: "0x1", nonce: "0x1" } });
  createWalletRequests({ ...page.shared, requestsNode, requestsPanelNode: null, shellHeaders: () => ({ "x-elastos-home-token": "wallet" }) })
    .renderRequests([{ request_id: "one", status: "pending", intent: "transaction_intent", connector_id: "wallet-metamask", capsule_id: "notes",
      requesting_app_name: SPOOF, reason: SPOOF, address: "0x1234", chain_namespace: "eip155:20", expires_at: 4e9 }]);
  await settle();
  const names = requestsNode.all().filter((node) => node.tagName === "BDI");
  assert.deepEqual(names.map((node) => node.textContent), [SHOWN, SHOWN, SHOWN]);
  assert.equal(names.every((node) => node.attributes.get("dir") === "auto" && node.style.unicodeBidi === "isolate"), true);
  assert.equal(requestsNode.textContent.includes(RLO), false);
  assert.match(requestsNode.textContent, /App invoice_�fdp\.exe · Chain 20/);
}));

test("one sheet that fails to close does not keep another open", () => {
  const savedError = console.error;
  const closed = [];
  console.error = () => {};
  try {
    const broken = elastosSheet.run(() => { if (!closed.length) throw new Error("fixture"); });
    const sheet = elastosSheet.run(() => closed.push("closed"));
    const work = [broken.begin(), sheet.begin()];
    const person = elastosSheet.personSignal();
    elastosSheet.retireAll();
    assert.deepEqual(closed, ["closed"]);
    assert.equal(work.some((run) => run.live()), false);
    assert.equal(work.every((run) => run.signal.aborted) && person.aborted, true);
    assert.equal(elastosSheet.personSignal().aborted, false, "the next person starts fresh");
  } finally { console.error = savedError; }
});

test("the shared helper ships with every app that names it", () => {
  for (const app of ["home", "wallet", "library", "inbox", "home/browser/settings", "marketplace", "creator"]) {
    const folder = app.includes("/") ? app : `${app}/browser`;
    assert.equal(existsSync(new URL(`${folder}/yes-no-sheet.js`, ["inbox", "library", "marketplace"].includes(app) ? former : capsules)), true, app);
  }
});
