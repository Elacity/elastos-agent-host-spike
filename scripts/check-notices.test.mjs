import assert from "node:assert/strict";
import { cpSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { execFileSync } from "node:child_process";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { pathToFileURL } from "node:url";
import test from "node:test";

const root = new URL("../", import.meta.url);
const read = file => readFileSync(new URL(file, root), "utf8");
const files = execFileSync("git", ["ls-files", "--cached", "--others", "--exclude-standard", "-z"], {cwd: root, encoding: "utf8", maxBuffer: 8 * 1024 * 1024}).split("\0");

test("every game in the tree has its full terms, and a release packs no other", () => {
  const parts = JSON.parse(read("scripts/notices/parts.json"));
  const part = path => parts[read("scripts/notices/files.sha256").match(new RegExp(`^[0-9a-f]{64}  (\\S+)  ${path}$`, "m"))?.[1]];
  const games = files.filter(path => /\.gbc?a?$/i.test(path));
  assert.deepEqual(games, ["capsules/gba-nonogram/nonogram.gba"]);
  for (const path of games) {
    const { open, licence, texts } = part(path);
    assert.ok(!open && !/OPEN/.test(licence) && texts.length, path);
    assert.match(read(dirname(path) + "/LICENSE"), /Permission is hereby granted[\s\S]+WITHOUT WARRANTY/);
  }
  const folders = games.map(path => dirname(path).replace("capsules/", ""));
  const catalogue = JSON.parse(read("components.json")).external;
  const packed = read("scripts/publish-release.sh").split("UNIVERSAL_APPS=(")[1].split(")")[0].trim().split(/\s+/);
  for (const names of [Object.keys(catalogue), packed]) {
    assert.deepEqual(names.filter(name => name.startsWith("gba-") && name !== "gba-emulator"), folders);
  }
});

test("the home landscape, the marks of the wallets and the page of Creator say whose they are", () => {
  const notices = JSON.parse(read("capsules/home/browser/settings/assets/notices.json"));
  const shown = name => notices.find(part => part.name.includes(name));
  const landscape = read("capsules/home/browser/gui/SOURCE.md");
  assert.match(landscape, /Anders Alm of the ElastOS team\s+made it/);
  assert.equal(shown("wallpaper.webp").licence, "MIT");
  assert.ok(shown("wallpaper.webp").terms.includes(read("LICENSE")));
  const marks = shown("MetaMask");
  assert.equal(marks.licence, "Trade marks of their owners");
  assert.match(marks.terms.join("\n"), /MetaMask, UniSat and WalletConnect are trade marks of their owners/);
  for (const record of [landscape, ...marks.terms]) assert.doesNotMatch(record, /OPEN/);
  assert.equal(shown("Home · file pictures · window signs").licence, "MIT");
  // Only what a test reads may still wait for its terms.
  for (const part of notices.filter(({ licence, open }) => /OPEN/.test(licence + (open || "")))) assert.match(part.name, / · fixture$/);
  // Creator's page came from a project of our own, and says so where it names it.
  const creator = read("docs/CREATOR_PAGE.md").replace(/\s+/g, " ");
  assert.match(creator, /dkms is an earlier project of Elacity\. Its Creator UI is our own work, and what comes from it here is under the licence of this project, MIT\. This is a faithful structural port of the dkms Creator UI/);
});

test("the emulator and example carry the pinned engine source and complete MPL", () => {
  for (const path of ["capsules/gba-emulator/engine", "examples/gba-viewer/page/browser"]) {
    const mpl = read("third-party/selkies/upstream/LICENSE");
    if (path.startsWith("examples/")) assert.ok(read(path + "/UPSTREAM.md").includes(mpl));
    else assert.equal(read(path + "/MPL-2.0.txt"), mpl);
    assert.match(read(path + "/UPSTREAM.md"), /https:\/\/github.com\/thenick775\/mgba\/tree\/67036729f29589a428c7568ce68c5ee88ac89d46/);
  }
});

test("every Inter copy carries the same credit, subset source and full terms", () => {
  const master = "capsules/_shared/fonts/";
  const copies = files.filter(path => path.endsWith("/Inter-latin-var.woff2"));
  assert.ok(copies.length > 1);
  for (const path of copies) {
    for (const name of ["Inter-SOURCE.txt", "OFL.txt"]) {
      if (path.startsWith("examples/")) {
        assert.ok(read(dirname(path) + "/../../UPSTREAM.md").includes(read(master + name)));
      } else assert.equal(read(dirname(path) + "/" + name), read(master + name));
    }
  }
  assert.match(read(master + "Inter-SOURCE.txt"), /4\.001.*66647c0bb/);
  assert.match(read(master + "OFL.txt"), /Copyright 2016 The Inter Project Authors[\s\S]+DISCLAIMER/);
});

test("pictures have records at their current locations", () => {
  for (const [folder, names] of [
    ["capsules/file-viewer/browser/icons", ["icon.svg"]],
    ["scripts/fixtures/former-pages/library/browser/icons", ["photo-chosen.svg", "photo-broken.svg", "sidebar-photos.svg"]],
    ["elastos/crates/elastos-photo/tests/files", ["photo.rgb"]],
    ["scripts/fixtures/file-viewer", ["two.heic", "two.jp2"]],
    ["capsules/_shared", ["connection-wallet.png", "connection-metamask.png", "connection-unisat.png", "connection-walletconnect.png"]],
    ["capsules/home/browser/gui", ["wallpaper.webp"]],
  ]) {
    const record = read(folder + (folder === "capsules/_shared" ? "/connection-SOURCE.md" : "/SOURCE.md"));
    for (const file of names) assert.ok(record.includes(file), file);
    assert.match(record, /[0-9a-f]{10}/);
    assert.match(record, /MIT|OPEN/);
  }
});

test("About opens local notices for the copied parts", () => {
  const page = read("capsules/home/browser/settings/index.html");
  assert.match(page, /<section [^>]*data-settings="about"[\s\S]*?<button id="open-notices"[^>]*data-say="system.licences"[\s\S]*?<dialog id="notices"/);
  const notices = read("capsules/home/browser/settings/assets/notices.json");
  for (const word of ["Inter", "mGBA", "MetaMask", "pdfjs-dist", "iroh-base", "Nonogram Advance", "Anders Alm"]) assert.ok(notices.includes(word), word);
});

test("new media and vendored code need individual records, even for identical bytes", async () => {
  const { checkNotices } = await import("./check-notices.mjs");
  checkNotices(files.filter(Boolean));
  for (const path of ["app/font.woff2", "other/mark.SVG", "test/sound.ogg", "other/vendor/new/main.js", "third-party/new/package.json", "app/part.min.js"]) {
    assert.throws(() => checkNotices([...files, path]), error => error.message.includes(path), path);
  }
});

test("changed bytes, incomplete package records and stale Home notices each fail the check", async t => {
  const folder = mkdtempSync(join(tmpdir(), "notice-check-"));
  t.after(() => rmSync(folder, {recursive: true, force: true}));
  const home = "capsules/home/browser/settings/assets/notices.json";
  const put = (name, text) => writeFileSync(join(folder, name), text);
  mkdirSync(join(folder, dirname(home)), {recursive: true});
  mkdirSync(join(folder, "scripts/notices"), {recursive: true});
  cpSync(new URL("scripts/check-notices.mjs", root), join(folder, "scripts/check-notices.mjs"));
  put("scripts/notices/parts.json", JSON.stringify({project: JSON.parse(read("scripts/notices/parts.json")).project}));
  put("scripts/notices/files.sha256", read("scripts/notices/files.sha256").match(/^.*  project  LICENSE$/m)[0]);
  put("scripts/release-upstream-recipes.json", '{"recipes":[]}');
  put("LICENSE", read("LICENSE"));
  put("Cargo.lock", '[[package]]\nname = "example"\nversion = "1"\nsource = "registry+https://github.com/rust-lang/crates.io-index"\n');
  put("scripts/notices/crates.tsv", "example\t1\tMIT\n");
  put("package.json", '{"dependencies":{"example":"1"}}');
  put("package-lock.json", '{"packages":{"node_modules/example":{"version":"1","resolved":"https://example.org","integrity":"sha512-test","license":"MIT"}}}');
  const { checkNotices } = await import(pathToFileURL(join(folder, "scripts/check-notices.mjs")));
  const check = write => checkNotices(["LICENSE", "Cargo.lock", "package.json", "package-lock.json"], write);
  check(true);
  check();
  for (const [file, change, reason] of [
    ["LICENSE", text => text + "!", /LICENSE: source record differs/],
    ["Cargo.lock", text => text.replace('"1"', '"2"'), /missing source and licence for example@2/],
    ["scripts/notices/crates.tsv", text => text.replace("MIT", ""), /Incomplete crate notice/],
    ["package-lock.json", text => text.replace("MIT", ""), /incomplete package record for node_modules\/example/],
    [home, () => "[]\n", /notices.json: refresh/],
  ]) {
    const original = readFileSync(join(folder, file), "utf8");
    put(file, change(original));
    assert.throws(() => check(), reason, file);
    put(file, original);
  }
});

test("a person can retry, switch licences, close and reopen without another read", async () => {
  const base = "capsules/home/browser/settings/";
  const elements = new Map();
  function querySelector(selector) {
    if (!elements.has(selector)) elements.set(selector, {
      querySelector, selectedIndex: 0,
      addEventListener(event, handler) { this[event] = handler; },
      replaceChildren(...items) { this.items = items; },
      showModal() { this.open = true; },
      close() { this.open = false; },
    });
    return elements.get(selector);
  }
  const requests = [];
  const { bindNotices } = await import(new URL(base + "notices.mjs", root));
  bindNotices({ querySelector, createElement: () => ({}) }, async path => {
    requests.push(path);
    return { ok: requests.length > 1, json: () => JSON.parse(readFileSync(new URL(path), "utf8")) };
  });
  const panel = querySelector("#notices");
  const button = querySelector("#open-notices");
  const select = querySelector("select");
  const body = querySelector("pre");
  await button.click();
  assert.equal(panel.open, true);
  assert.equal(querySelector("[role=status]").textContent, "Home could not load the licences.");
  assert.equal(querySelector("[data-retry]").hidden, false);
  await querySelector("[data-retry]").click();
  assert.equal(select.hidden, false);
  assert.equal(body.hidden, false);
  for (const [name, source] of [
    ["Inter", "capsules/_shared/fonts/OFL.txt"],
    ["mGBA", "capsules/gba-emulator/engine/MPL-2.0.txt"],
    ["pdfjs-dist", "capsules/file-viewer/browser/reading/vendor/pdfjs/LICENSE"],
    ["Nonogram Advance", "capsules/gba-nonogram/LICENSE"],
    ["Nonogram Advance", "capsules/gba-nonogram/ATTRIBUTION.md"],
    ["qrcode", "capsules/wallet-walletconnect/browser/qrcode.LICENSE"],
    ["@walletconnect/ethereum-provider", "capsules/wallet-walletconnect/vendor/LICENSES.txt"],
    ["iroh-relay", "elastos/vendor/iroh-base/LICENSE-MIT"],
    ["iroh-relay", "elastos/vendor/iroh-base/LICENSE-APACHE"],
    ["iroh-relay", "elastos/vendor/iroh-relay/LICENSE-BSD3"],
    ...readdirSync(new URL("third-party/selkies/licenses/", root)).map(file => ["Selkies", "third-party/selkies/licenses/" + file]),
  ]) {
    select.selectedIndex = select.items.findIndex(item => item.textContent.startsWith(name));
    select.change();
    assert.ok(body.textContent.includes(read(source)), name);
    assert.ok(!body.textContent.includes(source), name);
    assert.ok(body.textContent.includes("https://"));
  }
  querySelector("[data-close]").click();
  assert.equal(panel.open, false);
  await button.click();
  assert.equal(panel.open, true);
  assert.deepEqual(requests, Array(2).fill(new URL(base + "assets/notices.json", root).href));
});

test("release notices identify both Linux bundles, archive members and local licence text", async () => {
  const { releaseNotices } = await import("./check-notices.mjs");
  const { recipes } = JSON.parse(read("scripts/release-upstream-recipes.json"));
  const notices = releaseNotices(recipes);
  const source = name => notices.find(item => item.name === name).source;
  for (const recipe of recipes.filter(r => r.component === "llama-server")) {
    const { platform, source: input } = recipe;
    for (const value of input.url ? [input.url] : [platform, input.path, input.checksum]) {
      assert.ok(source("llama-server").includes(value), value);
    }
  }
  for (const recipe of recipes.filter(r => r.component === "node")) {
    assert.ok(source("node").includes(recipe.root + "/LICENSE"));
  }
  assert.doesNotMatch(source("node"), /^LICENSE$/m);
  const local = "scripts/build/licenses/libcap-LICENSE.txt";
  assert.ok(notices.find(item => item.name === "crosvm").terms.includes(read(local)));
  assert.ok(!source("crosvm").includes(local));
  const recipe = recipes.find(r => r.component === "crosvm");
  recipe.license.files.find(file => file.source.path === local).source.checksum = "sha256:" + "0".repeat(64);
  assert.throws(() => releaseNotices([recipe]), /unverified licence/);
});

test("a release input needs a version, source and licence file", async () => {
  const { releaseNotices } = await import("./check-notices.mjs");
  const item = JSON.parse(read("scripts/release-upstream-recipes.json")).recipes[0];
  for (const field of ["source", "version", "license"]) {
    assert.throws(() => releaseNotices([{ ...item, [field]: undefined }]), /incomplete release notice/);
  }
  assert.throws(() => releaseNotices([{...item, license: {...item.license, files: []}}]), /incomplete release notice/);
  const other = {...item, platform: "other", license: {...item.license, spdx_id: "different"}};
  assert.throws(() => releaseNotices([item, other]), /inconsistent release licences/);
});

test("the release stager places source and terms next to the built emulator", async t => {
  const folder = mkdtempSync(join(tmpdir(), "notice-package-"));
  t.after(() => rmSync(folder, {recursive: true, force: true}));
  const game = "capsules/gba-emulator";
  for (const name of ["engine/UPSTREAM.md", "engine/MPL-2.0.txt", "capsule.json", "icons"]) {
    cpSync(new URL(game + "/" + name, root), join(folder, game, name), {recursive: true});
  }
  mkdirSync(join(folder, "scripts"));
  writeFileSync(join(folder, "scripts/build-component-capsule.sh"),
    '#!/bin/sh\nprintf fixture > "$1/gba-emulator.component.wasm"\n', {mode: 0o755});
  execFileSync("bash", ["-euc", `
    source scripts/publish-release.sh
    cd "$1"
    ensure_rust_target_installed() { return 0; }
    stage_wasm_capsule gba-emulator capsules/gba-emulator staged
  `, "stage", folder], {cwd: root});
  for (const name of ["UPSTREAM.md", "MPL-2.0.txt"]) {
    assert.equal(readFileSync(join(folder, "staged", name), "utf8"), read(game + "/engine/" + name));
  }
});

test("each connection picture travels with the same source table", () => {
  for (const path of files.filter(file => file.endsWith("/connection-metamask.png"))) {
    assert.equal(read(dirname(path) + "/connection-SOURCE.md"), read("capsules/_shared/connection-SOURCE.md"));
  }
});
