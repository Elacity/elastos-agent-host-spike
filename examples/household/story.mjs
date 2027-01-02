// The story of README.md in a real browser, with the real household program and
// a notebook in the place of each Home. It clicks and types what a person does.
//
//   node story.mjs <household-try> [folder for pictures]
//
// ELASTOS_PLAYWRIGHT_MODULE names Playwright's index.js.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { House } from "./people.mjs";

const [program, pictures] = process.argv.slice(2).map((path) => resolve(path));
assert(program, "usage: node story.mjs <household-try> [folder for pictures]");
const base = mkdtempSync(join(tmpdir(), "household-story-"));
const house = new House([program], join(base, "house"), pictures);

/** The notebook of the place on this person's page, with this passphrase typed in. */
async function notebook(person, passphrase = person.passphrase) {
  const book = await person.homeTab();
  await book.getByLabel("Your passphrase").fill(passphrase);
  await book.getByRole("button", { name: "Open", exact: true }).click();
  return book;
}

try {
  // A program that never gets ready ends this story. It ends by itself too, so the story also ends without the limit.
  const since = Date.now();
  const stuck = new House(["sh", "-c", "exec sleep 20"], base);
  await assert.rejects(stuck.start(200), /did not start/);
  await stuck.end();
  assert(Date.now() - since < 15000, "a household that never opens is waited for");

  // Anna sets the computer up.
  await house.start();
  assert(house.code, "a new household shows a setup code");
  const anna = await house.person("Anna");
  await anna.page.goto(house.address);
  await anna.look("new-household");
  // All places use one account here, and the page does not promise more than that.
  const door = anna.page.locator("body");
  assert.match(await door.innerText(), /whoever uses this account can read/);
  assert.doesNotMatch(await door.innerText(), /nobody else can open|does not get it/i);
  await anna.enterSetup();
  const invited = { Anna: await anna.invites("Anna"), Ben: await anna.invites("Ben") };
  assert(await anna.button("Finish and give the power up").isDisabled(), "nobody lives here yet");
  await anna.look("two-invitations");
  await anna.moveIn(invited.Anna);
  await anna.enterSetup();
  await anna.button("Finish and give the power up").click();
  await anna.page.getByText("The setup was finished").waitFor();
  assert(!(await anna.page.locator("#setup").isVisible()), "the setup is gone from the page");
  await anna.look("setup-finished");

  // Ben has a browser of his own. Nobody else can be the first at his Home, not even with his passphrase.
  const ben = await house.person("Ben");
  await ben.moveIn(invited.Ben);
  await anna.page.goto(ben.address);
  await anna.page.locator("#first-form").getByLabel("Your passphrase").fill(anna.passphrase);
  await anna.button("Open it for the first time").click();
  await anna.refused("does not open this place");
  await anna.look("a-new-home-waits-for-ben");
  const early = await anna.page.context().newPage();
  await early.goto(await ben.homeLink.getAttribute("href"));
  await early.getByLabel("Your passphrase").fill(ben.passphrase);
  await early.getByRole("button", { name: "Open", exact: true }).click();
  await early.getByRole("alert").filter({ hasText: "Nobody has opened this notebook yet" }).waitFor();
  await early.close();

  // Ben writes something private.
  const words = "Anna must not know what I plan for Sunday";
  const book = await notebook(ben);
  await book.getByLabel("What only you can read").fill(words);
  const kept = book.waitForResponse((answer) => answer.url().endsWith("/api/save"));
  await book.getByRole("button", { name: "Save", exact: true }).click();
  assert.equal((await kept).status(), 200);
  await book.reload();
  await book.getByLabel("Your passphrase").fill(ben.passphrase);
  await book.getByRole("button", { name: "Open", exact: true }).click();
  await book.getByLabel("What only you can read").waitFor();
  assert.equal(await book.getByLabel("What only you can read").inputValue(), words);
  await book.getByRole("button", { name: "Close the notebook" }).click();
  await book.getByLabel("Your passphrase").waitFor();
  assert.deepEqual(house.onDisk(words), [], "Ben's words can be read on the disk");
  assert(house.onDisk("Ben").length > 0, "the search finds what is there");

  // Anna set the computer up, and at Ben's place she is nobody.
  await anna.page.goto(ben.address);
  const wrong = await notebook(anna);
  await wrong.getByRole("alert").filter({ hasText: "does not open this notebook" }).waitFor();
  await wrong.close();
  await anna.page.getByText("I forgot my passphrase").click();
  for (const code of [house.code, anna.paper]) {
    await anna.page.getByLabel("Code", { exact: true }).fill(code);
    await anna.button("Show my passphrase").click();
    await anna.refused("does not open this place");
  }
  assert(!(await anna.page.getByText("Somebody new, and guests").isVisible()), "Ben cannot invite");
  await anna.look("refused-at-bens-place");

  // Dora comes later.
  await anna.page.goto(anna.address);
  await anna.page.getByText("Somebody new, and guests").click();
  const form = anna.page.locator("#invite-form");
  await form.getByLabel("Name").fill("Dora");
  await form.getByLabel("Why they live here").selectOption("guest");
  await form.getByLabel("Your passphrase").fill(anna.passphrase);
  await anna.button("Make an invitation").click();
  const dora = await house.person("Dora");
  await dora.moveIn(await anna.invitation("Dora"));
  await anna.page.reload();
  await anna.page.getByText("Somebody new, and guests").click();
  await form.getByLabel("Your passphrase").fill(anna.passphrase);
  await anna.button("End the stay of Dora in 30 days").click();
  await anna.page.getByText("The stay ends on").waitFor();
  await anna.look("a-stay-ends");
  await dora.page.reload();
  await dora.page.getByText("Your stay here ends on").waitFor();

  // Ben forgot his passphrase. His paper brings it back.
  await ben.page.reload();
  await ben.page.getByText("I forgot my passphrase").click();
  await ben.page.getByLabel("Code", { exact: true }).fill(ben.paper.toLowerCase());
  await ben.button("Show my passphrase").click();
  await ben.page.locator("#remembered").filter({ hasText: ben.passphrase }).waitFor();

  // Everybody leaves, Dora with her file.
  const file = join(base, "dora.elastos-space");
  await dora.leaves(file, false);
  const opened = spawnSync(program, ["open", file, join(base, "dora")], { input: `${dora.paper}\n` });
  assert.equal(opened.status, 0, String(opened.stderr));
  // Another program of this computer types wrong passphrases at Ben's place. In his own browser he need not wait.
  const typed = (text) => fetch(new URL("api/paper/new", ben.address), {
    method: "POST", headers: { "content-type": "application/json", "x-elastos-household": "1" }, body: JSON.stringify({ text }),
  }).then((answer) => answer.text());
  for (let count = 0; count < 5; count += 1) assert.match(await typed("is it this one?"), /does not open this place|Too many/);
  assert.match(await typed(ben.passphrase), /Too many wrong passphrases/);
  await ben.leaves();
  await anna.leaves();
  await anna.page.getByText("Nobody yet.").waitFor();
  await anna.page.getByText("Stop the household and start it again").waitFor();
  assert(!(await anna.page.locator("#setup").isVisible()), "the page asks for a code that nobody has");
  await anna.look("everybody-left");
  for (const name of ["Anna", "Ben", "Dora"]) assert.deepEqual(house.onDisk(name), [], `${name} is still on the disk`);
  const old = house.code;
  await house.stop();
  await house.start();
  assert(house.code && house.code !== old, "a new setup code for a new household");
  console.log(`the story holds, in ${house.looks} looks at a phone and a desk`);
} finally {
  await house.end();
  rmSync(base, { recursive: true, force: true });
}
