#!/usr/bin/env node
// Somebody without a Home comes by the link into the conversation of an installed Home, in a real browser: they ask, wait
// for the yes, read, write, lose an answer, load the page again, play a sound and leave. A friend does the same in a second
// page of this browser. The Home's address is the first argument, their name the second and the friend's the third. The
// test beside it lets them in. Path 20 of scripts/v3-acceptance runs this.
import assert from "node:assert/strict";
import { join } from "node:path";
import { firstRequest } from "./lib/first-request.mjs";
import { stoppedAt, wait } from "./lib/installed-home-browser.mjs";
import { productSmokeLaunchOptions, requireProductSmokePlaywright } from "./product-smoke-browser.mjs";

const [base, name, friend] = process.argv.slice(2);
assert(base && name && friend, `usage: ${process.argv[1]} <Home address> <name> <name of a friend>`);
const shots = process.env.SMOKE_SCREENSHOTS || "";
const TEXT = `written by ${name}`;
// A tenth of a second of silence.
const TONE = Buffer.alloc(44 + 800, 128);
TONE.write("RIFF", 0); TONE.writeUInt32LE(36 + 800, 4); TONE.write("WAVEfmt ", 8); TONE.writeUInt32LE(16, 16);
TONE.writeUInt16LE(1, 20); TONE.writeUInt16LE(1, 22); TONE.writeUInt32LE(8000, 24); TONE.writeUInt32LE(8000, 28);
TONE.writeUInt16LE(1, 32); TONE.writeUInt16LE(8, 34); TONE.write("data", 36); TONE.writeUInt32LE(800, 40);

let browser;
try {
  browser = await requireProductSmokePlaywright().chromium.launch(productSmokeLaunchOptions());
} catch (error) {
  console.error("BROWSER DID NOT START", error);
  process.exit(1);
}
let at = "start";
const step = (what) => { at = what; };
const told = [];
async function visit(options) {
  return open(await browser.newContext(options));
}
async function open(context) {
  const page = await context.newPage();
  page.on("console", (message) => told.push(`${message.type()}: ${message.text()}`));
  assert((await page.goto(`${base}/apps/chat-room/`)).ok(), "the link shows no page");
  return page;
}
const page = await visit({ viewport: { width: 390, height: 844 } });
const shot = async (label) => { if (shots) await page.screenshot({ path: join(shots, `chat-guest-${label}.png`) }); };
const sees = (text) => page.getByText(text).filter({ visible: true }).first().waitFor(wait);
const field = page.getByLabel("Message", { exact: true });
const press = (words) => page.getByRole("button", { name: words, exact: true }).filter({ visible: true }).first().click(wait);
const message = (text, on = page) => on.locator("#messages li").filter({ hasText: text });

try {
  step("the page asks for a name and waits for the yes");
  const second = await open(page.context());
  await page.getByLabel("Your name").fill(name);
  await press("Ask to join");
  await sees("Keep this page open.");
  await shot("1-waiting");
  await second.getByLabel("Your name").fill(friend);
  await second.getByRole("button", { name: "Ask to join", exact: true }).click(wait);

  step("they are in, and read what was there");
  await field.waitFor(wait);
  await message("hello from the owner").waitFor(wait);
  // The policy of the page lets a picture show that it was given.
  await page.waitForFunction(() => [...document.querySelectorAll("#messages img")].some((it) => it.naturalWidth > 0), null, wait);
  await shot("2-room");

  step("a second page of this browser is somebody else, and stays that after it was loaded again");
  const theirs = second.getByLabel("Message", { exact: true });
  await theirs.waitFor(wait);
  await second.reload();
  await theirs.fill(`written by ${friend}`);
  await second.getByRole("button", { name: "Send", exact: true }).click(wait);
  await message(`${friend} · `).filter({ hasText: `written by ${friend}` }).waitFor(wait);
  await message("You · ", second).filter({ hasText: `written by ${friend}` }).waitFor(wait);
  await second.getByRole("button", { name: "Leave", exact: true }).click(wait);
  await second.getByText("You left the conversation.").waitFor(wait);
  await message("left the room").filter({ hasText: friend }).waitFor(wait);
  await second.close();

  step("a message whose answer is lost arrives once, also after the page was loaded again");
  await firstRequest(page, "**/objects/send", async (route) => { await route.fetch(); await route.abort(); });
  await field.fill(TEXT);
  await press("Send");
  await sees("Home did not confirm your message. Send it again without changing it to avoid a duplicate.");
  await page.reload();
  await field.waitFor(wait);
  assert.equal(await field.inputValue(), TEXT, "the text is gone after a reload");
  await press("Send");
  await page.waitForFunction(() => document.querySelector("#text").value === "", null, wait);
  await message(TEXT).waitFor(wait);
  await page.waitForTimeout(3000);
  assert.equal(await message(TEXT).count(), 1, "the message is there twice");

  step("a sound is sent and plays on the page");
  const [chooser] = await Promise.all([page.waitForEvent("filechooser", wait), press("Attach a file")]);
  await chooser.setFiles({ name: "tone.wav", mimeType: "audio/wav", buffer: TONE });
  await message("tone.wav").getByRole("button", { name: "Play" }).click(wait);
  await page.waitForFunction(() => document.querySelector("audio")?.readyState > 0, null, wait);
  await shot("3-sound");

  step("they leave");
  await press("Leave");
  await sees("You left the conversation.");
  await page.reload();
  await page.getByLabel("Your name").waitFor(wait);

  step("the page speaks German to somebody who reads it");
  const german = await visit({ locale: "de-DE" });
  await german.getByRole("button", { name: "Fragen, ob du mitmachen kannst" }).waitFor(wait);
  assert.equal(await german.title(), "Bei einer Unterhaltung mitmachen");
  const refused = told.filter((line) => /Content Security Policy/.test(line));
  assert.deepEqual(refused, [], "the page asked for something that its own policy refuses");
  console.log("PASS the page for guests");
} catch (error) {
  await shot("stopped").catch(() => {});
  console.error(await stoppedAt(page, at, error, told));
  process.exitCode = 1;
} finally {
  await browser.close();
}
