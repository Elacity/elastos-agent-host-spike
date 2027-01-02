import assert from "node:assert/strict";
import test from "node:test";

import {
  COPIED_KEY,
  HOME_CLIPBOARD_REQUEST_SCHEMA,
  HOME_CLIPBOARD_REQUEST_TYPE,
  MAX_HOME_CLIPBOARD_PURPOSE_CODE_UNITS,
  MAX_HOME_CLIPBOARD_REPLAY_IDS,
  MAX_HOME_CLIPBOARD_TEXT_UTF8_BYTES,
  createHomeClipboardFrameState,
  createHomeClipboardHost,
  copyHomeRecoveryKey,
  copyHomeWalletConnectionLink,
  createHomeClipboardPrompt,
  copyShownText,
  takeBackCopied,
} from "./home-clipboard-host.js";

function deferredPrompt() {
  let active = null;
  const requests = [];
  return {
    requests,
    request(request) {
      if (active) {
        const error = new Error("busy");
        error.code = "busy";
        return Promise.reject(error);
      }
      requests.push(request);
      return new Promise((resolve, reject) => {
        active = { request, resolve, reject };
      });
    },
    allow(value = true) {
      const pending = active;
      assert.ok(pending, "expected an active Home prompt");
      active = null;
      pending.resolve(value);
    },
    cancel(requestId, code = "cancelled") {
      if (!active || active.request.requestId !== requestId) {
        return false;
      }
      const pending = active;
      active = null;
      const error = new Error(code);
      error.code = code;
      pending.reject(error);
      return true;
    },
  };
}

function fakeTimers() {
  let nextId = 1;
  const timers = new Map();
  return {
    setTimeoutFn(callback, delay) {
      const id = nextId++;
      timers.set(id, { callback, delay });
      return id;
    },
    clearTimeoutFn(id) {
      timers.delete(id);
    },
    fireDelay(delay) {
      const entry = [...timers.entries()].find(([, timer]) => timer.delay === delay);
      assert.ok(entry, `expected a ${delay}ms timer`);
      timers.delete(entry[0]);
      entry[1].callback();
    },
    size() {
      return timers.size;
    },
  };
}

function fixture({
  targetId = "browser",
  clipboard = null,
  prompt = deferredPrompt(),
  timeoutMs = 50,
  now = () => 1_000,
  registerSource = true,
} = {}) {
  const timers = fakeTimers();
  const posts = [];
  const source = {
    postMessage(message, targetOrigin) {
      posts.push({ message, targetOrigin });
    },
  };
  const state = createHomeClipboardFrameState();
  let generationSequence = 0;
  const context = {
    kind: "app-frame",
    targetId,
    homeToken: `${targetId}-token`,
    origin: "null",
    parentOrigin: "https://home.example",
    source,
    clipboardState: state,
  };
  const host = createHomeClipboardHost({
    clipboard,
    prompt,
    cryptoRef: {
      randomUUID: () => {
        generationSequence += 1;
        return `${targetId}-generation-${generationSequence}`;
      },
    },
    now,
    setTimeoutFn: timers.setTimeoutFn,
    clearTimeoutFn: timers.clearTimeoutFn,
    timeoutMs,
  });
  if (registerSource) {
    host.resetFrame(state, context);
  }
  const event = (data, overrides = {}) => ({
    source,
    origin: "null",
    data,
    ...overrides,
  });
  const results = () =>
    posts.filter(({ message }) => message.type === "home:clipboard-result");
  return {
    context,
    event,
    host,
    posts,
    prompt,
    results,
    source,
    state,
    timers,
  };
}

function requestMessage(f, requestId, {
  operation = "write",
  purpose = "browser.text",
  text = "copy from Browser",
} = {}) {
  const message = {
    type: HOME_CLIPBOARD_REQUEST_TYPE,
    schema: HOME_CLIPBOARD_REQUEST_SCHEMA,
    requestId,
    homeToken: f.context.homeToken,
    parentOrigin: f.context.parentOrigin,
    generation: f.state.generation,
    operation,
    purpose,
    mime_type: "text/plain",
  };
  if (operation === "write") {
    message.text = text;
  }
  return message;
}

async function flushTasks() {
  await new Promise((resolve) => setImmediate(resolve));
}

test("visible Home action gates exact Browser write and read", async () => {
  const writes = [];
  const f = fixture({
    clipboard: {
      async writeText(text) {
        writes.push(text);
      },
      async readText() {
        return "paste into Browser";
      },
    },
  });

  const write = requestMessage(f, "write:1");
  assert.equal(f.host.handle(f.event(write), f.context, write), true);
  assert.deepEqual(writes, []);
  assert.deepEqual(f.prompt.requests, [{
    requestId: "write:1",
    targetId: "browser",
    operation: "write",
    purpose: "browser.text",
  }]);
  f.prompt.allow();
  await flushTasks();
  assert.deepEqual(writes, ["copy from Browser"]);
  assert.equal(f.results()[0].message.ok, true);

  const read = requestMessage(f, "read:1", {
    operation: "read",
    purpose: "browser.text",
  });
  f.host.handle(f.event(read), f.context, read);
  f.prompt.allow();
  await flushTasks();
  assert.equal(f.results()[1].message.text, "paste into Browser");
  assert.equal(f.state.inFlight, null);
  assert.equal(f.timers.size(), 0);
});

test("closed target and purpose policy accepts only approved writes", async () => {
  const cases = [
    ["chat-room", "profile.id", "did:key:zProfile"],
    ["wallet", "wallet.address", "0x1234"],
    ["wallet", "wallet.recovery-key", '{\n  "schema": "elastos.wallet.recovery-key/v1"\n}'],
    ["wallet-walletconnect", "wallet.address", "0x3456"],
    ["library", "resource.uri", "object:private/document-1"],
    ["library", "resource.identifier", "bafy-library-content"],
    ["assistant", "transcript.markdown", "# Assistant transcript\n\n## User\n\nHello"],
    ["assistant", "message.text", "**Reply** with `code`\n\n```js\nconst x = 1;\n```"],
    ["custody", "custody.identifier", "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK"],
    ["custody", "custody.fingerprint", `sha256:${"ab".repeat(32)}`],
  ];
  for (const [targetId, purpose, text] of cases) {
    const writes = [];
    const f = fixture({
      targetId,
      clipboard: { async writeText(value) { writes.push(value); } },
    });
    const message = requestMessage(f, `${targetId}:1`, { purpose, text });
    f.host.handle(f.event(message), f.context, message);
    assert.equal(writes.length, 0);
    f.prompt.allow();
    await flushTasks();
    assert.deepEqual(writes, [text]);
    assert.equal(f.results()[0].message.targetId, targetId);
    assert.equal(f.results()[0].message.purpose, purpose);
  }
});

test("Assistant prompts are explicit and do not render conversation text", async () => {
  function node() {
    const listeners = new Map();
    return {
      hidden: true,
      textContent: "",
      addEventListener(type, listener) {
        listeners.set(type, listener);
      },
      click() {
        listeners.get("click")?.();
      },
      setAttribute() {},
      focus() {},
    };
  }
  for (const [purpose, titleText, copyText] of [
    ["transcript.markdown", /Assistant transcript/, /Markdown/],
    ["message.text", /^Copy from Assistant\?$/, /Assistant conversation/],
  ]) {
    const root = node();
    const title = node();
    const copy = node();
    const allowButton = node();
    const conversation = "# Assistant transcript\n\n## User\n\nprivate text";
    const prompt = createHomeClipboardPrompt({
      root,
      title,
      copy,
      allowButton,
      cancelButton: node(),
    });
    const decision = prompt.request({
      requestId: `assistant:${purpose}`,
      targetId: "assistant",
      operation: "write",
      purpose,
      text: conversation,
    });
    assert.match(title.textContent, titleText);
    assert.match(copy.textContent, copyText);
    assert.equal(`${title.textContent}${copy.textContent}`.includes("private text"), false);
    allowButton.click();
    assert.equal(await decision, true);
  }
});
test("Clipboard prompt never stacks on Home's web-link sheet", async () => {
  function node() {
    return { hidden: true, textContent: "", addEventListener() {}, setAttribute() {}, focus() {} };
  }
  let linkSheetShown = true;
  const root = node();
  const prompt = createHomeClipboardPrompt({
    root,
    title: node(),
    copy: node(),
    allowButton: node(),
    cancelButton: node(),
    otherSheetShown: () => linkSheetShown,
  });
  const request = {
    requestId: "wallet:1",
    targetId: "wallet",
    operation: "write",
    purpose: "wallet.address",
  };
  await assert.rejects(prompt.request(request), { code: "busy" });
  assert.equal(root.hidden, true);
  linkSheetShown = false;
  prompt.request({ ...request, requestId: "wallet:2" });
  assert.equal(root.hidden, false);
});
test("Recovery Key prompt classifies secret material without receiving its payload", async () => {
  function node() {
    const listeners = new Map();
    return {
      hidden: true,
      textContent: "",
      addEventListener(type, listener) {
        listeners.set(type, listener);
      },
      click() {
        listeners.get("click")?.();
      },
      setAttribute() {},
      focus() {},
    };
  }
  const root = node();
  const title = node();
  const copy = node();
  const allowButton = node();
  const cancelButton = node();
  const prompt = createHomeClipboardPrompt({
    root,
    title,
    copy,
    allowButton,
    cancelButton,
  });
  const secret = "private_key_hex:do-not-render";
  const decision = prompt.request({
    requestId: "secret:1",
    targetId: "wallet",
    operation: "write",
    purpose: "wallet.recovery-key",
    text: secret,
  });
  assert.match(title.textContent, /Recovery Key/);
  assert.match(copy.textContent, /secret material/);
  assert.equal(`${title.textContent}${copy.textContent}`.includes(secret), false);
  await assert.rejects(
    prompt.request({
      requestId: "concurrent:1",
      targetId: "browser",
      operation: "write",
      purpose: "browser.text",
    }),
    (error) => error?.code === "busy",
  );
  allowButton.click();
  assert.equal(await decision, true);
});

test("Library identifier prompt is explicit and does not receive its value", async () => {
  function node() {
    const listeners = new Map();
    return {
      hidden: true,
      textContent: "",
      addEventListener(type, listener) {
        listeners.set(type, listener);
      },
      click() {
        listeners.get("click")?.();
      },
      setAttribute() {},
      focus() {},
    };
  }
  const root = node();
  const title = node();
  const copy = node();
  const allowButton = node();
  const identifier = "bafy-do-not-render";
  const prompt = createHomeClipboardPrompt({
    root,
    title,
    copy,
    allowButton,
    cancelButton: node(),
  });
  const decision = prompt.request({
    requestId: "identifier:1",
    targetId: "library",
    operation: "write",
    purpose: "resource.identifier",
    text: identifier,
  });
  assert.match(title.textContent, /Library identifier/);
  assert.match(copy.textContent, /technical identifier/);
  assert.equal(`${title.textContent}${copy.textContent}`.includes(identifier), false);
  allowButton.click();
  assert.equal(await decision, true);
});

test("Home's question about this device's ID uses the words of System", () => {
  const texts = () => ({ hidden: true, textContent: "", addEventListener() {}, setAttribute() {}, focus() {} });
  const [title, copy, allowButton] = [texts(), texts(), texts()];
  const prompt = createHomeClipboardPrompt({ root: texts(), title, copy, allowButton, cancelButton: texts() });
  void prompt.request({ requestId: "id:1", targetId: "system", operation: "write", purpose: "identity.did" });
  const words = [title.textContent, copy.textContent, allowButton.textContent].join(" ");
  assert.match(title.textContent, /^Copy the ID of the computer that runs Home\?$/);
  assert.doesNotMatch(words, /\b(?:DID|Carrier|Internet|network)\b/i, words);
});

test("malformed, substituted, oversized, and unsupported requests fail closed", () => {
  const f = fixture();
  const oversized = "a".repeat(MAX_HOME_CLIPBOARD_TEXT_UTF8_BYTES + 1);
  const oversizedPurpose = "p".repeat(
    MAX_HOME_CLIPBOARD_PURPOSE_CODE_UNITS + 1,
  );
  const base = requestMessage(f, "bad:base");
  const messages = [
    { ...base, requestId: "bad:target", targetId: "wallet" },
    { ...base, requestId: "bad:token", homeToken: "substituted" },
    { ...base, requestId: "bad:origin", parentOrigin: "https://attacker.example" },
    { ...base, requestId: "bad:generation", generation: "clipboard:stale" },
    { ...base, requestId: "bad:schema", schema: "wrong/v1" },
    { ...base, requestId: "bad:purpose", purpose: "wallet.address" },
    { ...base, requestId: "bad:proto", purpose: "__proto__" },
    { ...base, requestId: "bad:constructor", purpose: "constructor" },
    { ...base, requestId: "bad:to-string", purpose: "toString" },
    { ...base, requestId: "bad:purpose-size", purpose: oversizedPurpose },
    { ...base, requestId: "bad:operation-size", operation: oversizedPurpose },
    { ...base, requestId: "bad:mime", mime_type: "text/html" },
    { ...base, requestId: "bad:oversized", text: oversized },
    { ...base, requestId: "bad:extra", extra: true },
  ];
  for (const message of messages) {
    f.host.handle(f.event(message), f.context, message);
  }
  assert.equal(f.prompt.requests.length, 0);
  assert.equal(f.results().length, messages.length);
  assert.ok(f.results().every(({ message }) => message.error === "malformed"));
  for (const requestId of [
    "bad:proto",
    "bad:constructor",
    "bad:to-string",
    "bad:purpose-size",
  ]) {
    const result = f.results().find(({ message }) =>
      message.requestId === requestId
    )?.message;
    assert.equal(result?.purpose, "invalid");
    assert.equal(JSON.stringify(result).includes(oversizedPurpose), false);
  }
  const oversizedOperationResult = f.results().find(({ message }) =>
    message.requestId === "bad:operation-size"
  ).message;
  assert.equal(oversizedOperationResult.operation, "write");
  assert.equal(oversizedOperationResult.purpose, "browser.text");
  assert.equal(
    JSON.stringify(oversizedOperationResult).includes(oversizedPurpose),
    false,
  );
  assert.equal(
    Object.hasOwn(
      f.results().find(({ message }) =>
        message.requestId === "bad:oversized"
      ).message,
      "text",
    ),
    false,
  );

  const wallet = fixture({ targetId: "wallet" });
  const deniedRead = requestMessage(wallet, "wallet:read", {
    operation: "read",
    purpose: "wallet.address",
  });
  const invalidAddress = requestMessage(wallet, "wallet:space", {
    purpose: "wallet.address",
    text: "0x12 34",
  });
  wallet.host.handle(wallet.event(deniedRead), wallet.context, deniedRead);
  wallet.host.handle(wallet.event(invalidAddress), wallet.context, invalidAddress);
  assert.equal(wallet.prompt.requests.length, 0);
  assert.equal(wallet.results().length, 2);

  const library = fixture({ targetId: "library" });
  const rawCid = requestMessage(library, "library:raw", {
    purpose: "resource.uri",
    text: "bafy-not-a-uri",
  });
  library.host.handle(library.event(rawCid), library.context, rawCid);
  assert.equal(library.results()[0].message.error, "malformed");
});

test("inherited targets and malformed envelopes are denied without throwing", () => {
  for (const targetId of ["__proto__", "constructor", "toString"]) {
    const f = fixture({ targetId, registerSource: false });
    assert.doesNotThrow(() => f.host.resetFrame(f.state, f.context));
    assert.equal(f.host.resetFrame(f.state, f.context), false);
    assert.equal(f.state.retired, true);
  }

  const f = fixture();
  for (const malformed of [null, undefined, "", [], 7]) {
    assert.doesNotThrow(() =>
      f.host.handle(f.event(malformed), f.context, malformed)
    );
    assert.equal(f.host.handle(f.event(malformed), f.context, malformed), false);
  }
  const inheritedEnvelope = Object.create({
    type: HOME_CLIPBOARD_REQUEST_TYPE,
    requestId: "inherited:1",
  });
  assert.equal(
    f.host.handle(
      f.event(inheritedEnvelope),
      f.context,
      inheritedEnvelope,
    ),
    false,
  );
  assert.equal(f.results().length, 0);
});

test("wrong source, wrong opaque origin, or unregistered frame has no authority", () => {
  const f = fixture({ registerSource: false });
  const message = requestMessage(f, "unregistered:1");
  f.host.handle(f.event(message), f.context, message);
  assert.equal(f.posts.length, 0);

  f.host.resetFrame(f.state, f.context);
  f.host.handle(f.event(message, { source: {} }), f.context, message);
  f.host.handle(
    f.event(message, { origin: "https://attacker.example" }),
    f.context,
    message,
  );
  assert.equal(f.prompt.requests.length, 0);
  assert.equal(f.results().length, 0);
});

test("concurrency, cancellation, timeout, and replay are deterministic", async () => {
  const f = fixture({
    clipboard: { async writeText() {} },
    timeoutMs: 25,
  });
  const first = requestMessage(f, "serial:1");
  const concurrent = requestMessage(f, "serial:2", { text: "second" });
  f.host.handle(f.event(first), f.context, first);
  f.host.handle(f.event(concurrent), f.context, concurrent);
  assert.equal(f.results()[0].message.error, "busy");
  f.prompt.allow();
  await flushTasks();
  assert.equal(f.results()[1].message.ok, true);
  f.host.handle(f.event(first), f.context, first);
  assert.equal(f.results()[2].message.error, "replay");

  const cancelled = requestMessage(f, "cancel:1");
  f.host.handle(f.event(cancelled), f.context, cancelled);
  f.prompt.allow(false);
  await flushTasks();
  assert.equal(f.results()[3].message.error, "cancelled");

  const timedOut = requestMessage(f, "timeout:1");
  f.host.handle(f.event(timedOut), f.context, timedOut);
  f.timers.fireDelay(25);
  await flushTasks();
  assert.equal(f.results()[4].message.error, "timeout");
  assert.equal(f.state.inFlight, null);
});

test("teardown clears text-free state, replay memory, and lifecycle generation", async () => {
  const f = fixture();
  const message = requestMessage(f, "retire:1", { text: "ephemeral" });
  f.host.handle(f.event(message), f.context, message);
  assert.equal(Object.hasOwn(f.state.inFlight, "text"), false);
  const generation = f.state.generation;
  f.host.retireFrame(f.state);
  await flushTasks();
  assert.equal(f.state.inFlight, null);
  assert.equal(f.state.replayIds.size, 0);
  assert.equal(f.state.retired, true);
  assert.equal(f.state.generation, "");
  assert.equal(f.results().length, 0);

  f.host.resetFrame(f.state, f.context);
  assert.equal(f.state.retired, false);
  assert.notEqual(f.state.generation, generation);
});

test("replay memory remains bounded", async () => {
  const f = fixture({ clipboard: { async writeText() {} } });
  for (let index = 0; index <= MAX_HOME_CLIPBOARD_REPLAY_IDS; index += 1) {
    const message = requestMessage(f, `bounded:${index}`, {
      text: String(index),
    });
    f.host.handle(f.event(message), f.context, message);
    f.prompt.allow();
    await flushTasks();
  }
  assert.equal(f.state.replayIds.size, MAX_HOME_CLIPBOARD_REPLAY_IDS);
  assert.equal(f.state.replayIds.has("bounded:0"), false);
});

test("pool_address_purpose_accepts_up_to_its_cap_and_has_its_own_prompt", async () => {
  const {
    MAX_HOME_CLIPBOARD_POOL_ADDRESS_UTF8_BYTES,
    homeClipboardOperationAllowed,
    homeClipboardValidWriteText,
  } = await import("./home-clipboard-protocol.js");
  assert.equal(MAX_HOME_CLIPBOARD_POOL_ADDRESS_UTF8_BYTES, 4096);
  const prefix = "elastos-pool:";
  const atCap = `${prefix}${"A".repeat(MAX_HOME_CLIPBOARD_POOL_ADDRESS_UTF8_BYTES - prefix.length)}`;
  for (const address of [`${prefix}AbC-_09`, atCap]) {
    assert.equal(homeClipboardValidWriteText("custody", "custody.pool_address", address), true);
  }
  for (const denied of [
    "",
    prefix,
    `${atCap}A`,
    `${prefix}AbC=`,
    `${prefix}Ab Cd`,
    `${prefix}AbC\n`,
    ` ${prefix}AbC`,
    "elastos-node-card:v1:AbC",
    "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK",
  ]) {
    assert.equal(
      homeClipboardValidWriteText("custody", "custody.pool_address", denied),
      false,
      JSON.stringify(denied),
    );
  }
  assert.equal(homeClipboardOperationAllowed("custody", "custody.pool_address", "write"), true);
  assert.equal(homeClipboardOperationAllowed("custody", "custody.pool_address", "read"), false);
  assert.equal(homeClipboardOperationAllowed("library", "custody.pool_address", "write"), false);

  // Its own prompt, not the identifier's.
  function node() {
    const listeners = new Map();
    return {
      hidden: true,
      textContent: "",
      addEventListener(type, listener) {
        listeners.set(type, listener);
      },
      click() {
        listeners.get("click")?.();
      },
      setAttribute() {},
      focus() {},
    };
  }
  const title = node();
  const copy = node();
  const allowButton = node();
  const prompt = createHomeClipboardPrompt({
    root: node(),
    title,
    copy,
    allowButton,
    cancelButton: node(),
  });
  const decision = prompt.request({
    requestId: "custody:pool-address",
    targetId: "custody",
    operation: "write",
    purpose: "custody.pool_address",
    text: `${prefix}AbC`,
  });
  assert.equal(title.textContent, "Copy pool address?");
  assert.match(copy.textContent, /pool address/);
  assert.doesNotMatch(copy.textContent, /identifier/);
  assert.equal(allowButton.textContent, "Copy address");
  allowButton.click();
  assert.equal(await decision, true);
});


test("Escape cancels the clipboard prompt and Cancel holds focus", async () => {
  function node() {
    const listeners = new Map();
    return {
      hidden: true,
      textContent: "",
      focused: false,
      addEventListener(type, listener) {
        listeners.set(type, listener);
      },
      click() {
        listeners.get("click")?.();
      },
      setAttribute() {},
      focus() {
        this.focused = true;
      },
    };
  }
  const windowListeners = [];
  const previousDocument = globalThis.document;
  const previousWindow = globalThis.window;
  globalThis.window = {
    addEventListener(type, listener) {
      windowListeners.push({ type, listener });
    },
  };
  try {
    const root = node();
    const allowButton = node();
    const cancelButton = node();
    const prompt = createHomeClipboardPrompt({
      root,
      title: node(),
      copy: node(),
      allowButton,
      cancelButton,
    });
    const decision = prompt.request({
      requestId: "secret:escape",
      targetId: "wallet",
      operation: "write",
      purpose: "wallet.recovery-key",
      text: "private_key_hex:do-not-render",
    });
    assert.equal(cancelButton.focused, true, "Cancel holds focus");
    assert.equal(allowButton.focused, false);
    const escape = windowListeners.find((entry) => entry.type === "keydown");
    assert.ok(escape, "the clipboard prompt listens for Escape");
    // A question that lies over it gets the press.
    globalThis.document = { querySelectorAll: (selector) => selector.startsWith("dialog") ? [{}] : [root] };
    escape.listener({ key: "Escape", preventDefault() { throw new Error("the press of another question"); } });
    assert.equal(root.hidden, false);
    globalThis.document = { querySelectorAll: (selector) => selector.startsWith("dialog") ? [] : [root] };
    let kept = 0;
    escape.listener({ key: "Escape", preventDefault() {}, stopImmediatePropagation() { kept += 1; } });
    assert.equal(kept, 1, "the press answers no second question");
    assert.equal(await decision, false, "Escape means no");
    assert.equal(root.hidden, true);
  } finally {
    if (previousDocument === undefined) delete globalThis.document;
    else globalThis.document = previousDocument;
    if (previousWindow === undefined) delete globalThis.window;
    else globalThis.window = previousWindow;
  }
});

test("Home sign-in copies only bounded connection links from the top-level page", async () => {
  const top = {}; top.top = top;
  const writes = [];
  const clipboard = { async writeText(text) { writes.push(text); } };
  const uri = `wc:${"a".repeat(64)}@2?relay-protocol=irn&symKey=${"b".repeat(64)}`;
  await copyHomeWalletConnectionLink(uri, { windowRef: top, clipboard });
  for (const text of ["https://example.com", "wc:invalid", uri + " ", uri + "a".repeat(65536)]) {
    await assert.rejects(copyHomeWalletConnectionLink(text, { windowRef: top, clipboard }));
  }
  await assert.rejects(copyHomeWalletConnectionLink(uri, { windowRef: { top }, clipboard }));
  assert.deepEqual(writes, [uri]);
});

test("a recovery key is copied only by Home's top page, and nothing else goes this way", async () => {
  const written = [];
  const clipboard = { writeText: async (text) => { written.push(text); } };
  const top = {};
  top.top = top;
  const key = JSON.stringify({ schema: "elastos.wallet.recovery-key/v1", private_key_hex: "ab" });
  await copyHomeRecoveryKey(key, { windowRef: top, clipboard });
  assert.deepEqual(written, [key]);
  for (const other of ["text", "{}", JSON.stringify({ schema: "other" }), null, `${key.slice(0, -1)},"note":"${"x".repeat(5000)}"}`]) {
    await assert.rejects(copyHomeRecoveryKey(other, { windowRef: top, clipboard }));
  }
  await assert.rejects(copyHomeRecoveryKey(key, { windowRef: { top }, clipboard }));
  assert.equal(written.length, 1);
});

// A clipboard as this device has it: every program writes to it, and only some browsers let a page look.
function deviceClipboard(state, text = "") {
  return {
    text, reads: 0, writes: 0,
    navigator() {
      return {
        permissions: { query: async ({ name }) => {
          assert.equal(name, "clipboard-read");
          if (state === "unknown") throw new TypeError("no such permission");
          return { state };
        } },
        clipboard: {
          readText: async () => { this.reads += 1; return this.text; },
          writeText: async (text) => { this.writes += 1; this.text = text; },
        },
      };
    },
  };
}

test("Home takes back only what it copied itself, and looks only where it may", async () => {
  const previousWindow = globalThis.window, kept = new Map();
  globalThis.window = { localStorage: { setItem: (key, value) => { kept.set(key, value); } } };
  globalThis.window.top = globalThis.window;
  try {
    const key = '{\n  "private_key_hex": "secret"\n}';
    await copyShownText(key, { clipboard: deviceClipboard("granted").navigator().clipboard });
    const print = kept.get(COPIED_KEY);
    assert.deepEqual([...kept.keys()], [COPIED_KEY]);
    assert.ok(print && !print.includes("secret"));
    for (const [name, state, there, gone, left, reads] of [
      ["still there", "granted", key, true, "", 1],
      ["still there, with the line ends of Windows", "granted", key.replaceAll("\n", "\r\n"), true, "", 1],
      ["replaced in another program", "granted", "a password", true, "a password", 1],
      ["nobody has allowed it", "prompt", key, false, key, 0],
      ["somebody has refused it", "denied", key, false, key, 0],
      ["the browser does not know the question", "unknown", key, false, key, 0],
    ]) {
      const device = deviceClipboard(state, there);
      assert.equal(await takeBackCopied(print, device.navigator()), gone, name);
      assert.deepEqual([device.text, device.reads], [left, reads], name);
    }
    const refused = deviceClipboard("granted", key).navigator();
    refused.clipboard.readText = async () => { throw new Error("not focused"); };
    assert.equal(await takeBackCopied(print, refused), false);
    assert.equal(await takeBackCopied(print, {}), false);
    // A copy that the browser refused leaves the note of the one before.
    await assert.rejects(copyShownText("other", { clipboard: { writeText: async () => { throw new Error("no"); } } }));
    assert.equal(kept.get(COPIED_KEY), print);
  } finally {
    if (previousWindow === undefined) delete globalThis.window;
    else globalThis.window = previousWindow;
  }
});

test("an empty text leaves no note, also not the one before", async () => {
  const previousWindow = globalThis.window, kept = new Map(), device = deviceClipboard("granted");
  globalThis.window = { localStorage: { setItem: (key, value) => { kept.set(key, value); }, removeItem: (key) => { kept.delete(key); } } };
  globalThis.window.top = globalThis.window;
  try {
    const { clipboard } = device.navigator();
    for (const before of ["", "a secret"]) {
      if (before) await copyShownText(before, { clipboard });
      assert.equal(kept.size, before ? 1 : 0);
      const f = fixture({ clipboard }), message = requestMessage(f, `write:empty${before.length}`, { text: "" });
      f.host.handle(f.event(message), f.context, message);
      f.prompt.allow();
      await flushTasks();
      // A print takes longer than the write itself.
      await crypto.subtle.digest("SHA-256", new Uint8Array(1));
      await flushTasks();
      assert.deepEqual([device.text, kept.size], ["", 0]);
    }
  } finally {
    if (previousWindow === undefined) delete globalThis.window;
    else globalThis.window = previousWindow;
  }
});

test("what is copied at the sign-in picture leaves no note, and replaces the one before", async () => {
  const previousWindow = globalThis.window, kept = new Map(), device = deviceClipboard("granted"), heard = [];
  globalThis.window = { dispatchEvent: ({ type }) => heard.push([type, kept.size]),
    localStorage: { setItem: (key, value) => { kept.set(key, value); }, removeItem: (key) => { kept.delete(key); } } };
  globalThis.window.top = globalThis.window;
  try {
    const { clipboard } = device.navigator(), uri = `wc:${"a".repeat(64)}@2?relay-protocol=irn&symKey=${"b".repeat(64)}`;
    await copyShownText("of somebody who left", { clipboard });
    assert.equal(kept.size, 1);
    const refused = { writeText: async () => { throw new Error("no"); } };
    await assert.rejects(copyHomeWalletConnectionLink(uri, { clipboard: refused, noted: false }));
    assert.deepEqual([kept.size, heard], [1, []], "it is still there");
    await copyHomeWalletConnectionLink(uri, { clipboard, noted: false });
    assert.deepEqual([device.text, kept.size, heard], [uri, 0, [["storage", 0]]]);
  } finally {
    if (previousWindow === undefined) delete globalThis.window;
    else globalThis.window = previousWindow;
  }
});

test("each way in which Home copies leaves its note, and a read or a refused copy leaves none", async () => {
  const previousWindow = globalThis.window, kept = [], device = deviceClipboard("granted");
  let letGo;
  globalThis.window = { localStorage: { setItem: (key, value) => { kept.push([key, value]); letGo(); } } };
  globalThis.window.top = globalThis.window;
  try {
    const { clipboard } = device.navigator(), uri = `wc:${"a".repeat(64)}@2?relay-protocol=irn&symKey=${"b".repeat(64)}`;
    const ask = (id, options, { pressed = false, answer } = {}) => {
      const f = fixture({ clipboard });
      if (pressed) f.prompt.busy = () => false;
      const message = requestMessage(f, id, options);
      f.host.handle(f.event(message, pressed ? { userActivation: { isActive: true } } : {}), f.context, message);
      if (!pressed) f.prompt.allow(answer);
      return f;
    };
    for (const [text, copy] of [
      ["after Home's question", () => ask("write:asked", { text: "after Home's question" })],
      ["after a press", () => ask("write:pressed", { text: "after a press" }, { pressed: true })],
      ["shown by Home", () => copyShownText("shown by Home", { clipboard })],
      [uri, () => copyHomeWalletConnectionLink(uri, { clipboard })],
    ]) {
      const noted = new Promise((done) => { letGo = done; }), before = kept.length;
      copy();
      await noted;
      assert.equal(device.text, text);
      assert.equal(kept.length, before + 1);
      assert.equal(kept.at(-1)[0], COPIED_KEY);
      assert.equal(await takeBackCopied(kept.at(-1)[1], device.navigator()), true);
      assert.equal(device.text, "", text);
    }
    ask("read:1", { operation: "read" });
    ask("write:no", {}, { answer: false });
    await flushTasks();
    assert.equal(kept.length, 4);
  } finally {
    if (previousWindow === undefined) delete globalThis.window;
    else globalThis.window = previousWindow;
  }
});
