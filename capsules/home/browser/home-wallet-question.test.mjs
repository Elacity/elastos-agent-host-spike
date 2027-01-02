import assert from "node:assert/strict";
import test from "node:test";
import { answerWalletQuestion, createWalletQuestion, SaidNo, walletQuestionPost } from "./home-wallet-question.js";

const settled = () => new Promise((resolve) => setImmediate(resolve));
const HASH = `0x${"ab".repeat(32)}`;

/** As much of a page as a question needs. */
function page() {
  class Node {
    constructor(tag) {
      Object.assign(this, { tag, children: [], attributes: {}, style: {}, listeners: {}, disabled: false, value: "", open: false, own: "" });
    }
    get textContent() { return this.own + this.children.map((child) => child.textContent ?? child).join(""); }
    set textContent(text) { this.own = String(text); this.children = []; }
    append(...nodes) { for (const node of nodes) { this.children.push(node); if (node instanceof Node) node.parent = this; } }
    replaceChildren(...nodes) { this.children = []; this.own = ""; this.append(...nodes); }
    remove() { if (this.parent) this.parent.children = this.parent.children.filter((node) => node !== this); }
    setAttribute(name, value) { this.attributes[name] = String(value); }
    addEventListener(type, act) { this.listeners[type] = act; }
    showModal() { this.open = true; }
    close() { this.open = false; }
    focus() { document.activeElement = this; }
    all(match) { return this.children.flatMap((node) => node instanceof Node ? [...(match(node) ? [node] : []), ...node.all(match)] : []); }
    press(event = {}) { assert.equal(this.disabled, false, `${this.textContent} does not work now`); this.listeners.click(event); }
  }
  const document = { activeElement: null, createElement: (tag) => new Node(tag) };
  document.body = new Node("body");
  const dialog = () => document.body.children[0];
  return {
    document, dialog,
    text: () => dialog()?.textContent ?? "",
    button: (label) => dialog().all((node) => node.tag === "button" && node.textContent === label)[0],
    fields: () => dialog().all((node) => ["textarea", "input"].includes(node.tag)),
  };
}

function home({ passkey = async () => "proof", wallets = async () => ({ status: "linked" }), confirm = async () => {}, copy = async () => {} } = {}) {
  const calls = [];
  const view = page();
  const question = createWalletQuestion({
    document: view.document,
    passkey: (...args) => { calls.push(["passkey", ...args.slice(0, 3)]); return passkey(...args); },
    confirm: (shown) => { calls.push(["confirm", shown]); return confirm(shown); },
    wallets: (...args) => { calls.push(["wallets", ...args]); return wallets(...args); },
    copy: (text) => { calls.push(["copy", text]); return copy(text); },
  });
  return { ...view, question, calls };
}

const payment = {
  title: "Send this payment?",
  parts: [
    { heading: "Payment" },
    { facts: [{ label: "To", value: "0x22" }, { label: "Amount", value: "0.5 ELA" }] },
    { warning: "Read it." }, { note: "A note." }, { long: "x".repeat(5000) },
  ],
  yes: "Sign and send", danger: false, app_token: "launch",
  passkey: { operation: "wallet.send", request: { amount: "0.5", review_hash: HASH } },
};

test("a yes carries the passkey for exactly what stood there", async () => {
  const { question, calls, text, button, dialog } = home();
  const answer = question.ask(payment);
  for (const words of ["Send this payment?", "Payment", "0.5 ELA", "Read it.", "A note.", "x".repeat(5000)]) {
    assert.ok(text().includes(words), words);
  }
  const order = dialog().children.map((node) => node.attributes.class ?? node.className ?? "");
  assert.equal(order.at(-1), "home-question-buttons", "the buttons stand below the end of it");
  button("Sign and send").press();
  assert.deepEqual(await answer, { step_up_token: "proof", filled: null });
  assert.deepEqual(calls, [["passkey", "launch", "wallet.send", payment.passkey.request]]);
  assert.equal(dialog(), undefined);
});

test("no, Escape, a lock and a made-up press sign nothing", async () => {
  for (const end of [
    ({ button }) => button("Cancel").press(),
    ({ dialog }) => dialog().listeners.cancel({ preventDefault() {} }),
    () => elastosSheet.retireAll(),
    ({ question }) => question.end(),
  ]) {
    const at = home();
    const answer = at.question.ask(payment);
    at.button("Sign and send").press({ isTrusted: false });
    end(at);
    await assert.rejects(answer, SaidNo);
    assert.deepEqual(at.calls, []);
    assert.equal(at.question.open, false);
  }
});

test("a passkey that comes after the question ended is not used", async () => {
  let proof;
  const at = home({ passkey: () => new Promise((resolve) => { proof = resolve; }) });
  const answer = at.question.ask(payment);
  const kept = assert.rejects(answer, SaidNo);
  at.button("Sign and send").press();
  at.question.end();
  proof("late");
  await kept;
  await settled();
  // The next question starts clean, and one stands at a time.
  const next = at.question.ask(payment);
  await assert.rejects(at.question.ask(payment), /Answer the open question first/);
  at.question.end();
  await assert.rejects(next, SaidNo);
});

test("a failed passkey says why and can be tried again", async () => {
  let fails = true;
  const at = home({ passkey: async () => { if (fails) throw new Error("Passkey verification was cancelled."); return "proof"; } });
  const answer = at.question.ask(payment);
  at.button("Sign and send").press();
  await settled();
  assert.ok(at.text().includes("Passkey verification was cancelled."));
  fails = false;
  at.button("Sign and send").press();
  assert.equal((await answer).step_up_token, "proof");
});

test("a part that this page does not know ends the question", async () => {
  for (const parts of [[{ picture: "x" }], [{}], [{ facts: "x" }]]) {
    const at = home();
    await assert.rejects(at.question.ask({ ...payment, parts }), /cannot show this question/);
    assert.equal(at.dialog(), undefined);
  }
});

test("a recovery key is read here and goes into its own passkey step", async () => {
  const at = home();
  const ask = { title: "Import", parts: [], yes: "Import", asks_for_key: true, app_token: "launch", passkey: { operation: "wallet.recovery-key.import", request: null } };
  const answer = at.question.ask(ask);
  const [key, name] = at.fields();
  for (const [text, why] of [["", "Paste a Wallet recovery key."], ["{", "not a whole Wallet recovery key"], ["{}", "not a valid Wallet recovery key"]]) {
    key.value = text;
    at.button("Import").press();
    await settled();
    assert.ok(at.text().includes(why), why);
  }
  assert.deepEqual(at.calls, []);
  key.value = JSON.stringify({ schema: "elastos.wallet.recovery-key/v1", private_key_hex: "c0ffee" });
  name.value = "  Travel ";
  at.button("Import").press();
  const proof = await answer;
  assert.equal(proof.filled.label, "Travel");
  assert.deepEqual(at.calls[0], ["passkey", "launch", "wallet.recovery-key.import", proof.filled]);
  assert.equal(key.value, "", "the field does not keep the key");
});

test("a shown key stays until the person closes it and leaves nothing behind", async () => {
  const at = home();
  const done = at.question.show({ schema: "elastos.wallet.recovery-key/v1", private_key_hex: "c0ffee", other: "left out" });
  assert.ok(at.text().includes("c0ffee") && !at.text().includes("left out"));
  const shown = at.dialog();
  at.button("Copy the key").press();
  await settled();
  assert.ok(at.calls[0][1].includes("c0ffee") && at.text().includes("Copied."));
  at.button("Done").press();
  await done;
  assert.ok(!shown.textContent.includes("c0ffee"));
  // A lock takes it away as well.
  const again = at.question.show({ private_key_hex: "c0ffee" });
  elastosSheet.retireAll();
  await assert.rejects(again, SaidNo);
  assert.equal(at.dialog(), undefined);
});

const connect = {
  title: "Connect MetaMask", parts: [], yes: "Connect", app_token: "launch",
  wallet: { connector: "wallet-metamask", token: "connector", action: { kind: "link" } },
};

test("each ending of a wallet of this browser has its words, and Connect tries again", async () => {
  const cases = [
    ["Home could not find a browser wallet in this browser.", "This browser has no such wallet."],
    ["UniSat was not found in this browser profile.", "This browser has no UniSat."],
    ["The selected browser wallet is not available.", "This wallet is not there any more."],
    ["Wallet account changed before signing.", "uses another address now"],
    ["Switch UniSat to Bitcoin mainnet.", "Switch UniSat to Bitcoin"],
    ["Your wallet declined to connect.", "declined to connect"],
    ["Connection cancelled.", "You said no. Nothing was changed."],
    ["evm link provider failed: 500", "Your wallet could not be connected."],
  ];
  for (const [message, words] of cases) {
    let fails = message;
    const at = home({ wallets: async () => { if (fails) throw new Error(fails); return {}; } });
    const answer = at.question.ask(connect);
    at.button("Connect").press();
    await settled();
    assert.ok(at.text().includes(words), `${message}: ${at.text()}`);
    assert.ok(!at.text().includes("500"), at.text());
    fails = "";
    at.button("Connect").press();
    await answer;
  }
});

test("Cancel on a connection is a no, and Connect can be asked again", async () => {
  const at = home({ wallets: () => new Promise(() => {}) });
  const answer = at.question.ask(connect);
  at.button("Connect").press();
  await settled();
  at.button("Cancel").press();
  await assert.rejects(answer, SaidNo);
  const again = home();
  const next = again.question.ask(connect);
  again.button("Connect").press();
  await next;
});

test("several wallets in one browser are a choice", async () => {
  const at = home({ wallets: async (_connector, _token, action) => {
    if (!action.walletChoiceId) throw Object.assign(new Error("Choose a browser wallet in the connection window."), { walletChoices: [{ id: "one", name: "Rabby" }, { id: "two", name: "Brave" }] });
    return { status: "linked" };
  } });
  const answer = at.question.ask(connect);
  at.button("Connect").press();
  await settled();
  at.button("Brave").press();
  await answer;
  assert.deepEqual(at.calls.map((call) => call[3]), [{ kind: "link" }, { kind: "link", walletChoiceId: "two" }]);
});

test("a connection that failed can be tried again; a request that went out cannot", async () => {
  let fails = "Home could not find a browser wallet in this browser.";
  const at = home({ wallets: async () => { if (fails) throw new Error(fails); return {}; } });
  const answer = at.question.ask(connect);
  at.button("Connect").press();
  await settled();
  assert.ok(at.text().includes("This browser has no such wallet."));
  fails = "evm link provider failed: 500";
  at.button("Connect").press();
  await settled();
  assert.ok(at.text().includes("Your wallet could not be connected.") && !at.text().includes("500"));
  fails = "";
  at.button("Connect").press();
  await answer;

  const sign = { ...connect, yes: "Continue", wallet: { ...connect.wallet, action: { kind: "approve", approvalRequestId: "r1" } } };
  for (const [message, unsure] of [["Switch to the connected account before approving.", false], ["Wallet returned an invalid signature.", true]]) {
    const at = home({ wallets: async () => { throw new Error(message); } });
    const answer = at.question.ask(sign);
    at.button("Continue").press();
    await assert.rejects(answer, (error) => error.unsure === unsure && !(error instanceof SaidNo));
    assert.equal(at.dialog(), undefined);
  }
});

test("while a wallet has a request in hand nobody calls it a no", async () => {
  const sign = { ...connect, yes: "Continue", wallet: { ...connect.wallet, action: { kind: "approve", approvalRequestId: "r1" } } };
  for (const leave of [(at) => at.button("Stop waiting").press(), (at) => at.dialog().listeners.cancel({ preventDefault() {} }), (at) => at.question.end()]) {
    let signal;
    const at = home({ wallets: (_connector, _token, _action, asked) => { signal = asked.signal; asked.handed(); return new Promise(() => {}); } });
    const { post, posted } = server(sign);
    const done = answerWalletQuestion("n1", { question: at.question, post });
    await settled();
    at.button("Continue").press();
    await settled();
    assert.equal(at.button("Cancel"), undefined);
    leave(at);
    await settled();
    assert.equal(signal.aborted, true);
    assert.ok(at.text().includes("could not confirm the result"), at.text());
    at.button("Done").press();
    await done;
    assert.deepEqual(posted[1], ["/answer", { number: "n1", yes: true, not_signed: false }]);
  }
  // Home locks, or the person signs out: the wallet still has it, and nothing opens over the closed Home.
  {
    const at = home({ wallets: (_connector, _token, _action, asked) => { asked.handed(); return new Promise(() => {}); } });
    const { post, posted } = server(sign);
    const done = answerWalletQuestion("n1", { question: at.question, post });
    await settled();
    at.button("Continue").press();
    await settled();
    elastosSheet.retireAll();
    await done;
    assert.equal(at.dialog(), undefined);
    assert.deepEqual(posted[1], ["/answer", { number: "n1", yes: true, not_signed: false }]);
  }
  // Before the wallet has it, a no is a no.
  const at = home({ wallets: () => new Promise(() => {}) });
  const answer = at.question.ask(sign);
  at.button("Continue").press();
  await settled();
  at.button("Cancel").press();
  await assert.rejects(answer, SaidNo);
});

test("a request that ended without a signature says so and is not tried again", async () => {
  const sign = { ...connect, yes: "Continue", wallet: { ...connect.wallet, action: { kind: "approve", approvalRequestId: "r1" } } };
  for (const [message, words] of [
    ["Your wallet declined the request.", /said no\. Nothing was signed/],
    ["Your wallet was not asked.", /was not asked, so nothing was signed/],
    ["Switch to the connected account before approving.", /uses another address now/],
    ["Wallet did not switch to the Runtime-selected chain.", /address and chain/],
  ]) {
    const at = home({ wallets: async () => { throw Object.assign(new Error(message), { over: true }); } });
    const answer = at.question.ask(sign);
    at.button("Continue").press();
    await assert.rejects(answer, (error) => words.test(error.message) && error.unsure === false, message);
    if (message.includes("chain")) assert.doesNotMatch((await answer.catch((error) => error)).message, /another address/);
  }
});

test("a request that a wallet has had is not offered again, and one that it never got is", async () => {
  const sign = { ...connect, yes: "Continue", wallet: { ...connect.wallet, connector: "wallet-unisat", action: { kind: "approve", approvalRequestId: "r1" } } };
  const locked = "Unlock UniSat, then select Try again.";
  const had = home({ wallets: async (_connector, _token, _action, { handed }) => { handed(); throw new Error(locked); } });
  const ended = had.question.ask(sign).catch((error) => error);
  had.button("Continue").press();
  await settled();
  assert.equal(had.dialog(), undefined, "the handover used it up");
  assert.equal((await ended).unsure, true);

  let fails = true;
  const never = home({ wallets: async () => { if (fails) throw new Error("UniSat was not found in this browser profile."); return {}; } });
  const answer = never.question.ask(sign);
  never.button("Continue").press();
  await settled();
  assert.ok(never.text().includes("This browser has no UniSat."), never.text());
  fails = false;
  never.button("Continue").press();
  await answer;
});

test("a connection waits three minutes, and an address that is being saved is not stopped", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  let asked;
  const at = home({ wallets: (_connector, _token, _action, more) => { asked = more; return new Promise(() => {}); } });
  const answer = at.question.ask(connect);
  at.button("Connect").press();
  await settled();
  assert.ok(at.text().includes("Home waits 3 minutes."));
  t.mock.timers.tick(3 * 60 * 1000 - 1);
  assert.equal(asked.signal.aborted, false);
  t.mock.timers.tick(1);
  assert.equal(asked.signal.aborted, true);
  assert.ok(at.text().includes("did not answer in time"));
  at.button("Connect").press();
  await settled();
  asked.saving();
  assert.equal(at.button("Cancel").disabled, true);
  t.mock.timers.tick(10 * 60 * 1000);
  assert.equal(asked.signal.aborted, false);
  at.question.end();
  assert.ok(at.dialog(), "Home saves the address now");
  elastosSheet.retireAll();
  await assert.rejects(answer, SaidNo);

  const known = home({ wallets: async () => { throw new Error("This address is already connected."); } });
  void known.question.ask(connect).catch(() => {});
  known.button("Connect").press();
  await settled();
  assert.ok(known.text().includes("Choose another address in your wallet"));
});

test("what a wallet answers after the person stopped waiting leaves the next question alone", async () => {
  const sign = { ...connect, yes: "Continue", wallet: { ...connect.wallet, action: { kind: "approve", approvalRequestId: "r1" } } };
  for (const late of [({ resolve }) => resolve({ status: "completed" }),
    ({ reject }) => reject(Object.assign(new Error("Your wallet declined the request."), { over: true }))]) {
    let wallet;
    const at = home({ wallets: (_connector, _token, _action, { handed }) => {
      handed();
      return new Promise((resolve, reject) => { wallet = { resolve, reject }; });
    } });
    const first = at.question.ask(sign).catch((error) => error);
    at.button("Continue").press();
    await settled();
    at.button("Stop waiting").press();
    assert.equal((await first).unsure, true);
    let ended = false;
    const next = at.question.ask(payment).finally(() => { ended = true; });
    next.catch(() => {});
    late(wallet);
    await settled();
    await settled();
    assert.equal(ended, false);
    assert.ok(at.text().includes("Send this payment?") && !at.button("Sign and send").disabled, at.text());
    at.button("Cancel").press();
    await assert.rejects(next, SaidNo);
  }
});

test("a second press before the page has drawn the first asks no wallet twice", async () => {
  const at = home();
  const answer = at.question.ask(connect);
  const { click } = at.button("Connect").listeners;
  click({});
  click({});
  await answer;
  assert.deepEqual(at.calls.map(([name]) => name), ["wallets"]);
});

test("a wallet gets a payment only after Home took the yes to the shown one", async () => {
  const confirms = { id: "r1", payload_hash: HASH, review_id: "shown" };
  const sign = { ...connect, yes: "Continue", parts: payment.parts, wallet: { ...connect.wallet, confirms, action: { kind: "approve", approvalRequestId: "r1" } } };
  const at = home();
  const answer = at.question.ask(sign);
  assert.match(at.text(), /Your wallet uses its own connection.*Web access in Home cannot stop it/);
  assert.deepEqual(at.calls, [], "showing it is no yes");
  at.button("Continue").press();
  await answer;
  assert.deepEqual(at.calls.map(([name]) => name), ["confirm", "wallets"]);
  const setup = home({ wallets: async () => {
    throw Object.assign(new Error("Add this chain in your wallet, then start the payment again."), { over: true });
  } });
  const unknown = setup.question.ask(sign);
  setup.button("Continue").press();
  await assert.rejects(unknown, error => /Add this chain in your wallet/.test(error.message) && error.unsure === false);
  const changed = home({ confirm: async () => { throw new Error("request failed: 409"); } });
  const refused = changed.question.ask(sign);
  changed.button("Continue").press();
  await assert.rejects(refused, (error) => /nothing was signed/.test(error.message) && error.unsure === false);
  assert.deepEqual(changed.calls.map(([name]) => name), ["confirm"]);
});

function server(asked, { answer = async () => ({}) } = {}) {
  const posted = [];
  return { posted, post: async (path, body) => {
    posted.push([path, body]);
    return path === "" ? asked : answer(body);
  } };
}

test("the yes goes straight back to Home, and a shown key stays on Home's page", async () => {
  const at = home();
  const { post, posted } = server(payment, { answer: async () => ({ shows: { private_key_hex: "c0ffee" } }) });
  const done = answerWalletQuestion("n1", { question: at.question, post });
  await settled();
  at.button("Sign and send").press();
  await settled();
  await settled();
  assert.ok(at.text().includes("c0ffee"));
  at.button("Done").press();
  assert.equal(await done, undefined, "nothing of it goes on to whoever asked");
  assert.deepEqual(posted, [["", { number: "n1" }], ["/answer", { number: "n1", yes: true, step_up_token: "proof" }]]);
});

// What Home answers about a request that still waits: `handed_over` in gateway_wallet_service.rs.
const NOT_GOT = Object.assign(new Error("Your wallet did not get this request. Try again."), { unsigned: true });

test("a no is told, and so is a wallet that signed nothing or gave no word", async () => {
  const no = home();
  const told = server(payment);
  const ended = answerWalletQuestion("n1", { question: no.question, post: told.post });
  await settled();
  no.button("Cancel").press();
  await ended;
  assert.deepEqual(told.posted[1], ["/answer", { number: "n1", yes: false }]);

  const sign = { ...connect, yes: "Continue", wallet: { ...connect.wallet, action: { kind: "approve", approvalRequestId: "r1" } } };
  for (const [message, not_signed] of [["Switch to the connected account before approving.", true], ["Something odd.", false]]) {
    const at = home({ wallets: async () => { throw new Error(message); } });
    const { post, posted } = server(sign, { answer: async (body) => { if (body.not_signed) throw NOT_GOT; return {}; } });
    const done = answerWalletQuestion("n1", { question: at.question, post });
    await settled();
    at.button("Continue").press();
    await settled();
    at.button("Done").press();
    await done;
    assert.deepEqual(posted[1], ["/answer", { number: "n1", yes: true, not_signed }]);
  }
});

test("a request that another window of Home gave to the wallet is never called unsigned", async () => {
  const sign = { ...connect, yes: "Continue", wallet: { ...connect.wallet, action: { kind: "approve", approvalRequestId: "r1" },
    confirms: { id: "r1", payload_hash: HASH, review_id: "shown" } } };
  const refused = async () => { throw new Error("request failed: 409"); };
  const post = (status, body) => walletQuestionPost(async (path) => {
    if (!path.endsWith("/answer")) return sign;
    if (status) throw Object.assign(new Error(`request failed: ${status} ${body}`), { status });
    if (body) throw new TypeError(body);
    return {};
  });
  const words = '{"error":"Home\'s words."}', unsure = "could not confirm the result";
  // Home's record: no wallet got it, nobody knows, and it was signed there. Then a question that ran
  // out, a record or a sign-in that Home could not read, a Home that restarts, and a line that broke.
  for (const [status, body, says] of [
    [503, '{"error":"Home\'s words.","unsigned":true}', "This payment changed, so nothing was signed"],
    [504, words, unsure], [0, "", null],
    [404, words, unsure], [503, words, unsure], [401, words, unsure], [502, "Bad Gateway", unsure], [0, "Failed to fetch", unsure],
  ]) {
    const at = home({ confirm: refused });
    const done = answerWalletQuestion("n1", { question: at.question, post: post(status, body) });
    await settled();
    at.button("Continue").press();
    await settled();
    if (says) {
      assert.ok(at.text().includes(says), `${status} ${body}: ${at.text()}`);
      at.button("Done").press();
    }
    await done;
    assert.equal(at.dialog(), undefined);
  }
});

test("a question of a wallet that was never shown is no yes", async () => {
  // Another question of Home stands already, or this page cannot draw a part of it.
  for (const [name, asked] of [["another one is open", connect], ["cannot be drawn", { ...connect, parts: [{ picture: "x" }] }],
    ["a request", { ...connect, wallet: { ...connect.wallet, action: { kind: "approve", approvalRequestId: "r1" } } }]]) {
    const at = home();
    const first = name === "cannot be drawn" ? null : at.question.ask(payment);
    const { post, posted } = server(asked, { answer: async () => { throw new Error("Your wallet was not connected. Try again."); } });
    const done = answerWalletQuestion("n1", { question: at.question, post });
    await settled();
    await settled();
    assert.deepEqual(posted[1], ["/answer", { number: "n1", yes: true, not_signed: true }], name);
    assert.ok(!at.calls.some(([who]) => who === "wallets"), name);
    if (first) {
      assert.ok(at.text().includes("Send this payment?"), "the open question stays");
      at.button("Cancel").press();
      await assert.rejects(first, SaidNo);
    } else at.button("Done").press();
    await done;
  }
});

test("a question that was taken back while it was on its way never opens, and Home hears a no", async () => {
  const at = home();
  const told = server(payment);
  const over = new AbortController();
  const done = answerWalletQuestion("n1", { question: at.question, post: told.post, signal: over.signal });
  over.abort();
  await done;
  assert.equal(at.dialog(), undefined);
  assert.deepEqual(told.posted, [["", { number: "n1" }], ["/answer", { number: "n1", yes: false }]]);
});

test("a withdrawal still closes the message that follows a wallet question", async () => {
  const at = home({ wallets: async () => { throw new Error("Wallet returned an invalid signature."); } });
  const stop = new AbortController();
  const { post } = server({ ...connect, wallet: { ...connect.wallet, action: { kind: "approve", approvalRequestId: "r1" } } });
  const done = answerWalletQuestion("n1", { question: at.question, post, signal: stop.signal });
  await settled();
  at.button("Connect").press();
  await settled();
  assert.ok(at.button("Done"));
  stop.abort();
  assert.equal(at.question.open, false);
  await done;
});

test("withdrawal after handover records the uncertain result without another dialog", async () => {
  const at = home({ wallets: (_connector, _token, _action, { handed }) => { handed(); return new Promise(() => {}); } });
  const stop = new AbortController();
  const { post, posted } = server({ ...connect, wallet: { ...connect.wallet, action: { kind: "approve", approvalRequestId: "r1" } } });
  const done = answerWalletQuestion("n1", { question: at.question, post, signal: stop.signal });
  await settled();
  at.button("Connect").press();
  assert.ok(at.button("Stop waiting"));
  stop.abort();
  await settled();
  assert.equal(at.question.open, false);
  await done;
  assert.deepEqual(posted[1], ["/answer", { number: "n1", yes: true, not_signed: false }]);
});

for (const action of ["export", "import"]) {
  test(`withdrawal during recovery key ${action} prevents a follow-up dialog`, async () => {
    const at = home();
    const stop = new AbortController();
    const key = { schema: "elastos.wallet.recovery-key/v1", private_key_hex: "c0ffee" };
    const asked = { ...payment, asks_for_key: action === "import", passkey: { operation: `wallet.recovery-key.${action}`, request: {} } };
    const { post, posted } = server(asked, { answer: async () => {
      stop.abort();
      if (asked.asks_for_key) throw new Error("Import failed.");
      return { shows: key };
    } });
    const done = answerWalletQuestion("n1", { question: at.question, post, signal: stop.signal });
    await settled();
    if (asked.asks_for_key) at.fields()[0].value = JSON.stringify(key);
    at.button(asked.yes).press();
    await settled();
    assert.equal(posted[1][1].step_up_token, "proof");
    assert.equal(at.question.open, false);
    await done;
  });
}

test("a question that Home does not know any more is no question", async () => {
  const at = home();
  await assert.rejects(answerWalletQuestion("old", { question: at.question, post: async () => { throw new Error("This question has ended."); } }));
  assert.equal(at.dialog(), undefined);
});

test("Home's own words of a refusal reach the person, and no status line does", async () => {
  const refused = (message) => walletQuestionPost(async () => { throw new Error(message); })("/answer", {});
  await assert.rejects(refused('request failed: 409 Conflict {"error":"This request changed."}'), /^Error: This request changed\.$/);
  for (const message of ["request failed: 502 Bad Gateway", "Failed to fetch", 'request failed: 500 {"error":']) {
    await assert.rejects(refused(message), /^Error: Home did not answer\. Try again\.$/);
  }
  let asked;
  await walletQuestionPost(async (...args) => { asked = args; return {}; })("/answer", { number: "n1" });
  assert.deepEqual(asked, ["/api/apps/home/wallet-question/answer", { method: "POST", body: '{"number":"n1"}' }]);
});
