// Home answers in English in every language. What a page of Home compares with an
// answer, or sends as a name on the disk, has to stay English on a German page too.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";

await import("../capsules/home/browser/settings/words.js");
const { say, elastosWords } = globalThis;
elastosWords.set("de");
const { bindAgents } = await import("../capsules/home/browser/settings/agents-section.js");
const { bindAgentFiles } = await import("../capsules/home/browser/settings/agent-files.js");
const page = readFileSync(new URL("../capsules/home/browser/settings/system.js", import.meta.url), "utf8");
const ID = "agent:v2:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

function element(tag) {
  const handlers = {};
  return {
    tag, textContent: "", value: "", hidden: false, disabled: false, dataset: {}, children: [],
    append(...more) { this.children.push(...more); },
    replaceChildren(...more) { this.children = more; },
    addEventListener(type, does) { handlers[type] = does; },
    focus() { element.focused = this; },
    press() { return handlers.click(); },
  };
}
const all = (node) => [node, ...(node.children || []).flatMap(all)];
const flush = () => new Promise((resolve) => setImmediate(resolve));

function agentsOnThePage(answer) {
  const nodes = new Map();
  const doc = {
    createElement: element,
    querySelector: (id) => nodes.get(id) || nodes.set(id, element("div")).get(id),
    querySelectorAll: () => [],
  };
  return { doc, nodes, load: bindAgents(doc, async (path) => (path.endsWith("/apps") ? { apps: ["agent-host"] } : answer(path))).load };
}

test("a German page knows that agents wait for a yes", async () => {
  assert.equal(elastosWords.language(), "de");
  const off = agentsOnThePage(() => { throw new Error("request failed: 403 agents are not turned on for this Home"); });
  await off.load();
  assert.equal(off.nodes.get("#agent-allow").hidden, false, "the button that allows them");
  assert.equal(off.nodes.get("#agents-status").textContent, say("system.agents_are_off_for_this_home"));
});

test("a German page asks for the folder by its name on the disk", async () => {
  const asked = [];
  const box = element("div");
  const agent = { agent_id: ID, display_name: "Ada" };
  const files = bindAgentFiles({ createElement: element }, box, async (_, { body }) => {
    asked.push(JSON.parse(body).path);
    return asked.at(-1) === "Documents" ? { files: ["task.txt"] } : { content: "Schreibe eine Liste" };
  }, () => {});
  files.button(agent, false).press();
  await flush();
  assert.deepEqual(asked, ["Documents", "Documents/task.txt"]);
  const task = all(box).find((node) => node.tag === "textarea");
  assert.deepEqual([task.value, task.disabled], ["Schreibe eine Liste", false]);
});

test("an agent that starts has a task, and an empty one is not called saved", async () => {
  const asked = [];
  const box = element("div");
  const files = bindAgentFiles({ createElement: element }, box, async (_, { body }) => {
    asked.push(JSON.parse(body));
    return { files: [] };
  }, () => {});
  files.button({ agent_id: ID, display_name: "Ada" }, false).press();
  await flush();
  const task = all(box).find((node) => node.tag === "textarea");
  task.value = "  \n ";
  all(box).find((node) => node.textContent === say("system.save_task")).press();
  await flush();
  assert.equal(asked.filter(({ content }) => content !== undefined).length, 0, "nothing is stored");
  assert.ok(all(box).some((node) => node.textContent === "Schreibe, was dieser Agent tun soll."));
});

test("whoever comes for one agent stands at that agent, and nothing starts", async () => {
  const calls = [];
  const other = { agent_id: ID.replaceAll("a".repeat(8), "b".repeat(8)), display_name: "Bob", active: true };
  const home = agentsOnThePage((path) => {
    calls.push(path);
    return { agents: [other, { agent_id: ID, display_name: "Ada", active: true }] };
  });
  await home.load(ID);
  assert.equal(element.focused.textContent, say("system.start"));
  const [, row] = home.nodes.get("#agents-list").children;
  assert.ok(all(row).includes(element.focused), "the start of Ada, not of Bob");
  assert.deepEqual(calls, ["/api/apps/system/agents"]);
  // Somebody who goes on to something else keeps the keyboard there.
  home.doc.activeElement = "a field";
  element.focused = null;
  const late = home.load(ID);
  home.doc.activeElement = "another field";
  await late;
  assert.equal(element.focused, null);
});

test("a German page can save a kit without a part that Home cannot read", async () => {
  const sent = [];
  const [download, local] = [{ textContent: say("system.download_recovery_kit") }, {}];
  const context = vm.createContext({
    say, recoveryDownloadButton: download, recoverySaveLocalButton: local, recoveryExportBusy: false,
    recoveryProfileStatus: "ready", recoveryProfileRequired: false, recoveryProfileName: null, recoverySavingNode: null, recoveryKitGiven: null,
    recoveryStatusSnapshot: null, recoveryImportBusy: false, hasShellAccess: () => true, shellHeaders: () => ({}),
    readText: (value) => (typeof value === "string" ? value.trim() : ""),
    recoveryPasswordProblem: () => "", clearRecoveryPending() {}, recoveryUnfinished: () => false,
    showRecoveryStatus() {}, showRecoveryNote(text) { context.note = text; }, askForRecoveryKitFile() {},
    refreshSystemSummary: async () => {}, renderRecoveryProfileSetup() {}, notifyHomeSummaryChanged() {},
    downloadRecoveryKit: () => "kit.json", LOCAL_RECOVERY_KIT_REFERENCE_SCHEMA: "a reference",
    fetchJson: async () => ({ principal_id: "me", localhost_root: "mine", required_actions: [] }),
    exportFullRecoveryBundle: async (_status, _active, _local, leaveOut) => {
      sent.push([...leaveOut]);
      if (leaveOut.length > 0) return { included: { left_out: leaveOut } };
      throw new Error("request failed: 500 Internal Server Error Home cannot read your Wallet keys and contacts now, so this Recovery Kit would not have them.");
    },
  });
  const cut = (from, to) => page.slice(page.indexOf(from), page.indexOf(to, page.indexOf(from)));
  vm.runInContext([cut("async function onRecoveryDownload(", "\nfunction recoveryKitTooLarge"),
    cut("const RECOVERY_PARTS", "\nasync function onRemoveLocalArchive"),
    cut("function setRecoveryButton(", "\nfunction showRecoveryPending")].join("\n"), context);
  assert.equal(await context.onRecoveryDownload(), false);
  assert.equal(download.textContent, "Kit ohne das sichern: Schlüssel der Wallet und Kontakte");
  assert.equal(local.textContent, "Kit auf dem Home-Computer speichern ohne Schlüssel der Wallet und Kontakte");
  assert.equal(await context.onRecoveryDownload(), true);
  assert.deepEqual(sent, [[], ["wallet_keys", "contacts"]]);
});
