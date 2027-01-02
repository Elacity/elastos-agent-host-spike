// What the installed journey does in Marketplace and Assistant. Both are sealed apps: the browser shows a screen that
// Home draws, and the app's own calls never pass through it. So the clicks and the words are looked at on the screen,
// and what became of a question or a download is read from the records that Home's own services keep beside it.
import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { assertJourneyEqual, checkModelAvailability } from "./ci-installed-home-failure.mjs";
import { inScreen, questionField } from "./ci-installed-home-navigation.mjs";

const ENDED = ["completed", "cancelled", "failed", "settlement_unknown"];
const pause = ms => new Promise(resolve => setTimeout(resolve, ms));

async function until(look, ms, never) {
  for (const deadline = Date.now() + ms; ; await pause(50)) {
    const found = await look();
    if (found) return found;
    if (Date.now() >= deadline) throw Object.assign(new Error(never), { name: "TimeoutError" });
  }
}

const parsed = path => {
  try { return JSON.parse(readFileSync(path, "utf8")); }
  catch (error) { if (error.code === "ENOENT") return null; throw error; }
};

/** Every question that the model service of this Home knows, the newest last. The service puts a whole file in place. */
export function modelRuns(data) {
  const folder = join(data, "providers/model-provider/journal/runs");
  let names;
  try { names = readdirSync(folder); }
  catch (error) { if (error.code === "ENOENT") return []; throw error; }
  return names.filter(name => /^sha256-[0-9a-f]{64}\.json$/.test(name)).map(name => parsed(join(folder, name))).filter(Boolean)
    .sort((a, b) => a.created_at_ms - b.created_at_ms);
}

export const modelRun = (data, id) => modelRuns(data).find(run => run.run_id === id);
export const runStatus = data => turn => {
  const run = modelRun(data, turn.run.run_id);
  assert(run, "the model service keeps the record of a question");
  return run.status;
};

/** The words below the conversation about its last question, or "" when nothing is to be said. */
export async function turnNote(room) {
  const note = inScreen(room, "turn-note");
  return await note.count() ? (await note.first().innerText()).trim() : "";
}

export const waitForNote = (room, words, timeout = 10000) =>
  inScreen(room, "turn-note").getByText(words, { exact: true }).first().waitFor({ state: "visible", timeout });
export const stopButton = room => inScreen(room, "stop");
export const roomIsFree = (room, timeout = 30000) => stopButton(room).waitFor({ state: "hidden", timeout });

/** The last answer of the conversation, as a person reads it. */
export const lastAnswer = room => room.getByRole("log", { name: "Messages" }).getByRole("article")
  .filter({ has: room.page().getByText("Assistant", { exact: true }) }).last();

export async function newChat(room) {
  await roomIsFree(room);
  await room.getByRole("button", { name: "New chat", exact: true }).first().click();
  await room.getByText("What’s on your mind?").waitFor({ state: "visible", timeout: 30000 });
}

export async function chooseModel(room, title) {
  await room.getByRole("button", { name: /^Model: / }).click();
  const names = room.getByRole("menuitemcheckbox");
  await names.first().waitFor({ state: "visible", timeout: 30000 });
  const wanted = (await names.allInnerTexts()).findIndex(text => text.trim().startsWith(`${title} · `));
  assert(wanted >= 0, "Assistant offers the model that Marketplace got");
  if (await names.nth(wanted).getAttribute("aria-checked") === "true") await room.page().keyboard.press("Escape");
  else await names.nth(wanted).click();
  await room.getByRole("button", { name: `Model: ${title}` }).waitFor({ state: "visible", timeout: 30000 });
}

/** Settings > Instructions > Longest answer. */
export async function longestAnswer(room, tokens) {
  const settings = async () => {
    await room.getByRole("button", { name: /^More/ }).first().click();
    await room.getByRole("menuitem", { name: "Settings", exact: true }).click();
    await room.getByRole("tab", { name: "Instructions" }).click();
    return room.getByLabel("Longest answer");
  };
  // Only when the conversation stands there again can the next press be meant for it.
  const back = async () => {
    await room.getByRole("button", { name: "Back to the conversation", exact: true }).click();
    await questionField(room).waitFor({ state: "visible", timeout: 10000 });
  };
  let field = await settings();
  await field.fill(String(tokens));
  await field.press("Tab");
  await back();
  // The app has the number, and not only the page.
  field = await settings();
  await until(async () => await field.inputValue() === String(tokens), 10000, "").catch(() => {});
  assertJourneyEqual("create_token_cap", Number(await field.inputValue()), tokens);
  await back();
}

/** Sends a question. `run` is what the model service wrote down first, `terminal` how it ended. */
export async function ask(room, data, offer, prompt) {
  const before = new Set(modelRuns(data).map(run => run.run_id));
  await questionField(room).fill(prompt);
  await questionField(room).press("Enter");
  const run = await until(() => modelRuns(data).find(run => !before.has(run.run_id)), 30000, "the model service got the question");
  assertJourneyEqual("create_authority", run.runtime_binding.capsule_id === "assistant" && run.runtime_binding.grant_id !== "", true);
  assertJourneyEqual("create_request_id", /^[A-Za-z0-9_.:-]{8,256}$/.test(run.runtime_binding.request_id), true);
  assert.equal(run.runtime_binding.offer_id, offer);
  assert.equal(run.runtime_binding.operation, "text.generate");
  const terminal = until(() => {
    const now = modelRun(data, run.run_id);
    return now && ENDED.includes(now.status) ? now : null;
  }, 150000, "finite model turn deadline");
  terminal.catch(() => {});
  return { run, terminal, ended: () => ENDED.includes(modelRun(data, run.run_id)?.status) };
}

/** Waits until this answer has words, on the screen too. False when it ended first. */
export async function answerGrows(room, data, turn, timeout = 60000) {
  await until(() => turn.ended() || modelRun(data, turn.run.run_id)?.events.some(event => event.kind === "text_delta"), timeout,
    "the answer has words");
  await until(async () => turn.ended() || /\S/.test(await answerText(room)), 10000, "the screen shows the words of the answer");
  return !turn.ended();
}

/** What stands in the last answer, without its name and what stands below it. */
export async function answerText(room) {
  const answer = lastAnswer(room);
  if (!await answer.count()) return "";
  const lines = (await answer.innerText()).split("\n").map(line => line.trim()).filter(Boolean);
  return lines.filter(line => line !== "Assistant" && !/ s · about [\d,]+ tokens?$/.test(line)).join("\n");
}

// ---- Marketplace ----

export async function modelShelf(market) {
  await market.getByRole("option", { name: /^Models/ }).first().click({ timeout: 30000 });
  // Discover has a shelf "Models" too. Only the title of the page says that Models has come. Home refuses a press that
  // was made on Discover and arrives after that, and asks the person to press again.
  await market.getByRole("heading", { name: "Models", exact: true, level: 2 }).first().waitFor({ state: "visible", timeout: 30000 });
}

export const modelSheet = market => market.locator("dialog.s-dialog[open]");
/** The one button of the sheet that does something with the model: Get, Try again, Use or Open in Assistant. */
export const modelVerb = (market, verb) => modelSheet(market).getByRole("button", { name: verb, exact: true });
export const modelStatus = market => inScreen(market, "model-status");

export async function showModelSheet(market, cid, setCheck = () => {}) {
  setCheck("model_row_click");
  if (await modelSheet(market).count()) {
    await modelSheet(market).getByRole("button", { name: "Close", exact: true }).click();
    await modelSheet(market).waitFor({ state: "hidden", timeout: 10000 });
  }
  await modelShelf(market);
  const row = market.locator(`[data-key="${cid}"]`).first();
  const none = market.getByText(/^(Models are not available right now\.|No models to show\.)/).first();
  await row.or(none).first().waitFor({ state: "visible", timeout: 30000 });
  if (await none.isVisible()) checkModelAvailability(await none.innerText());
  await row.click({ timeout: 30000 });
  setCheck("model_detail");
  await modelStatus(market).waitFor({ state: "visible", timeout: 60000 });
  checkModelAvailability(await modelStatus(market).innerText());
}

/** What Home's own model preparation wrote about a download, the newest last. */
export const preparations = (data, cid) => (parsed(join(data, "model-preparation/state.json"))?.records ?? [])
  .filter(record => record.package_cid === cid);

/** Presses the button of the sheet and waits until Home has a new work for this model. */
export async function pressForModel(market, data, cid, verb) {
  const press = record => `${record.operation_id} ${record.request_binding.request_id}`;
  const before = new Set(preparations(data, cid).map(press));
  await modelVerb(market, verb).click({ timeout: 30000 });
  return until(() => preparations(data, cid).findLast(record => !before.has(press(record))), 60000,
    "Home has begun to get the model");
}
