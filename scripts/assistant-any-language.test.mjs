// Assistant with words of any language: what a chat holds must reach Home, and
// a question must find its passage.
import assert from "node:assert/strict";
import test from "node:test";

globalThis.window = Object.assign(new EventTarget(), {
  location: { href: "http://home.invalid/apps/assistant/", hash: "#home_token=fixture" },
  setTimeout, clearTimeout, setInterval, clearInterval,
});
globalThis.document = { querySelector: () => null, querySelectorAll: () => [], getElementById: () => null, body: null };

const page = "../scripts/fixtures/former-pages/assistant/browser/";
const { attachProviderPayload, compileContext, cutText } = await import(`${page}agent-context.js`);
const { titleFromPrompt } = await import(`${page}agent-stream.js`);
const shelf = await import(`${page}agent-shelf.js`);
const workspace = await import(`${page}agent-workspace.js`);
const host = await import(`${page}harness-host.js`);

const HALF = /\p{Surrogate}/u;
/** Home reads JSON as serde_json does: half a character refuses the whole text. */
function readAsHome(body) {
  return JSON.parse(body, (key, value) => {
    if (HALF.test(key) || (typeof value === "string" && HALF.test(value))) throw new Error("lone surrogate");
    return value;
  });
}

test("a title, a pasted text and a file name never end in half an emoji", () => {
  for (let at = 0; at <= 60; at += 1) {
    const title = titleFromPrompt(`${"a".repeat(at)}🎂🎉 she turns forty tomorrow, and all her friends come`);
    assert.doesNotMatch(title, HALF, `emoji at ${at}: ${title}`);
    assert.ok(title.length <= 42, `emoji at ${at} is ${title.length} long`);
  }
  assert.equal(titleFromPrompt("Write a birthday message for my friend: 🎂🎉 she turns forty tomorrow"),
    "Write a birthday message for my friend: …");
  assert.equal(cutText("ab🎂", 3), "ab");
  assert.equal(cutText("ab🎂", 4), "ab🎂");
  assert.equal(cutText(undefined, 4), "");
  shelf.applyComposerDraft({ text: "", parts: [] });
  shelf.addComposerAttachment({ kind: "file", name: `${"n".repeat(47)}🎂.txt`, text: "x" });
  const [part] = shelf.getComposerDraft().parts;
  assert.equal(part.title, "n".repeat(47));
  assert.equal(part.name, `${"n".repeat(47)}🎂.txt`);
  shelf.applyComposerDraft({ text: "", parts: [] });
});

test("a chat with a broken title from before is saved, and so are all others", async (t) => {
  t.after(() => workspace.bindAgentWorkspaceStore(null));
  const sessions = [
    { id: "broken", title: "Write a birthday message for my friend: \ud83c…", group: "Today", messages: [{ role: "user", text: "🎂 whole, \udf82 half" }] },
    { id: "other", title: "🎂", group: "Today", messages: [] },
  ];
  workspace.bindAgentWorkspaceStore({
    getSessions: () => sessions, setSessions() {}, getActiveSessionId: () => "other", setActiveSessionId() {},
    getReasoningVisible: () => false, setReasoningVisible() {}, getSessionMode: () => "chat", setSessionMode() {},
    getComposerDraft: () => ({ text: "", parts: [] }), applyComposerDraft() {},
    getWorkspaceHydrated: () => true, setWorkspaceHydrated() {},
  });
  let home = { schema: "elastos.assistant.workspace/v2", revision: 1, document: {} };
  globalThis.fetch = async (_, init) => {
    if (init.method !== "PUT") return { ok: true, status: 200, json: async () => home };
    try {
      home = { schema: home.schema, revision: home.revision + 1, document: readAsHome(init.body).document };
    } catch (error) {
      return { ok: false, status: 422, statusText: "Unprocessable Entity", text: async () => error.message };
    }
    return { ok: true, status: 200, json: async () => home };
  };
  await host.loadAgentWorkspace();
  host.bindAgentWorkspaceSnapshot(workspace.getAgentWorkspaceSnapshot);
  await host.persistAgentWorkspaceNow();
  assert.equal(host.workspaceSaveError(), null);
  assert.equal(home.revision, 2);
  assert.deepEqual(home.document.sessions.map((session) => session.title),
    ["Write a birthday message for my friend: �…", "🎂"]);
  assert.equal(home.document.sessions[0].messages[0].text, "🎂 whole, � half");
  assert.equal(await host.flushAgentWorkspace(), true, "what Home holds equals what the page holds");
});

const ask = (question, text) => attachProviderPayload(compileContext({
  history: [{ id: "m1", role: "user", text }, { id: "m2", role: "agent", text }],
  currentInput: { id: "m3", role: "user", text: question, parts: [
    { kind: "pasted_text", title: "Pasted", text, authority: "untrusted_content", semanticRole: "reference_material" },
    { kind: "text", text: question },
  ] },
  constraints: [{ id: "system", role: "system", kind: "system_policy", content: "You help.", authority: "system_policy", reason: "mandatory" }],
})).messages;

test("a long text full of emoji reaches the model, wherever it is cut", () => {
  for (const before of ["", "a"]) {
    const messages = ask("What does it say?", before + "🎂".repeat(9_000));
    assert.ok(messages.some((message) => message.content.includes("🎂")));
    readAsHome(JSON.stringify(messages));
  }
});

test("a question in any language finds its passage in a long text", () => {
  const cases = [
    ["How much is the deposit?", "This lease names the duties of both sides", "The deposit is 1,500 euros"],
    ["Сколько составляет залог?", "Этот договор описывает обязанности обеих сторон", "Залог составляет 1500 евро"],
    ["Wie hoch ist die Höhe?", "Dieser Vertrag nennt die Pflichten", "Höhe: 1500 Euro"],
    ["כמה הפיקדון?", "חוזה זה מפרט את חובות הצדדים", "הפיקדון הוא 1500"],
    ["istanbul depozitosu nedir?", "Bu sözleşme iki tarafın görevlerini sayar", "İstanbul için tutar 1500 avro"],
    ["IŞIK ne kadar?", "Bu sözleşme iki tarafın görevlerini sayar", "ışık: 1500 avro"],
    // Eight capital İ in each line before the answer.
    ["DEPOZİTO ne kadar?", "İKİ TARAF İÇİN İŞ VE İLGİLİ GÖREVLER", "DEPOZİTO: 1500 AVRO"],
    ["كم مبلغ التأمين؟", "يحدد هذا العقد واجبات الطرفين", "التأمين هو 1500"],
    ["जमानत कितनी है?", "यह अनुबंध दोनों पक्षों के कर्तव्य बताता है", "जमानत 1500 है"],
    ["押金是多少？", "本合同规定双方的义务", "押金为一千五百元"],
    ["这份合同的押金是多少？", "本合同规定双方的义务", "押金为一千五百元"],
    ["敷金はいくらですか？", "この契約は両者の義務を定めます", "敷金は十五万円です"],
    ["보증금은 얼마입니까?", "이 계약은 양측의 의무를 정합니다", "보증금: 1500유로"],
    ["เงินมัดจำเท่าไหร่", "สัญญานี้กำหนดหน้าที่ของทั้งสองฝ่าย", "มัดจำ 1500 บาท"],
  ];
  for (const [question, line, answer] of cases) {
    // More than the model gets of one text, in every one of these languages.
    const lines = Array.from({ length: 6_000 }, (_, at) => `${at}. ${line}.`);
    lines[4_000] = `4000. ${answer}.`;
    const sent = ask(question, lines.join("\n")).at(-1).content;
    assert.ok(sent.includes("[held in Input Object"), `${question}: the text was short enough to send whole`);
    assert.ok(sent.includes(answer), question);
  }
});

test("a question without spaces finds an older message on the same thing", () => {
  const old = { id: "old", role: "user", text: "押金为一千五百元" };
  const { items } = compileContext({
    history: [old, ...Array.from({ length: 10 }, (_, at) => ({ id: `n${at}`, role: at % 2 ? "agent" : "user", text: `天气很好 ${at}` }))],
    currentInput: { id: "now", role: "user", text: "押金是多少？" },
    constraints: [{ id: "system", role: "system", kind: "system_policy", content: "You help.", authority: "system_policy", reason: "mandatory" }],
  });
  assert.ok(items.some((item) => item.id === "old" || item.sourceRef === "old"));
});
