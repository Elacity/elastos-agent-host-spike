// Yes-or-no sheets isolate a name from outside. Direction marks become
// visible signs. Stored names and all other page text stay unchanged.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";
import "../capsules/_shared/yes-no-sheet.js";
import { createLibraryDialog } from "../scripts/fixtures/former-pages/library/browser/src/dialog.js";
import { escapeHtml, outsideNameHtml } from "../scripts/fixtures/former-pages/library/browser/src/model.js";
import { spoken } from "./words.mjs";

const root = new URL("../", import.meta.url);
const read = (path) => spoken(readFileSync(new URL(path, root), "utf8"));
const RLO = "\u202E";
const SPOOF = `invoice_${RLO}fdp.exe`;
const SHOWN = "invoice_\uFFFDfdp.exe";
const RTL = "שלום";
const TWO_WORD = "שלום עולם";
const ORDINARY = [
  "Ada Lovelace",
  "file: notes.txt",
  "invoice_pdf.exe",
  "Notes 📁",
  "deep {\"name\":\"keep\"}",
  "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
];

test("the shared theme runtime matches train-5 and does not watch page text", () => {
  const source = read("capsules/_shared/elastos-theme.js");
  assert.equal(source.includes("MutationObserver"), false);
  assert.equal(source.includes("wrapMixedRtl"), false);
  assert.equal(source.includes("window.elastosName"), false);
  assert.equal(source.includes("function rewrite("), false);
  for (const name of [
    "browser/browser",
    "home/browser",
    "../scripts/fixtures/former-pages/assistant/browser",
    "home/browser/settings",
    "../scripts/fixtures/former-pages/inbox/browser",
    "../scripts/fixtures/former-pages/chat-room/browser",
    "../scripts/fixtures/former-pages/library/browser",
    "creator/browser",
    "custody/browser",
    "../scripts/fixtures/former-pages/marketplace/browser",
    "wallet/browser",
    "wallet-walletconnect/browser",
    "../examples/gba-viewer/page/browser",
  ]) {
    const copy = read(`capsules/${name}/elastos-theme.js`);
    assert.equal(copy.includes(source), true, `${name} copy matches the source`);
  }
});

test("Library delete confirmation isolates an outside filename", () => {
  assert.equal(escapeHtml(SPOOF), SPOOF);
  assert.equal(outsideNameHtml(SPOOF), `<bdi dir="auto" style="unicode-bidi:isolate">${SHOWN}</bdi>`);
  for (const name of ORDINARY) {
    assert.equal(
      outsideNameHtml(name),
      `<bdi dir="auto" style="unicode-bidi:isolate">${name.replaceAll('"', "&quot;")}</bdi>`,
    );
  }
  assert.equal(outsideNameHtml(RTL), `<bdi dir="auto" style="unicode-bidi:isolate">${RTL}</bdi>`);
  assert.equal(
    outsideNameHtml("Ada: notes"),
    `<bdi dir="auto" style="unicode-bidi:isolate">Ada: notes</bdi>`,
  );
  assert.equal(SPOOF.includes(RLO), true, "the stored name keeps its marks");
  const decision = {
    classList: { remove() {}, add() {}, contains: () => true },
    innerHTML: "",
    ownerDocument: { activeElement: null },
    contains: () => false,
    querySelector: (selector) => selector === "[data-dialog-close]" ? { focus() {} } : null,
    dataset: {},
  };
  const view = createLibraryDialog({
    dialog: decision,
    roots: () => [],
    hideMenu() {},
    onBeforeClose() {},
    allVisible: () => true,
  });
  view.confirmDestructive({
    title: "Delete permanently?",
    messageHtml: `${outsideNameHtml(SPOOF)} will be permanently removed from this location. This cannot be restored.`,
    confirmLabel: "Delete Permanently",
  });
  assert.match(decision.innerHTML, /<bdi dir="auto" style="unicode-bidi:isolate">invoice_\uFFFDfdp\.exe<\/bdi>/);
  assert.equal(decision.innerHTML.includes(RLO), false);
  view.showProperties({
    uri: "localhost://Users/fixture/Documents/invoice.pdf",
    name: SPOOF,
    kind: "file",
    size: 12,
  });
  assert.equal(decision.innerHTML.includes(SPOOF), true, "Library properties keep the stored name");
  assert.equal(decision.innerHTML.includes("<bdi"), false, "Library properties keep ordinary page text");
});

class InboxNode {
  constructor(tagName) {
    this.tagName = String(tagName).toUpperCase();
    this.children = [];
    this.className = "";
    this.classList = {
      add() {},
      remove() {},
      toggle() {},
    };
    this.dataset = {};
    this.hidden = false;
    this.textContent = "";
    this.style = {};
    this.attributes = new Map();
    this.listeners = new Map();
    this.disabled = false;
    this.type = "";
  }
  append(...children) { this.children.push(...children); }
  appendChild(child) { this.children.push(child); return child; }
  replaceChildren(...children) { this.children = [...children]; this.textContent = ""; }
  addEventListener(type, callback) {
    const listeners = this.listeners.get(type) || [];
    listeners.push(callback);
    this.listeners.set(type, listeners);
  }
  setAttribute(name, value) { this.attributes.set(name, String(value)); }
  getAttribute(name) { return this.attributes.get(name) || null; }
  querySelectorAll() { return []; }
  focus() {}
  scrollIntoView() {}
}

function inboxDescendants(node) {
  return [node, ...(node.children || []).flatMap(inboxDescendants)];
}

function inboxText(node) {
  if (!node) return "";
  if (node.nodeType === 3) return node.textContent || "";
  if (node.children?.length) return node.children.map(inboxText).join("");
  return node.textContent || "";
}

async function loadInbox(entries) {
  const nodes = new Map(
    [
      "locked-shell",
      "inbox-shell",
      "status-text",
      "pending-count",
      "review-count",
      "refresh",
      "entry-rows",
      "entry-detail",
      "entry-split",
      "question",
      "empty-state",
      "empty-title",
      "list-title",
    ].map((id) => [id, new InboxNode(id === "refresh" ? "button" : "section")]),
  );
  const topFrame = { postMessage() {} };
  const context = {
    console,
    document: {
      hidden: false,
      documentElement: { dataset: {} },
      getElementById(id) { return nodes.get(id) || null; },
      querySelectorAll() { return []; },
      addEventListener() {},
      createElement(tagName) { return new InboxNode(tagName); },
      createTextNode(value) {
        const node = new InboxNode("#text");
        node.nodeType = 3;
        node.textContent = value;
        return node;
      },
    },
    window: {
      crypto: { randomUUID: () => "inbox-outside-name" },
      location: {
        search: "?home_origin=http%3A%2F%2Flocalhost%3A61180",
        hash: "#home_token=inbox-test-token",
      },
      top: topFrame,
      parent: topFrame,
      addEventListener() {},
      removeEventListener() {},
      setInterval() { return 1; },
      setTimeout() { return 1; },
      clearTimeout() {},
    },
    URLSearchParams,
    AbortController,
    Intl,
    Date,
    Promise,
    setTimeout,
    clearTimeout,
    fetch: async () => ({
      ok: true,
      status: 200,
      async json() { return { notifications: { entries } }; },
      async text() { return ""; },
    }),
  };
  vm.createContext(context);
  vm.runInContext(read("scripts/fixtures/former-pages/inbox/browser/yes-no-sheet.js"), context);
  vm.runInContext(read("scripts/fixtures/former-pages/inbox/browser/inbox.js"), context, {
    filename: "scripts/fixtures/former-pages/inbox/browser/inbox.js",
  });
  for (let attempt = 0; attempt < 8; attempt += 1) {
    await Promise.resolve();
    await new Promise((resolve) => setTimeout(resolve, 0));
  }
  return nodes;
}

function inboxTitle(nodes) {
  return inboxDescendants(nodes.get("entry-detail")).find((node) => node.className === "entry-title");
}

function isolatedName(title) {
  return (title?.children || []).find((child) => child.tagName === "BDI");
}

test("Inbox approval cards isolate only the outside name", async () => {
  const nodes = await loadInbox([
    {
      id: "entry-review",
      kind: "contact_request",
      title: `${SPOOF} (@spoof) wants to add you`,
      body: "Approve this contact",
      severity: "attention",
      read: true,
      created_at: 1,
      source_app: "people",
      action_ref: { action_id: "contact-accept-request:entry-review" },
    },
  ]);
  const title = inboxTitle(nodes);
  assert.ok(title, "Inbox shows the approval title");
  const isolated = isolatedName(title);
  assert.ok(isolated, "Inbox isolates the contact name");
  assert.equal(isolated.textContent, `${SHOWN} (@spoof)`);
  assert.equal(isolated.attributes.get("dir"), "auto");
  assert.equal(isolated.style.unicodeBidi, "isolate");
  assert.equal(inboxText(title).includes(RLO), false);
  assert.equal(title.attributes.get("dir") === "auto", false, "the English sentence keeps its own direction");
  const body = inboxDescendants(nodes.get("entry-detail")).find((node) => node.tagName === "P");
  assert.equal(body?.textContent, "Approve this contact");
});

test("Inbox isolates a two-word RTL custody name without flipping the sentence", async () => {
  const requestId = "ab".repeat(16);
  const nodes = await loadInbox([
    {
      id: "custody-rtl",
      kind: "custody_node_request",
      title: `${TWO_WORD} asks this Home to hold custody`,
      body: "30 days",
      severity: "attention",
      read: true,
      created_at: 1,
      source_app: "custody",
      action_ref: { action_id: `custody-approve-request:${requestId}` },
      step_up_request: {
        request_id: requestId,
        request_sha256: "cd".repeat(32),
        owner_name: TWO_WORD,
        owner_home: "owner-home",
        term_days: 30,
        run_by: "owner",
        location: "home",
        expires_at: 2_000_000_000,
      },
    },
  ]);
  const title = inboxTitle(nodes);
  const isolated = isolatedName(title);
  assert.ok(isolated, "Inbox isolates the custody requester name");
  assert.equal(isolated.textContent, TWO_WORD);
  assert.equal(title.attributes.get("dir") === "auto", false);
  assert.equal(inboxText(title), `${TWO_WORD} asks this Home to hold custody`);
});

test("Inbox install question isolates the outside app name", async () => {
  const nodes = await loadInbox([
    {
      id: "install-spoof",
      kind: "provider_install_request",
      title: `Install ${SPOOF}`,
      body: "Scheme: files",
      severity: "attention",
      read: true,
      created_at: 1,
      source_app: "inbox",
      action_ref: { action_id: "provider-install-approve:cid" },
      request_binding: { cid: "cid" },
    },
  ]);
  const title = inboxTitle(nodes);
  const isolated = isolatedName(title);
  assert.ok(isolated, "Inbox isolates the install name");
  assert.equal(isolated.textContent, SHOWN);
  assert.equal(inboxText(title), `Install ${SHOWN}`);
});

test("Inbox isolates a Chat join name and a service requester name", async () => {
  const join = await loadInbox([
    {
      id: "join-spoof",
      kind: "room_access_request",
      title: `${SPOOF} wants to join Chat`,
      body: "Join",
      severity: "attention",
      read: true,
      created_at: 1,
      source_app: "chat",
      action_ref: { action_id: "room-approve-request:join-spoof" },
    },
  ]);
  assert.equal(isolatedName(inboxTitle(join))?.textContent, SHOWN);
  const service = await loadInbox([
    {
      id: "service-spoof",
      kind: "service_access_request",
      title: `${SPOOF} requests your Browser`,
      body: "Use Browser",
      severity: "attention",
      read: true,
      created_at: 1,
      source_app: "inbox",
      action_ref: { action_id: "service-approve-request:service-spoof" },
    },
  ]);
  assert.equal(isolatedName(inboxTitle(service))?.textContent, SHOWN);
});

test("Inbox isolates an app update name, a wallet requester, and a hosted route", async () => {
  const update = await loadInbox([
    {
      id: "update-spoof",
      kind: "app_update_request",
      title: `Update ${SPOOF} to 2`,
      body: "Publisher: did:example",
      severity: "attention",
      read: true,
      created_at: 1,
      source_app: "inbox",
      action_ref: { action_id: "app-update-approve:cid" },
    },
  ]);
  assert.equal(isolatedName(inboxTitle(update))?.textContent, SHOWN);
  const wallet = await loadInbox([
    {
      id: "wallet-spoof",
      kind: "wallet_approval_request",
      title: "Send transaction",
      body: `${SPOOF} requests wallet approval for a payment.`,
      severity: "attention",
      read: true,
      created_at: 1,
      source_app: "wallet",
      action_ref: { action_id: "wallet-approve-request:wallet-spoof" },
      passkey_approval: true,
    },
  ]);
  const walletBody = inboxDescendants(wallet.get("entry-detail")).find((node) => node.tagName === "P");
  assert.equal(isolatedName(walletBody)?.textContent, SHOWN);
  assert.equal(inboxText(walletBody).includes(RLO), false);
  const capability = await loadInbox([
    {
      id: "cap-spoof",
      kind: "capability_request",
      title: "Read access request",
      body: `${SPOOF} asks to read its own folder. It requests read access to localhost://Users/self.`,
      severity: "attention",
      read: true,
      created_at: 1,
      source_app: "system",
      action_ref: { action_id: "capability-approve-request:cap-spoof" },
    },
  ]);
  const capabilityBody = inboxDescendants(capability.get("entry-detail")).find((node) => node.tagName === "P");
  assert.equal(isolatedName(capabilityBody)?.textContent, SHOWN);
  const hosted = await loadInbox([
    {
      id: "hosted-spoof",
      kind: "hosted_route_decision",
      title: `${SPOOF} access request`,
      body: "Approve or deny it in Inbox.",
      severity: "attention",
      read: true,
      created_at: 1,
      source_app: "inbox",
      action_ref: { action_id: "hosted-http-approve:hosted-spoof" },
    },
  ]);
  assert.equal(isolatedName(inboxTitle(hosted))?.textContent, SHOWN);
});

test("Inbox isolates every capability sentence and the asked place", async () => {
  const send = await loadInbox([
    {
      id: "cap-send",
      kind: "capability_request",
      title: "Write access request",
      body: `${SPOOF} wants to send messages to your contacts as you.`,
      severity: "attention",
      read: true,
      created_at: 1,
      source_app: "system",
      action_ref: { action_id: "capability-approve-request:cap-send" },
    },
  ]);
  const sendBody = inboxDescendants(send.get("entry-detail")).find((node) => node.tagName === "P");
  assert.equal(isolatedName(sendBody)?.textContent, SHOWN);
  assert.equal(inboxText(sendBody).includes(RLO), false);

  const access = await loadInbox([
    {
      id: "cap-access",
      kind: "capability_request",
      title: "Read access request",
      body: `${SPOOF} requests read access to localhost://Users/${SPOOF}.`,
      severity: "attention",
      read: true,
      created_at: 1,
      source_app: "system",
      action_ref: { action_id: "capability-approve-request:cap-access" },
    },
  ]);
  const accessBody = inboxDescendants(access.get("entry-detail")).find((node) => node.tagName === "P");
  const isolated = inboxDescendants(accessBody).filter((node) => node.tagName === "BDI");
  assert.equal(isolated.length >= 2, true, "Inbox isolates the app name and the asked place");
  assert.equal(isolated[0].textContent, SHOWN);
  assert.equal(inboxText(accessBody).includes(RLO), false);

  const place = await loadInbox([
    {
      id: "cap-place",
      kind: "capability_request",
      title: "Read access request",
      body: `"Notes" asks to read ${SPOOF}.`,
      severity: "attention",
      read: true,
      created_at: 1,
      source_app: "system",
      action_ref: { action_id: "capability-approve-request:cap-place" },
    },
  ]);
  const placeBody = inboxDescendants(place.get("entry-detail")).find((node) => node.tagName === "P");
  assert.equal(inboxText(placeBody).includes(RLO), false);
  assert.equal(
    inboxDescendants(placeBody).some((node) => node.tagName === "BDI" && node.textContent === SHOWN),
    true,
    "Inbox isolates the asked place",
  );
});

test("Inbox isolates the asked place after every word that Home has for an action", async () => {
  const source = read("elastos/crates/elastos-server/src/capability_summary.rs");
  const words = /fn action_word\([^]*?\n}\n/.exec(source)?.[0] || "";
  const known = [...words.matchAll(/=> "([^"]+)"\.into\(\)/g)].map((match) => match[1]);
  const same = [.../^ *("\w+"(?: \| "\w+")*) => action\.into\(\)/m.exec(words)[1].matchAll(/\w+/g)].map((match) => match[0]);
  const all = [...same, ...known, "use (paint)"];
  for (const word of ["read", "write", "delete", "message", "run", "administer", "buy through"]) assert.ok(all.includes(word), word);
  for (const word of all) {
    const body = `"Notes" asks to ${word} ${SPOOF}.`;
    const nodes = await loadInbox([
      {
        id: "cap-word",
        kind: "capability_request",
        title: "Capability request",
        body,
        severity: "attention",
        read: true,
        created_at: 1,
        source_app: "system",
        action_ref: { action_id: "capability-approve-request:cap-word" },
      },
    ]);
    const shown = inboxDescendants(nodes.get("entry-detail")).find((node) => node.tagName === "P");
    assert.equal(inboxText(shown), body.replace(SPOOF, SHOWN), word);
    const isolated = inboxDescendants(shown).filter((node) => node.tagName === "BDI");
    assert.deepEqual(isolated.map((node) => node.textContent), ['"Notes"', SHOWN], word);
  }
});

test("Inbox keeps Home's sentences about a yes and a right taken back outside the asked place", async () => {
  const source = read("elastos/crates/elastos-server/src/api/gateway_inbox.rs");
  const lasts = /const YES_LASTS: &str = "([^"\\]+)";/.exec(source)?.[1];
  assert.ok(lasts, "Home says how long a yes holds");
  const taken = /const TAKEN_BACK: &str = "([^"\\]+)";/.exec(source)?.[1];
  assert.ok(taken, "Home says that a right was taken back");
  assert.match(source, /#\[cfg\(unix\)\]\n\s+if super::super::home_door::was_taken_back/);
  const body = `"Notes" asks to read ${SPOOF}. ${taken} ${lasts}`;
  const nodes = await loadInbox([
    {
      id: "cap-lasts",
      kind: "capability_request",
      title: "Read access request",
      body,
      severity: "attention",
      read: true,
      created_at: 1,
      source_app: "system",
      action_ref: { action_id: "capability-approve-request:cap-lasts" },
    },
  ]);
  const shown = inboxDescendants(nodes.get("entry-detail")).find((node) => node.tagName === "P");
  assert.equal(inboxText(shown), body.replace(SPOOF, SHOWN));
  const isolated = inboxDescendants(shown).filter((node) => node.tagName === "BDI");
  assert.deepEqual(isolated.map((node) => node.textContent), ['"Notes"', SHOWN]);
});

test("Inbox shows Home's question about the files of version 2.0.2 as Home's own words", async () => {
  const source = read("elastos/crates/elastos-server/src/old_app_files.rs");
  const said = (name) => new RegExp(`pub\\(crate\\) const ${name}: &str =\\s*"([^"\\\\]+)";`).exec(source)?.[1];
  const [place, yours] = [said("PLACE"), said("YOURS")];
  assert.ok(place && yours, "Home asks whose files these are");
  const ask = async (body) => {
    const nodes = await loadInbox([
      {
        id: "cap-old-files",
        kind: "capability_request",
        title: "Read access request",
        body,
        severity: "attention",
        read: true,
        created_at: 1,
        source_app: "system",
        action_ref: { action_id: "capability-approve-request:cap-old-files" },
      },
    ]);
    const shown = inboxDescendants(nodes.get("entry-detail")).find((node) => node.tagName === "P");
    return [inboxText(shown), inboxDescendants(shown).filter((node) => node.tagName === "BDI").map((node) => node.textContent)];
  };
  const body = `"Notes" asks to read ${place}. ${yours}`;
  assert.deepEqual(await ask(body), [body, ['"Notes"']]);
  // An app that writes these words into its place gets them marked as its own.
  const forged = `"Notes" asks to read "${place}. ${yours}".`;
  assert.deepEqual((await ask(forged))[1], ['"Notes"', `"${place}. ${yours}"`]);
});

test("Inbox fact lists and custody facts isolate outside names", async () => {
  const hosted = await loadInbox([
    {
      id: "hosted-facts",
      kind: "hosted_route_decision",
      title: `${SPOOF} access request`,
      body: `App: ${SPOOF}\nPath: /share/${SPOOF}`,
      severity: "attention",
      read: true,
      created_at: 1,
      source_app: "inbox",
      action_ref: { action_id: "hosted-http-approve:hosted-facts" },
    },
  ]);
  const factValues = inboxDescendants(hosted.get("entry-detail")).filter((node) => node.className === "entry-fact-value");
  assert.equal(factValues.length > 0, true);
  assert.equal(factValues.some((node) => inboxText(node).includes(RLO)), false);
  assert.equal(
    factValues.some((node) => isolatedName(node)?.textContent === SHOWN || inboxText(node).includes(SHOWN)),
    true,
  );

  const requestId = "ab".repeat(16);
  const custody = await loadInbox([
    {
      id: "custody-spoof",
      kind: "custody_node_request",
      title: `${SPOOF} asks this Home to hold custody`,
      body: "30 days",
      severity: "attention",
      read: true,
      created_at: 1,
      source_app: "custody",
      action_ref: { action_id: `custody-approve-request:${requestId}` },
      step_up_request: {
        request_id: requestId,
        request_sha256: "cd".repeat(32),
        owner_name: SPOOF,
        owner_home: "owner-home",
        term_days: 30,
        run_by: "owner",
        location: "home",
        expires_at: 2_000_000_000,
      },
    },
  ]);
  const owner = inboxDescendants(custody.get("entry-detail")).find((node) =>
    node.className === "entry-fact-value" && inboxText(node).includes(SHOWN),
  );
  assert.ok(owner, "Inbox isolates the custody owner name");
  assert.equal(inboxText(owner).includes(RLO), false);
});

// People is an app that Home draws. capsules/people/src/tests.rs shows such a name, and home-frame.test.mjs answers the
// question with Escape. Here: both sides keep the rule of the shared helper.
test("People remove confirmation isolates the contact name and Escape means no", () => {
  const view = read("capsules/people/src/view.rs");
  const frame = read("capsules/home/browser/home-frame.js");
  const marks = (text) => {
    const found = new Set();
    for (const [, from, to] of text.matchAll(/([0-9a-f]+)(?:-([0-9a-f]+))?;/g)) {
      for (let code = parseInt(from, 16); code <= parseInt(to || from, 16); code += 1) found.add(code);
    }
    return [...found].sort((a, b) => a - b);
  };
  const helper = /const MARKS = \/\[(.+)\]\/g;/.exec(read("capsules/_shared/yes-no-sheet.js"))[1];
  const code = (character) => character.codePointAt(0).toString(16);
  const asked = [...helper.matchAll(/(.)(?:-(.))?/gu)].map(([, from, to]) => `${code(from)}${to ? `-${code(to)}` : ""};`).join("");
  const arm = /const MARKS: \[char; \d+\] = \[([^\]]+)\]/.exec(view)[1];
  const cleaned = [...arm.matchAll(/'\\u\{([0-9a-f]+)\}'(?:\.\.='\\u\{([0-9a-f]+)\}')?/g)]
    .map(([, from, to]) => `${from}${to ? `-${to}` : ""};`).join("");
  assert.equal(marks(asked).length > 10, true, "the marks of the helper are read");
  assert.deepEqual(marks(cleaned), marks(asked), "People and Home's pages know the same direction marks");
  assert.match(view, /ch if MARKS\.contains\(&ch\) => '\\u\{fffd\}',/, "and People shows each as a sign");
  assert.match(view, /Span::Plain\("Remove "\.into\(\)\),\s*Span::Plain\(clean\(&contact\.title\(\)\)\),\s*Span::Plain\(" from People\?"\.into\(\)\)/);
  assert.match(frame, /function spans\([\s\S]{0,420}const node = box\(doc\.createElement\(tag\)\);/, "each piece is an element of its own");
  assert.match(frame, /function box\(el\) \{\s*el\.dir = "auto";/, "whose direction is its own");
  assert.match(frame, /const prompt = spans\(doc\.createElement\("p"\), block\.prompt, doc\);/);
  assert.match(frame, /dialog\.oncancel = \(event\) => \{/);
});

// People is an app that Home draws. It cleans every name itself, its question
// "Remove ... from People?" too, and src/tests.rs tries that with a name. Here
// only: it turns the same marks into the same sign as every other question. The
// version that a release packs is the one in capsules/_next.
for (const source of ["capsules/_next/people/src/words.rs", "capsules/people/src/view.rs"]) test(`People turns the same direction marks into a sign as the shared helper: ${source}`, () => {
  const list = read(source).match(/const MARKS: \[char; (\d+)\] = \[([^\]]+)\]/);
  const marks = [...list[2].matchAll(/'\\u\{([0-9a-f]+)\}'/g)].map(([, hex]) => parseInt(hex, 16));
  assert.equal(marks.length, Number(list[1]));
  const helper = [];
  for (let point = 0x80; point <= 0xffff; point += 1) {
    if (point >= 0xd800 && point <= 0xdfff || point === 0xfffd) continue;
    if (globalThis.elastosSheet.clean(String.fromCodePoint(point)) === "\uFFFD") helper.push(point);
  }
  assert.deepEqual(marks, helper);
});

test("Marketplace Buy, Install and Remove sheets isolate the outside name", () => {
  const source = read("scripts/fixtures/former-pages/marketplace/browser/marketplace.js");
  const content = { innerHTML: "", querySelector: () => null };
  const listing = { mintId: "mint", accessState: "available", displayName: SPOOF, mimeType: "text/plain",
    price: "1", quantity: "1", payToken: "token", sellerAddress: "seller" };
  const app = { id: "app", name: SPOOF, asks: [], removable: true, launchable: false };
  const context = vm.createContext({
    elastosSheet, document: { activeElement: null }, detailPreviousFocus: null, detailModels: null, shownInstallation: null,
    pendingMediaBuys: new Map(), icons: {}, FOUND_ICON: "", isOver: () => false,
    state: { mediaListings: [listing], foundApps: [app], apps: [app], passPresses: new Map() },
    els: { detailContent: content, detailModal: { classList: { add() {} } } },
    ...Object.fromEntries(["bindAppActions", "activateDetail", "rememberShown"].map((name) => [name, () => {}])),
    ...Object.fromEntries(["uint256Decimal", "abbreviateAddress", "availabilitySummary", "appIconHtml", "aboutSection",
      "requestSection", "foundButton", "badgesHtml", "mediaKindWord", "packageLabel", "detailPublisher", "listSection", "statusItems",
      "relationshipSection", "availableActionItems", "technicalDetails"].map((name) => [name, () => ""])),
    foundAction: () => "Install", formatMoney: () => ({ value: "1", unit: "units", title: "1 base units of token" }),
  });
  for (const name of ["escapeHtml", "escapeAttr", "outsideNameHtml", "mediaSubtitle", "dropShownDetail", "renderDetail",
    "showBuyConfirmation", "foundApp", "foundStands", "showFoundDetail", "updateOf", "showAppDetail"]) {
    vm.runInContext(functionSource(source, name), context);
  }
  for (const [question, open] of [["Buy", () => context.showBuyConfirmation("mint")],
    ["Install", () => context.showFoundDetail("app")], ["Remove", () => context.showAppDetail("app")]]) {
    content.innerHTML = "";
    open();
    assert.match(content.innerHTML, /<div class="modal-title"><bdi dir="auto" style="unicode-bidi:isolate">invoice_\uFFFDfdp\.exe<\/bdi>/, question);
    assert.equal(content.innerHTML.includes(RLO), false, question);
  }
});

test("Marketplace install and remove details isolate the outside app name", () => {
  const source = read("scripts/fixtures/former-pages/marketplace/browser/marketplace.js");
  const needles = [
    "isolateTitle: true",
    "isolateTitle: Boolean(app.removable)",
    "isolateTitle ? outsideNameHtml(title) : escapeHtml(title)",
    "store-row-title\">${escapeHtml(app.name)}",
  ];
  for (const needle of needles) {
    assert.equal(source.includes(needle), true, needle);
    assert.equal("planted isolateTitle: true isolateTitle: Boolean(app.removable) isolateTitle ? outsideNameHtml(title) : escapeHtml(title) store-row-title\">${escapeHtml(app.name)}".includes(needle), true);
  }
  assert.equal(source.includes("outsideNameHtml(listing.displayName)"), false);
});

test("Paid apps keeps the app name separate from its sale state", () => {
  const source = read("scripts/fixtures/former-pages/marketplace/browser/src/paid-apps.js");
  const list = new InboxNode("ul");
  list.contains = () => false;
  const document = pageDocument();
  const create = document.createElement;
  document.createElement = (tag) => Object.assign(create(tag), { querySelector: () => null });
  const context = vm.createContext({
    list, rows: "", document, state: { passes: [{ app_name: TWO_WORD }] },
    saleRow: () => ({ state: "On sale" }),
    elastosSheet: { fill: (target, parts) => elastosSheet.fill(target, parts, document) },
  });
  vm.runInContext(["node", "paintList"].map((name) => functionSource(source, name)).join("\n"), context);
  context.paintList();
  const line = inboxDescendants(list).find((node) => node.getAttribute("class") === "offer-row-price");
  assert.equal(isolatedName(line)?.textContent, TWO_WORD);
  assert.equal(inboxText(line), `${TWO_WORD}: On sale`);
});

// A document whose nodes keep children, so a test reads what a person reads.
function pageDocument() {
  return {
    createElement: (tag) => new InboxNode(tag),
    createTextNode: (value) => Object.assign(new InboxNode("#text"), { nodeType: 3, textContent: value }),
  };
}

function functionSource(source, name) {
  const start = source.search(new RegExp(`(?:async )?function ${name}\\(`));
  assert.equal(start >= 0, true, `${name} is in the page`);
  const lineStart = source.lastIndexOf("\n", start) + 1;
  const indent = source.slice(lineStart, start);
  return source.slice(start, source.indexOf(`\n${indent}}\n`, start) + indent.length + 2);
}

test("System asks to remove a person with the name isolated, and Escape means no", async () => {
  const parts = new Map();
  const part = (selector) => {
    if (!parts.has(selector)) parts.set(selector, new InboxNode("p"));
    return parts.get(selector);
  };
  const closed = [];
  const dialog = {
    returnValue: "remove",
    querySelector: part,
    addEventListener(_type, callback) { closed.push(callback); },
    showModal() {},
  };
  const context = vm.createContext({
    elastosSheet, document: pageDocument(), passkeyRemoveDialog: dialog, readText: (value) => String(value || "").trim(),
  });
  vm.runInContext(functionSource(read("capsules/home/browser/settings/system.js"), "confirmPasskeyRemoval"), context);
  // The page fills the sheet through the global document.
  const savedDocument = globalThis.document;
  globalThis.document = context.document;
  let answer;
  try { answer = context.confirmPasskeyRemoval({ dataset: { accountName: SPOOF } }); } finally { globalThis.document = savedDocument; }
  const line = part('[data-field="passkey-remove-person"]');
  assert.equal(isolatedName(line)?.textContent, SHOWN);
  assert.equal(inboxText(line), `Remove the passkey for ${SHOWN} from this Home?`);
  closed[0]();
  assert.equal(await answer, false);
});

test("no page keeps an older way to name or to leave", () => {
  assert.equal(read("capsules/home/browser/settings/system.js").includes("window.elastosName"), false);
  const flows = read("capsules/wallet/browser/wallet-flows.js");
  assert.equal(flows.includes("hideAccountsBack();\n      return;"), false);
});

test("Library Share and Download isolate an outside filename", () => {
  const decision = {
    classList: { remove() {}, add() {}, contains: () => true },
    innerHTML: "",
    ownerDocument: { activeElement: null },
    contains: () => false,
    querySelector: (selector) => selector === "[data-dialog-close]" ? { focus() {} } : null,
    dataset: {},
  };
  const view = createLibraryDialog({
    dialog: decision,
    roots: () => [],
    hideMenu() {},
    onBeforeClose() {},
    allVisible: () => true,
  });
  view.confirmPublish({ files: [{ name: SPOOF, uri: "localhost://Users/fixture/Documents/invoice.pdf" }] });
  assert.match(decision.innerHTML, /<bdi dir="auto" style="unicode-bidi:isolate">invoice_\uFFFDfdp\.exe<\/bdi>/);
  assert.equal(decision.innerHTML.includes(RLO), false);
  view.offerDownload({ name: SPOOF, uri: "localhost://Users/fixture/Documents/invoice.pdf" });
  assert.match(decision.innerHTML, /<bdi dir="auto" style="unicode-bidi:isolate">invoice_\uFFFDfdp\.exe<\/bdi>/);
  assert.equal(decision.innerHTML.includes(RLO), false);
  view.confirmPublish({ files: [{ name: "Ada Lovelace", uri: "localhost://Users/fixture/Documents/notes.txt" }] });
  assert.match(decision.innerHTML, /Ada Lovelace/);
});

test("Home link, shared file, and MetaMask review isolate outside names", async () => {
  const { createHomeExternalLinkPrompt } = await import("../capsules/home/browser/home-external-link.js");
  function node() {
    const listeners = new Map();
    const item = {
      hidden: false, disabled: false, children: [], attributes: new Map(), style: {},
      addEventListener(type, fn) { listeners.set(type, [...(listeners.get(type) || []), fn]); },
      setAttribute(name, value) { this.attributes.set(name, String(value)); },
      appendChild(child) { this.children.push(child); return child; },
      replaceChildren(...children) { this.children = [...children]; },
      focus() {},
    };
    Object.defineProperty(item, "textContent", {
      get() {
        if (this.children.length) return this.children.map((child) => child.textContent || "").join("");
        return this._text || "";
      },
      set(value) { this._text = String(value ?? ""); this.children = []; },
    });
    return item;
  }
  const nodes = Object.fromEntries(["root", "appName", "host", "address", "openButton", "cancelButton",
    "eyebrow", "title", "asker", "size", "status"].map((key) => [key, node()]));
  const document = {
    createElement(tag) { const child = node(); child.tagName = String(tag).toUpperCase(); return child; },
    createTextNode(value) { return { nodeType: 3, textContent: value }; },
  };
  const windowRef = { ...node(), document, location: { origin: "https://home.test" }, performance: { now: () => 0 }, open() {} };
  const prompt = createHomeExternalLinkPrompt({
    ...nodes, windowRef, isLive: () => true, otherSheetShown: () => false,
    openSharedFile: async () => {}, browserAvailable: () => false, openInBrowser() {},
  });
  const cid = "bafybeigdyrzt5sfp7udm7hu76uh7y26nf3w2pz3hftb5xg3mh5g4xq7y5u";
  const sharedId = prompt.begin({
    homeToken: "launch", appId: "chat-room", kind: "shared",
    uri: `elastos://${cid}`,
    check: async () => ({}), get: async () => ({ state: "local" }),
  });
  prompt.show(sharedId, {
    schema: "elastos.home.shared-content.result/v1",
    cid, uri: `elastos://${cid}`, state: "available",
    check_id: "check-1", sender_display_name: SPOOF, size_bytes: 30,
  });
  assert.equal(nodes.title.textContent.includes(RLO), false);
  assert.equal(nodes.title.textContent.includes(SHOWN), true);
  assert.equal((nodes.title.children || []).some((child) => child.tagName === "BDI"), true);
  prompt.retire?.("launch");
  const offlineId = prompt.begin({
    homeToken: "launch", appId: "chat-room", kind: "shared",
    uri: `elastos://${cid}`,
    check: async () => ({}), get: async () => ({ state: "local" }),
  });
  prompt.show(offlineId, {
    schema: "elastos.home.shared-content.result/v1",
    cid, uri: `elastos://${cid}`, state: "not_contact",
    check_id: "check-1", sender_display_name: SPOOF, size_bytes: 30,
  });
  assert.equal(nodes.status.textContent.includes(RLO), false);
  assert.equal(nodes.status.textContent.includes(SHOWN), true);
  assert.equal((nodes.status.children || []).some((child) => child.tagName === "BDI"), true);

  prompt.retire?.("launch");
  const linkId = prompt.begin({
    homeToken: "launch", appId: "chat-room",
  });
  prompt.show(linkId, {
    schema: "elastos.home.external-link.result/v1",
    app_id: "chat-room", app_title: SPOOF, url: "https://example.test/path",
  });
  assert.equal(nodes.appName.textContent.includes(RLO), false);
  assert.equal(nodes.appName.textContent, SHOWN);
});

test("Protect and List isolates an outside filename in its title and its sentence", () => {
  const savedDocument = globalThis.document;
  globalThis.document = pageDocument();
  try {
    const summary = new InboxNode("p");
    const form = {
      elements: { copies: { value: "2" }, price: { value: "5" } },
      querySelector: (selector) => selector === "[data-protect-and-list-summary]" ? summary
        : selector === "[data-protect-and-list-object]" ? { textContent: SPOOF } : null,
    };
    const decision = {
      classList: { remove() {}, add() {} }, innerHTML: "", dataset: {},
      querySelector: (selector) => selector === "[data-protect-and-list-form]" ? form : null,
    };
    createLibraryDialog({ dialog: decision, roots: () => [], hideMenu() {}, onBeforeClose() {}, allVisible: () => true })
      .showProtectAndListDialog({ name: SPOOF, uri: "localhost://Users/fixture/Documents/invoice.pdf" });
    assert.match(decision.innerHTML, /data-protect-and-list-object><bdi dir="auto" style="unicode-bidi:isolate">invoice_\uFFFDfdp\.exe<\/bdi>/);
    assert.equal(decision.innerHTML.includes(RLO), false);
    assert.equal(isolatedName(summary)?.textContent, SHOWN);
    assert.equal(inboxText(summary), `Open Creator for ${SHOWN}. Save your Recovery Kit to back up your identity, keys, and creator recovery records. Keep copies of your files backed up separately.`);
  } finally {
    globalThis.document = savedDocument;
  }
});

test("a name that holds Home's own words cannot leave its place in Inbox", async () => {
  for (const [kind, name, title, action] of [
    ["contact_request", `A wants to add you ${RLO}txt.evil`, (value) => `${value} wants to add you`, "contact-accept-request:x"],
    ["app_update_request", `Foo to ${RLO}bar`, (value) => `Update ${value} to 2`, "app-update-approve:cid"],
    ["room_access_request", `A wants to join Chat ${RLO}b`, (value) => `${value} wants to join Chat`, "room-approve-request:x"],
  ]) {
    const nodes = await loadInbox([{ id: "x", kind, title: title(name), body: "Body", severity: "attention", read: true,
      created_at: 1, source_app: "inbox", action_ref: { action_id: action } }]);
    const shown = name.replace(RLO, "\uFFFD");
    assert.equal(isolatedName(inboxTitle(nodes))?.textContent, shown, kind);
    assert.equal(inboxText(inboxTitle(nodes)), title(shown), kind);
  }
});

test("Inbox leaves no direction mark in words nobody marked as outside", async () => {
  const requestId = "ab".repeat(16);
  for (const owner_name of ["home", "Alma"]) {
    const nodes = await loadInbox([{ id: "custody", kind: "custody_node_request", title: "Custody", body: "", severity: "attention",
      read: true, created_at: 1, source_app: "custody", action_ref: { action_id: `custody-approve-request:${requestId}` },
      step_up_request: { request_id: requestId, request_sha256: "cd".repeat(32), owner_name, owner_home: "owner-home",
        term_days: 30, run_by: `run ${RLO}by`, location: `home ${RLO}place`, expires_at: 2_000_000_000 } }]);
    for (const id of ["entry-rows", "entry-detail"]) {
      assert.equal(inboxText(nodes.get(id)).includes("\uFFFD"), true, `${id} shows the mark as a sign`);
      assert.equal(inboxText(nodes.get(id)).includes(RLO), false, id);
    }
  }
});

test("ordinary Library list and preview names stay unchanged", () => {
  const render = read("scripts/fixtures/former-pages/library/browser/src/render.js");
  const preview = read("scripts/fixtures/former-pages/library/browser/src/preview.js") + read("scripts/fixtures/former-pages/library/browser/src/preview-window.js");
  assert.equal(render.includes("outsideNameHtml"), false);
  assert.equal(preview.includes("outsideNameHtml"), false);
  assert.match(render, /escapeHtml\(object\.name\)/);
});
