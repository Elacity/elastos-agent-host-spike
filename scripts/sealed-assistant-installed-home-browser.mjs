#!/usr/bin/env node
// The owner of an installed Home uses the sealed Assistant in a real browser, at desktop and at phone size. Every step is
// a click on what the person reads. Path 28 of scripts/v3-acceptance runs this, one part at a time.
import assert from "node:assert/strict";
import { readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { openInstalledHomeKeys, resizeInstalledHome } from "./ci-installed-home-navigation.mjs";
import { pressWhileThere, stoppedAt } from "./lib/installed-home-browser.mjs";
import { firstModel } from "./lib/journey.mjs";
import { productSmokeLaunchOptions, requireProductSmokePlaywright } from "./product-smoke-browser.mjs";
import { inside, openScreen, pressIcon, readyDesktop, screensOf } from "./lib/home-place.mjs";

const [base, part] = process.argv.slice(2);
const wait = { timeout: 120_000 };
const DESK = { width: 1440, height: 900 }, PHONE = { width: 390, height: 844 };
const shots = process.env.SMOKE_SCREENSHOTS || "";
let step = "start", page;
const told = [];

const parts = {
  "find everything": findEverything,
  "ask and stop": askAndStop,
  "goes on when closed": goesOnWhenClosed,
  "files and long texts": filesAndLongTexts,
  "keep order": keepOrder,
  settings,
  "nothing is lost": nothingIsLost,
  "every day": everyDay,
  "on a phone": onAPhone,
  "after a new start": afterANewStart,
  "an empty Home": anEmptyHome,
};
assert(base && Object.hasOwn(parts, part),
  `usage: sealed-assistant-installed-home-browser.mjs <Home address> <${Object.keys(parts).join("|")}>`);
const { owner, model, models_here: modelsHere } = JSON.parse(readFileSync(0, "utf8"));

const shot = async (label) => {
  if (shots) await page.screenshot({ path: join(shots, `sealed-assistant-${part.replaceAll(" ", "-")}-${label}.png`) });
};

async function signIn() {
  step = "sign in";
  const cdp = await page.context().newCDPSession(page);
  await cdp.send("WebAuthn.enable");
  const { authenticatorId } = await cdp.send("WebAuthn.addVirtualAuthenticator", { options: {
    protocol: "ctap2", transport: "internal", hasResidentKey: true,
    hasUserVerification: true, isUserVerified: true, automaticPresenceSimulation: true,
  } });
  await cdp.send("WebAuthn.addCredential", { authenticatorId, credential: {
    credentialId: owner.id, isResidentCredential: true, rpId: "localhost", privateKey: owner.key, signCount: owner.count,
    userHandle: Buffer.from(owner.name).toString("base64"),
  } });
  assert((await page.goto(`${base}/home/`)).ok());
  await page.locator("#home-unlock-person").waitFor({ state: "visible", ...wait });
  await page.locator("#home-unlock-person").click();
  await page.waitForFunction(() => document.body?.dataset.homeStatus === "ready"
    && document.body.dataset.homeAuthority === "signed", null, wait);
  if (await page.locator("#home-keys").isVisible().catch(() => false)) await openInstalledHomeKeys(page);
  const shell = await readyDesktop(page, wait);
  return shell;
}

// The room of Assistant, with Home's own page for an app's screen in it. One press on the mark in the Dock leads there,
// and one more leads back. Everything in it is found by what a screen reader hears.
async function assistant(shell) {
  step = "open Assistant";
  const window = await openScreen(shell, "assistant", { wait });
  await question(window).waitFor({ state: "visible", ...wait });
  return window;
}

const question = (window) => window.getByRole("textbox", { name: /^Your (next )?question$/ });
const messages = (window) => window.getByRole("log", { name: "Messages" });
// The person sees the empty conversation and writes then. Home refuses an Enter that was meant for the one before.
const newChat = async (window) => {
  await window.getByRole("button", { name: "New chat", exact: true }).click();
  await messages(window).waitFor({ state: "hidden", ...wait });
};
const row = (window, text) => window.getByRole("listbox", { name: "Conversations" }).getByRole("option", { name: text });
const button = (window, name) => window.getByRole("button", { name, exact: true });
const says = (window, text) => window.getByText(text).first().waitFor({ state: "visible", ...wait });
const send = async (window, text) => {
  await question(window).fill(text);
  await question(window).press("Enter");
};
const idle = (window) => button(window, "Stop").waitFor({ state: "hidden", ...wait });
// The question stands in the conversation, and below it the whole answer.
const answered = async (window, text) => {
  await send(window, text);
  await messages(window).getByText(text).first().waitFor({ state: "visible", ...wait });
  await idle(window);
  const answer = messages(window).getByRole("article").last();
  await answer.getByText("Assistant", { exact: true }).waitFor({ state: "visible", ...wait });
  return answer;
};

async function fromMenu(window, opener, item) {
  await window.getByRole("button", { name: opener }).first().click();
  await window.getByRole("menuitem", { name: item }).first().click();
}

async function rowMenu(window, text, item) {
  await row(window, text).first().click({ button: "right" });
  await window.getByRole("menuitem", { name: item }).first().click();
}

async function noTechnicalWords(window) {
  const text = (await window.locator("body").innerText()).toLowerCase();
  for (const word of ["internet", "network", "carrier", "did:", "capsule", "runtime"]) {
    assert(!text.includes(word), `the screen says ${word}: ${text.slice(0, 2000)}`);
  }
}

async function findEverything(shell) {
  const window = await assistant(shell);
  step = "every conversation is there";
  await row(window, /Paint for the kitchen/).waitFor({ state: "visible", ...wait });
  await row(window, /Say the word ocean/).waitFor({ state: "visible", ...wait });
  await row(window, /Paint for the kitchen/).click();
  await says(window, "RAL 9010");
  await noTechnicalWords(window);
  await shot("old");
  step = "the model of this Home";
  await window.getByRole("button", { name: new RegExp(`Model: ${model}`) }).waitFor({ state: "visible", ...wait });
}

async function askAndStop(shell) {
  const window = await assistant(shell);
  await newChat(window);
  step = "a question and its answer";
  const answer = await answered(window, "Write one sentence about whales.");
  assert((await answer.innerText()).trim().length > 10, "the answer is empty");
  await row(window, /whales/).waitFor({ state: "visible", ...wait });
  await shot("answer");
  step = "stop";
  // The small model of this test can be done with an answer before the press. Then there was nothing to stop.
  const again = button(window, "Ask again");
  for (const words of ["Count from one to five hundred in words.", "Write a long story about a ship and its crew.",
    "Tell me everything about the history of bread."]) {
    await send(window, words);
    await button(window, "Stop").waitFor({ state: "visible", ...wait });
    await pressWhileThere(button(window, "Stop"), "Stop");
    await idle(window);
    if (await again.isVisible()) break;
  }
  assert(await again.isVisible(), "no answer was stopped in the middle");
  await window.locator('[data-id="turn"]').getByText("Stopped.", { exact: true }).waitFor({ state: "visible", ...wait });
  step = "ask again";
  const turn = window.locator('[data-id="turn"]');
  // Text rows are m<serial>. A retry can replace the row in place, even with the same words.
  const last = messages(window).getByRole("article").last().and(window.locator('[data-key^="m"]:not([aria-busy="true"])'));
  const serial = () => last.evaluateAll(([row]) => Number(row?.dataset.key.slice(1)));
  await last.waitFor({ state: "visible", ...wait });
  const previous = await serial();
  assert(Number.isInteger(previous), "missing message serial");
  await again.click();
  await button(window, "Stop").waitFor({ state: "visible", ...wait });
  await pressWhileThere(button(window, "Stop"), "Stop");
  await idle(window);
  // The second answer was stopped too, or it was whole before the press. A question that Home refused ends as quickly.
  if (await again.isVisible()) {
    await turn.getByText("Stopped.", { exact: true }).waitFor({ state: "visible", ...wait });
  } else {
    assert.equal(await turn.count(), 0, "the second question ended with a notice");
    await last.getByText("Assistant", { exact: true }).waitFor({ state: "visible", ...wait });
    assert(await serial() > previous, "the old answer came back");
  }
  step = "copy an answer";
  await settled(answer);
  await answer.locator('button[title="Copy"]').click();
  // Home says it for a few seconds only, and says as shortly why it did not.
  let said = "";
  for (const until = Date.now() + wait.timeout; !said && Date.now() < until; await page.waitForTimeout(100)) {
    said = (await window.locator(".s-toast").allInnerTexts()).join(" ").trim();
  }
  assert.match(said, /Copied/, `Home said after Copy: ${said || "nothing"}`);
}

// The line of an answer gets its time and its size a moment after Stop has gone. Until then Home takes no press on it:
// it was meant for what stood there before.
async function settled(answer) {
  let before = "", since = Date.now();
  for (const until = Date.now() + wait.timeout; Date.now() - since < 1_000; await page.waitForTimeout(100)) {
    assert(Date.now() < until, "the answer goes on changing");
    const now = await answer.innerText();
    if (now !== before) [before, since] = [now, Date.now()];
  }
}

async function goesOnWhenClosed(shell) {
  let window = await assistant(shell);
  await newChat(window);
  step = "leave the room while an answer is written";
  await send(window, "Tell a long story about a lighthouse.");
  await button(window, "Stop").waitFor({ state: "visible", ...wait });
  await pressIcon(shell, "assistant", wait);
  await screensOf(shell, "assistant").first().waitFor({ state: "hidden", ...wait });
  await shell.locator("#desktop").waitFor({ state: "visible", ...wait });
  step = "find the whole answer later";
  window = await assistant(shell);
  await row(window, /lighthouse/).first().click();
  // The conversation is drawn first; from then on Stop stands there until the answer is whole.
  const by = (who) => messages(window).getByText(who, { exact: true });
  await by("You").first().waitFor({ state: "visible", ...wait });
  await idle(window);
  // An answer that was cut when the window closed says so there. One that ended well leaves no notice.
  assert.equal(await window.locator('[data-id="turn"]').count(), 0, "the answer was cut off");
  // Home draws what is near the view. A long answer leaves its question above it.
  await messages(window).hover();
  await page.mouse.wheel(0, -100_000);
  for (const [who, what] of [["You", "question"], ["Assistant", "answer"]]) {
    await by(who).first().waitFor({ state: "visible", ...wait });
    assert.equal(await by(who).count(), 1, `one ${what}`);
  }
  const answer = messages(window).getByRole("article").last();
  assert((await answer.innerText()).trim().length > 40, "the answer is not whole");
}

async function filesAndLongTexts(shell) {
  const window = await assistant(shell);
  await newChat(window);
  step = "a file goes along";
  const file = join(tmpdir(), `lighthouse-${process.pid}.txt`);
  writeFileSync(file, "The lighthouse of Kap Arkona is 35 metres high.\n");
  const chooser = page.waitForEvent("filechooser", wait);
  await window.getByRole("button", { name: /Add files/ }).click();
  await window.getByRole("button", { name: "From this device…" }).click();
  await (await chooser).setFiles(file);
  await says(window, "Goes with your question");
  await says(window, /^.*48 letters/);
  step = "a long text goes along";
  await button(window, "Write a long text").click();
  const dialog = window.getByRole("dialog", { name: "A long text" });
  await dialog.getByRole("textbox").fill(`Notes\n${"word ".repeat(3000)}`);
  await dialog.getByRole("button", { name: "Add it to the question" }).click();
  await says(window, /15,006 letters/);
  await window.getByRole("group", { name: "Notes" }).getByRole("button", { name: "Take out" }).click();
  await answered(window, "How high is it?");
  await messages(window).getByText(/lighthouse-\d+\.txt/).first().waitFor({ state: "visible", ...wait });
}

async function keepOrder(shell) {
  const window = await assistant(shell);
  step = "rename";
  await rowMenu(window, /lighthouse/, "Rename…");
  let dialog = window.getByRole("dialog", { name: "Rename the conversation" });
  await dialog.getByRole("textbox", { name: "Name" }).fill("A tall lighthouse");
  await dialog.getByRole("button", { name: "Rename" }).click();
  await row(window, /A tall lighthouse/).waitFor({ state: "visible", ...wait });
  step = "a project";
  await fromMenu(window, /^More/, "New project…");
  dialog = window.getByRole("dialog", { name: "A new project" });
  await dialog.getByRole("textbox", { name: "Name" }).fill("Holidays");
  await dialog.getByRole("button", { name: "Make it" }).click();
  await row(window, /Holidays/).waitFor({ state: "visible", ...wait });
  step = "look for words";
  await window.getByRole("searchbox", { name: "Search conversations" }).fill("RAL 9010");
  await row(window, /Paint for the kitchen/).waitFor({ state: "visible", ...wait });
  await row(window, /A tall lighthouse/).waitFor({ state: "hidden", ...wait });
  await window.getByRole("searchbox", { name: "Search conversations" }).fill("");
  await row(window, /A tall lighthouse/).waitFor({ state: "visible", ...wait });
  step = "save as a file";
  const download = page.waitForEvent("download", wait);
  await rowMenu(window, /Paint for the kitchen/, "Save as text");
  const saved = readFileSync(await (await download).path(), "utf8");
  assert(saved.startsWith("# Paint for the kitchen") && saved.includes("RAL 9010"), saved);
  step = "delete, first without a yes";
  await rowMenu(window, /Say the word ocean/, "Delete…");
  dialog = window.getByRole("dialog", { name: "Delete this conversation?" });
  await dialog.getByRole("button", { name: "Keep it" }).click();
  await row(window, /Say the word ocean/).waitFor({ state: "visible", ...wait });
  await rowMenu(window, /Say the word ocean/, "Delete…");
  await dialog.getByRole("button", { name: "Delete" }).click();
  await row(window, /Say the word ocean/).waitFor({ state: "hidden", ...wait });
  await shot("list");
}

async function settings(shell) {
  const window = await assistant(shell);
  step = "the models";
  await fromMenu(window, /^More/, "Settings");
  await says(window, "Private on this Home");
  await window.getByRole("option", { name: new RegExp(model) }).waitFor({ state: "visible", ...wait });
  step = "the instructions";
  await window.getByRole("tab", { name: "Instructions" }).click();
  await window.getByRole("textbox", { name: "Notes on this Home" }).fill("My cat is Mia.");
  await window.getByRole("switch", { name: "Show what the model thinks" }).click();
  await noTechnicalWords(window);
  await button(window, "Back to the conversation").click();
  step = "agents and what waits";
  await fromMenu(window, /^More/, "Agents");
  await window.getByRole("heading", { name: "Agents" }).waitFor({ state: "visible", ...wait });
  await says(window, /^Agents are off for this Home\./);
  await button(window, "Make, start and manage agents").waitFor({ state: "visible", ...wait });
  await fromMenu(window, /^More/, /Waiting for you/);
  await says(window, /Nothing waits for you/);
  // The app goes on where the person left it, also in the next window.
  await button(window, "Back to the conversation").click();
  await question(window).waitFor({ state: "visible", ...wait });
}

// What a person wrote stays: beside an answer, in an editor, over a new window of Home.
async function nothingIsLost(shell) {
  let window = await assistant(shell);
  step = "a question that waits comes back with Stop";
  const after = "And what comes after?";
  let back = false;
  // A small model can be done before the second question is written. Then it went out, as it should, and this tries again.
  for (let attempt = 0; attempt < 12 && !back; attempt += 1) {
    await newChat(window);
    await send(window, "Tell a very long story about a lighthouse, a ship and a storm, with every detail.");
    await send(window, after);
    await button(window, "Stop").click({ timeout: 2_000 }).catch(() => {});
    await idle(window);
    back = await question(window).inputValue() === after;
  }
  assert(back, "no question that waited came back into the field");
  assert.equal(await messages(window).getByText(after).count(), 0, "and it did not go out");
  step = "what came back is the person's to change";
  await oneLetterLess(window, after);
  await question(window).fill("");
  await button(window, "Write a long text").click();
  const editor = window.getByRole("dialog", { name: "A long text" });
  await editor.getByRole("textbox").fill("hello world");
  await editor.getByRole("button", { name: "Back" }).click();
  await editor.waitFor({ state: "hidden", ...wait });
  await oneLetterLess(window, "hello world");
  await question(window).fill("");
  step = "a very long paste stands beside the question";
  const long = "The lamp of the lighthouse turns. ".repeat(400);
  await question(window).fill(`Read this. ${long}`);
  await says(window, "Goes with your question");
  await window.getByRole("button", { name: "Take out" }).first().click();
  await question(window).fill("");
  step = "an early answer is written anew";
  await newChat(window);
  await answered(window, "Say yes.");
  await answered(window, "Say no.");
  await scrolledTo(window, "Say yes.");
  const early = messages(window).getByRole("article").filter({ hasText: "Assistant" }).first();
  await early.locator('button[title="Answer again"]').click();
  const anew = window.getByRole("dialog", { name: "Write this answer anew?" });
  await anew.getByText("2 later messages go").waitFor({ state: "visible", ...wait });
  await anew.getByRole("button", { name: "Keep it" }).click();
  await scrolledTo(window, "Say no.");
  step = "a changed question outlives the window";
  await messages(window).getByRole("article").filter({ hasText: "Say no." }).locator('button[title="Change and ask again"]').click();
  await changeOf(window).getByRole("textbox").fill("Say no, and why.");
  // Assistant keeps it a moment after the last letter.
  await page.waitForTimeout(4_000);
  await page.reload();
  shell = await signedIn();
  window = await assistant(shell);
  if (!await changeOf(window).isVisible()) {
    await says(window, "A question that you changed was not sent yet.");
    await button(window, "Go on with it").click();
  }
  await changeOf(window).getByRole("button", { name: "Save and ask" }).click();
  await messages(window).getByText("Say no, and why.").first().waitFor({ state: "visible", ...wait });
  await idle(window);
  await shot("changed");
}

// A small model can answer with pages, and a list draws only what stands near the place where it is read. This reads
// from the top until that question is there.
async function scrolledTo(window, words) {
  const list = messages(window);
  const asked = list.getByRole("article").filter({ has: inside(window).locator('button[title="Change and ask again"]'), hasText: words }).first();
  await list.hover();
  let up = true;
  for (const until = Date.now() + wait.timeout; up || !await asked.isVisible();) {
    assert(Date.now() < until, `the conversation does not show: ${words}`);
    await page.mouse.wheel(0, up ? -20_000 : 300);
    await page.waitForTimeout(200);
    up &&= await list.evaluate((view) => view.scrollTop > 0);
  }
}

// The field has these words. Without their last letter it stays as the person left it.
async function oneLetterLess(window, words) {
  for (const until = Date.now() + wait.timeout; await question(window).inputValue() !== words;) {
    assert(Date.now() < until, `the field never had: ${words}`);
    await page.waitForTimeout(100);
  }
  await question(window).press("End");
  await question(window).press("Backspace");
  // The page tells the app a moment after the last letter, and the app may answer.
  await page.waitForTimeout(2_000);
  assert.equal(await question(window).inputValue(), words.slice(0, -1));
}

const changeOf = (window) => window.getByRole("dialog", { name: "Change your question" });

/** Home after a reload: the owner is still signed in, or signs in again. */
async function signedIn() {
  await page.waitForFunction(() => document.body?.dataset.homeStatus === "ready"
    && document.body.dataset.homeAuthority === "signed" || document.querySelector("#home-unlock-person")?.offsetParent, null, wait);
  if (await page.locator("#home-unlock-person").isVisible()) await page.locator("#home-unlock-person").click();
  await page.waitForFunction(() => document.body?.dataset.homeAuthority === "signed", null, wait);
  const shell = await readyDesktop(page, wait);
  return shell;
}

// What a person does every day.
async function everyDay(shell) {
  const window = await assistant(shell);
  await row(window, /Paint for the kitchen/).click();
  await says(window, "RAL 9010");
  step = "room for the conversation";
  await fromMenu(window, /^More/, "Hide the conversations");
  await row(window, /Paint for the kitchen/).waitFor({ state: "hidden", ...wait });
  await says(window, "RAL 9010");
  await shot("alone");
  await button(window, "Show the conversations").click();
  await row(window, /Paint for the kitchen/).waitFor({ state: "visible", ...wait });
  step = "how long an answer took";
  const answer = await answered(window, "Name one colour.");
  await answer.getByText(/ s · about \d+ tokens/).waitFor({ state: "visible", ...wait });
  await fromMenu(window, "This conversation", "To the newest words");
  step = "a message on a page of its own";
  await answer.locator('button[title="Read"]').click();
  for (const name of ["Copy all of it", "Save as a file", "Keep in Library", "Answer again", "Delete"]) {
    await button(window, name).waitFor({ state: "visible", ...wait });
  }
  const download = page.waitForEvent("download", wait);
  await button(window, "Save as a file").click();
  assert.equal((await download).suggestedFilename(), "Paint_for_the_kitchen.md");
  await button(window, "Delete").click();
  await window.getByRole("dialog", { name: "Delete this message?" }).getByRole("button", { name: "Delete" }).click();
  await question(window).waitFor({ state: "visible", ...wait });
  step = "who gets the messages stands in the menu of the models";
  await window.getByRole("button", { name: new RegExp(`Model: ${model}`) }).click();
  await window.getByRole("menuitemcheckbox", { name: `${model} · On this Home` }).waitFor({ state: "visible", ...wait });
  await window.getByRole("menuitem", { name: "About these models" }).click();
  await says(window, "Private on this Home");
  await button(window, "Back to the conversation").click();
  step = "a formula and code in an answer";
  await row(window, /The lamp of the tower/).click();
  await says(window, "A = πr²");
  await messages(window).locator('button[title="Copy the code"]').click();
  await says(window, /Copied/);
  step = "an answer goes into Library and from there into a question";
  await messages(window).locator('button[title="Read"]').last().click();
  await window.getByRole("grid", { name: "Table" }).waitFor({ state: "visible", ...wait });
  await button(window, "Keep in Library").first().click();
  const place = window.getByRole("dialog", { name: "Save to your Library" });
  await place.getByRole("button", { name: "Save", exact: true }).click();
  await says(window, "The_lamp_of_the_tower.md is in Library.");
  await button(window, "Back to the conversation").click();
  await window.getByRole("button", { name: /Add files/ }).click();
  await window.getByRole("dialog").getByRole("listitem").getByRole("button", { name: "Documents" }).click();
  await window.getByRole("button", { name: "The_lamp_of_the_tower.md" }).click();
  await window.getByRole("dialog").getByRole("button", { name: "Choose", exact: true }).click();
  await says(window, "Goes with your question");
  await shot("from-library");
  await window.getByRole("button", { name: "Take out" }).first().click();
  step = "put away, find by its words, and take back";
  await rowMenu(window, /whales/, "Put away or take back");
  await row(window, /whales/).waitFor({ state: "hidden", ...wait });
  await window.getByRole("searchbox", { name: "Search conversations" }).fill("whales");
  await row(window, /whales.*Put away/).waitFor({ state: "visible", ...wait });
  await rowMenu(window, /whales/, "Put away or take back");
  await says(window, "The conversation is back in the list.");
  await window.getByRole("searchbox", { name: "Search conversations" }).fill("");
  await row(window, /whales/).waitFor({ state: "visible", ...wait });
}

async function onAPhone(shell) {
  await resizeInstalledHome(page, PHONE);
  const window = await assistant(shell);
  step = "one pane at a time";
  const box = await question(window).boundingBox();
  assert(box && box.x >= 0 && box.x + box.width <= PHONE.width + 1, `the field fits: ${JSON.stringify(box)}`);
  await window.getByRole("button", { name: /Conversations|Back/ }).first().click();
  await row(window, /Paint for the kitchen/).click();
  await says(window, "RAL 9010");
  step = "a question on a phone";
  await answered(window, "Name one more colour.");
  assert.equal(await page.evaluate(() => document.documentElement.scrollWidth > innerWidth + 1), false, "the page scrolls sideways");
  await noTechnicalWords(window);
  await shot("phone");
  step = "search and a wide table on a phone";
  await fromMenu(window, "This conversation", "Search conversations");
  await window.getByRole("searchbox", { name: "Search conversations" }).fill("crown glass");
  await row(window, /Paint for the kitchen/).waitFor({ state: "hidden", ...wait });
  await row(window, /The lamp of the tower/).click();
  await says(window, /What it is made of: Crown glass with a green edge/);
  await shot("table");
}

async function afterANewStart(shell) {
  const window = await assistant(shell);
  step = "everything is there";
  for (const title of [/Paint for the kitchen/, /A tall lighthouse/, /Holidays/, /whales/]) {
    await row(window, title).first().waitFor({ state: "visible", ...wait });
  }
  assert.equal(await row(window, /Say the word ocean/).count(), 0, "a deleted conversation came back");
  await fromMenu(window, /^More/, "Settings");
  await window.getByRole("tab", { name: "Instructions" }).click();
  assert.equal(await window.getByRole("textbox", { name: "Notes on this Home" }).inputValue(), "My cat is Mia.");
  assert.equal(await window.getByRole("switch", { name: "Show what the model thinks" }).getAttribute("aria-checked"), "false");
}

async function anEmptyHome(shell) {
  for (const [size, viewport] of [["desktop", DESK], ["phone", PHONE]]) {
    await resizeInstalledHome(page, viewport);
    const window = await assistant(shell);
    step = `an empty Home at ${size} size`;
    await says(window, "What’s on your mind?");
    await says(window, firstModel(modelsHere));
    await button(window, "Get a model").waitFor({ state: "visible", ...wait });
    // The desktop reply can still be on the phone. Share one wait between its end and the new reply.
    const reply = window.getByText("Your question is still here. Get a model, then press Send.", { exact: true });
    const end = Date.now() + wait.timeout;
    await reply.waitFor({ state: "hidden", ...wait });
    await send(window, "Is anybody there?");
    const left = end - Date.now();
    assert(left > 0, "the question took too long");
    await reply.waitFor({ state: "visible", timeout: left });
    assert.equal(await question(window).inputValue(), "Is anybody there?", "the words stay in the field");
    await question(window).fill("");
    await noTechnicalWords(window);
    await shot(size);
  }
}

let browser;
try {
  browser = await requireProductSmokePlaywright().chromium.launch(productSmokeLaunchOptions());
} catch (error) {
  console.error("BROWSER DID NOT START", error);
  process.exit(1);
}
try {
  page = await (await browser.newContext({ viewport: DESK, acceptDownloads: true })).newPage();
  page.on("console", (message) => told.push(`${message.type()}: ${message.text()}`));
  await parts[part](await signIn());
  console.log(`PASS ${part}`);
} catch (error) {
  await shot("stopped").catch(() => {});
  console.error(await stoppedAt(page, step, error, told));
  process.exitCode = 1;
} finally {
  await browser.close();
}
