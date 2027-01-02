// How much each page of Home asks for before its first picture. Counted from
// the files, so a slow or a busy computer changes nothing here.
import assert from "node:assert/strict";
import { existsSync, readFileSync, readdirSync } from "node:fs";
import { join } from "node:path";
import test from "node:test";
import { lateFile } from "../capsules/home/browser/home-later-part.js";
import { DESKTOP, WEBSITE, capsules, fileOf, lateCalls, lateImports, pageFiles, pages } from "./page-files.mjs";

// Files and KiB, as many as there are now and a little room for a few lines. A
// page that needs more has to show why: Home checks the whole app for each file.
// home, in 3.1: the desktop and Home's own page for System stand in this page and come
// with their first opening. The desktop has a limit of its own.
// Every page has elastos-keyboard.js and the marks for the keyboard, more contrast
// and a finger in elastos-ui.css (docs/HOME_FOR_EVERYBODY.md): one file and 25 KiB. Chat
// has its photos, answers and two searches, Library has Photos and the search in all
// folders, and home the sentence that it does not answer. The sheets that wait for a first question come with that question.
// Each page brings its sentences in English and German (words.js, and
// words-client.js with the files of Home that apps load): two files, and between 15 and
// 235 KiB. They come once, not once for the page and once for its modules (docs/WORDS.md).
// The 2.1 line made four pages larger: Creator (waits of a sale, pools, a second
// delivery), Marketplace (purchases that are not final yet), System and Home
// (Recovery Kits by parts, web access).
const LIMITS = {
  assistant: [37, 840], browser: [27, 470], "chat-room": [19, 325],
  creator: [9, 305], custody: [15, 390], "elacity-player": [5, 80], "elacity-reader": [9, 140],
  "file-viewer": [10, 120], "gba-emulator": [7, 90], home: [52, 1180],
  inbox: [8, 225], library: [38, 565], marketplace: [28, 730],
  system: [29, 675], wallet: [28, 455], "wallet-walletconnect": [17, 440],
};

test("no page asks for more files or bytes before its first picture than now", () => {
  for (const app of pages()) {
    assert.ok(LIMITS[app], `${app} is a new page: give it a limit here`);
    const { files } = pageFiles(app);
    const kib = Math.ceil(files.reduce((sum, file) => sum + file.bytes, 0) / 1024);
    const [most, heaviest] = LIMITS[app];
    assert.ok(files.length <= most, `${app} asks for ${files.length} files, ${most} is the limit. ` +
      "What the first picture does not need can be fetched later: import(\"./it.js\")");
    assert.ok(kib <= heaviest, `${app} asks for ${kib} KiB, ${heaviest} is the limit`);
  }
});

test("the desktop asks for no more files or bytes than now", () => {
  const { files } = pageFiles("home", DESKTOP);
  const kib = Math.ceil(files.reduce((sum, file) => sum + file.bytes, 0) / 1024);
  assert.ok(files.length > 50 && files.every((file) => file.bytes > 0), "its files were read");
  // What draws a website is not among them: it comes with Browser's window.
  assert.ok(!files.some((file) => /service-display\.js|browser-remote-display/.test(file.url)), "the desktop brings Browser's picture");
  assert.ok(files.length <= 65 && kib <= 830, `${files.length} files with ${kib} KiB; 65 and 830 are the limits`);
});

test("the first window of Browser asks for no more files or bytes than now", () => {
  const desktop = new Set(pageFiles("home", DESKTOP).files.map(({ url }) => url));
  const files = pageFiles("home", WEBSITE).files.filter(({ url }) => !desktop.has(url));
  const kib = Math.ceil(files.reduce((sum, file) => sum + file.bytes, 0) / 1024);
  assert.ok(files.length > 5 && files.every((file) => file.bytes > 0), "its files were read");
  assert.ok(files.length <= 8 && kib <= 125, `${files.length} files with ${kib} KiB; 8 and 125 are the limits`);
});

test("every file that a page of Home asks for later is there", () => {
  let checked = 0;
  for (const app of pages()) {
    const folder = join(capsules, app, "browser");
    for (const name of readdirSync(folder, { recursive: true })) {
      if (!/\.m?js$/.test(name) || /\.test\.mjs$|(?:^|\/)vendor\//.test(name)) continue;
      for (const address of lateImports(readFileSync(join(folder, name), "utf8"))) {
        if (address === "./vendor/reown-appkit.js") continue; // built with a release and not kept here
        const file = fileOf(new URL(address, `http://home/apps/${app}/${name}`));
        assert.ok(existsSync(file), `${app}/${name} asks for ${address}, and there is no such file`);
        checked += 1;
      }
    }
  }
  assert.ok(checked >= 40, `${checked} were found`);
});

test("a conditional import checks both files, including a missing retry", () => {
  const code = 'import(tries ? `./missing.js?try=${tries}` : "./first.js?v=1")';
  assert.deepEqual(lateImports(code), ["./missing.js", "./first.js"]);
  const missing = code.replace("first.js", "missing.js");
  assert.deepEqual(lateImports(missing), ["./missing.js", "./missing.js"]);
});

function fixedImports(code) {
  const kept = [];
  for (const { argument, parameters } of lateCalls(code)) {
    // Home uses lateFile's suffix, a clock or an incremented attempt number.
    // For a conditional import check the retry arm, even if the first URL differs.
    const retry = argument.replace(/^\w+\s*\?\s*/, "").split(/\s*:\s*["'`][./]/)[0];
    const suffix = /\$\{(\w+)\}\s*`$/.exec(retry)?.[1];
    const counter = /[?&]try=\$\{(\w+)\}/.exec(retry)?.[1];
    if (retry.startsWith("`")) {
      if (suffix && parameters.slice(0, 2).includes(suffix)) continue;
      if (retry.includes("?try=${Date.now()}")) continue;
      if (counter && new RegExp("\\b" + counter + "\\s*(?:\\+\\+|\\+=\\s*1)").test(code)) continue;
    }
    kept.push(argument.replace(/^["'`]|["'`]$/g, ""));
  }
  return kept;
}

test("a fixed template or a fixed retry branch still reuses a failed address", () => {
  const share = 'lateFile((again) => import(`./home-share-file.js?v=share-one-person-1${again}`))';
  assert.deepEqual(fixedImports(share), []);
  assert.equal(fixedImports(share.replace("${again}", "")).length, 1);
  assert.equal(fixedImports(share.replace("${again}", "${1}")).length, 1);
  assert.equal(fixedImports("import('./same.js')").length, 1);
  assert.equal(fixedImports('import(tries ? `./same.js?try=1` : "./same.js")').length, 1);
});

test("lateFile changes both address forms on each retry", async () => {
  const urls = [];
  const load = lateFile((again, alone) => {
    urls.push(["./file.js?v=1" + again, "./file.js" + alone]);
    throw new Error("503");
  });
  for (let i = 0; i < 3; i++) await assert.rejects(load(), /503/);
  assert.deepEqual(urls, [
    ["./file.js?v=1", "./file.js"],
    ["./file.js?v=1&try=1", "./file.js?try=1"],
    ["./file.js?v=1&try=2", "./file.js?try=2"],
  ]);
});

test("Home's page asks again for a late file under an address of its own", () => {
  // Without this the browser answers the next press by itself, with the failure that it kept.
  const folder = join(capsules, "home", "browser");
  const once = new Set([
    "./home-copied.js", // it takes copies back while somebody signs out; the next sign-in loads the page anew
    "./home-recovery-kit.js", // the page says that it has to be loaded again
  ]);
  const kept = [];
  for (const name of readdirSync(folder, { recursive: true })) {
    // The words are made, and say in English what they cannot say otherwise.
    if (!/\.js$/.test(name) || /(?:^|\/)(?:vendor\/|words(?:-client)?\.js$)/.test(name)) continue;
    const code = readFileSync(join(folder, name), "utf8");
    for (const address of fixedImports(code)) if (!once.has(address)) kept.push(`${name}: ${address}`);
  }
  assert.deepEqual(kept, [], "use lateFile of home-later-part.js");
});

test("no page asks for one file under two addresses", () => {
  for (const [app, ...parts] of [...pages().map((name) => [name]), ["home", DESKTOP, WEBSITE]]) {
    const addresses = {};
    const asked = [pageFiles(app), ...parts.map((later) => pageFiles(app, later))].flatMap(({ files }) => files);
    for (const url of new Set(asked.map((file) => file.url))) (addresses[url.split("?")[0]] ||= []).push(url);
    const twice = Object.values(addresses).filter((urls) => urls.length > 1);
    assert.deepEqual(twice, [], `${app}: one file, one ?v= in every import of it`);
  }
});

test("no page preloads a module that it never imports", () => {
  for (const app of pages()) assert.deepEqual(pageFiles(app).unused, [], `${app}: a preload has the address of its import`);
});
