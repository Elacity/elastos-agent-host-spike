// What people do in a household, in a real browser and with clicks only. story.mjs and homes.mjs tell what
// happens; this file knows the pages.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { mkdirSync, readFileSync, readdirSync } from "node:fs";
import { createServer } from "node:net";
import { join, resolve } from "node:path";
import { createInterface } from "node:readline";
import { pathToFileURL } from "node:url";

const library = process.env.ELASTOS_PLAYWRIGHT_MODULE;
const playwright = await import(library ? pathToFileURL(resolve(library)).href : "playwright-core");
const { chromium } = playwright.default ?? playwright;

const isFree = (port) => new Promise((done) => {
  const probe = createServer().once("error", () => done(false));
  probe.listen(port, "127.0.0.1", () => probe.close(() => done(true)));
});

async function freePorts() {
  for (let first = 26000 + (process.pid % 90) * 60; first < 32000; first += 60) {
    const all = await Promise.all(Array.from({ length: 40 }, (_, at) => isFree(first + at)));
    if (all.every(Boolean)) return first;
  }
  throw new Error("no free ports");
}

/** What `look` finds. A running Home also removes files, and one that is gone has nothing in it. */
function unlessGone(look, otherwise) {
  try {
    return look();
  } catch (error) {
    if (error.code !== "ENOENT") throw error;
    return otherwise;
  }
}

const everyFile = (at) => unlessGone(() => readdirSync(at, { withFileTypes: true }), []).flatMap((one) => {
  const path = join(at, one.name);
  return one.isDirectory() ? everyFile(path) : one.isFile() ? [path] : [];
});

/** The household on this computer. `command`: the program and its words before `--folder`. */
export class House {
  constructor(command, folder, pictures, env = process.env) {
    Object.assign(this, { command, folder, pictures, env, looks: 0 });
    if (pictures) mkdirSync(pictures, { recursive: true });
  }

  /** Starts it and reads what it tells the person at the terminal. */
  async start(limit = 120000) {
    this.port ??= await freePorts();
    this.browser ??= await chromium.launch();
    const [program, ...words] = this.command;
    const running = spawn(program, [...words, "--folder", this.folder, "--port", String(this.port)], {
      stdio: ["ignore", "pipe", "inherit"],
      env: this.env,
    });
    this.said = "";
    // One that never gets ready is ended, and that ends the reading.
    const late = setTimeout(() => running.kill("SIGKILL"), limit);
    for await (const line of createInterface({ input: running.stdout })) {
      this.said += `${line}\n`;
      if (line.includes("Ctrl+C")) break;
    }
    clearTimeout(late);
    assert(this.said.includes("Ctrl+C"), "the household did not start");
    this.code = this.said.match(/^ +((?:[A-Z2-9]{5}-){4}[A-Z2-9]{5})$/m)?.[1];
    this.address = `http://localhost:${this.port}/`;
    this.running = running;
  }

  /** Ends it as Ctrl+C does. */
  async stop() {
    const { running } = this;
    if (!running) return;
    this.running = null;
    const ended = running.exitCode ?? new Promise((done) => running.once("exit", done));
    running.kill("SIGTERM");
    assert.equal(await ended, 0, "the household stops cleanly");
  }

  async end() {
    await this.browser?.close();
    await this.stop().catch((error) => console.error(error.message));
  }

  /** The files of the household that have these words in them. */
  onDisk(words) {
    return everyFile(this.folder).filter((path) => unlessGone(() => readFileSync(path).includes(words), false));
  }

  /** Somebody with a browser of their own. */
  async person(name) {
    const context = await this.browser.newContext({ viewport: { width: 1000, height: 900 } });
    const page = await context.newPage();
    page.on("pageerror", (error) => { throw error; });
    return new Person(this, name, page);
  }
}

export class Person {
  constructor(house, name, page) {
    Object.assign(this, { house, name, page, passphrase: `the passphrase of ${name}` });
  }

  button(name) {
    return this.page.getByRole("button", { name, exact: true });
  }

  async refused(words) {
    await this.page.getByRole("alert").filter({ hasText: words }).waitFor();
  }

  /** What a person reads never has these words, and the page fits a phone. */
  async look(what) {
    const { house, page } = this;
    const text = await page.locator("body").innerText();
    assert.doesNotMatch(text, /\b(internet|network|carrier|did)\b/i, `a word nobody should read at "${what}"`);
    house.looks += 1;
    for (const [kind, width] of [["phone", 390], ["desk", 1000]]) {
      await page.setViewportSize({ width, height: 900 });
      const over = await page.evaluate(() => document.documentElement.scrollWidth - innerWidth);
      assert(over <= 0, `"${what}" is ${over} pixels too wide on a ${kind}`);
      const nameless = await page.evaluate(() => [...document.querySelectorAll("button, a, input, select, textarea")]
        .filter((one) => one.checkVisibility() && !(one.labels?.length || one.innerText?.trim() || one.ariaLabel))
        .map((one) => one.outerHTML));
      assert.deepEqual(nameless, [], `something at "${what}" has no name`);
      if (house.pictures) {
        const file = `${String(house.looks).padStart(2, "0")}-${what}-${kind}.png`;
        await page.screenshot({ path: join(house.pictures, file), fullPage: true });
      }
    }
  }

  async enterSetup() {
    await this.page.goto(this.house.address);
    await this.page.getByLabel("Setup code").fill(this.house.code);
    await this.button("Continue").click();
    await this.button("Make an invitation").waitFor();
  }

  /** At the setup: an invitation for somebody. */
  async invites(name) {
    await this.page.getByLabel("Name").fill(name);
    await this.button("Make an invitation").click();
    return this.invitation(name);
  }

  async invitation(name) {
    const made = this.page.locator("#invitation").filter({ hasText: `Give this to ${name}` });
    await made.waitFor();
    return { code: await made.locator(".code").innerText(), address: await made.locator("a").innerText() };
  }

  async moveIn({ code, address }) {
    const { page, passphrase } = this;
    this.address = address;
    await page.goto(address);
    await page.getByLabel("Invitation").fill(code);
    await this.button("Continue").click();
    await page.getByLabel("Passphrase, 12 characters or more").waitFor();
    assert.equal(await page.getByLabel("Your name").inputValue(), this.name);
    await page.getByLabel("Passphrase, 12 characters or more").fill(passphrase);
    await page.getByLabel("The same passphrase again").fill(`${passphrase}!`);
    await this.button("Move in").click();
    await this.refused("not the same");
    await page.getByLabel("The same passphrase again").fill(passphrase);
    await this.button("Move in").click();
    // The two passphrases fit. What is left is the sentence about the one account.
    await this.refused("accept it");
    await this.look(`${this.name}-moves-in`);
    await page.getByLabel("I have read this and want to live here.").check();
    await this.button("Move in").click();
    this.paper = await page.locator("#paper-code").filter({ hasText: "-" }).innerText();
    await this.look(`${this.name}-paper`);
    await page.getByLabel("The last five letters, from your paper").fill(this.paper.slice(-5));
    await this.button("I wrote it down").click();
    await this.homeAnswers();
  }

  get homeLink() {
    return this.page.getByRole("link", { name: "Open my Home" });
  }

  /** The page has no clock. A person presses "Look again" until it is there. */
  async homeAnswers() {
    // While the page is looking, the button cannot be pressed.
    const again = this.page.getByRole("button", { name: "Look again", exact: true, disabled: false });
    const either = () => this.homeLink.or(again).first().waitFor().catch(async (error) => {
      throw new Error(`no Home on this page: ${await this.page.locator("body").innerText()}`, { cause: error });
    });
    for (await either(); !(await this.homeLink.isVisible()); await either()) await again.click();
  }

  /** Opens the Home of the place on this page the way a person does, in a new tab. */
  async homeTab() {
    const [home] = await Promise.all([this.page.context().waitForEvent("page"), this.homeLink.click()]);
    return home;
  }

  /** Leaves, with the closed file saved to `file` or with nothing. `kit`: whether this Home has a Recovery Kit. */
  async leaves(file, kit) {
    const { page, passphrase } = this;
    await page.goto(this.address);
    await page.getByText("Leave", { exact: true }).click();
    if (file) {
      // The passkey may stay behind, and then only the kit lets this person in again. A notebook has neither.
      await this.button("Make the file").waitFor();
      assert.equal(await page.getByText("Recovery Kit").isVisible(), kit, "the page names a kit that is not there, or not the one that is");
      await page.locator("#pack-form").getByLabel("Your passphrase").fill(passphrase);
      await this.button("Make the file").click();
      const [saved] = await Promise.all([
        page.waitForEvent("download"),
        page.getByRole("link", { name: /^Save the file/ }).click(),
      ]);
      await saved.saveAs(file);
      await page.getByLabel("I have saved the file.").check();
      await this.look("leaving-with-a-file");
    } else {
      await page.getByLabel("I leave without my things.").check();
    }
    await page.locator("#leave-form").getByLabel("Your passphrase").fill(passphrase);
    await this.button("Leave and erase my place").click();
    await page.waitForURL(this.house.address);
  }
}
