import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";
import { paintFrame, startHomeFrame } from "./home-frame.js";

function element(tag, doc = null) {
  const listeners = new Map();
  const node = {
    tag,
    ownerDocument: doc,
    textContent: "",
    children: [],
    style: {},
    dir: "",
    alt: "",
    src: "",
    id: "",
    type: "",
    disabled: false,
    dataset: {},
    focusCalls: [],
    appendChild(child) {
      const idx = this.children.indexOf(child);
      if (idx !== -1) this.children.splice(idx, 1);
      this.children.push(child);
      return child;
    },
    insertBefore(child, ref) {
      const existing = this.children.indexOf(child);
      if (existing !== -1) this.children.splice(existing, 1);
      if (ref == null) {
        this.children.push(child);
        return child;
      }
      const idx = this.children.indexOf(ref);
      if (idx === -1) this.children.push(child);
      else this.children.splice(idx, 0, child);
      return child;
    },
    removeChild(child) {
      const idx = this.children.indexOf(child);
      if (idx !== -1) this.children.splice(idx, 1);
      if (
        node.ownerDocument &&
        node.ownerDocument.activeElement &&
        child.contains(node.ownerDocument.activeElement)
      ) {
        node.ownerDocument.activeElement = null;
      }
      return child;
    },
    contains(target) {
      if (this === target) return true;
      return this.children.some((child) => child.contains(target));
    },
    replaceChildren() {
      if (
        node.ownerDocument &&
        node.ownerDocument.activeElement &&
        this.children.some((child) => child.contains(node.ownerDocument.activeElement))
      ) {
        node.ownerDocument.activeElement = null;
      }
      this.children.length = 0;
    },
    setAttribute(name, value) {
      this[name] = value;
    },
    getAttribute(name) {
      return Object.prototype.hasOwnProperty.call(this, name) ? this[name] : null;
    },
    removeAttribute(name) {
      delete this[name];
    },
    addEventListener(type, fn) {
      if (!listeners.has(type)) listeners.set(type, []);
      listeners.get(type).push(fn);
    },
    click() {
      if (this.disabled) return undefined;
      const pending = [];
      for (const fn of listeners.get("click") || []) pending.push(fn({ target: this }));
      return pending.length ? Promise.all(pending) : undefined;
    },
    focus(options) {
      if (this.disabled) return;
      this.focusCalls.push(options);
      if (node.ownerDocument) node.ownerDocument.activeElement = this;
    },
  };
  return node;
}

function root() {
  const byId = new Map();
  const doc = {
    activeElement: null,
    createElement: (tag) => element(tag, doc),
    getElementById: (id) => byId.get(id) || null,
    registerElement: (el) => {
      if (el && el.id) byId.set(el.id, el);
      return el;
    },
  };
  return element("section", doc);
}

function texts(node) {
  const own = node.textContent ? [node.textContent] : [];
  return own.concat(node.children.flatMap(texts));
}

const trip = JSON.parse(
  readFileSync(
    new URL("../../../examples/docs-viewer/bus2/fixtures/trip-frame.json", import.meta.url),
    "utf8",
  ),
);

test("each kind is an element and its text is text", () => {
  const panel = root();
  paintFrame(panel, trip);
  assert.deepEqual(
    panel.children.map((child) => child.tag),
    ["h1", "p", "ul", "ol", "blockquote", "hr", "pre", "p"],
  );
  assert.equal(texts(panel.children[0]).join(""), "Trip notes");
  assert.equal(texts(panel.children[1]).join(""), "Pack boots, socks and a map.");
  assert.deepEqual(
    panel.children[1].children.map((child) => child.tag),
    ["span", "strong", "span", "em", "span", "code", "span"],
  );
  assert.equal(panel.children[2].tag, "ul");
  assert.deepEqual(panel.children[2].children.map((item) => texts(item).join("")), ["tent", "stove"]);
  assert.deepEqual(panel.children[3].children.map((item) => texts(item).join("")), ["drive", "walk"]);
  assert.equal(texts(panel.children[4]).join(""), "Leave early.");
  assert.equal(panel.children[6].children[0].tag, "code");
  assert.equal(panel.children[6].children[0].textContent, "fn go() {}");
  assert.equal(panel.children[7].textContent, "a cat");
});

test("a typed button sends its app, revision and action once", async () => {
  const panel = root();
  panel.dataset.app = "notes";
  const presses = [];
  const send = async (press) => { presses.push(press); };
  const nodes = [
    { kind: "button", action: "save", spans: [{ text: "<Save>" }], disabled: false },
    { kind: "button", action: "remove", spans: [{ text: "Remove" }], disabled: true },
  ];
  paintFrame(panel, { revision: 7, nodes }, undefined, send);
  const [save, remove] = panel.children[1].children;
  assert.equal(save.tag, "button");
  assert.equal(save.type, "button");
  assert.deepEqual(texts(save), ["<Save>"]);
  assert.equal(remove.disabled, true);
  await remove.click();
  await save.click();
  await save.click();
  assert.deepEqual(presses, [{ app: "notes", revision: 7, action: "save" }]);
  paintFrame(panel, { revision: 8, nodes }, undefined, send);
  const next = panel.children[1].children[0];
  assert.equal(next, save);
  assert.equal(next.disabled, false);
  await next.click();
  assert.equal(presses[1].revision, 8);
});

test("a fast double-click sends one press", async () => {
  const panel = root();
  panel.dataset.app = "notes";
  const presses = [];
  let release;
  const gate = new Promise((resolve) => {
    release = resolve;
  });
  const send = async (press) => {
    presses.push(press);
    await gate;
    return { handled: true };
  };
  const nodes = [
    { kind: "button", action: "save", spans: [{ text: "Save" }], disabled: false },
  ];
  paintFrame(panel, { revision: 7, nodes }, undefined, send);
  const button = panel.children[1].children[0];
  const first = button.click();
  const second = button.click();
  assert.deepEqual(presses, [{ app: "notes", revision: 7, action: "save" }]);
  assert.equal(button.disabled, true);
  release();
  await first;
  await second;
  assert.equal(button.disabled, false);
  await button.click();
  assert.equal(presses.length, 2);
  assert.equal(presses[1].revision, 7);
});

test("a button inside a list sends one press per screen, as any other", async () => {
  const panel = root();
  panel.dataset.app = "notes";
  const presses = [];
  const send = async (press) => { presses.push(press.revision); };
  const button = { kind: "button", action: "save", spans: [{ text: "Save" }], disabled: false };
  const nodes = [{ kind: "list", ordered: false, items: [{ blocks: [button] }] }];
  const find = (node) => node.tag === "button" && node.dataset.action === "save"
    ? node : (node.children || []).map(find).find(Boolean);
  paintFrame(panel, { revision: 7, nodes }, undefined, send);
  const nested = find(panel);
  await nested.click();
  await nested.click();
  assert.deepEqual(presses, [7]);
  // Something else on the same screen changed, and the button is still the same one.
  paintFrame(panel, { revision: 7, nodes: [...nodes, { kind: "rule" }] }, undefined, send);
  assert.equal(find(panel), nested);
  await nested.click();
  assert.deepEqual(presses, [7], "the same screen takes no second press");
  paintFrame(panel, { revision: 8, nodes }, undefined, send);
  await find(panel).click();
  paintFrame(panel, { revision: 9, nodes }, undefined, send);
  await find(panel).click();
  assert.deepEqual(presses, [7, 8, 9]);
});

test("a button from an earlier paint or sign-in cannot send a press", async () => {
  const nodes = [{ kind: "button", action: "save", spans: [{ text: "Save" }], disabled: false }];
  const kept = root();
  kept.dataset.app = "notes";
  const presses = [];
  paintFrame(kept, { revision: 7, nodes }, undefined, async (press) => {
    presses.push(press);
  });
  const keptButton = kept.children[1].children[0];
  paintFrame(kept, { revision: 8, nodes }, undefined, async (press) => {
    presses.push(press);
  });
  assert.equal(kept.children[1].children[0], keptButton);
  await keptButton.click();
  assert.deepEqual(presses, [{ app: "notes", revision: 8, action: "save" }]);

  const panel = root();
  panel.dataset.app = "notes";
  const send = async () => { assert.fail("an old button sent a press"); };
  let authorized = true;
  paintFrame(panel, { revision: 7, nodes }, undefined, send, () => authorized);
  const first = panel.children[1].children[0];
  paintFrame(
    panel,
    {
      revision: 8,
      nodes: [{ kind: "button", action: "save", spans: [{ text: "Save again" }], disabled: false }],
    },
    undefined,
    send,
    () => authorized,
  );
  const current = panel.children[1].children[0];
  assert.notEqual(first, current);
  assert.equal(first.disabled, false);
  await first.click();
  authorized = false;
  await current.click();
});

test("an uncertain press can be retried only by the user on the same revision", async () => {
  const panel = root();
  panel.dataset.app = "notes";
  const presses = [];
  paintFrame(panel, {
    revision: 7,
    nodes: [{ kind: "button", action: "save", spans: [{ text: "Save" }], disabled: false }],
  }, undefined, async (press) => {
    presses.push(press);
    if (presses.length === 1) throw new Error("connection lost");
  });
  const button = panel.children[1].children[0];
  await button.click();
  assert.equal(presses.length, 1);
  assert.equal(button.disabled, false);
  const status = button.children[button.children.length - 1];
  assert.equal(status.getAttribute("role"), "status");
  assert.match(status.textContent, /Try again/);
  await button.click();
  assert.equal(button.disabled, true);
  assert.deepEqual(presses, [
    { app: "notes", revision: 7, action: "save" },
    { app: "notes", revision: 7, action: "save" },
  ]);
});

test("the worst legal text round-trips to the page", () => {
  const panel = root();
  const slash = "\\".repeat(1000);
  const spans = [];
  for (let i = 0; i < 16; i += 1) spans.push({ style: "plain", text: slash });
  spans.push({ style: "plain", text: "\"\n\t" });
  paintFrame(panel, { nodes: [{ kind: "paragraph", spans }] });
  assert.equal(texts(panel).join(""), `${slash.repeat(16)}"\n\t`);
});

test("a long token wraps at phone width and a right-to-left line stays text", () => {
  const panel = root();
  const long = "x".repeat(4000);
  const rtl = "עברית שלום";
  paintFrame(panel, {
    nodes: [
      { kind: "paragraph", spans: [{ style: "plain", text: long }] },
      { kind: "paragraph", spans: [{ style: "plain", text: rtl }] },
    ],
  });
  assert.equal(panel.children[0].children[0].textContent, long);
  assert.equal(panel.children[1].children[0].textContent, rtl);
  assert.equal(panel.dir, "auto");
  assert.equal(panel.style.maxWidth, "100%");
  assert.equal(panel.style.overflowWrap, "anywhere");
  assert.equal(panel.children[0].style.overflowWrap, "anywhere");
});

test("the panel heading is the app name and a later paint keeps that heading", () => {
  const panel = root();
  panel.dataset.app = "Docs";
  panel.id = "home-v2-frame";
  paintFrame(panel, trip);
  assert.equal(panel.role, "region");
  assert.equal(panel["aria-live"], "off");
  assert.equal(panel["aria-labelledby"], "home-v2-frame-name");
  assert.equal(panel.children[0].tag, "h2");
  assert.equal(panel.children[0].textContent, "Docs");
  assert.equal(panel.children[1].tag, "div");
  assert.equal(panel.children[1].children[0].tag, "h3", "an app h1 sits below Home's h2");
  assert.equal(texts(panel.children[1].children[0]).join(""), "Trip notes");
  const heading = panel.children[0];
  const body = panel.children[1];
  paintFrame(panel, {
    nodes: [{ kind: "paragraph", spans: [{ style: "plain", text: "next" }] }],
  });
  assert.equal(panel.children[0], heading);
  assert.equal(panel.children[1], body);
  assert.equal(heading.textContent, "Docs");
  assert.equal(panel["aria-live"], "off");
  assert.equal(body.children[0].children[0].textContent, "next");
});

test("the same document is not painted again, and a cleared app leaves no label", () => {
  const panel = root();
  panel.dataset.app = "Docs";
  panel.id = "home-v2-frame";
  paintFrame(panel, trip);
  const body = panel.children[1];
  const first = body.children[0];
  paintFrame(panel, JSON.parse(JSON.stringify(trip)));
  assert.equal(panel.children[1], body);
  assert.equal(body.children[0], first, "the 2 s poll keeps the painted nodes");
  assert.equal(first.tag, "h3");
  delete panel.dataset.app;
  paintFrame(panel, trip);
  assert.equal(panel["aria-labelledby"], undefined);
  assert.equal(panel.children[0].tag, "h1");
});

test("a blank alt is not a name and only a blob: read is a picture", () => {
  const panel = root();
  panel.dataset.app = "Docs";
  panel.id = "home-v2-frame";
  const picture = { kind: "image", resource: "localhost://photo", alt: "   ", empty: false };
  paintFrame(panel, { nodes: [picture] }, () => "blob:one");
  const image = panel.children[1].children[0];
  assert.equal(image.tag, "img");
  assert.equal(image.alt, "Picture");
  for (const shown of ["javascript:alert(1)", "https://x.example/a.png", "data:image/png;base64,AA", ""]) {
    paintFrame(panel, { nodes: [{ ...picture, alt: shown || "x" }] }, () => shown);
    const place = panel.children[1].children[0];
    assert.equal(place.tag, "p", shown);
    assert.equal(place.src, "", shown);
  }
});

test("the poll passes the picture reader and a new document lets the old URL go", async () => {
  const panel = root();
  panel.dataset.app = "Docs";
  panel.id = "home-v2-frame";
  const gone = [];
  const revoke = URL.revokeObjectURL;
  URL.revokeObjectURL = (url) => gone.push(url);
  let n = 0;
  const frames = [
    { nodes: [{ kind: "image", resource: "localhost://photo", alt: "a cat", empty: false }] },
    { nodes: [{ kind: "paragraph", spans: [{ style: "plain", text: "next" }] }] },
  ];
  const reads = [];
  const timer = startHomeFrame(panel, async () => frames[Math.min(n++, 1)], 20, {
    readImage: (app, resource) => {
      reads.push([app, resource]);
      return "blob:first";
    },
  });
  try {
    const start = Date.now();
    while (gone.length === 0 && Date.now() - start < 1000) {
      await new Promise((resolve) => setTimeout(resolve, 5));
    }
    assert.deepEqual(reads, [["Docs", "localhost://photo"]]);
    assert.deepEqual(gone, ["blob:first"]);
  } finally {
    clearInterval(timer);
    URL.revokeObjectURL = revoke;
  }
});

test("a script-shaped string is text and an empty image is only its name", () => {
  const panel = root();
  let reads = [];
  const readImage = (app, resource) => {
    reads.push([app, resource]);
    return "blob:owner";
  };
  paintFrame(
    panel,
    {
      nodes: [
        { kind: "paragraph", spans: [{ style: "plain", text: "<script>alert(1)</script>" }] },
        { kind: "image", resource: "localhost://photo", alt: "", empty: false },
      ],
    },
    readImage,
  );
  assert.equal(panel.children[0].children[0].textContent, "<script>alert(1)</script>");
  assert.equal(panel.children[0].children[0].tag, "span");
  assert.equal(panel.children[1].tag, "p");
  assert.equal(panel.children[1].textContent, "Picture");
  assert.deepEqual(reads, []);
  paintFrame(
    panel,
    { nodes: [{ kind: "image", resource: "localhost://photo", alt: "a cat", empty: true }] },
    readImage,
  );
  assert.equal(panel.children[0].tag, "p");
  assert.equal(panel.children[0].textContent, "a cat");
  assert.deepEqual(reads, []);
  paintFrame(panel, {
    nodes: [{ kind: "image", resource: "localhost://photo", alt: "", empty: false }],
  });
  assert.equal(panel.children[0].textContent, "Picture");
});

test("Home's own page start says Picture for an image without a text, never where its file is", async () => {
  // The start that Home's page runs, with exactly the options it passes.
  const host = readFileSync(new URL("./home-shell-host.js", import.meta.url), "utf8");
  const from = host.indexOf("if (homeV2Frame) {\n  const sendPanelInput");
  assert.ok(from >= 0);
  const start = host.slice(from, host.indexOf("\n}\n", from) + 2);
  assert.match(start, /\n  startHomeFrame\(homeV2Frame, readHomeV2Frame, /);
  for (const resource of ["localhost://Users/self/Pictures/cat.png", "shared-file:340282366920938463"]) {
    const panel = root();
    panel.dataset.app = "Docs";
    panel.id = "home-v2-frame";
    const image = { kind: "image", resource, alt: "", empty: false };
    const nodes = [
      image,
      { ...image, alt: "  ", empty: true },
      { kind: "list", ordered: false, items: [{ blocks: [image] }] },
      { ...image, alt: "a cat" },
    ];
    vm.runInNewContext(start, {
      startHomeFrame,
      homeV2Frame: panel,
      homeV2FrameStatus: element("p"),
      readHomeV2Frame: async () => ({ revision: 1, nodes }),
      createHomeAuthorityCheck: () => () => true,
      pressHomeV2Frame: async () => {},
      refreshV2Frame: null,
      frameTimers: { setInterval: () => 0, setTimeout: () => 0, clearTimeout: () => {} },
    });
    await new Promise(setImmediate);
    const body = panel.children[1];
    assert.deepEqual(texts(body), ["Picture", "Picture", "Picture", "a cat"], resource);
    assert.deepEqual(body.children.map((child) => child.tag), ["p", "p", "ul", "p"]);
  }
});

test("a picture read names the app that presented the frame", () => {
  const panel = root();
  panel.dataset.app = "Docs";
  panel.id = "home-v2-frame";
  const reads = [];
  const readImage = (app, resource) => {
    reads.push([app, resource]);
    return "blob:owner";
  };
  paintFrame(
    panel,
    { nodes: [{ kind: "image", resource: "localhost://photo", alt: "", empty: false }] },
    readImage,
  );
  assert.deepEqual(reads, [["Docs", "localhost://photo"]]);
  const image = panel.children[1].children[0];
  assert.equal(image.tag, "img");
  assert.equal(image.alt, "Picture");
  assert.equal(image.src, "blob:owner");
  paintFrame(
    panel,
    { nodes: [{ kind: "image", resource: "localhost://photo", alt: "a cat", empty: true }] },
    readImage,
  );
  assert.deepEqual(reads, [["Docs", "localhost://photo"]]);
  assert.equal(panel.children[1].children[0].textContent, "a cat");
});

test("the poll and its deadline use the injected timers", async () => {
  let hidden = true;
  let tick;
  let reads = 0;
  const calls = [];
  const poll = startHomeFrame(root(), async () => {
    reads += 1;
    return { nodes: [] };
  }, 2000, {
    hidden: () => hidden,
    setInterval(callback, delay) {
      tick = callback;
      calls.push(["interval", delay]);
      return 0;
    },
    setTimeout(callback, delay) {
      calls.push(["timeout", delay]);
      return 42;
    },
    clearTimeout(timer) {
      calls.push(["clear", timer]);
    },
  });
  assert.equal(poll, 0);
  assert.equal(reads, 0);
  hidden = false;
  await tick();
  assert.equal(reads, 1);
  assert.deepEqual(calls, [["interval", 2000], ["timeout", 1500], ["clear", 42]]);
});

test("a slow read does not overlap the next poll", async () => {
  const panel = root();
  let open = 0;
  let peak = 0;
  const timer = startHomeFrame(
    panel,
    () =>
      new Promise((resolve) => {
        open += 1;
        peak = Math.max(peak, open);
        setTimeout(() => {
          open -= 1;
          resolve({ nodes: [] });
        }, 60);
      }),
    20,
  );
  await new Promise((resolve) => setTimeout(resolve, 90));
  clearInterval(timer);
  assert.equal(peak, 1);
});

test("a hidden page does not poll", async () => {
  let calls = 0;
  const timer = startHomeFrame(
    root(),
    async () => {
      calls += 1;
      return { nodes: [] };
    },
    20,
    { hidden: () => true },
  );
  await new Promise((resolve) => setTimeout(resolve, 70));
  clearInterval(timer);
  assert.equal(calls, 0);
});

test("two failed polls clear the panel and the first failure keeps it", async () => {
  const panel = root();
  let calls = 0;
  const timer = startHomeFrame(
    panel,
    () => {
      calls += 1;
      if (calls === 1) {
        return Promise.resolve({
          nodes: [{ kind: "paragraph", spans: [{ style: "plain", text: "live" }] }],
        });
      }
      return Promise.reject(new Error("down"));
    },
    20,
    { deadlineMs: 200 },
  );
  const until = async (done) => {
    const start = Date.now();
    while (!done()) {
      if (Date.now() - start > 1000) throw new Error("the poll did not arrive");
      await new Promise((resolve) => setTimeout(resolve, 5));
    }
  };
  try {
    await until(() => calls >= 1 && texts(panel).join("") === "live");
    await until(() => calls >= 2);
    assert.equal(panel.children[0].children[0].textContent, "live");
    await until(() => panel.children.length === 0);
    assert.ok(calls >= 3);
  } finally {
    clearInterval(timer);
  }
});

test("a deadline aborts the fetch", async () => {
  const panel = root();
  let signal;
  const timer = startHomeFrame(
    panel,
    (abort) => {
      signal = abort;
      return new Promise((_, reject) => {
        if (abort) abort.addEventListener("abort", () => reject(new Error("aborted")));
      });
    },
    1000,
    { deadlineMs: 30 },
  );
  try {
    await new Promise((resolve) => setTimeout(resolve, 80));
    assert.equal(signal.aborted, true);
  } finally {
    clearInterval(timer);
  }
});

test("a frame that answers after an app switch is dropped", async () => {
  const panel = root();
  panel.dataset.app = "AppA";
  let calls = 0;
  let release;
  const gate = new Promise((resolve) => {
    release = resolve;
  });
  const timer = startHomeFrame(
    panel,
    () => {
      calls += 1;
      if (calls === 1) {
        return gate.then(() => ({
          nodes: [{ kind: "paragraph", spans: [{ style: "plain", text: "stale" }] }],
        }));
      }
      return new Promise(() => {});
    },
    20,
    { deadlineMs: 100 },
  );
  try {
    await new Promise((resolve) => setTimeout(resolve, 30));
    panel.dataset.app = "AppB";
    release();
    await new Promise((resolve) => setTimeout(resolve, 10));
    assert.ok(!texts(panel).join("").includes("stale"), texts(panel).join(""));
  } finally {
    clearInterval(timer);
  }
});

test("opening another app does not wait behind the first app's unanswered read", async () => {
  const panel = root();
  panel.dataset.app = "AppA";
  const asked = [];
  let refresh;
  const timer = startHomeFrame(
    panel,
    () => {
      asked.push(panel.dataset.app);
      if (panel.dataset.app === "AppA") return new Promise(() => {});
      return Promise.resolve({
        nodes: [{ kind: "paragraph", spans: [{ style: "plain", text: "second app" }] }],
      });
    },
    60000,
    { deadlineMs: 60000, onRefresh: (repoll) => { refresh = repoll; } },
  );
  try {
    refresh();
    await new Promise((resolve) => setTimeout(resolve, 10));
    assert.deepEqual(asked, ["AppA"], "the same app is not asked twice at once");
    panel.dataset.app = "AppB";
    refresh();
    await new Promise((resolve) => setTimeout(resolve, 10));
    assert.deepEqual(asked, ["AppA", "AppB"]);
    assert.ok(texts(panel).includes("second app"));
  } finally {
    clearInterval(timer);
  }
});

test("a newly opened app never shows what was painted before it", async () => {
  const panel = root();
  panel.dataset.app = "AppA";
  const words = (text) => ({ nodes: [{ kind: "paragraph", spans: [{ style: "plain", text }] }] });
  const asked = [];
  let refresh;
  const timer = startHomeFrame(
    panel,
    () => new Promise((answer) => asked.push(answer)),
    60000,
    { deadlineMs: 60000, onRefresh: (repoll) => { refresh = repoll; } },
  );
  const settle = () => new Promise((resolve) => setTimeout(resolve, 5));
  try {
    asked[0](words("first app"));
    await settle();
    assert.ok(texts(panel).includes("first app"));

    // Another app opens and has painted nothing yet.
    panel.dataset.app = "AppB";
    refresh();
    assert.ok(!texts(panel).includes("first app"));
    await settle();

    // The same app is opened again while its old read is out.
    panel.dataset.opening = "second";
    refresh();
    await settle();
    assert.equal(asked.length, 3);
    asked[1](words("old document"));
    await settle();
    assert.ok(!texts(panel).includes("old document"));
    asked[2](words("new document"));
    await settle();
    assert.ok(texts(panel).includes("new document"));
  } finally {
    clearInterval(timer);
  }
});

test("what is on screen is asked at the moment of painting, without any notice", async () => {
  for (const change of ["opening", "background"]) {
    const panel = root();
    panel.dataset.app = "documents";
    panel.dataset.opening = "one";
    let answer;
    let background = false;
    const timer = startHomeFrame(
      panel,
      () => new Promise((resolve) => { answer = resolve; }),
      60000,
      { deadlineMs: 60000, hidden: () => background },
    );
    try {
      if (change === "opening") panel.dataset.opening = "two";
      else background = true;
      answer({ revision: 1, nodes: [{ kind: "paragraph", spans: [{ style: "plain", text: "late words" }] }] });
      await new Promise((resolve) => setTimeout(resolve, 5));
      assert.ok(!texts(panel).includes("late words"), change);
    } finally {
      clearInterval(timer);
    }
  }
});

test("button blocks render as native buttons with action, spans and disabled state", () => {
  const panel = root();
  panel.dataset.app = "docs-v2";
  panel.id = "home-v2-frame";
  paintFrame(panel, {
    revision: 3,
    nodes: [
      {
        kind: "button",
        action: "save",
        spans: [
          { style: "strong", text: "Save" },
          { style: "plain", text: " draft" },
        ],
        disabled: false,
      },
      {
        kind: "button",
        action: "delete",
        spans: [{ style: "plain", text: "Delete" }],
        disabled: true,
      },
    ],
  });
  const body = panel.children[1];
  const saveButton = body.children[0];
  const deleteButton = body.children[1];
  assert.equal(saveButton.tag, "button");
  assert.equal(saveButton.type, "button");
  assert.equal(saveButton.dataset.action, "save");
  assert.equal(saveButton.disabled, false);
  assert.equal(saveButton["aria-label"], undefined);
  assert.equal(texts(saveButton).join(""), "Save draft");
  assert.deepEqual(
    saveButton.children.map((child) => child.tag),
    ["strong", "span"],
  );
  assert.equal(deleteButton.tag, "button");
  assert.equal(deleteButton.type, "button");
  assert.equal(deleteButton.dataset.action, "delete");
  assert.equal(deleteButton.disabled, true);
  assert.equal(deleteButton["aria-label"], undefined);
  assert.equal(texts(deleteButton).join(""), "Delete");
});

test("pressing a button posts app, revision and action and skips disabled buttons", () => {
  const panel = root();
  panel.dataset.app = "docs-v2";
  const presses = [];
  paintFrame(
    panel,
    {
      revision: 7,
      nodes: [
        {
          kind: "button",
          action: "save",
          spans: [{ style: "plain", text: "Save" }],
          disabled: false,
        },
        {
          kind: "button",
          action: "locked",
          spans: [{ style: "plain", text: "Locked" }],
          disabled: true,
        },
      ],
    },
    undefined,
    (payload) => presses.push(payload),
  );
  const body = panel.children[1];
  body.children[0].click();
  body.children[1].click();
  assert.deepEqual(presses, [{ app: "docs-v2", revision: 7, action: "save" }]);
});

test("a 409 revision refusal shows status and immediately repolls, and already-pressed reports status", async () => {
  const panel = root();
  panel.dataset.app = "docs-v2";
  panel.id = "home-v2-frame";
  panel.setAttribute("aria-describedby", "home-v2-frame-status");
  // Give the status line its id before registering it, as the fake document indexes by id.
  const status = element("p", panel.ownerDocument);
  status.id = "home-v2-frame-status";
  panel.ownerDocument.registerElement(status);

  let reads = 0;
  let revision = 7;
  const presses = [];
  const answers = [
    { ok: false, status: 409, text: "the frame revision is stale" },
    { ok: false, status: 409, text: "the button was already pressed" },
    { ok: true, status: 204, text: "" },
  ];
  const timer = startHomeFrame(
    panel,
    async () => {
      reads += 1;
      return {
        revision,
        nodes: [
          {
            kind: "button",
            action: "save",
            spans: [{ style: "plain", text: "Save" }],
            disabled: false,
          },
        ],
      };
    },
    60_000,
    {
      press: async (payload) => {
        presses.push(payload);
        const next = answers.shift();
        if (next.status === 409 && next.text.includes("revision")) {
          revision = 8;
        }
        return next;
      },
    },
  );
  const until = async (done) => {
    const start = Date.now();
    while (!done()) {
      if (Date.now() - start > 1000) throw new Error("timed out waiting for frame condition");
      await new Promise((resolve) => setTimeout(resolve, 5));
    }
  };
  try {
    await until(() => reads >= 1 && panel.children.length === 2);
    const button = panel.children[1].children[0];
    button.click();
    await until(() => status.textContent === "This document changed; it will refresh." && reads >= 2);
    assert.deepEqual(presses, [{ app: "docs-v2", revision: 7, action: "save" }]);

    // After repoll, revision advanced to 8 without replacing the button.
    button.click();
    await until(() => status.textContent === "That button was already pressed.");
    assert.deepEqual(presses[1], { app: "docs-v2", revision: 8, action: "save" });

    // A 204 clears status and triggers an immediate repoll.
    const readsBeforeOk = reads;
    button.click();
    await until(() => status.textContent === "" && reads > readsBeforeOk);
  } finally {
    clearInterval(timer);
  }
});

test("a sent text and a changed choice read the new screen at once, also after a 409", async () => {
  for (const kind of ["submit", "change"]) {
    const panel = root();
    panel.dataset.app = "notes";
    let reads = 0;
    let send;
    const refusals = [null, 409, 503];
    const timer = startHomeFrame(panel, async () => ({ revision: (reads += 1), nodes: [
      { kind: "composer", action: "note", spans: [], disabled: false },
      { kind: "toggle", action: "alerts", spans: [], checked: false, disabled: false },
    ] }), 60_000, {
      [kind]: async () => {
        const status = refusals.shift();
        if (status) throw Object.assign(new Error("refused"), { status });
      },
    });
    const settle = () => new Promise((resolve) => setTimeout(resolve, 20));
    try {
      await settle();
      const [form, toggle] = panel.children[1].children;
      send = kind === "submit"
        ? () => form.onsubmit({ preventDefault() {} })
        : () => {
            const control = toggle.children[0].children.at(-1);
            control.checked = !control.checked;
            return control.onchange();
          };
      for (const wanted of [2, 3, 3]) {
        await send();
        await settle();
        assert.equal(reads, wanted, `${kind}: ${reads} reads, not ${wanted}`);
      }
    } finally {
      clearInterval(timer);
    }
  }
});

test("focus stays on the pressed action across in-place repaints", () => {
  const panel = root();
  panel.dataset.app = "docs-v2";
  paintFrame(panel, {
    revision: 1,
    nodes: [
      {
        kind: "button",
        action: "save",
        spans: [{ style: "plain", text: "Save" }],
        disabled: false,
      },
      { kind: "paragraph", spans: [{ style: "plain", text: "Draft 1" }] },
    ],
  });
  const body = panel.children[1];
  const originalButton = body.children[0];
  originalButton.focus();
  assert.equal(panel.ownerDocument.activeElement, originalButton);

  // Unchanged button stays the exact same DOM node when a sibling changes.
  paintFrame(panel, {
    revision: 2,
    nodes: [
      {
        kind: "button",
        action: "save",
        spans: [{ style: "plain", text: "Save" }],
        disabled: false,
      },
      { kind: "paragraph", spans: [{ style: "plain", text: "Draft 2" }] },
    ],
  });
  assert.equal(body.children[0], originalButton);
  assert.equal(panel.ownerDocument.activeElement, originalButton);
  assert.equal(texts(body.children[1]).join(""), "Draft 2");

  // When the focused button itself changes, focus restores to the matching action with preventScroll.
  paintFrame(panel, {
    revision: 3,
    nodes: [
      { kind: "paragraph", spans: [{ style: "plain", text: "Draft 3" }] },
      {
        kind: "button",
        action: "save",
        spans: [{ style: "plain", text: "Save again" }],
        disabled: false,
      },
    ],
  });
  const movedButton = body.children[1];
  assert.notEqual(movedButton, originalButton);
  assert.equal(panel.ownerDocument.activeElement, movedButton);
  assert.deepEqual(movedButton.focusCalls, [{ preventScroll: true }]);
});

test("Home's Close control stays when the document is painted and when it is cleared", () => {
  const panel = root();
  panel.dataset.app = "documents";
  panel.id = "home-v2-frame";
  const close = panel.ownerDocument.createElement("button");
  close.dataset.framePart = "close";
  close.textContent = "Close";
  panel.appendChild(close);
  paintFrame(panel, trip);
  assert.equal(panel.children[0], close);
  assert.equal(panel.children[1].tag, "h2");
  assert.equal(panel.children[1].textContent, "documents");
  assert.equal(panel.children[2].tag, "div");
  assert.equal(texts(panel.children[2].children[0]).join(""), "Trip notes");
  paintFrame(panel, {
    nodes: [{ kind: "paragraph", spans: [{ style: "plain", text: "next" }] }],
  });
  assert.equal(panel.children[0], close);
  assert.equal(panel.children[2].children[0].children[0].textContent, "next");
  delete panel.dataset.app;
  paintFrame(panel, { nodes: [] });
  assert.deepEqual(panel.children, [close]);
  assert.equal(close.textContent, "Close");
});

test("a new revision with identical nodes updates the press revision without repainting", () => {
  const panel = root();
  panel.dataset.app = "docs-v2";
  const presses = [];
  const press = (payload) => presses.push(payload);
  const nodes = [
    {
      kind: "button",
      action: "save",
      spans: [{ style: "plain", text: "Save" }],
      disabled: false,
    },
  ];
  paintFrame(panel, { revision: 7, nodes }, undefined, press);
  const body = panel.children[1];
  const button = body.children[0];
  button.focus();

  paintFrame(panel, { revision: 9, nodes: JSON.parse(JSON.stringify(nodes)) }, undefined, press);
  assert.equal(body.children[0], button, "identical nodes are not repainted");
  assert.equal(panel.ownerDocument.activeElement, button);
  button.click();
  assert.deepEqual(presses, [{ app: "docs-v2", revision: 9, action: "save" }]);
});

test("the next page of a text starts at its top, and a change below leaves the place", async () => {
  const panel = root();
  panel.dataset.app = "documents";
  const send = async () => {};
  const page = (first, ...rest) => [first, ...rest].map((text) => (
    { kind: "paragraph", spans: [{ style: "plain", text }] }
  )).concat({ kind: "button", action: "next", spans: [{ style: "plain", text: "Next" }], disabled: false });
  const next = () => panel.children[1].children.find((node) => node.tag === "button");
  paintFrame(panel, { revision: 1, nodes: page("Page one") }, undefined, send);
  panel.scrollTop = 400;
  paintFrame(panel, { revision: 2, nodes: page("Page one, written again") }, undefined, send);
  assert.equal(panel.scrollTop, 400, "nobody pressed anything");
  await next().click();
  paintFrame(panel, { revision: 3, nodes: page("Page one, written again", "and a line") }, undefined, send);
  assert.equal(panel.scrollTop, 400, "the beginning is the same");
  await next().click();
  paintFrame(panel, { revision: 4, nodes: page("Page two") }, undefined, send);
  assert.equal(panel.scrollTop, 0);
});

function closeButton(panel) {
  const close = panel.ownerDocument.createElement("button");
  close.dataset.framePart = "close";
  close.textContent = "Close";
  panel.appendChild(close);
  return close;
}

const hello = {
  revision: 1,
  nodes: [{ kind: "paragraph", spans: [{ style: "plain", text: "Hello" }] }],
};

test("Close regains focus when an empty frame paints its first document", () => {
  const panel = root();
  panel.dataset.app = "documents";
  panel.id = "home-v2-frame";
  const close = closeButton(panel);
  close.focus();
  paintFrame(panel, { revision: 0, nodes: [] });
  assert.equal(panel.hidden, "");
  // A browser blurs the focused control when the frame is hidden.
  panel.ownerDocument.activeElement = null;
  paintFrame(panel, hello);
  assert.equal(panel.hidden, undefined);
  assert.equal(panel.ownerDocument.activeElement, close);
  assert.deepEqual(close.focusCalls.at(-1), { preventScroll: true });
});

test("Close stays focused when the first paint opens the region", () => {
  const panel = root();
  panel.dataset.app = "documents";
  panel.id = "home-v2-frame";
  const close = closeButton(panel);
  close.focus();
  paintFrame(panel, hello);
  assert.equal(panel.children[0], close);
  assert.equal(panel.ownerDocument.activeElement, close);
  assert.deepEqual(close.focusCalls.at(-1), { preventScroll: true });
});

test("a later paint leaves focus on an action or outside the frame", () => {
  const panel = root();
  panel.dataset.app = "documents";
  panel.id = "home-v2-frame";
  const close = closeButton(panel);
  paintFrame(panel, hello);
  const body = panel.children[2];
  paintFrame(panel, {
    revision: 2,
    nodes: [
      {
        kind: "button",
        action: "save",
        spans: [{ style: "plain", text: "Save" }],
        disabled: false,
      },
      { kind: "paragraph", spans: [{ style: "plain", text: "Draft" }] },
    ],
  });
  const button = body.children[0];
  button.focus();
  paintFrame(panel, {
    revision: 3,
    nodes: [
      {
        kind: "button",
        action: "save",
        spans: [{ style: "plain", text: "Save" }],
        disabled: false,
      },
      { kind: "paragraph", spans: [{ style: "plain", text: "Draft 2" }] },
    ],
  });
  assert.equal(panel.ownerDocument.activeElement, button);
  assert.notEqual(panel.ownerDocument.activeElement, close);

  const outside = panel.ownerDocument.createElement("button");
  outside.textContent = "Library";
  outside.focus();
  paintFrame(panel, {
    revision: 4,
    nodes: [
      {
        kind: "button",
        action: "save",
        spans: [{ style: "plain", text: "Save" }],
        disabled: false,
      },
      { kind: "paragraph", spans: [{ style: "plain", text: "Draft 3" }] },
    ],
  });
  assert.equal(panel.ownerDocument.activeElement, outside);
});

test("typed display blocks preserve headers, labels, and state as literal text", () => {
  const panel = root();
  const markup = "<img src=x onerror=alert(1)>";
  panel.ownerDocument.createElement = (tag) => {
    const node = element(tag);
    Object.defineProperty(node, "innerHTML", {
      set() { assert.fail("display blocks use textContent"); },
    });
    return node;
  };
  paintFrame(panel, { nodes: [
    { kind: "table", headers: ["Name", "State"], rows: [[markup, "Ready"]] },
    { kind: "list", ordered: true, items: [{ spans: [{ style: "plain", text: markup }] }] },
    { kind: "card", title: "Booking", body: markup },
    { kind: "status_badge", label: markup, state: "Ready" },
  ] });
  const [region, list, card, badge] = panel.children;
  const [table] = region.children;
  assert.equal(table.tag, "table");
  const [head, body] = table.children;
  assert.equal(head.tag, "thead");
  assert.deepEqual(head.children[0].children.map((cell) => [cell.tag, cell.scope, cell.textContent]),
    [["th", "col", "Name"], ["th", "col", "State"]]);
  assert.equal(body.tag, "tbody");
  assert.deepEqual(texts(body), [markup, "Ready"]);
  assert.equal(list.tag, "ol");
  assert.deepEqual(texts(list), [markup]);
  assert.deepEqual(texts(card), ["Booking", markup]);
  assert.deepEqual(texts(badge), [markup, "Ready"]);
});

test("display blocks cap rows, columns, items and UTF-8 text with a visible note", () => {
  const panel = root();
  const long = "😀".repeat(251);
  paintFrame(panel, { nodes: [
    { kind: "table", headers: Array(9).fill(long), rows: Array(33).fill(Array(9).fill(long)) },
    { kind: "list", items: Array(33).fill({ spans: [{ style: "plain", text: long }] }) },
    { kind: "card", title: long, body: long },
    { kind: "status_badge", label: long, state: long },
  ] });
  const [region, listBlock, card, badge] = panel.children;
  const [head, body] = region.children[0].children;
  assert.equal(head.children[0].children.length, 8);
  assert.equal(body.children.length, 32);
  assert.equal(body.children[0].children.length, 8);
  assert.equal(listBlock.children[0].children.length, 32);
  for (const block of [region, listBlock, card, badge]) {
    const content = texts(block);
    assert.equal(content.at(-1), "Some content was shortened.");
    for (const value of content.slice(0, -1)) assert.equal(value, "😀".repeat(250));
  }
});

test("wide tables keep a bounded scroll area and wrap long headers", () => {
  const panel = root();
  panel.style.width = "375px";
  paintFrame(panel, { nodes: [
    { kind: "table", headers: Array(8).fill("LongUnbrokenHeader"), rows: [] },
  ] });
  const [region] = panel.children;
  const [table] = region.children;
  assert.equal(region.style.maxWidth, "100%");
  assert.equal(region.style.overflowX, "auto");
  assert.equal(region.tabindex, "0");
  assert.equal(table.style.minWidth, "48rem");
  assert.equal(table.style.tableLayout, "fixed");
  assert.equal(table.children[0].children[0].children[0].style.overflowWrap, "anywhere");
});

test("a card renders its title and body", () => {
  const panel = root();
  paintFrame(panel, { nodes: [{ kind: "card", title: "Booking", body: "Two guests" }] });
  assert.equal(panel.children[0].tag, "article");
  assert.deepEqual(texts(panel.children[0]), ["Booking", "Two guests"]);
});

test("a status badge renders its label and state without a color cue", () => {
  const panel = root();
  paintFrame(panel, { nodes: [{ kind: "status_badge", label: "Booking", state: "Pending" }] });
  assert.deepEqual(texts(panel.children[0]), ["Booking", "Pending"]);
});

test("a list keeps the first 32 ordered items and reports the omitted item", () => {
  const panel = root();
  const items = Array.from({ length: 33 }, (_, index) => ({ spans: [{ text: String(index) }] }));
  paintFrame(panel, { nodes: [{ kind: "list", ordered: true, items }] });
  const [list, note] = panel.children[0].children;
  assert.equal(list.tag, "ol");
  assert.deepEqual(texts(list), items.slice(0, 32).map((item) => item.spans[0].text));
  assert.equal(note.textContent, "Some content was shortened.");
});

test("a composer keeps its draft on repaint and Enter submits one typed value", async () => {
  const panel = root();
  panel.dataset.app = "notes";
  const sent = [];
  const submit = async (body) => { sent.push(body); };
  const nodes = [{ kind: "composer", action: "save", spans: [], disabled: false }];
  const paint = (revision) => paintFrame(panel, { revision, nodes }, undefined, undefined, undefined, submit);
  const editor = () => panel.children[1].children[0].children[0].children[0];
  paint(1);
  editor().value = "drafṭ";
  editor().oninput();
  paint(2);
  assert.equal(editor().value, "drafṭ");
  const key = { key: "Enter", preventDefault() {} };
  await editor().onkeydown({ ...key, isComposing: true });
  await editor().onkeydown({ ...key, shiftKey: true });
  assert.deepEqual(sent, []);
  await editor().onkeydown(key);
  await editor().onkeydown(key);
  assert.deepEqual(sent, [{ app: "notes", revision: 2, action: "save", text: "drafṭ" }]);
  assert.equal(editor().value, "");
});

test("a composer keeps a failed draft, bounds bytes, and discards another sign-in's draft", async () => {
  const panel = root();
  panel.dataset.app = "notes";
  let signedIn = true;
  let sends = 0;
  let failSend;
  const submit = () => {
    sends += 1;
    return new Promise((_, reject) => { failSend = reject; });
  };
  const nodes = [{ kind: "composer", action: "save", spans: [], disabled: false }];
  const paint = (revision, authorized) =>
    paintFrame(panel, { revision, nodes }, undefined, undefined, authorized, submit);
  const form = () => panel.children[1].children[0];
  const editor = () => form().children[0].children[0];
  const edit = (value) => {
    editor().value = value;
    editor().oninput();
  };
  paint(1, () => signedIn);
  edit("é".repeat(501));
  await form().onsubmit({ preventDefault() {} });
  assert.equal(sends, 0);
  assert.match(form().children[2].textContent, /1,000 UTF-8 bytes/);
  edit("keep me");
  const pending = form().onsubmit({ preventDefault() {} });
  paint(2, () => signedIn);
  await form().onsubmit({ preventDefault() {} });
  assert.equal(sends, 1);
  failSend(new Error("lost reply"));
  await pending;
  assert.equal(editor().value, "keep me");
  assert.match(form().children[2].textContent, /draft is still here/);
  signedIn = false;
  paint(2, () => true);
  assert.equal(editor().value, "");
});

test("toggle and select use native change and send one typed value each", async () => {
  const panel = root();
  panel.dataset.app = "notes";
  const sent = [];
  paintFrame(panel, { revision: 2, nodes: [
    { kind: "toggle", action: "alerts", spans: [], disabled: false, checked: true },
    { kind: "select", action: "mode", spans: [], disabled: false, options: ["quiet", "loud"], selected: "quiet" },
  ] }, null, null, () => true, null, (body) => sent.push(body));
  const controls = panel.children[1].children.map((row) => row.children[0]?.children.at(-1));
  const [toggle, select] = controls;
  assert.equal(toggle?.type, "checkbox");
  assert.equal(toggle.checked, true);
  assert.equal(select.tag, "select");
  assert.equal(select.value, "quiet");
  assert.deepEqual(select.children.map((option) => option.value), ["quiet", "loud"]);
  for (const control of controls) {
    assert.equal(control.onclick, undefined);
    assert.equal(control.onkeydown, undefined);
  }
  toggle.checked = false;
  await toggle.onchange();
  select.value = "loud";
  await select.onchange();
  await toggle.onchange();
  await select.onchange();
  assert.deepEqual(sent, [
    { app: "notes", revision: 2, action: "alerts", value: false },
    { app: "notes", revision: 2, action: "mode", value: "loud" },
  ]);
});

test("a reused select sends only a declared option for the current poll revision", async () => {
  const panel = root();
  panel.dataset.app = "notes";
  const sent = [];
  let revision = 1;
  let hidden = true;
  let tick;
  let refuse;
  startHomeFrame(panel, async () => ({
    revision,
    nodes: [{ kind: "select", action: "mode", spans: [], disabled: false,
      options: ["quiet", "loud"], selected: "quiet" }],
  }), 2000, {
    hidden: () => hidden,
    setInterval(callback) { tick = callback; },
    change(body) {
      sent.push(body);
      if (body.revision === 1) return new Promise((_, reject) => { refuse = reject; });
    },
  });
  hidden = false;
  await tick();
  const select = () => panel.children[1].children[0].children[0].children[0];
  const control = select();
  control.value = "undeclared";
  await control.onchange();
  assert.equal(control.value, "quiet");
  control.value = "loud";
  const first = control.onchange();
  await tick();
  assert.equal(control.disabled, true);
  revision = 2;
  await tick();
  assert.equal(select(), control);
  assert.equal(control.disabled, false);
  assert.equal(control.value, "quiet");
  control.value = "loud";
  await control.onchange();
  refuse(new Error("late reply"));
  await first;
  assert.equal(control.value, "loud");
  assert.equal(control.disabled, true);
  assert.deepEqual(sent, [
    { app: "notes", revision: 1, action: "mode", value: "loud" },
    { app: "notes", revision: 2, action: "mode", value: "loud" },
  ]);
});

for (const scope of ["same app and sign-in", "another app", "another sign-in"]) {
  test(`after two failed polls, Home restores the draft only for the same app and sign-in (${scope})`, async () => {
    const panel = root();
    panel.dataset.app = "notes";
    let hidden = true;
    let authority = 1;
    let tick;
    let reads = 0;
    const editor = () => panel.children[1].children[0].children[0].children[0];
    startHomeFrame(panel, async () => {
      reads += 1;
      if (reads === 2 || reads === 3) throw new Error("down");
      return {
        revision: 1,
        nodes: [{ kind: "composer", action: "save", spans: [], disabled: false }],
      };
    }, 2000, {
      hidden: () => hidden,
      setInterval(callback) { tick = callback; },
      checkAuthority() {
        const initial = authority;
        return () => authority === initial;
      },
      submit: async () => {},
    });
    hidden = false;
    await tick();
    editor().value = "keep this draft";
    editor().oninput();
    await tick();
    assert.equal(editor().value, "keep this draft");
    await tick();
    assert.equal(panel.hidden, "");
    if (scope === "another app") panel.dataset.app = "other";
    if (scope === "another sign-in") authority += 1;
    await tick();
    assert.equal(editor().value, scope === "same app and sign-in" ? "keep this draft" : "");
  });
}

function widgets(press) {
  const panel = root();
  panel.id = "frame";
  panel.dataset.app = "notes";
  const doc = panel.ownerDocument;
  doc.createElement = (tag) => {
    const node = element(tag);
    node.focus = () => { doc.activeElement = node; };
    node.showModal = () => { node.open = true; };
    node.close = () => { node.open = false; };
    return node;
  };
  const find = (node, match) => match(node) ? node : node.children.map((child) => find(child, match)).find(Boolean);
  const sent = [];
  const paint = (revision, nodes, picker) => paintFrame(panel, { revision, nodes }, undefined, async (body) => {
    sent.push(body);
    return press?.(body);
  }, undefined, undefined, undefined, picker);
  return { panel, doc, sent, paint, find: (match) => find(panel, match) };
}

const label = (text) => [{ text }];
const confirmBlock = {
  kind: "modal-confirm", spans: label("Remove"), prompt: label("Remove this note?"),
  action: "remove", disabled: false,
};

test("tabs switch locally with roving focus and send one declared selection", async () => {
  const w = widgets();
  const nodes = [{ kind: "tabs", tabs: [
    { spans: label("First"), content: label("First panel") },
    { spans: label("Second"), content: label("Second panel"), action: "second", disabled: false },
    { spans: label("Third"), content: label("Third panel"), action: "third", disabled: false },
  ] }];
  w.paint(7, nodes);
  const list = w.find((n) => n.role === "tablist");
  assert.ok(list);
  const [first, second, third] = list.children;
  const secondPanel = w.find((n) => n.id === second["aria-controls"]);
  assert.equal(secondPanel.hidden, true);
  assert.equal(first.tabIndex, 0);
  assert.equal(second.tabIndex, -1);
  await first.onkeydown({ key: "ArrowRight", preventDefault() {} });
  assert.equal(w.doc.activeElement, second);
  assert.equal(second.tabIndex, 0);
  assert.equal(first.tabIndex, -1);
  assert.equal(secondPanel.hidden, false);
  assert.equal(secondPanel.tabIndex, 0);
  await second.onclick();
  await third.onclick();
  await third.onclick();
  // A delivered press stays locked. Walking away and back must not send it again.
  await second.onclick();
  await third.onclick();
  assert.deepEqual(w.sent, [
    { app: "notes", revision: 7, action: "second" },
    { app: "notes", revision: 7, action: "third" },
  ]);
  w.paint(8, nodes);
  const reusedList = w.find((n) => n.role === "tablist");
  const [currentFirst, currentSecond, currentThird] = reusedList.children;
  assert.equal(currentThird, third, "identical tabs stay in place");
  assert.equal(currentThird["aria-selected"], "true");
  assert.equal(w.doc.activeElement, currentThird);
  await currentFirst.onclick();
  assert.equal(currentFirst["aria-selected"], "true");
  assert.equal(secondPanel.hidden, true);
  // The revision rearm unlocks the press that revision 7 already delivered.
  await currentSecond.onclick();
  assert.equal(currentSecond["aria-selected"], "true");
  assert.deepEqual(w.sent, [
    { app: "notes", revision: 7, action: "second" },
    { app: "notes", revision: 7, action: "third" },
    { app: "notes", revision: 8, action: "second" },
  ]);
  const revised = [{
    kind: "tabs",
    tabs: [
      nodes[0].tabs[0],
      { ...nodes[0].tabs[1], content: label("Second panel revised") },
      nodes[0].tabs[2],
    ],
  }];
  w.paint(9, revised);
  const rebuilt = w.find((n) => n.role === "tablist");
  assert.notEqual(rebuilt, reusedList);
  const [, rebuiltSecond] = rebuilt.children;
  assert.notEqual(rebuiltSecond, currentSecond);
  assert.equal(rebuiltSecond["aria-selected"], "true");
  assert.equal(w.doc.activeElement, rebuiltSecond);
  const rebuiltPanel = w.find((n) => n.id === rebuiltSecond["aria-controls"]);
  assert.equal(rebuiltPanel.hidden, false);
  assert.match(texts(rebuiltPanel).join(""), /Second panel revised/);
});

for (const how of ["confirm", "cancel", "escape", "outside", "stale"]) {
  test(`modal ${how} only sends a current confirmation and restores focus on close`, async () => {
    const w = widgets();
    w.paint(7, [confirmBlock]);
    const opener = w.find((n) => n.tag === "button");
    const dialog = w.find((n) => n.tag === "dialog");
    assert.ok(dialog);
    const cancel = w.find((n) => n.textContent === "Cancel");
    const confirm = w.find((n) => n.textContent === "Confirm");
    opener.focus();
    opener.onclick();
    assert.equal(dialog.open, true);
    assert.equal(w.doc.activeElement, cancel);
    if (how === "stale") {
      w.paint(8, [confirmBlock]);
      const still = w.find((n) => n.tag === "button" && n["aria-haspopup"] === "dialog");
      assert.equal(still, opener);
      assert.equal(w.doc.activeElement, opener);
      await confirm.onclick();
      opener.onclick();
      assert.equal(dialog.open, true);
      w.paint(9, [{ ...confirmBlock, prompt: label("Remove the renamed note?") }]);
      const current = w.find((n) => n.tag === "button" && n["aria-haspopup"] === "dialog");
      assert.notEqual(current, opener);
      assert.equal(w.doc.activeElement, current);
      assert.match(texts(w.find((n) => n.tag === "p")).join(""), /renamed/);
      await confirm.onclick();
    } else {
      if (how === "confirm") {
        await confirm.onclick();
        await confirm.onclick();
      }
      if (how === "cancel") cancel.onclick();
      if (how === "escape") dialog.oncancel({ preventDefault() {} });
      if (how === "outside") {
        dialog.onpointerdown({ target: cancel });
        dialog.onclick({ target: dialog });
        assert.equal(dialog.open, true);
        dialog.onpointerdown({ target: dialog });
        dialog.onclick({ target: dialog });
      }
      assert.equal(w.doc.activeElement, opener);
    }
    assert.equal(dialog.open, false);
    assert.deepEqual(w.sent, how === "confirm" ? [{ app: "notes", revision: 7, action: "remove" }] : []);
  });
}

for (const outcome of ["cancel", "escape", "select", "stale"]) {
  test(`Home file picker sends one ${outcome} result for a current frame`, async () => {
    const w = widgets();
    const sent = [];
    const picker = async (body) => {
      sent.push(body);
      if (body.choice.kind === "browse") {
        return { entries: [{ name: "Report.txt", uri: "owner/report", directory: false }] };
      }
    };
    const nodes = [{ kind: "file-picker-intent", spans: label("Attach a file"),
      action: "attach", disabled: false }];
    w.paint(7, nodes, picker);
    const opener = w.find((node) => node["aria-haspopup"] === "dialog");
    assert.ok(opener, "Home paints a picker opener");
    await opener.onclick();
    assert.equal(w.find((node) => node.tag === "dialog").open, true);
    const choose = w.find((node) => node.textContent === "Report.txt");
    assert.ok(choose);
    if (outcome === "stale") w.paint(8, nodes, picker);
    if (outcome === "cancel") await w.find((node) => node.textContent === "Cancel").onclick();
    if (outcome === "escape") {
      await w.find((node) => node.tag === "dialog").oncancel({ preventDefault() {} });
    }
    if (outcome === "select" || outcome === "stale") {
      await choose.onclick();
      await choose.onclick();
    }
    const input = { app: "notes", revision: 7, action: "attach" };
    assert.deepEqual(sent, [
      { ...input, choice: { kind: "browse" } },
      ...outcome === "stale" ? [] : [{ ...input, choice: outcome === "select"
        ? { kind: "selected", uri: "owner/report" } : { kind: "cancelled" } }],
    ]);
    assert.deepEqual(w.sent, []);
  });
}

test("a shared file reads the new screen at once, and looking through folders does not", async () => {
  const { panel, find } = widgets();
  let reads = 0;
  const timer = startHomeFrame(panel, async () => ({ revision: 7 * (reads += 1), nodes: [
    { kind: "file-picker-intent", spans: label("Attach a file"), action: "attach", disabled: false }] }), 60_000, {
    picker: async (body) => body.choice.kind === "browse"
      ? { entries: [{ name: "one.txt", uri: "one.txt", directory: false }], next: null } : { answered: true },
  });
  const settle = () => new Promise((resolve) => setTimeout(resolve, 20));
  try {
    await settle();
    await find((node) => node["aria-haspopup"] === "dialog").onclick();
    await settle();
    assert.equal(reads, 1);
    find((node) => node.textContent === "one.txt").onclick();
    await settle();
    assert.equal(reads, 2);
  } finally {
    clearInterval(timer);
  }
});

test("Home keeps the picker open for retry or cancel when the capability store is full", async () => {
  for (const next of ["retry", "cancel"]) {
    const w = widgets();
    const sent = [];
    w.paint(7, [{ kind: "file-picker-intent", spans: label("Attach a file"),
      action: "attach", disabled: false }], async ({ choice }) => {
      if (choice.kind === "browse") return { entries: [{ name: "Report.txt", uri: "Report.txt", directory: false }] };
      sent.push(choice);
      if (sent.length === 1) {
        throw Object.assign(new Error("request failed: 409 Conflict the capability store is full"), { status: 409 });
      }
    });
    const opener = w.find((node) => node["aria-haspopup"] === "dialog");
    await opener.onclick();
    const choose = w.find((node) => node.textContent === "Report.txt");
    const dialog = w.find((node) => node.tag === "dialog");
    await choose.onclick();
    assert.equal(dialog.open, true);
    assert.ok(w.find((node) => node.textContent === "Home has reached its permission limit. Try again later or cancel."));
    const selection = { kind: "selected", uri: "Report.txt" };
    assert.deepEqual(sent, [selection]);
    if (next === "retry") await choose.onclick();
    else await w.find((node) => node.textContent === "Cancel").onclick();
    assert.deepEqual(sent, [selection, next === "retry" ? selection : { kind: "cancelled" }]);
    assert.equal(dialog.open, false);
    assert.equal(w.doc.activeElement, opener);
  }
});

test("Home closes the picker when a reply cannot confirm delivery", async () => {
  for (const [status, reason] of [[503, "the capability store is full"], [409, "the app is not running"]]) {
    const w = widgets();
    w.paint(7, [{ kind: "file-picker-intent", spans: label("Attach a file"),
      action: "attach", disabled: false }], async ({ choice }) => {
      if (choice.kind === "browse") return { entries: [{ name: "Report.txt", uri: "Report.txt", directory: false }] };
      throw Object.assign(new Error(reason), { status });
    });
    const opener = w.find((node) => node["aria-haspopup"] === "dialog");
    await opener.onclick();
    await w.find((node) => node.textContent === "Report.txt").onclick();
    assert.equal(w.find((node) => node.tag === "dialog").open, false);
    assert.equal(opener["aria-disabled"], "true");
    assert.ok(w.find((node) => node.textContent === "Home could not confirm your choice. Open the app again to retry."));
  }
});

test("the Home picker browses owner folders and pages without settling the request", async () => {
  const w = widgets();
  const calls = [];
  w.paint(7, [{ kind: "file-picker-intent", spans: label("Attach a file"),
    action: "attach", disabled: false }], async ({ choice }) => {
    calls.push(choice);
    if (!choice.directory) return { entries: [{ name: "Documents", uri: "Documents", directory: true }] };
    if (!choice.start) return { entries: [], next: 16 };
    return { entries: [{ name: "Quarterly.txt", uri: "Documents/Quarterly.txt", directory: false }] };
  });
  const opener = w.find((node) => node["aria-haspopup"] === "dialog");
  await opener.onclick();
  await w.find((node) => node.textContent === "Open folder Documents").onclick();
  await w.find((node) => node.textContent === "More files").onclick();
  assert.ok(w.find((node) => node.textContent === "Quarterly.txt"));
  await w.find((node) => node.textContent === "Up one folder").onclick();
  assert.deepEqual(calls, [
    { kind: "browse" },
    { kind: "browse", directory: "Documents" },
    { kind: "browse", directory: "Documents", start: 16 },
    { kind: "browse" },
  ]);
  assert.deepEqual(w.sent, []);
});

test("the Home picker leads back to the files before, and names a file that it cannot share", async () => {
  const w = widgets();
  const calls = [];
  w.paint(7, [{ kind: "file-picker-intent", spans: label("Attach a file"),
    action: "attach", disabled: false }], async ({ choice }) => {
    calls.push(choice);
    const start = choice.start || 0;
    const rows = [["Invoice #12.pdf", null], ["a.txt", "a.txt"], ["Old?", null, true], ["trailing ", null]];
    return { entries: rows.slice(start, start + 2).map(([name, uri, directory = false]) => ({ name, uri, directory })),
      next: start ? null : 2, previous: start ? 0 : null };
  });
  const named = (name) => w.find((node) => node.textContent === name);
  const said = (name) => w.find((node) => node.children?.[0]?.textContent === name).children[1]?.textContent;
  await w.find((node) => node["aria-haspopup"] === "dialog").onclick();
  const [previous, more] = [named("Previous files"), named("More files")];
  assert.deepEqual([previous.hidden, more.hidden], [true, false]);
  assert.equal(said("Invoice #12.pdf"), " Home cannot share a name with #, ? or *. Rename it in Library first.");
  assert.equal(said("a.txt"), undefined);
  assert.deepEqual([named("Invoice #12.pdf").disabled, Boolean(named("a.txt").disabled)], [true, false]);
  await more.onclick();
  assert.deepEqual([previous.hidden, more.hidden], [false, true]);
  assert.equal(named("Open folder Old?").disabled, true);
  assert.equal(said("trailing "), " Home cannot share this name. Rename it in Library first.");
  await previous.onclick();
  assert.deepEqual([previous.hidden, more.hidden], [true, false]);
  await named("a.txt").onclick();
  assert.deepEqual(calls, [{ kind: "browse" }, { kind: "browse", start: 2 }, { kind: "browse" },
    { kind: "selected", uri: "a.txt" }]);
});

test("a picture that Home sent before the window was hidden is not shown after it", async () => {
  const { panel } = widgets();
  let hidden = false, poll;
  const waiting = [];
  startHomeFrame(panel, () => new Promise((resolve) => waiting.push(resolve)), 2000, {
    hidden: () => hidden, setInterval: (tick) => { poll = tick; return 0; }, setTimeout: () => 0, clearTimeout: () => {} });
  const turn = () => new Promise(setImmediate);
  const answer = async () => {
    waiting.shift()({ revision: 7, nodes: [
      { kind: "media-surface", alt: "Photo", mime: "image/png", bytes: pixelPng, size: [1, 1] }] });
    await turn();
  };
  const pictures = (item) => [item, ...(item.children || []).flatMap(pictures)].filter((node) => node.tag === "iframe");
  await turn();
  // Hidden and shown again, both while Home answers.
  hidden = true;
  poll();
  hidden = false;
  await answer();
  assert.equal(pictures(panel).length, 0);
  assert.equal(waiting.length, 1, "it asks again at once");
  await answer();
  assert.equal(pictures(panel).length, 1);
});

test("an open confirmation closes when the tab goes to the background", async () => {
  const w = widgets();
  const tab = { hidden: false, listeners: [] };
  globalThis.document = {
    get hidden() { return tab.hidden; },
    addEventListener: (type, fn) => { if (type === "visibilitychange") tab.listeners.push(fn); },
  };
  let timer;
  try {
    timer = startHomeFrame(w.panel, () => Promise.resolve({ revision: 7, nodes: [confirmBlock] }), 60000, {
      deadlineMs: 60000,
      press: async (body) => { w.sent.push(body); return { ok: true, status: 204, text: "" }; },
    });
    await new Promise((resolve) => setTimeout(resolve, 5));
    const opener = w.find((n) => n["aria-haspopup"] === "dialog");
    const dialog = w.find((n) => n.tag === "dialog");
    opener.focus();
    opener.onclick();
    assert.equal(dialog.open, true);
    tab.hidden = true;
    for (const fn of tab.listeners) fn();
    assert.equal(dialog.open, false);
    assert.equal(w.panel.inert, true);
    await w.find((n) => n.textContent === "Confirm").onclick();
    assert.deepEqual(w.sent, []);
  } finally {
    clearInterval(timer);
    delete globalThis.document;
  }
});

for (const change of ["reorder", "remove earlier"]) {
  test(`a confirmation follows its action when openers change (${change})`, () => {
    const w = widgets();
    const archive = { ...confirmBlock, action: "archive", spans: label("Archive") };
    const opener = (name) => w.find((n) => n["aria-haspopup"] === "dialog" && texts(n).join("") === name);
    w.paint(7, change === "reorder" ? [confirmBlock, archive] : [archive, confirmBlock]);
    const old = opener("Remove");
    old.onclick();
    assert.equal(w.doc.activeElement.textContent, "Cancel");
    const renamed = { ...confirmBlock, spans: label("Remove note") };
    w.paint(8, change === "reorder" ? [archive, renamed] : [renamed]);
    const current = opener("Remove note");
    assert.ok(current);
    assert.notEqual(current, old);
    assert.equal(w.doc.activeElement, current);
  });
}

const retryTabs = { kind: "tabs", tabs: [
  { spans: label("One"), content: label("One panel") },
  { spans: label("Two"), content: label("Two panel"), action: "two", disabled: false },
] };

for (const [kind, action] of [["tab", "two"], ["confirmation", "remove"]]) {
  const nodes = [kind === "tab" ? retryTabs : confirmBlock];
  const send = (w) => {
    if (kind === "tab") return w.find((n) => n.role === "tablist").children[1].onclick();
    w.find((n) => n["aria-haspopup"] === "dialog").onclick();
    return w.find((n) => n.textContent === "Confirm").onclick();
  };
  for (const failure of ["retry response", "rejection"]) {
    test(`a late ${failure} cannot unlock a delivered ${kind} press`, async () => {
      let fail;
      const pending = new Promise((resolve, reject) => {
        fail = () => failure === "rejection" ? reject(new Error("lost")) : resolve({ retry: true });
      });
      const w = widgets(({ revision }) => revision === 7 ? pending : { handled: true });
      w.paint(7, nodes);
      const first = send(w);
      w.paint(8, nodes);
      if (kind === "tab") await w.find((n) => n.role === "tablist").children[0].onclick();
      await send(w);
      fail();
      await first;
      await send(w);
      assert.deepEqual(w.sent, [7, 8].map((revision) => ({ app: "notes", revision, action })));
      assert.equal(w.find((n) => n.role === "status").textContent, "");
    });
  }

  test(`a rejected ${kind} press can be retried until the revision changes`, async () => {
    const w = widgets(() => { throw Object.assign(new Error("failed"), { status: 500 }); });
    w.paint(7, nodes);
    await send(w);
    const status = w.find((n) => n.role === "status");
    assert.match(status.textContent, /Try again/);
    w.paint(7, nodes);
    assert.match(status.textContent, /Try again/);
    await send(w);
    assert.deepEqual(w.sent.map((body) => body.revision), [7, 7]);
    w.paint(8, nodes);
    assert.equal(status.textContent, "");
  });
}

function frameStatus(panel) {
  const status = element("p", panel.ownerDocument);
  status.id = "home-v2-frame-status";
  panel.ownerDocument.registerElement(status);
  panel.id = "home-v2-frame";
  panel.setAttribute("aria-describedby", status.id);
  return status;
}

test("an app that ended with an error leaves its reason in the panel until something else is opened", async () => {
  const w = widgets();
  const panel = w.panel;
  const why = "The app ended: denied: <b>no camera</b>";
  const hello = { revision: 3, nodes: [{ kind: "paragraph", spans: [{ style: "plain", text: "Hello" }] }] };
  const nothing = { revision: 0, nodes: [] };
  let answer = hello;
  let poll;
  startHomeFrame(panel, async () => {
    if (answer instanceof Error) throw answer;
    return answer;
  }, 60000, { hidden: () => !poll, setInterval(callback) { poll = callback; } });
  const shown = () => (panel.hidden === "" ? "" : texts(panel.children[1]).join(""));
  const sees = async (next, text) => {
    answer = next;
    await poll();
    assert.equal(shown(), text);
  };
  await sees(hello, "Hello");
  await sees({ ...nothing, ended: why }, why);
  // Home has forgotten the app by now, and the person was away.
  await sees(nothing, why);
  // Whoever is signed out sees nothing of it, and neither does the next person.
  await sees(Object.assign(new Error("signed out"), { status: 403 }), "");
  await sees(nothing, "");
  await sees({ ...nothing, ended: why }, why);
  // Another opening is another app, also one that has painted nothing yet.
  panel.dataset.opening = "the-next-one";
  await sees(nothing, "");
  await sees(hello, "Hello");
  // An app that a person or Home stopped has no reason to tell.
  await sees(nothing, "");
});

test("the frame drops retry messages from earlier revisions, including late replies", async () => {
  const w = widgets();
  const status = frameStatus(w.panel);
  let revision = 7;
  let poll;
  let fail;
  const pending = new Promise((resolve) => { fail = resolve; });
  startHomeFrame(w.panel, async () => ({ revision, nodes: [retryTabs] }), 60000, {
    hidden: () => !poll,
    setInterval(callback) { poll = callback; },
    press: ({ revision }) => revision === 7 ? { status: 500 } : pending,
  });
  await poll();
  const [one, two] = w.find((n) => n.role === "tablist").children;
  await two.onclick();
  assert.match(status.textContent, /Try again/);
  assert.match(w.find((n) => n.role === "status").textContent, /Try again/);
  revision = 8;
  await poll();
  assert.equal(status.textContent, "");
  assert.equal(w.find((n) => n.role === "status").textContent, "");
  await one.onclick();
  const second = two.onclick();
  revision = 9;
  await poll();
  // A repeated revision number cannot make a retired press current again.
  revision = 8;
  await poll();
  fail({ status: 500 });
  await second;
  assert.equal(status.textContent, "");
  assert.equal(w.find((n) => n.role === "status").textContent, "");
});

for (const failure of ["throw", "status"]) {
  test(`a ${failure === "throw" ? "lost" : "refused"} tab or confirmation press can be retried`, async () => {
    const panel = root();
    panel.dataset.app = "notes";
    const doc = panel.ownerDocument;
    const status = frameStatus(panel);
    doc.createElement = (tag) => {
      const node = element(tag);
      node.focus = () => { doc.activeElement = node; };
      node.showModal = () => { node.open = true; };
      node.close = () => { node.open = false; };
      return node;
    };
    const find = (node, match) => match(node) ? node : node.children.map((child) => find(child, match)).find(Boolean);
    const presses = [];
    const timer = startHomeFrame(panel, async () => ({
      revision: 7,
      nodes: [
        { kind: "tabs", tabs: [
          { spans: label("One"), content: label("One panel") },
          { spans: label("Two"), content: label("Two panel"), action: "two", disabled: false },
        ] },
        confirmBlock,
      ],
    }), 60000, {
      hidden: () => false,
      setInterval() { return 0; },
      press: async (body) => {
        presses.push(body);
        if (failure === "throw") throw new Error("connection lost");
        return { ok: false, status: 500, text: "" };
      },
    });
    const until = async (done) => {
      const start = Date.now();
      while (!done()) {
        if (Date.now() - start > 1000) throw new Error("timed out waiting for frame");
        await new Promise((resolve) => setTimeout(resolve, 5));
      }
    };
    try {
      await until(() => find(panel, (n) => n.role === "tablist"));
      const two = find(panel, (n) => n.role === "tablist").children[1];
      await two.onclick();
      assert.match(status.textContent, /Try again/);
      await two.onclick();
      status.textContent = "";
      const opener = find(panel, (n) => n.tag === "button" && n["aria-haspopup"] === "dialog");
      const confirm = find(panel, (n) => n.textContent === "Confirm");
      opener.onclick();
      await confirm.onclick();
      assert.match(status.textContent, /Try again/);
      opener.onclick();
      await confirm.onclick();
      assert.deepEqual(presses.map((press) => press.action), ["two", "two", "remove", "remove"]);
    } finally {
      clearInterval(timer);
    }
  });
}

test("a delivered tab press stays locked until a new revision", async () => {
  const panel = root();
  panel.dataset.app = "notes";
  const doc = panel.ownerDocument;
  doc.createElement = (tag) => {
    const node = element(tag);
    node.focus = () => { doc.activeElement = node; };
    return node;
  };
  const find = (node, match) => match(node) ? node : node.children.map((child) => find(child, match)).find(Boolean);
  const presses = [];
  const timer = startHomeFrame(panel, async () => ({
    revision: 7,
    nodes: [{ kind: "tabs", tabs: [
      { spans: label("One"), content: label("One panel"), action: "one", disabled: false },
      { spans: label("Two"), content: label("Two panel"), action: "two", disabled: false },
    ] }],
  }), 60000, {
    hidden: () => false,
    setInterval() { return 0; },
    press: async (body) => {
      presses.push(body);
      return { ok: true, status: 204, text: "" };
    },
  });
  const until = async (done) => {
    const start = Date.now();
    while (!done()) {
      if (Date.now() - start > 1000) throw new Error("timed out waiting for frame");
      await new Promise((resolve) => setTimeout(resolve, 5));
    }
  };
  try {
    await until(() => find(panel, (n) => n.role === "tablist"));
    const [one, two] = find(panel, (n) => n.role === "tablist").children;
    await two.onclick();
    await one.onclick();
    await two.onclick();
    assert.deepEqual(presses.map((press) => press.action), ["two", "one"]);
  } finally {
    clearInterval(timer);
  }
});

const pixelPng = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC";

test("a live media surface uses a sandbox and clears on revoke or stop", () => {
  const panel = root();
  panel.dataset.app = "media-app";
  const media = { kind: "media-surface", alt: "<script>guest text</script>", mime: "image/png", bytes: pixelPng, size: [1, 1] };
  const show = () => paintFrame(panel, { revision: 1, nodes: [media] });
  show();
  const surface = panel.children[1].children[0];
  assert.equal(surface.tag, "iframe");
  assert.equal(surface.sandbox, "");
  assert.ok(surface.srcdoc.includes("data:image/png;base64," + pixelPng));
  assert.equal(surface.title, media.alt);
  assert.equal(surface.style.aspectRatio, "1 / 1");
  assert.match(surface.style.width, /^min\(100%, 1px, /);
  assert.ok(!surface.srcdoc.includes(media.alt));
  paintFrame(panel, { revision: 1, nodes: [{ ...media, mime: null, bytes: null, size: null }] });
  assert.equal(panel.children[1].children[0].tag, "p");
  show();
  paintFrame(panel, { revision: 0, nodes: [] });
  assert.deepEqual(panel.children[1].children, []);
});

test("Home draws no surface for invalid media type, bytes or size", () => {
  const panel = root();
  panel.dataset.app = "media-app";
  for (const bad of [
    { mime: "image/svg+xml", bytes: "AAAA" },
    { mime: "image/png", bytes: 'AAAA" onclick="bad' },
    { mime: "image/png", bytes: "AAAA".repeat(4097) },
    { mime: "image/png", bytes: pixelPng, size: null },
    { mime: "image/png", bytes: pixelPng, size: [0, 1] },
    { mime: "image/png", bytes: pixelPng, size: [1, "1px; x"] },
  ]) {
    paintFrame(panel, { revision: 1, nodes: [{ kind: "media-surface", alt: "Unavailable", size: [1, 1], ...bad }] });
    assert.equal(panel.children[1].children[0].tag, "p");
    assert.equal(panel.children[1].children[0].srcdoc, undefined);
  }
});

test("one lost answer keeps the app and asks again at once; a second or a refusal clears it", async () => {
  const media = { kind: "media-surface", alt: "Photo", mime: "image/png", bytes: pixelPng, size: [1, 1] };
  const lost = new Error("deadline");
  const refused = Object.assign(new Error("signed out"), { status: 403 });
  for (const [answers, asked, left] of [
    [[lost, "again"], [undefined, 7, undefined], 1], [[lost, lost], [undefined, 7, undefined], 0], [[refused], [undefined, 7], 0],
  ]) {
    const panel = root();
    panel.dataset.app = "media-app";
    const ready = [];
    const seen = [];
    startHomeFrame(panel, async (_signal, after) => {
      seen.push(after);
      const answer = seen.length === 1 ? "first" : answers.shift();
      if (answer instanceof Error) throw answer;
      return { revision: 7, nodes: [media] };
    }, 2000, { watchMedia: true, setInterval: () => 0, clearTimeout: () => {},
      setTimeout: (callback, delay) => { if (delay === 0) ready.push(callback); } });
    await new Promise(setImmediate);
    await ready.shift()();
    await new Promise(setImmediate);
    assert.deepEqual(seen, asked);
    assert.equal(panel.children[1].children.length, left);
  }
});

test("a hidden window holds no picture and shows it again only after a fresh answer", async () => {
  const media = { kind: "media-surface", alt: "Photo", mime: "image/png", bytes: pixelPng, size: [1, 1] };
  const panel = root();
  panel.dataset.app = "media-app";
  const listeners = [];
  const before = globalThis.document;
  const page = { hidden: false, addEventListener: (_name, listener) => listeners.push(listener) };
  globalThis.document = page;
  const see = async (seen) => {
    page.hidden = !seen;
    for (const listener of listeners) listener();
    await new Promise(setImmediate);
  };
  try {
    const waiting = [];
    startHomeFrame(panel, () => new Promise((resolve) => waiting.push(resolve)), 2000, {
      watchMedia: true, setInterval: () => 0, setTimeout: () => 0, clearTimeout: () => {} });
    const answer = async (nodes) => {
      waiting.shift()({ revision: 7, nodes });
      await new Promise(setImmediate);
    };
    const shown = () => panel.children[1].children[0].tag;
    await answer([media]);
    assert.equal(shown(), "iframe");
    await see(false);
    assert.equal(shown(), "p", "the hidden window lets go of the picture");
    await see(true);
    assert.equal(shown(), "p", "the picture waits for an answer");
    assert.equal(waiting.length, 1);
    await answer([media]);
    assert.equal(shown(), "iframe");
    // Hidden and shown again while Home answers: that answer is from before.
    await see(false);
    await see(true);
    await see(false);
    await see(true);
    await answer([media]);
    assert.equal(shown(), "p", "an answer from before the window was hidden brings no picture");
    assert.equal(waiting.length, 1);
    await answer([{ ...media, mime: null, bytes: null, size: null }]);
    assert.equal(shown(), "p");
  } finally {
    if (before === undefined) delete globalThis.document;
    else globalThis.document = before;
  }
});

test("while media is visible Home watches the revision and clears without waiting for the interval", async () => {
  const panel = root();
  panel.dataset.app = "media-app";
  const media = { kind: "media-surface", alt: "Photo", mime: "image/png", bytes: pixelPng, size: [1, 1] };
  const ready = [];
  const asked = [];
  startHomeFrame(panel, async (_signal, after) => {
    asked.push(after);
    return { revision: 7, nodes: [after === undefined ? media : { ...media, mime: null, bytes: null, size: null }] };
  }, 2000, {
    watchMedia: true,
    setInterval: () => 0,
    setTimeout: (callback, delay) => { if (delay === 0) ready.push(callback); },
    clearTimeout: () => {},
  });
  await new Promise(setImmediate);
  assert.equal(panel.children[1].children[0].tag, "iframe");
  assert.equal(ready.length, 1);
  await ready.shift()();
  assert.deepEqual(asked, [undefined, 7]);
  assert.equal(panel.children[1].children[0].tag, "p");
  assert.equal(ready.length, 0);
});

test("Home copies a shown code only for the apps it chose, and tells nobody", async () => {
  const panel = root();
  panel.dataset = { app: "people" };
  const nodes = [{ kind: "code", text: "did:key:z6MkOwner" }];
  const copied = [];
  const sent = [];
  let works = true;
  const copy = async (text) => {
    copied.push(text);
    if (!works) throw new Error("not allowed");
  };
  const paint = (copyFrom) =>
    paintFrame(panel, { revision: 1, nodes }, null, async (press) => sent.push(press), () => true, null, null, null, copyFrom);
  const find = (node, tag) => [
    ...(node.tag === tag ? [node] : []), ...node.children.flatMap((child) => find(child, tag))];
  paint(copy);
  const [button] = find(panel, "button");
  assert.equal(button.textContent, "Copy");
  await button.onclick();
  assert.deepEqual(copied, ["did:key:z6MkOwner"]);
  assert.ok(texts(panel).includes("Copied."));
  works = false;
  await button.onclick();
  assert.ok(texts(panel).some((text) => text.startsWith("Could not be copied.")));
  assert.equal(button.disabled, false);
  assert.deepEqual(sent, [], "the app does not hear of it");
  // Without Home's leave the code is as before.
  paint(undefined);
  assert.deepEqual(find(panel, "button"), []);
  assert.equal(find(panel, "code")[0].textContent, "did:key:z6MkOwner");
});

test("the panel asks which app may be copied from, by the shown app", async () => {
  for (const [app, buttons] of [["people", 1], ["documents", 0]]) {
    const panel = root();
    panel.dataset = { app };
    const asked = [];
    startHomeFrame(panel, async () => ({ revision: 1, nodes: [{ kind: "code", text: "x" }] }), 2000, {
      hidden: () => false,
      setInterval: () => 0,
      setTimeout: () => 0,
      clearTimeout: () => {},
      copyFrom: (name) => {
        asked.push(name);
        return name === "people" ? async () => {} : undefined;
      },
    });
    for (let turn = 0; turn < 10; turn += 1) await Promise.resolve();
    assert.deepEqual(asked, [app]);
    assert.equal(texts(panel).filter((text) => text === "Copy").length, buttons, app);
  }
});
