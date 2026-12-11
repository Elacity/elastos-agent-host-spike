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

function widgets() {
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
  }, undefined, undefined, picker);
  return { doc, sent, paint, find: (match) => find(panel, match) };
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
  w.paint(8, nodes);
  const [currentFirst, , currentThird] = w.find((n) => n.role === "tablist").children;
  assert.equal(currentThird["aria-selected"], "true");
  assert.equal(w.doc.activeElement, currentThird);
  await currentFirst.onclick();
  assert.equal(currentFirst["aria-selected"], "true");
  assert.equal(secondPanel.hidden, true);
  assert.deepEqual(w.sent, [
    { app: "notes", revision: 7, action: "second" },
    { app: "notes", revision: 7, action: "third" },
  ]);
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

const pixelPng = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC";

test("a live media surface uses a sandbox and clears on revoke or stop", () => {
  const panel = root();
  panel.dataset.app = "media-app";
  const media = { kind: "media-surface", alt: "<script>guest text</script>", mime: "image/png", bytes: pixelPng };
  const show = () => paintFrame(panel, { revision: 1, nodes: [media] });
  show();
  const surface = panel.children[1].children[0];
  assert.equal(surface.tag, "iframe");
  assert.equal(surface.sandbox, "");
  assert.ok(surface.srcdoc.includes("data:image/png;base64," + pixelPng));
  assert.equal(surface.title, media.alt);
  assert.ok(!surface.srcdoc.includes(media.alt));
  paintFrame(panel, { revision: 1, nodes: [{ ...media, mime: null, bytes: null }] });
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
  ]) {
    paintFrame(panel, { revision: 1, nodes: [{ kind: "media-surface", alt: "Unavailable", ...bad }] });
    assert.equal(panel.children[1].children[0].tag, "p");
    assert.equal(panel.children[1].children[0].srcdoc, undefined);
  }
});

test("while media is visible Home watches the revision and clears without waiting for the interval", async () => {
  const panel = root();
  panel.dataset.app = "media-app";
  const media = { kind: "media-surface", alt: "Photo", mime: "image/png", bytes: pixelPng };
  const ready = [];
  const asked = [];
  startHomeFrame(panel, async (_signal, after) => {
    asked.push(after);
    return { revision: 7, nodes: [after === undefined ? media : { ...media, mime: null, bytes: null }] };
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
