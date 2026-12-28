// How much each page of Home asks for before its first picture. Counted from
// the files, so a slow or a busy computer changes nothing here.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import test from "node:test";
import { capsules, pageFiles, pages } from "./page-files.mjs";

// Files and KiB, as many as there are now and a little room for a few lines. A
// page that needs more has to show why: Home checks the whole app for each file.
// The 2.1 line made four pages larger: Creator (waits of a sale, pools, a second
// delivery), Marketplace (purchases that are not final yet), System and Home
// (Recovery Kits by parts, web access).
const LIMITS = {
  assistant: [34, 700], browser: [24, 350], "chat-room": [13, 160],
  creator: [6, 225], custody: [12, 270], "elacity-player": [3, 60], "elacity-reader": [7, 110],
  "gba-emulator": [7, 90], home: [42, 805], "home-gui": [46, 950],
  inbox: [5, 150], library: [29, 350], marketplace: [24, 510],
  system: [27, 505], wallet: [25, 320], "wallet-metamask": [11, 240],
  "wallet-unisat": [11, 240], "wallet-walletconnect": [14, 310],
};
const html = (app) => readFileSync(join(capsules, app, "browser", "index.html"), "utf8");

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

test("no page asks for one file under two addresses", () => {
  for (const app of pages()) {
    const addresses = {};
    for (const { url } of pageFiles(app).files) (addresses[url.split("?")[0]] ||= []).push(url);
    const twice = Object.values(addresses).filter((urls) => urls.length > 1);
    assert.deepEqual(twice, [], `${app}: one file, one ?v= in every import of it`);
  }
});

test("no page preloads a module that it never imports", () => {
  for (const app of pages()) assert.deepEqual(pageFiles(app).unused, [], `${app}: a preload has the address of its import`);
});

test("the desktop's page brings its style and its template itself", () => {
  const source = readFileSync(join(capsules, "home-gui/browser/shell-core.js"), "utf8");
  const [, id] = /HOME_GUI_STYLESHEET_ID = "([^"]+)"/.exec(source);
  const [, style] = /HOME_GUI_STYLESHEET_URL = new URL\("([^"]+)"/.exec(source);
  const [, template] = /HOME_GUI_TEMPLATE_URL = new URL\("([^"]+)"/.exec(source);
  // With another id or address the desktop asks for the same file a second time.
  assert.ok(html("home-gui").includes(`<link id="${id}" rel="stylesheet" href="${style}" />`));
  assert.ok(html("home-gui").includes(`<link rel="preload" as="fetch" crossorigin href="${template}" />`));
});
