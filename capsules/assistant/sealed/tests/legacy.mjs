// Writes tests/legacy.json: old records, and what the former page makes of them.
// The app has to make the same. Run it with node after a change to
// scripts/fixtures/former-pages/assistant/browser/workspace-transition.js.
import { readFileSync, writeFileSync } from "node:fs";
import { migrateLegacyWorkspaces } from "../../../../scripts/fixtures/former-pages/assistant/browser/workspace-transition.js";

const file = new URL("./legacy.json", import.meta.url);

const assistant = {
  schema: "elastos.assistant.workspace/v1", revision: 7,
  sessions: [
    { id: "session-1", title: "Reise nach Grönland", mode: "chat", pinned: true, messages: [
      { role: "user", content: "Was packe ich ein?" },
      { role: "assistant", content: "Warme **Kleidung**.", run_id: "run-1" },
      { role: "system", content: "note" },
    ] },
    { id: "session-2", title: "Build a boat", mode: "build", pinned: false, messages: [] },
  ],
  draft: "noch nicht gesendet", selected_offer_id: "qwen-local", selected_model_cid: null,
};
const homeAgent = {
  schema: "elastos.home-agent.workspace/v1", revision: 3,
  document: {
    v: 1, activeSessionId: "s-2", liveOfferId: "model:abc", systemPrompt: "Be short.", agentNotes: "My cat is Mia.",
    maxTokens: 4096, reasoningVisible: false, somethingNew: { kept: [1, 2] },
    projects: [{ id: "proj-1", title: "House", rootRef: null, createdAt: 1 }],
    usageTurns: [{ at: 1, tokens: 12 }],
    sessions: [
      { id: "s-1", title: "Paint", group: "Today", projectId: "proj-1", updatedAt: 1760000000000, tags: ["home"], messages: [
        { id: "m-1", role: "user", text: "Which white?", modelText: "Which white?" },
        { id: "m-2", role: "agent", text: "RAL 9010", parentId: "m-1", branchId: "main", thinking: "warm",
          turn: { turnId: "t", state: "streaming", completedAt: null } },
      ], lastTurn: { turnId: "t", state: "completed", completedAt: 5 } },
      { id: "s-2", title: "Copy", forkedFrom: "s-1", branchId: "s-1", messages: [
        { id: "m-1", role: "user", text: "A" }, { id: "m-1", role: "agent", summary: "B", parentId: "gone" },
      ], lastTurn: { turnId: "u", state: "streaming", providerRunId: "run-9" }, composerDraft: { text: "half", parts: [] } },
      { id: "s-2", messages: [] },
      { title: "without a name" },
    ],
    composerDraft: { text: "", parts: [{ id: "att-1", kind: "file", name: "a.txt", text: "x" }] },
  },
};
const homeSessionAgent = { draft: "in the window", studioDraft: "a red fox", sessions: [], activeMode: "chat" };

const cases = [
  { assistant: null, homeAgent: null, homeSessionAgent: null },
  { assistant, homeAgent: null, homeSessionAgent: null },
  { assistant, homeAgent, homeSessionAgent },
  { assistant: null, homeAgent: null, homeSessionAgent },
].map((legacy) => ({ legacy, document: migrateLegacyWorkspaces(legacy) }));

const text = `${JSON.stringify(cases, null, 1)}\n`;
if (process.argv.includes("--check")) {
  if (readFileSync(file, "utf8") !== text) {
    console.error("tests/legacy.json is not what the former page makes; run node tests/legacy.mjs");
    process.exit(1);
  }
} else {
  writeFileSync(file, text);
}
