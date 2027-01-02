// Two people in a household with real Homes, in a real browser. homes.py installs ElastOS, turns the household on
// and runs this.
//
//   node homes.mjs <installed elastos> <folder of the household> <another new installation> [folder for pictures]
//
// HOUSEHOLD_ENV has the surroundings of the installed program as JSON.
import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import { appendFileSync, cpSync, existsSync, openSync, statSync, truncateSync } from "node:fs";
import { join, resolve } from "node:path";
import { openInstalledHomeKeys } from "../../scripts/ci-installed-home-navigation.mjs";
import { attachVirtualPasskey } from "../../scripts/lib/e2e-journey-common.mjs";
import { CONTENT, contentOf, isDrawn, readyDesktop } from "../../scripts/lib/home-place.mjs";
import { systemPage } from "../../scripts/lib/journey.mjs";
import { House } from "./people.mjs";

const [program, folder, abroad, pictures] = process.argv.slice(2).map((path) => resolve(path));
const env = JSON.parse(process.env.HOUSEHOLD_ENV);
const house = new House([program, "household", "start", "--places", "3"], folder, pictures, env);
// A name that is in no program, so that a search for it finds only him.
const BEN = "Benvolio";
const wait = { timeout: 120000 };
const data = process.platform === "darwin" ? "Library/Application Support/elastos" : ".local/share/elastos";
let other;

/** The person's name on the desktop of their own Home, in the menu behind the logo. */
async function desktop(home) {
  const desk = await readyDesktop(home, wait);
  const [logo, menu] = [desk.locator('[data-id="bar.home"]'), desk.locator('[data-panel="home-menu"]')];
  await logo.click(wait);
  const name = await menu.locator('[data-kind="heading"] .desk-cell-label').textContent(wait);
  await logo.click(wait);
  await menu.waitFor({ state: "hidden", ...wait });
  return name;
}

/** Saves the Recovery Kit in System, as the page for leaving says. */
async function saveKit(home, file) {
  const desk = await readyDesktop(home, wait);
  await desk.locator('[data-id="bar.home"]').click(wait);
  await desk.locator('[data-id="home.settings"]').click(wait);
  const app = await contentOf(desk.locator(`section.window[data-target="system"] ${CONTENT}`).last(), wait);
  // Where the app of System could not start, Home's own page stands there at once.
  const system = isDrawn(app) ? await systemPage(desk, app, "security", wait) : app;
  const security = system.locator('.settings-content.active[data-settings="security"]');
  // A press that comes before the scripts of the page does nothing. A person presses again.
  for (const end = Date.now() + wait.timeout; Date.now() < end && !(await security.isVisible());) {
    await system.locator('.settings-sidebar-item[data-settings="security"]').click(wait);
    await security.waitFor({ timeout: 2000 }).catch(() => {});
  }
  // System first looks what this kit has to hold, and says so.
  await system.locator('[data-field="recovery-note"]').filter({ hasText: /\S/ }).waitFor(wait);
  const saved = home.waitForEvent("download", wait);
  await system.locator("#recovery-download").click(wait);
  await (await saved.catch(async (error) => {
    throw new Error(`no Recovery Kit: ${await system.locator("body").innerText()}`, { cause: error });
  })).saveAs(file);
}

/** What Home itself says about its keys, asked without an account. */
const keys = (home) => home.evaluate(async () => (await fetch("/api/auth/home/lock-status", { cache: "no-store" })).json());

/** The programs that the Home on this port started from its own file, by their first word. */
function beside(port) {
  const { stdout } = spawnSync("ps", ["-axww", "-o", "pid=,ppid=,command="], { encoding: "utf8" });
  const rows = stdout.split("\n").map((line) => line.trim().match(/^(\d+) +(\d+) +(.*)$/)).filter(Boolean);
  const home = rows.find(([, , , command]) => command.endsWith(` gateway --addr localhost:${port}`));
  assert(home, `no Home runs on port ${port}`);
  return rows.filter(([, , parent]) => parent === home[1])
    .flatMap(([, , , command]) => command.split(" ").filter((word) => word.startsWith("__"))).sort();
}

/** Opens the own Home from the own place, and makes an account there. */
async function signUp(person) {
  const home = await person.homeTab();
  await attachVirtualPasskey(person.page.context(), home);
  await home.locator("#home-unlock-name").waitFor({ state: "visible", ...wait });
  const before = await keys(home);
  assert(before.locked && before.kek_backend === "passphrase-argon2id", `the new Home is not closed: ${JSON.stringify(before)}`);
  await home.locator("#home-unlock-name").fill(person.name);
  await home.locator("#home-unlock-primary").click();
  await openInstalledHomeKeys(home, "Unlock Home", wait.timeout, person.passphrase);
  assert.equal(await desktop(home), person.name);
  assert.equal((await keys(home)).locked, false);
  // Its keys are in a process of their own, and the one that talks to the browser has none.
  assert.deepEqual(beside(new URL(home.url()).port), ["__browser-front", "__key-keeper"]);
  return home;
}

try {
  await house.start();
  const anna = await house.person("Anna");
  await anna.enterSetup();
  const invited = { Anna: await anna.invites("Anna"), Ben: await anna.invites(BEN) };
  await anna.moveIn(invited.Anna);
  const annasHome = await signUp(anna);
  await anna.enterSetup();
  await anna.button("Finish and give the power up").click();
  await anna.page.getByText("The setup was finished").waitFor();

  // Anna is faster at Ben's Home than Ben.
  const ben = await house.person(BEN);
  await ben.moveIn(invited.Ben);
  const address = await ben.homeLink.getAttribute("href");
  const early = await anna.page.context().newPage();
  await attachVirtualPasskey(anna.page.context(), early);
  await early.goto(address);
  await early.locator("#home-unlock-name").fill("Anna");
  const begun = early.waitForResponse((answer) => answer.url().endsWith("/passkey/register/begin"), wait);
  await early.locator("#home-unlock-primary").click();
  assert.equal((await begun).status(), 403, "somebody else can take Ben's new Home");
  if (pictures) await early.screenshot({ path: `${pictures}/refused-at-bens-home.png` });
  await early.close();

  // Ben opens it, and Anna's own Home does not notice.
  const bensHome = await signUp(ben);
  if (pictures) await bensHome.screenshot({ path: `${pictures}/bens-home.png` });
  await annasHome.reload();
  assert.equal(await desktop(annasHome), "Anna");
  await ben.page.reload();
  await ben.page.getByText("it is closed until you open it").waitFor();
  for (const person of [anna, ben]) {
    for (const words of [person.passphrase, person.paper, person.paper.replaceAll("-", "")]) {
      assert.deepEqual(house.onDisk(words), [], `the disk has something that only ${person.name} may know`);
    }
  }

  // A program that is not the one of the signed release does not start, and the others go on.
  await house.stop();
  const bensProgram = join(folder, "places/2/home/.local/bin/elastos");
  const { size } = statSync(bensProgram);
  appendFileSync(bensProgram, "x");
  await house.start();
  await anna.page.goto(anna.address);
  await anna.homeAnswers();
  await ben.page.goto(ben.address);
  await ben.page.getByText("Your Home is stopped.").waitFor();
  await ben.button("Start my Home").click();
  await ben.refused("That did not work");
  await house.stop();
  truncateSync(bensProgram, size);

  // The next day everybody's Home is closed again, and only the own passphrase opens it.
  await house.start();
  assert.equal(house.code, undefined, "a household where somebody lives gets no new setup code");
  await ben.page.goto(ben.address);
  await ben.homeAnswers();
  await bensHome.goto(address);
  await signIn(bensHome);
  assert.equal((await keys(bensHome)).locked, true);
  await bensHome.locator("#home-keys input").first().fill(anna.passphrase);
  await bensHome.locator("#home-keys").getByRole("button", { name: "Unlock Home", exact: true }).click();
  await bensHome.locator("#home-keys p[role=status]").filter({ hasNotText: /^Home is locked/ }).waitFor(wait);
  assert.equal((await keys(bensHome)).locked, true, "Anna's passphrase opens Ben's Home");
  await openInstalledHomeKeys(bensHome, "Unlock Home", wait.timeout, ben.passphrase);
  assert.equal(await desktop(bensHome), BEN);

  // Ben saves his Recovery Kit. Then he leaves and takes his space along.
  const kit = `${folder}-kit.json`;
  await saveKit(bensHome, kit);
  assert(house.onDisk(BEN).length > 0, "the search finds what is there");
  const file = `${folder}.elastos-space`;
  await ben.leaves(file, true);
  assert.deepEqual(house.onDisk(BEN), [], "something of Ben is still here");
  await anna.page.goto(anna.address);
  await anna.homeAnswers();
  await house.stop();

  // His file opens with his passphrase or his paper, and with nothing else.
  for (const [name, secret, opens] of [
    ["anna", anna.passphrase, false], ["passphrase", ben.passphrase, true], ["paper", ben.paper, true],
  ]) {
    const to = `${folder}-${name}`;
    const opened = spawnSync(program, ["household", "open-file", file, to], { env, input: `${secret}\n`, encoding: "utf8" });
    assert.equal(opened.status === 0, opens, `${name}: ${opened.stderr}`);
    assert.equal(existsSync(to), opens);
  }

  // On another computer he puts it into a new ElastOS that nobody has started yet. It is his Home again.
  assert(!existsSync(join(`${folder}-paper`, data, "bin")), "the program is in Ben's file");
  cpSync(join(`${folder}-paper`, data), join(abroad, data), { recursive: true });
  const port = house.port + 39;
  await startAbroad(port);
  await bensHome.goto(`http://localhost:${port}/home/`);
  await signIn(bensHome);
  await openInstalledHomeKeys(bensHome, "Unlock Home", wait.timeout, ben.passphrase);
  assert.equal(await desktop(bensHome), BEN, "Ben's file did not bring his Home back");

  // His passkey stayed on the first computer. The steps of README.md make a new one, with the Recovery Kit.
  await endAbroad();
  await startAbroad(port);
  const without = await house.browser.newContext({ viewport: { width: 1000, height: 900 } });
  const late = await without.newPage();
  await attachVirtualPasskey(without, late);
  await late.goto(`http://localhost:${port}/home/`);
  await late.getByRole("button", { name: "Recover this Home with your Recovery Kit" }).click(wait);
  await late.getByText("elastos identity arm-owner-recovery").waitFor(wait);
  await late.getByLabel("Code from the terminal").fill(codeInATerminal(port));
  await late.locator("#home-recovery-file").setInputFiles(kit);
  await late.getByRole("button", { name: "Continue with passkey" }).click(wait);
  await late.locator("#home-keys input").first().fill(ben.passphrase, wait);
  await late.locator("#home-keys").getByRole("button", { name: "Unlock Home", exact: true }).click(wait);
  await late.getByRole("button", { name: "Open Home", exact: true }).click(wait);
  assert.equal(await desktop(late), BEN, "the Recovery Kit did not bring Ben's Home back");
} catch (error) {
  // What the people have in front of them now.
  for (const page of house.browser?.contexts().flatMap((context) => context.pages()) ?? []) {
    const text = await page.locator("body").innerText({ timeout: 5000 }).catch((why) => why.message);
    console.error(`== ${page.url()}\n${text.slice(0, 1500)}`);
  }
  throw error;
} finally {
  await house.end();
  await endAbroad();
}

/** Ben's Home on the other computer. */
async function startAbroad(port) {
  const log = openSync(join(abroad, "home.log"), "a");
  other = spawn(join(abroad, data, "bin/elastos"), ["gateway", "--addr", `localhost:${port}`], {
    stdio: ["ignore", log, log], env: { ...env, HOME: abroad, XDG_DATA_HOME: join(abroad, ".local/share") },
  });
  await answers(`http://localhost:${port}/healthz`);
}

async function endAbroad() {
  if (!other) return;
  const ended = new Promise((done) => other.once("exit", done));
  if (other.exitCode == null && other.kill("SIGTERM")) await ended;
}

/** The code that the command of the sign-in screen shows. It shows it only in a terminal. */
function codeInATerminal(port) {
  const command = [join(abroad, data, "bin/elastos"), "identity", "arm-owner-recovery",
    "--origin", `http://localhost:${port}`, "--rp-id", "localhost"];
  const shown = spawnSync("python3", ["-I", "-c", "import pty, sys; pty.spawn(sys.argv[1:])", ...command], {
    encoding: "utf8", timeout: wait.timeout, env: { ...env, HOME: abroad, XDG_DATA_HOME: join(abroad, ".local/share") },
  });
  const code = shown.stdout.match(/^[0-9a-f]{64}\s*$/m)?.[0].trim();
  assert(code, `no code for the recovery: ${shown.stdout}${shown.stderr}`);
  return code;
}

/** The own passkey, when Home does not know this browser any more. Then Home asks for the passphrase. */
async function signIn(home) {
  const [passkey, closed] = ["#home-unlock-person", "#home-keys"].map((id) => home.locator(`${id}:visible`));
  await passkey.or(closed).first().waitFor(wait);
  if (await passkey.isVisible()) await passkey.click();
  await closed.waitFor(wait);
}

async function answers(address) {
  const end = Date.now() + wait.timeout;
  while (!(await fetch(address).then((answer) => answer.ok, () => false))) {
    assert(Date.now() < end && other.exitCode == null, "Ben's Home did not start on another computer");
    await new Promise((done) => setTimeout(done, 200));
  }
}
