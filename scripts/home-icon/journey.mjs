// The way of a person with the icon, from the download to its removal, with
// the real program, its real page in a real browser and a stand-in for Home:
//   node journey.mjs PROGRAM FAKE_HOME [FOLDER_FOR_PICTURES]
// PROGRAM is a built elastos-home-icon, FAKE_HOME the example fake_home of the
// same crate. Everything lives in a folder of its own; nothing of the person
// who runs this is touched.
import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import { createHash, generateKeyPairSync, sign } from "node:crypto";
import { chmodSync, copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { homedir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { productSmokeLaunchOptions, requireProductSmokePlaywright } from "../product-smoke-browser.mjs";

const [program, fakeHome, pictures] = process.argv.slice(2).map((path) => resolve(path));
assert.ok(program && fakeHome, "usage: journey.mjs PROGRAM FAKE_HOME [FOLDER_FOR_PICTURES]");
const { chromium } = requireProductSmokePlaywright();
const here = dirname(new URL(import.meta.url).pathname);
const mac = process.platform === "darwin";
const HOME_URL = "http://localhost:8090/home/";

const root = mkdtempSync(join(homedir(), ".icon-journey-"));
const data = join(root, mac ? "Library/Application Support/elastos" : ".local/share/elastos");
const own = join(data, "../elastos-home-icon");
const homeProgram = join(root, ".local/bin/elastos");
const signIn = mac ? join(root, "Library/LaunchAgents/com.elacitylabs.elastos.home.plist")
  : join(root, ".config/autostart/com.elacitylabs.elastos.home.desktop");
const opened = join(root, "opened");
const said = () => existsSync(join(data, "said")) ? readFileSync(join(data, "said"), "utf8").trim().split("\n") : [];
const addresses = () => existsSync(opened) ? readFileSync(opened, "utf8").trim().split("\n") : [];

async function until(what, found) {
  for (let turn = 0; turn < 600; turn += 1) {
    const value = await found();
    if (value) return value;
    await new Promise((later) => setTimeout(later, 50));
  }
  assert.fail(`it did not come: ${what}; ${JSON.stringify({ said: said(), addresses: addresses() })}`);
}

// ---- The maker: one signed release, served from this computer.
const sha = (bytes) => createHash("sha256").update(bytes).digest("hex");
const key = generateKeyPairSync("ed25519");
function did() {
  const raw = Buffer.concat([Buffer.from([0xed, 0x01]), key.publicKey.export({ type: "spki", format: "der" }).subarray(-32)]);
  const letters = "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";
  let number = BigInt(`0x${raw.toString("hex")}`);
  let text = "";
  while (number > 0n) { text = letters[Number(number % 58n)] + text; number /= 58n; }
  return `did:key:z${text}`;
}
const ordered = (value) => Array.isArray(value) ? value.map(ordered)
  : value && typeof value === "object" ? Object.fromEntries(Object.keys(value).sort().map((name) => [name, ordered(value[name])])) : value;
function sealed(payload, domain) {
  const digest = createHash("sha256").update(`${domain}\0${JSON.stringify(ordered(payload))}`).digest();
  return Buffer.from(JSON.stringify({ payload, signature: sign(null, digest, key.privateKey).toString("hex"), signer_did: did() }));
}
const platform = mac ? "aarch64-darwin" : process.arch === "arm64" ? "aarch64-linux" : "x86_64-linux";
const homeBytes = readFileSync(fakeHome);
const installer = readFileSync(join(here, "../install.sh"));
const release = sealed({ schema: "elastos.release/v1", version: "3.1.0", channel: "stable", installer_sha256: sha(installer),
  platforms: { [platform]: { binary: { cid: "bafy", sha256: sha(homeBytes), size: homeBytes.length } } } }, "elastos.release.v1");
const head = sealed({ schema: "elastos.release.head/v1", version: "3.1.0", channel: "stable", latest_release_cid: "bafy",
  release_sha256: sha(release) }, "elastos.release.head.v1");
const files = { "/release-head.json": head, "/release.json": release, "/install.sh": installer, [`/artifacts/elastos-${platform}`]: homeBytes };
// The first answer is a changed release; the large file waits half way until told.
let wrong = true;
let goOn;
const half = new Promise((resolve) => { goOn = resolve; });
const maker = createServer(async (request, response) => {
  const body = files[request.url];
  if (!body) { response.writeHead(404).end(); return; }
  if (request.url === "/release.json" && wrong) { response.end(Buffer.concat([body, Buffer.from(" ")])); return; }
  response.writeHead(200, { "Content-Length": body.length });
  if (request.url.startsWith("/artifacts/")) {
    response.write(body.subarray(0, Math.floor(body.length * 0.62)));
    await half;
    response.end(body.subarray(Math.floor(body.length * 0.62)));
  } else response.end(body);
});
await new Promise((ready) => maker.listen(0, "127.0.0.1", ready));

// ---- The download, in the folder where a browser puts it.
const download = join(root, "Downloads/ElastOS Home");
// On a Mac the program outside an app stays where it is: a whole app would go
// into the folder of apps of the person who runs this.
const exe = join(download, "elastos-home-icon");
const makerFile = join(download, "maker.json");
mkdirSync(download, { recursive: true });
copyFileSync(program, exe);
chmodSync(exe, 0o755);
writeFileSync(makerFile, JSON.stringify({ maintainer_did: did(), publisher_gateway: `http://127.0.0.1:${maker.address().port}` }));
const opener = join(root, "opener");
writeFileSync(opener, `#!/bin/sh\necho "$1" >> '${opened}'\n`);
chmodSync(opener, 0o755);
const env = { HOME: root, PATH: "/usr/bin:/bin", BROWSER: opener, USER: "journey", FAKE_HOME_PORT: new URL(HOME_URL).port,
  ...(process.env.JOURNEY_BUS ? { DBUS_SESSION_BUS_ADDRESS: process.env.JOURNEY_BUS } : {}) };
const processes = [];
function icon(path, ...words) {
  const child = spawn(path, words, { env, stdio: ["ignore", "inherit", "inherit"] });
  child.over = new Promise((ended) => child.on("exit", (code) => ended(code)));
  processes.push(child);
  return child;
}
/** What `home` runs right now, by its own record. */
const homePid = () => {
  try { return JSON.parse(readFileSync(join(data, "gateway-runtime-coords.json"), "utf8")).pid; } catch { return 0; }
};

/** The event that a Mac sends to a program at sign-out, and its answer. */
const CANCELLED = -128;
function signOut(pid) {
  const asks = `ObjC.import("Foundation");
    const four = (word) => [...word].reduce((all, one) => all * 256 + one.charCodeAt(0), 0);
    const kind = $.NSAppleEventDescriptor;
    const event = kind.appleEventWithEventClassEventIDTargetDescriptorReturnIDTransactionID(
      four("aevt"), four("quit"), kind.descriptorWithProcessIdentifier(${pid}), -1, 0);
    const wrong = Ref();
    const answer = event.sendEventWithOptionsTimeoutError($.NSAppleEventSendWaitForReply, 60, wrong);
    const said = answer.isNil() ? null : answer.paramDescriptorForKeyword(four("errn"));
    answer.isNil() ? wrong[0].code : said.isNil() ? 0 : said.int32Value`;
  const child = spawn("/usr/bin/osascript", ["-l", "JavaScript", "-e", asks], { stdio: ["ignore", "pipe", "inherit"] });
  let text = "";
  child.stdout.on("data", (part) => { text += part; });
  return new Promise((ended) => child.on("close", () => ended(Number(text.trim() || NaN))));
}

const browser = await chromium.launch(productSmokeLaunchOptions());
const views = await Promise.all([[1440, 900], [390, 844]].map(async ([width, height]) => {
  const page = await browser.newPage({ viewport: { width, height }, deviceScaleFactor: 2, colorScheme: "dark" });
  page.on("pageerror", (error) => assert.fail(`the page broke: ${error}`));
  return page;
}));
const [page, phone] = views;
let shots = 0;
async function shoot(name) {
  shots += 1;
  if (!pictures) return;
  mkdirSync(pictures, { recursive: true });
  await page.screenshot({ path: join(pictures, `icon-${shots}-${name}.png`) });
  await phone.screenshot({ path: join(pictures, `icon-${shots}-${name}-phone.png`) });
}
async function follow(address) {
  await page.goto(address);
  // The address in the command worked once; the second window takes the page's own.
  assert.equal((await page.request.get(address.split("#")[0], { maxRedirects: 0 })).status(), 410);
  await phone.goto(page.url());
}
const title = (text) => Promise.all(views.map((view) => view.locator("h1:visible", { hasText: text }).waitFor()));
const press = (name) => page.getByRole("button", { name, exact: true }).click();

try {
  // 1. The download is opened. Nothing is on this computer yet.
  const first = icon(exe);
  await until("the page", () => addresses().length === 1);
  await follow(addresses()[0]);
  await title("Your own Home.");
  assert.equal(await page.getByRole("switch").isChecked(), true);
  assert.ok(!existsSync(homeProgram) && !existsSync(signIn), "something came without a press");
  await shoot("install");

  // 2. A release that its maker did not sign changes nothing.
  await press("Install");
  await title("This Home is not from its maker");
  assert.ok(!existsSync(homeProgram) && !existsSync(data));
  await shoot("not-from-its-maker");
  wrong = false;

  // 3. One press more, and Home moves in. The page then shows Home itself.
  await press("Try again");
  await title("Home is moving in");
  await page.getByText(/Step 2 of 4 · .* of /).waitFor();
  // The bar moves there; the picture shows it when it has arrived.
  await Promise.all(views.map((view) => view.waitForFunction(() => {
    const [bar, part] = ["#bar", "#bar i"].map((name) => document.querySelector(name).getBoundingClientRect().width);
    return part / bar > 0.605;
  })));
  await shoot("moving-in");
  goOn();
  await page.waitForURL(HOME_URL);
  assert.equal(await page.title(), "Home");
  await phone.locator("#title:visible:has-text('Home is running'), #lost:visible").waitFor();
  assert.equal(views.filter((view) => view.url() === HOME_URL).length, 1);
  assert.deepEqual(said().slice(0, 5),
    ["install-release --check", "install-release", "principal-root-upgrade", "setup", "home --browser --no-open"]);
  assert.ok(readFileSync(signIn, "utf8").includes("--quiet"));
  assert.equal(addresses().length, 1, "a second page of Home was opened");

  // 4. The program has put itself among the apps, and the download can go.
  //    Home went on all the time.
  const homeWas = await until("Home", homePid);
  let settled;
  if (mac) {
    settled = exe;
  } else {
    assert.equal(await first.over, 0);
    settled = join(own, "elastos-home-icon");
    rmSync(download, { recursive: true });
  }
  assert.ok(readFileSync(signIn, "utf8").includes(settled), "sign-in starts another program");
  await until("the program at its place", () => existsSync(join(own, "door.json")));

  // 5. The icon again: Home's page, from the program that runs already.
  assert.equal(await icon(settled).over, 0);
  await until("Home's page", () => addresses().at(-1) === HOME_URL);
  assert.equal(homePid(), homeWas, "Home was started a second time");

  // 6. Its own page: it runs; stop it; start it.
  assert.equal(await icon(settled, "--page").over, 0);
  await until("the page", () => addresses().length === 3);
  await follow(addresses()[2]);
  await title("Home is running");
  await page.getByText("Version 3.1.0").waitFor();
  await shoot("running");
  // On Linux the download has exited. Its replacement sees the first crash.
  if (!mac) {
    for (let restart = 1; restart <= 2; restart++) {
      const prior = homePid();
      writeFileSync(join(data, "slow"), "");
      writeFileSync(join(data, "crash"), "");
      await title("Home stopped by itself and is starting again");
      rmSync(join(data, "slow"));
      await title("Home is running");
      assert.ok(homePid() && homePid() !== prior);
      assert.equal(said().filter((line) => line.startsWith("home --browser")).length, restart + 1);
    }
  }
  await press("Stop Home");
  await title("Home is stopped");
  assert.equal(said().at(-1), "controller ended");
  await shoot("stopped");
  await page.getByRole("switch").click({ force: true });
  await until("the switch", () => !existsSync(signIn));
  await page.getByRole("switch").click({ force: true });
  await until("the switch", () => existsSync(signIn));

  // 7. Another program is in Home's place: said in words, and tried again.
  writeFileSync(join(data, "fail-home"), "Port 8090 is in use, perhaps by another Home on this computer.");
  await press("Start Home");
  await title("Another program is in Home's place");
  await shoot("could-not-start");
  rmSync(join(data, "fail-home"));
  await press("Try again");
  await title("Home is running");

  // A Mac asks at sign-out as here, and waits for the answer. Home did not
  // stop: the sign-out is cancelled. Home stopped: it goes on.
  if (mac) {
    writeFileSync(join(data, "again"), "");
    assert.equal(await signOut(first.pid), CANCELLED, "the sign-out went on or got no answer");
    await title("Home did not stop");
    assert.equal(first.exitCode, null);
    rmSync(join(data, "again"));
    assert.equal(await signOut(first.pid), 0);
    assert.equal(await first.over, 0);
    assert.equal(homePid(), 0, "Home was left behind");
    icon(settled, "--page");
    const known = addresses().length;
    await until("the page", () => addresses().length > known);
    await follow(addresses().at(-1));
    await title("Home is stopped");
    await press("Start Home");
    await title("Home is running");
  }

  // 8. The program ends badly; Home goes on; the next one finds it.
  const before = homePid();
  const { pid } = await until("the running program", () => {
    const list = spawnSync("ps", ["-axo", "pid=,command="], { encoding: "utf8" }).stdout.split("\n");
    const line = list.find((one) => one.includes(settled));
    return line && { pid: Number(line.trim().split(" ")[0]) };
  });
  process.kill(pid, "SIGKILL");
  await until("its end", () => { try { process.kill(pid, 0); return false; } catch { return true; } });
  assert.equal(homePid(), before);
  const next = icon(settled, "--quiet");
  await until("the next program", () => existsSync(join(own, "door.json"))
    && !readFileSync(join(own, "door.json"), "utf8").includes(new URL(page.url()).pathname.slice(1, -1)));
  const old = page.url();
  await icon(settled, "--remove").over;
  await until("the question", () => addresses().at(-1).endsWith("#remove"));
  assert.notEqual(new URL(old).port, new URL(addresses().at(-1)).port);

  // 9. Removing: the question first, then the words for everything.
  await follow(addresses().at(-1));
  await phone.goto(`${page.url()}`);
  await title("Remove Home from this computer?");
  await shoot("remove");
  await Promise.all(views.map((view) => view.getByText("Delete everything").first().click()));
  assert.equal(await page.locator("#yes").isDisabled(), true);
  await page.locator("#typed").fill("delete");
  assert.equal(await page.locator("#yes").isDisabled(), true);
  await shoot("remove-everything");
  await page.locator("#typed").fill("delete everything");
  assert.equal(await page.locator("#yes").isEnabled(), true);
  await press("Keep Home");
  await press("Remove Home…");
  await page.locator("#remove").waitFor();
  assert.equal(await page.locator('input[value="keep"]').isChecked(), true);
  assert.equal(await page.locator("#typed").inputValue(), "");
  await page.getByText("Delete everything").first().click();
  assert.equal(await page.locator("#yes").isDisabled(), true);
  assert.equal(homePid(), before, "a question stopped Home");
  mkdirSync(join(data, "Users/me"), { recursive: true });
  writeFileSync(join(data, "Users/me/photo.jpg"), "mine");
  writeFileSync(join(root, ".zprofile"), 'export PATH="$HOME/.local/bin:$PATH" # Added by the ElastOS installer\n');
  await page.getByText("Keep my things here").click();
  await press("Remove Home");
  await title("Home is removed");
  await shoot("removed");
  assert.equal(await next.over, 0);
  assert.equal(readFileSync(join(data, "Users/me/photo.jpg"), "utf8"), "mine");
  for (const path of [homeProgram, own, signIn, join(data, "capsules"), join(data, "components.json"),
    join(root, ".local/share/applications/com.elacitylabs.elastos.home.desktop")]) {
    assert.ok(!existsSync(path), `${path} stayed`);
  }
  console.log(`ok: ${shots} moments, from the download to its removal`);
} finally {
  await browser.close();
  maker.close();
  // After a failure Home and the program at its place can still be there.
  const last = join(own, "elastos-home-icon");
  rmSync(join(data, "again"), { force: true });
  rmSync(join(data, "slow"), { force: true });
  if (existsSync(join(own, "door.json"))) await icon(existsSync(last) ? last : program, "--quit").over;
  await until("the end of the program", () => !existsSync(join(own, "door.json")));
  for (const child of processes) if (child.exitCode === null) child.kill("SIGTERM");
  await Promise.all(processes.map((child) => child.exitCode === null ? child.over : 0));
  rmSync(root, { recursive: true, force: true });
}
