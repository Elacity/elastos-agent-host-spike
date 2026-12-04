import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { runInNewContext } from "node:vm";
import { test } from "node:test";
import { refuseDocumentsAttachment } from "../capsules/home/browser/documents-open-refusal.js";
import { openHomeSharedFile, createHomeExternalLinkPrompt, sharedFileName } from "../capsules/home/browser/home-external-link.js";
import { sharedFileName as libraryName } from "../capsules/library/browser/src/shared-file.js";

for (const path of ["../capsules/home/browser/home-shell-host.js", "../capsules/home-gui/browser/home-gui.js"]) {
  for (const sender of ["Chat Room", "Assistant"]) {
    test(`${sender} attachment receives a visible Documents refusal at ${path}`, async () => {
      const source = readFileSync(new URL(path, import.meta.url), "utf8");
      const start = source.indexOf("function openHomeGuiTargetWithPayload(");
      const end = source.indexOf("\n}", start) + 2;
      const messages = [];
      const node = tag => ({ tag, textContent: "", setAttribute() {}, addEventListener() {}, focus() {},
        append(...children) { this.children = children; }, showModal() { messages.push(this); } });
      const documentRef = { querySelector: () => null, createElement: node, body: { append() {} } };
      const open = runInNewContext(`(${source.slice(start, end).replace(/^function/, "async function")})`, {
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
test("shared text refuses by name before any component launch", async () => {
  await assert.rejects(openHomeSharedFile({ cid, uri, name: "shared.md" }, {
    fetchLocal: fetchText,
    openTarget: () => assert.fail("unsupported shared text must not launch an empty component"),
  }), error => error.code === "documents_shared_text_unsupported" && /Documents.*elastos:\/\//.test(error.message));
});
test("shared-text refusal is visible in the actual Home link sheet", async () => {
  const node = () => ({ hidden: true, textContent: "", disabled: false, setAttribute() {}, addEventListener(type, fn) { this[type] = fn; }, focus() {} });
  const names = ["root", "appName", "host", "address", "openButton", "cancelButton", "eyebrow", "title", "asker", "size", "status"];
  const nodes = Object.fromEntries(names.map(name => [name, node()]));
  let now = 0;
  const prompt = createHomeExternalLinkPrompt({ ...nodes, now: () => now,
    openSharedFile: file => openHomeSharedFile(file, { fetchLocal: fetchText, openTarget: () => assert.fail("empty launch") }),
    windowRef: { addEventListener() {} },
  });
  const request = prompt.begin({ uri, name: "shared.md", appId: "chat-room", homeToken: "fixture", kind: "shared" });
  assert(prompt.show(request, { schema: "elastos.home.shared-content.result/v1", state: "local", cid, uri }));
  now = 10000;
  nodes.root.pointerdown({ isTrusted: true, button: 0, pointerId: 1, pointerType: "mouse" });
  await nodes.openButton.click({ isTrusted: true, detail: 1, pointerId: 1, pointerType: "mouse" });
  await new Promise(setImmediate);
  assert.equal(nodes.status.hidden, false);
  assert.match(nodes.status.textContent, /Documents.*elastos:\/\//);
  assert.equal(nodes.cancelButton.textContent, "OK");
});
test("binary shared files still open in Library", async () => {
  let opened;
  await openHomeSharedFile({ cid, uri, name: "file.pdf" }, { fetchLocal: async () => new Response("%PDF-1.7"), openTarget: (...args) => { opened = args; } });
  assert.equal(opened[0], "library");
});
test("Home and Library retain shared-file name parity", () => {
  for (const value of ["note.md", "../secret", "/root.txt", ".hidden", "a\\b", "line\nname", "é".repeat(200) + ".md", null]) {
    assert.equal(sharedFileName(value), libraryName(value));
  }
});
