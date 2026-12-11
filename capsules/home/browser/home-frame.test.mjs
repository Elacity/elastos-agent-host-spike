import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { paintFrame, startHomeFrame } from "./home-frame.js";

function element(tag) {
  return {
    tag,
    textContent: "",
    children: [],
    style: {},
    dir: "",
    alt: "",
    src: "",
    id: "",
    dataset: {},
    appendChild(child) {
      this.children.push(child);
      return child;
    },
    replaceChildren() {
      this.children.length = 0;
    },
    setAttribute(name, value) {
      this[name] = value;
    },
    removeAttribute(name) {
      delete this[name];
    },
  };
}

function root() {
  const panel = element("section");
  panel.ownerDocument = { createElement: (tag) => element(tag) };
  panel.replaceChildren = () => {
    panel.children.length = 0;
  };
  panel.setAttribute = (name, value) => {
    panel[name] = value;
  };
  panel.removeAttribute = (name) => {
    delete panel[name];
  };
  return panel;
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
  const [save, remove] = panel.children[1].children.map((row) => row.children[0]);
  assert.equal(save.tag, "button");
  assert.equal(save.type, "button");
  assert.deepEqual(texts(save), ["<Save>"]);
  assert.equal(remove.disabled, true);
  await remove.onclick();
  await save.onclick();
  await save.onclick();
  assert.deepEqual(presses, [{ app: "notes", revision: 7, action: "save" }]);
  paintFrame(panel, { revision: 8, nodes }, undefined, send);
  const next = panel.children[1].children[0].children[0];
  assert.equal(next.disabled, false);
  await next.onclick();
  assert.equal(presses[1].revision, 8);
});

test("a button from an earlier paint or sign-in cannot send a press", async () => {
  const panel = root();
  panel.dataset.app = "notes";
  const nodes = [{ kind: "button", action: "save", spans: [{ text: "Save" }], disabled: false }];
  const send = async () => { assert.fail("an old button sent a press"); };
  let authorized = true;
  paintFrame(panel, { revision: 7, nodes }, undefined, send, () => authorized);
  const first = panel.children[1].children[0].children[0];
  paintFrame(panel, { revision: 8, nodes }, undefined, send, () => authorized);
  const current = panel.children[1].children[0].children[0];
  await first.onclick();
  authorized = false;
  await current.onclick();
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
  const [button, status] = panel.children[1].children[0].children;
  await button.onclick();
  assert.equal(presses.length, 1);
  assert.equal(button.disabled, false);
  assert.match(status.textContent, /Try again/);
  await button.onclick();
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
  assert.equal(image.alt, "localhost://photo");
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
  assert.equal(panel.children[1].textContent, "localhost://photo");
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
  assert.equal(panel.children[0].textContent, "localhost://photo");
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
  assert.equal(image.alt, "localhost://photo");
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
