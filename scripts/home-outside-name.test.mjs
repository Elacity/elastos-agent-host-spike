// Home pages print names that come from outside through one shared helper.
// Direction marks become visible signs, the name is isolated, and the stored
// name stays unchanged.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";
import { createLibraryDialog } from "../capsules/library/browser/src/dialog.js";
import { escapeHtml, outsideNameHtml } from "../capsules/library/browser/src/model.js";

const root = new URL("../", import.meta.url);
const read = (path) => readFileSync(new URL(path, root), "utf8");
const RLO = "\u202E";
const SPOOF = `invoice_${RLO}fdp.exe`;
const SHOWN = "invoice_\uFFFDfdp.exe";
const RTL = "שלום";
const ORDINARY = [
  "Ada Lovelace",
  "file: notes.txt",
  "invoice_pdf.exe",
  "Notes 📁",
  "deep {\"name\":\"keep\"}",
  "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
];

function themeContext({ body = null } = {}) {
  const documentElement = {
    style: { setProperty() {}, removeProperty() {} },
    setAttribute() {},
    removeAttribute() {},
  };
  const context = {
    console,
    JSON,
    Object,
    String,
    Number,
    Math,
    document: {
      readyState: "complete",
      documentElement,
      body,
      addEventListener() {},
      createElement() {
        return { style: {}, setAttribute() {}, remove() {} };
      },
      getElementById() {
        return null;
      },
    },
    MutationObserver: class {
      observe() {}
    },
    addEventListener() {},
  };
  context.window = context;
  vm.runInNewContext(read("capsules/_shared/elastos-theme.js"), context);
  return context;
}

test("the shared helper shows direction marks and leaves ordinary names unchanged", () => {
  const { elastosName } = themeContext();
  assert.equal(elastosName.visible(SPOOF), SHOWN);
  assert.equal(SPOOF.includes(RLO), true, "the stored name keeps its marks");
  for (const name of ORDINARY) {
    assert.equal(elastosName.visible(name), name);
  }
  assert.equal(elastosName.html("Ada Lovelace"), `<bdi dir="auto">Ada Lovelace</bdi>`);
  assert.equal(elastosName.html(RTL), `<bdi dir="auto">${RTL}</bdi>`);
  assert.equal(elastosName.html("file: notes.txt"), `<bdi dir="auto">file: notes.txt</bdi>`);
  assert.equal(elastosName.html("Notes 📁"), `<bdi dir="auto">Notes 📁</bdi>`);
  assert.equal(
    elastosName.html('deep {"name":"keep"}'),
    `<bdi dir="auto">deep {&quot;name&quot;:&quot;keep&quot;}</bdi>`,
  );
  assert.equal(elastosName.html(SPOOF), `<bdi dir="auto">${SHOWN}</bdi>`);
  assert.equal(elastosName.html(`<${SPOOF}>`), `<bdi dir="auto">&lt;${SHOWN}&gt;</bdi>`);
  const node = {
    textContent: "",
    style: {},
    attrs: {},
    setAttribute(name, value) {
      this.attrs[name] = value;
    },
  };
  elastosName.fill(node, SPOOF);
  assert.equal(node.textContent, SHOWN);
  assert.equal(node.attrs.dir, "auto");
  assert.equal(node.style.unicodeBidi, "isolate");
});

test("the shared helper isolates an RTL name that sits alone in its element", () => {
  const rtlNode = {
    nodeType: 1,
    tagName: "DIV",
    childNodes: [{ nodeType: 3, nodeValue: RTL }],
    style: {},
    attrs: {},
    setAttribute(name, value) {
      this.attrs[name] = value;
    },
  };
  const latinNode = {
    nodeType: 1,
    tagName: "DIV",
    childNodes: [{ nodeType: 3, nodeValue: "Ada Lovelace" }],
    style: {},
    attrs: {},
    setAttribute(name, value) {
      this.attrs[name] = value;
    },
  };
  themeContext({
    body: { nodeType: 1, tagName: "BODY", childNodes: [rtlNode, latinNode] },
  });
  assert.equal(rtlNode.attrs.dir, "auto");
  assert.equal(rtlNode.style.unicodeBidi, "isolate");
  assert.equal(latinNode.attrs.dir, undefined);
});

test("the shared helper isolates an RTL name inside mixed confirmation text", () => {
  function textNode(value, parent) {
    return { nodeType: 3, nodeValue: value, parentNode: parent };
  }
  function element(tag) {
    return {
      nodeType: 1,
      tagName: tag,
      childNodes: [],
      style: {},
      attrs: {},
      parentNode: null,
      setAttribute(name, value) {
        this.attrs[name] = value;
      },
      appendChild(child) {
        child.parentNode = this;
        this.childNodes.push(child);
        return child;
      },
      insertBefore(child, before) {
        child.parentNode = this;
        const index = this.childNodes.indexOf(before);
        this.childNodes.splice(index < 0 ? this.childNodes.length : index, 0, child);
        return child;
      },
      removeChild(child) {
        this.childNodes = this.childNodes.filter((entry) => entry !== child);
        child.parentNode = null;
        return child;
      },
    };
  }
  const title = element("H2");
  title.childNodes = [textNode(`Share ${RTL} with your contacts?`, title)];
  const body = element("BODY");
  body.childNodes = [title];
  title.parentNode = body;
  const documentElement = {
    style: { setProperty() {}, removeProperty() {} },
    setAttribute() {},
    removeAttribute() {},
  };
  const context = {
    console,
    JSON,
    Object,
    String,
    Number,
    Math,
    document: {
      readyState: "complete",
      documentElement,
      body,
      addEventListener() {},
      createElement(tag) {
        return element(String(tag).toUpperCase());
      },
      createTextNode(value) {
        return textNode(value, null);
      },
      getElementById() {
        return null;
      },
    },
    MutationObserver: class {
      observe() {}
    },
    addEventListener() {},
  };
  context.window = context;
  vm.runInNewContext(read("capsules/_shared/elastos-theme.js"), context);
  const isolated = title.childNodes.find((child) => child.tagName === "BDI");
  assert.ok(isolated, "mixed confirmation text wraps the RTL name");
  assert.equal(isolated.attrs.dir, "auto");
  assert.equal(isolated.childNodes[0].nodeValue, RTL);
  const shown = title.childNodes
    .map((child) => (child.nodeType === 3 ? child.nodeValue : child.childNodes[0].nodeValue))
    .join("");
  assert.equal(shown, `Share ${RTL} with your contacts?`);
  const ordinary = element("H2");
  ordinary.childNodes = [textNode("Share notes.txt with your contacts?", ordinary)];
  body.childNodes = [ordinary];
  ordinary.parentNode = body;
  vm.runInNewContext(read("capsules/_shared/elastos-theme.js"), context);
  assert.equal(ordinary.childNodes.length, 1);
  assert.equal(ordinary.childNodes[0].nodeValue, "Share notes.txt with your contacts?");
});

test("every Home page copy of the shared helper matches the source", () => {
  const source = read("capsules/_shared/elastos-theme.js");
  assert.match(source, /window\.elastosName = \{ visible, isolate, fill, html \}/);
  for (const name of [
    "inbox",
    "library",
    "people",
    "chat-room",
    "home",
    "home-gui",
    "assistant",
  ]) {
    const copy = read(`capsules/${name}/browser/elastos-theme.js`);
    assert.equal(copy.includes("window.elastosName"), true, `${name} loads the shared helper`);
    assert.equal(copy.endsWith(source) || copy.includes(source), true, `${name} copy matches the source`);
  }
});

test("Library prints an outside filename through the shared helper", () => {
  const { elastosName } = themeContext();
  globalThis.elastosName = elastosName;
  try {
    assert.equal(escapeHtml(SPOOF), SHOWN);
    assert.equal(outsideNameHtml(SPOOF), `<bdi dir="auto">${SHOWN}</bdi>`);
    assert.equal(outsideNameHtml("Ada Lovelace"), `<bdi dir="auto">Ada Lovelace</bdi>`);
    const dialog = { classList: { remove() {} }, innerHTML: "", querySelector() { return null; } };
    const view = createLibraryDialog({ dialog, roots: () => [], hideMenu() {} });
    view.showProperties({
      uri: "localhost://Users/fixture/Documents/invoice.pdf",
      name: SPOOF,
      kind: "file",
      size: 12,
    });
    assert.match(dialog.innerHTML, new RegExp(`<bdi dir="auto">${SHOWN}</bdi>`));
    assert.doesNotMatch(dialog.innerHTML, new RegExp(RLO));
    view.showProperties({
      uri: "localhost://Users/fixture/Documents/notes.txt",
      name: "Ada Lovelace",
      kind: "file",
      size: 12,
    });
    assert.match(dialog.innerHTML, /<bdi dir="auto">Ada Lovelace<\/bdi>/);
    const decision = {
      classList: { remove() {}, add() {} },
      innerHTML: "",
      querySelector() { return null; },
      dataset: {},
    };
    const decisions = createLibraryDialog({
      dialog: decision,
      roots: () => [],
      hideMenu() {},
      onBeforeClose() {},
      allVisible: () => true,
    });
    decisions.confirmDestructive({
      title: "Delete permanently?",
      messageHtml: `${outsideNameHtml(RTL)} will be permanently removed from this location. This cannot be restored.`,
      confirmLabel: "Delete Permanently",
    });
    assert.match(decision.innerHTML, new RegExp(`<bdi dir="auto">${RTL}</bdi>`));
    decisions.confirmPublish({ files: [{ uri: "localhost://Users/fixture/Documents/note", name: RTL }], excluded: [] });
    assert.match(decision.innerHTML, new RegExp(`Share <bdi dir="auto">${RTL}</bdi> with your contacts\\?`));
    decisions.showProtectAndListDialog({
      uri: "localhost://Users/fixture/Documents/note",
      name: RTL,
    });
    assert.match(decision.innerHTML, new RegExp(`<bdi dir="auto">${RTL}</bdi>`));
  } finally {
    delete globalThis.elastosName;
  }
});

test("Marketplace, System, and Home isolate outside names on Share and Remove", () => {
  const marketplace = read("capsules/marketplace/browser/marketplace.js");
  const system = read("capsules/system/browser/system.js");
  const home = read("capsules/home/browser/home-external-link.js");
  const share = /Share \$\{outsideNameHtml\(listing\.displayName\)\}/;
  const remove = /window\.elastosName\.fill\(name, accountName\)/;
  const sender = /setTitleWithOutsideName\(title, "Get this file from ", sender, "\?", windowRef\)/;
  assert.match(marketplace, share);
  assert.match(system, remove);
  assert.match(home, sender);
  assert.equal(share.test('Share ${escapeHtml(listing.displayName)}'), false);
  assert.equal(remove.test("personLine.textContent = accountName"), false);
  assert.equal(sender.test("title.textContent = `Get this file from ${sender}?`"), false);
});

test("Community presence keeps a removed contact's frozen name", () => {
  const room = read("elastos/crates/elastos-server/src/api/gateway_room.rs");
  const presence = read("elastos/crates/elastos-server/src/api/gateway_collaboration_presence.rs");
  const stamp = /stamp_removed_presence_names\(&mut directory\.present, snapshot\.removed\(\)\)/;
  const frozen = /frozen_or_live_presence_name\(/;
  assert.match(room, stamp);
  assert.match(presence, frozen);
  assert.equal(stamp.test("member.display_name = record.display_name().to_string();"), false);
  assert.equal(frozen.test("display_name: record.display_name().to_string()"), false);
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
  append(...children) {
    this.children.push(...children);
  }
  appendChild(child) {
    this.children.push(child);
    return child;
  }
  replaceChildren(...children) {
    this.children = [...children];
  }
  addEventListener(type, callback) {
    const listeners = this.listeners.get(type) || [];
    listeners.push(callback);
    this.listeners.set(type, listeners);
  }
  setAttribute(name, value) {
    this.attributes.set(name, String(value));
  }
  getAttribute(name) {
    return this.attributes.get(name) || null;
  }
  querySelectorAll() {
    return [];
  }
  focus() {}
  scrollIntoView() {}
}

function inboxDescendants(node) {
  return [node, ...(node.children || []).flatMap(inboxDescendants)];
}

test("Inbox prints an outside name through the shared helper", async () => {
  const { elastosName } = themeContext();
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
      getElementById(id) {
        return nodes.get(id) || null;
      },
      querySelectorAll() {
        return [];
      },
      addEventListener() {},
      createElement(tagName) {
        return new InboxNode(tagName);
      },
    },
    window: {
      elastosName,
      crypto: { randomUUID: () => "inbox-outside-name" },
      location: {
        search: "?home_origin=http%3A%2F%2Flocalhost%3A61180",
        hash: "#home_token=inbox-test-token",
      },
      top: topFrame,
      parent: topFrame,
      addEventListener() {},
      removeEventListener() {},
      setInterval() {
        return 1;
      },
      setTimeout() {
        return 1;
      },
      clearTimeout() {},
    },
    URLSearchParams,
    Intl,
    Date,
    Promise,
    setTimeout,
    clearTimeout,
    fetch: async () => ({
      ok: true,
      status: 200,
      async json() {
        return {
          notifications: {
            entries: [
              {
                id: "entry-review",
                kind: "contact_request",
                title: SPOOF,
                body: `Approve ${SPOOF}`,
                severity: "attention",
                read: true,
                created_at: 1,
                source_app: "people",
                action_ref: { action_id: "contact-accept-request:entry-review" },
              },
            ],
          },
        };
      },
      async text() {
        return "";
      },
    }),
  };
  vm.runInNewContext(read("capsules/inbox/browser/inbox.js"), context, {
    filename: "capsules/inbox/browser/inbox.js",
  });
  for (let attempt = 0; attempt < 8; attempt += 1) {
    await Promise.resolve();
    await new Promise((resolve) => setTimeout(resolve, 0));
  }
  const titles = inboxDescendants(nodes.get("entry-detail"))
    .concat(inboxDescendants(nodes.get("entry-rows")))
    .filter((node) => node.className === "entry-title" || node.className === "entry-row-title")
    .map((node) => node.textContent);
  assert.equal(titles.includes(SHOWN), true, "Inbox shows the direction mark as a visible sign");
  assert.equal(titles.includes(SPOOF), false, "Inbox does not print the raw direction mark");
  const isolated = inboxDescendants(nodes.get("entry-detail")).find(
    (node) => node.className === "entry-title",
  );
  assert.equal(isolated?.attributes.get("dir"), "auto");
});

class PeopleNode {
  constructor() {
    this.classList = { add() {}, remove() {}, toggle() {} };
    this.dataset = {};
    this.disabled = false;
    this.hidden = false;
    this.innerHTML = "";
    this.textContent = "";
    this.value = "";
    this.placeholder = "";
    this.listeners = new Map();
  }
  addEventListener(type, callback) {
    this.listeners.set(type, callback);
  }
  querySelector() {
    return null;
  }
  querySelectorAll() {
    return [];
  }
  closest() {
    return this;
  }
  focus() {}
  scrollIntoView() {}
}

test("People prints a contact name through the shared helper and keeps the stored name", async () => {
  const { elastosName } = themeContext();
  const ids = [
    "locked-shell",
    "people-shell",
    "people-status",
    "profile-form",
    "profile-name",
    "profile-title",
    "profile-description",
    "profile-submit",
    "people-list",
    "discovery-list",
    "discovery-people",
    "discovery-note",
    "people-requests",
    "people-requests-count",
    "people-undelivered",
    "discovery-status",
    "discovery-toggle",
    "discovery-refresh",
    "people-count",
    "discovery-visible-count",
    "people-page-title",
    "profile-id",
    "profile-id-value",
    "profile-id-copy",
    "add-contact-form",
    "add-contact-id",
    "add-contact-submit",
    "add-contact-result",
    "add-contact-inbox",
  ];
  const nodes = new Map(ids.map((id) => [id, new PeopleNode()]));
  const parentFrame = { postMessage() {} };
  globalThis.Element = PeopleNode;
  globalThis.HTMLButtonElement = PeopleNode;
  globalThis.createClipboardFixture = () => ({
    start() {},
    async writeText() {},
  });
  globalThis.document = {
    activeElement: null,
    getElementById(id) {
      return nodes.get(id) || null;
    },
    querySelectorAll() {
      return [];
    },
    querySelector(selector) {
      return selector === ".people-page-title" ? nodes.get("people-page-title") : null;
    },
    addEventListener() {},
  };
  globalThis.window = {
    elastosName,
    crypto: globalThis.crypto,
    location: {
      search: "?home_origin=http%3A%2F%2Flocalhost%3A61180",
      hash: "#home_token=people-test-token",
      origin: "http://localhost:61180",
    },
    confirm() {
      throw new Error("Native confirmation is blocked by the app sandbox");
    },
    top: parentFrame,
    parent: parentFrame,
    addEventListener() {},
    setInterval() {
      return 1;
    },
    clearInterval() {},
    postMessage() {},
  };
  const stored = SPOOF;
  globalThis.fetch = async (path) => {
    if (path === "/api/apps/people/summary") {
      return {
        ok: true,
        status: 200,
        async text() {
          return JSON.stringify({
            identity: {
              profile: { display_name: "Local" },
              profile_readiness: { schema: "elastos.profile.readiness/v1", status: "ready" },
            },
            people: {
              contacts: [
                {
                  contact_id: "contact:remote",
                  display_name: stored,
                  relationship: "connected",
                  can_message: true,
                  conversation_id: "direct:opaque:remote",
                },
              ],
            },
            discovery: { schema: "elastos.people.discovery/v1", enabled: false, people: [] },
          });
        },
      };
    }
    return {
      ok: true,
      status: 200,
      async text() {
        return JSON.stringify({ schema: "elastos.people.discovery/v1", enabled: false, people: [] });
      },
    };
  };
  const source = read("capsules/people/browser/people.js")
    .replace(
      '"/apps/home/home-navigation-client.js"',
      JSON.stringify(new URL("../capsules/home/browser/home-navigation-client.js", import.meta.url).href),
    )
    .replace(
      /import \{ createHomeClipboardClient \} from [^;]+;/,
      "const createHomeClipboardClient = globalThis.createClipboardFixture;",
    );
  await import(`data:text/javascript;base64,${Buffer.from(`${source}\n// outside-name`).toString("base64")}`);
  for (let attempt = 0; attempt < 20; attempt += 1) {
    await new Promise((resolve) => setTimeout(resolve, 0));
  }
  const markup = nodes.get("people-list").innerHTML;
  assert.match(markup, new RegExp(`<h4><bdi dir="auto">${SHOWN}</bdi></h4>`));
  assert.equal(markup.includes(RLO), false);
  assert.equal(stored, SPOOF, "the stored contact name stays unchanged");
  assert.equal(nodes.get("profile-name").value, "Local");
});
