import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { runInNewContext } from "node:vm";
import { test } from "node:test";
import { refuseDocumentsAttachment } from "../capsules/home/browser/documents-open-refusal.js";
import { openHomeSharedFile, createHomeExternalLinkPrompt, sharedFileName } from "../capsules/home/browser/home-external-link.js";
import { sharedFileName as libraryName } from "../scripts/fixtures/former-pages/library/browser/src/shared-file.js";
import { spoken } from "./words.mjs";

for (const path of ["../capsules/home/browser/home-shell-host.js"]) {
  for (const sender of ["Chat Room", "Assistant"]) {
    test(`${sender} attachment receives a visible Documents refusal at ${path}`, async () => {
      const source = spoken(readFileSync(new URL(path, import.meta.url), "utf8"));
      const start = source.indexOf("function openHomeGuiTargetWithPayload(");
      const end = source.indexOf("\n}", start) + 2;
      const messages = [];
      const node = tag => ({ tag, textContent: "", setAttribute() {}, addEventListener() {}, focus() {},
        append(...children) { this.children = children; }, showModal() { messages.push(this); } });
      const documentRef = { querySelector: () => null, createElement: node, body: { append() {} } };
      const open = runInNewContext(`(${source.slice(start, end).replace(/^function/, "async function")
        .replace("await documentsRefusalFile()", "{ refuseDocumentsAttachment }")})`, {
        refuseDocumentsAttachment: () => refuseDocumentsAttachment(documentRef),
      });
      assert.equal(await open("documents", { type: "documents:open-chat-attachment", sender, body: "Attachment body" }), false);
      assert.equal(messages.length, 1);
      assert.match(messages[0].children[1].textContent, /Documents.*Chat Room.*Assistant/);
      assert.match(messages[0].children[1].textContent, /Library/);
      assert.equal(messages[0].children[2].textContent, "OK");
    });
  }
}
const cid = `bafybei${"a".repeat(52)}`;
const uri = `elastos://${cid}`;
const fetchText = async () => new Response("# Shared text");
test("shared text opens in Library with its cid and name", async () => {
  let opened;
  await openHomeSharedFile({ cid, uri, name: "shared.md" }, {
    fetchLocal: fetchText,
    openTarget: (...args) => { opened = args; },
  });
  assert.equal(opened[0], "library");
  assert.deepEqual(opened[1].query, { cid, name: "shared.md" });
});
test("the Home link sheet opens shared text in Library", async () => {
  const node = () => ({ hidden: true, textContent: "", disabled: false, setAttribute() {}, addEventListener(type, fn) { this[type] = fn; }, focus() {} });
  const names = ["root", "appName", "host", "address", "openButton", "cancelButton", "eyebrow", "title", "asker", "size", "status"];
  const nodes = Object.fromEntries(names.map(name => [name, node()]));
  let now = 0;
  let opened;
  const prompt = createHomeExternalLinkPrompt({ ...nodes, now: () => now,
    openSharedFile: file => openHomeSharedFile(file, {
      fetchLocal: fetchText,
      openTarget: (...args) => { opened = args; },
    }),
    windowRef: { addEventListener() {} },
  });
  const request = prompt.begin({ uri, name: "shared.md", appId: "chat-room", homeToken: "fixture", kind: "shared" });
  assert(prompt.show(request, { schema: "elastos.home.shared-content.result/v1", state: "local", cid, uri }));
  now = 10000;
  nodes.root.pointerdown({ isTrusted: true, button: 0, pointerId: 1, pointerType: "mouse" });
  await nodes.openButton.click({ isTrusted: true, detail: 1, pointerId: 1, pointerType: "mouse" });
  await new Promise(setImmediate);
  assert.equal(opened[0], "library");
  assert.deepEqual(opened[1].query, { cid, name: "shared.md" });
  assert.equal(nodes.root.hidden, true);
});
test("binary shared files still open in Library", async () => {
  let opened;
  await openHomeSharedFile({ cid, uri, name: "file.pdf" }, { fetchLocal: async () => new Response("%PDF-1.7"), openTarget: (...args) => { opened = args; } });
  assert.equal(opened[0], "library");
  assert.deepEqual(opened[1].query, { cid, name: "file.pdf" });
});
test("a shared file that is not on this Home does not open Library", async () => {
  await assert.rejects(openHomeSharedFile({ cid, uri, name: "shared.md" }, {
    fetchLocal: async () => new Response("missing", { status: 404 }),
    openTarget: () => assert.fail("missing file must not open Library"),
  }), /Could not read the local file/);
});
test("Home and Library clean a shared file name alike, within 200 UTF-8 bytes", () => {
  const cases = [
    ["note.md", "note.md"],
    ["omp-test-note.txt", "omp-test-note.txt"],
    ["a · b.txt", "a · b.txt"],
    ["..hidden\u0007.txt", "hidden.txt"],
    [" .\u001b.hidden ", "hidden"],
    [".hidden", "hidden"],
    ["line\nname", "linename"],
    ["n".repeat(300), "n".repeat(200)],
    ["中".repeat(80) + ".txt", "中".repeat(65) + ".txt"],
    ["中".repeat(66) + ".txt", "中".repeat(65) + ".txt"],
    ["中".repeat(65) + ".txt", "中".repeat(65) + ".txt"],
    ["a".repeat(196) + ".txt", "a".repeat(196) + ".txt"],
    ["a".repeat(197) + ".txt", "a".repeat(196) + ".txt"],
    ["中".repeat(300), "中".repeat(66)],
    ["a".repeat(190) + "." + "b".repeat(20), "a".repeat(190) + "." + "b".repeat(9)],
    ["😀".repeat(60) + ".md", "😀".repeat(49) + ".md"],
    ["中".repeat(65) + ".pdf.txt", "中".repeat(65) + ".txt"],
    ["a".repeat(195) + " " + "中".repeat(10) + ".txt", "a".repeat(195) + ".txt"],
    ["é".repeat(200) + ".md", "é".repeat(98) + ".md"],
    [" \u001b ", ""],
    [".....", ""],
    ["dir/x.txt", ""],
    ["../secret", ""],
    ["/root.txt", ""],
    ["a\\b.txt", ""],
    ["a\\b", ""],
    [null, ""],
    [undefined, ""],
    [5, ""],
  ];
  for (const [input, expected] of cases) {
    for (const [label, clean] of [["Home", sharedFileName], ["Library", libraryName]]) {
      const cleaned = clean(input);
      assert.equal(cleaned, expected, `${label} ${JSON.stringify(input)}`);
      assert.ok(Buffer.byteLength(cleaned) <= 200, `${label} ${JSON.stringify(input)} is ${Buffer.byteLength(cleaned)} bytes`);
    }
  }
});
