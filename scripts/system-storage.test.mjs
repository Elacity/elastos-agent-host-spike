import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { homesOwnPageQuery } from "../capsules/home/browser/home-own-page.js";
import { bindStorage } from "../capsules/home/browser/settings/storage-section.js";

function fixture(request) {
  const nodes = new Map();
  const node = id => {
    if (!nodes.has(id)) nodes.set(id, { hidden: false, addEventListener(event, call) { this[event] = call; } });
    return nodes.get(id);
  };
  const opened = [];
  const load = bindStorage({ querySelector: node }, request, target => opened.push(target));
  return { node, load, opened };
}

test("Storage explains when models and stored copies can be fetched again before cleanup", () => {
  const html = readFileSync(new URL("../capsules/home/browser/settings/index.html", import.meta.url), "utf8");
  const help = html.match(/data-say="system.storage_cache_help">([^<]+)/)[1];
  assert.match(help, /Files you keep stay here\./);
  assert.match(help, /only if they are still available/);
  const models = html.match(/data-say="system.storage_models_help">([^<]+)/)[1];
  assert.match(models, /checks whether anyone is using the model/);
  assert.match(models, /download it again only if it is still available/);
});

test("Storage reports capacity, keeps cleanup a choice and refreshes after making room", async () => {
  const path = "../capsules/home/browser/settings/";
  const html = readFileSync(new URL(path + "index.html", import.meta.url), "utf8");
  assert.equal(html.match(/data-settings="storage"/g)?.length, 2);
  assert.deepEqual(homesOwnPageQuery("storage"), { view: "page", settings: "storage" });
  const space = { available: 1e9, total: 100e9, usable: 0, level: "full", trash: 1234, models: 2e9 };
  const ui = fixture(async () => space);
  await ui.load();
  assert.match(ui.node("#storage-free").textContent, /1\.00 GB/);
  assert.match(ui.node("#storage-state").textContent, /Make room/);
  assert.match(ui.node("#storage-state").textContent, /needs 2 GiB free/);
  assert.match(ui.node("#storage-trash").textContent, /1\.2 KB/);
  assert.match(ui.node("#storage-models").textContent, /2\.00 GB/);
  assert.deepEqual(ui.opened, []);
  ui.node("#storage-library").click();
  ui.node("#storage-manage").click();
  assert.deepEqual(ui.opened, ["library", "models"]);
  Object.assign(space, { level: "fine", available: 16e9, usable: 13e9 });
  await ui.node("#storage-refresh").click();
  assert.match(ui.node("#storage-free").textContent, /16\.00 GB/);
  assert.doesNotMatch(ui.node("#storage-state").textContent, /Make room/);
});

test("a failed read offers another look and a late one cannot replace the latest count", async () => {
  let release;
  const first = new Promise(resolve => { release = resolve; });
  const answers = [first, null, { level: "low", total: 100e9, available: 7e9, usable: 4e9 }];
  const ui = fixture(async () => answers.shift());
  const late = ui.load();
  await ui.load();
  assert.match(ui.node("#storage-state").textContent, /try again/i);
  assert.match(ui.node("#storage-state").textContent, /Look again/);
  await ui.node("#storage-refresh").click();
  release({ level: "fine", total: 100e9, available: 20e9, usable: 17e9 });
  await late;
  assert.match(ui.node("#storage-free").textContent, /7\.00 GB/);
  assert.match(ui.node("#storage-state").textContent, /nearly full/);
});

test("a failed count points back to the available check without reporting a disk failure", async () => {
  const ui = fixture(async action => action === "cache" ? null :
    { available: 6e9, total: 100e9, usable: 3e9, level: "low", cache_available: true });
  await ui.load();
  await ui.node("#storage-check").click();
  assert.equal(ui.node("#storage-check").disabled, false);
  assert.match(ui.node("#storage-copies").textContent, /Check stored copies/);
  assert.doesNotMatch(ui.node("#storage-copies").textContent, /disk/);
});

test("checking stored copies removes nothing and clearing needs a separate choice", async () => {
  const calls = [];
  const ui = fixture(async action => {
    calls.push(action);
    if (action === "cache") return { bytes: 4e9 };
    if (action === "clear") return { bytes: 3e9 };
    return { available: 6e9, total: 100e9, usable: 3e9, level: "low", cache_available: true };
  });
  await ui.load();
  await ui.node("#storage-check").click();
  assert.deepEqual(calls, ["read", "cache"]);
  assert.match(ui.node("#storage-copies").textContent, /4\.00 GB/);
  const estimate = ui.node("#storage-copies").textContent;
  ui.node("#storage-keep").click();
  assert.equal(ui.node("#storage-confirm").hidden, true);
  await ui.node("#storage-check").click();
  await ui.node("#storage-clear").click();
  assert.deepEqual(calls, ["read", "cache", "cache", "clear", "read"]);
  assert.match(ui.node("#storage-copies").textContent, /3\.00 GB/);
  assert.match(estimate, /estimate/i);
  assert.match(ui.node("#storage-copies").textContent, /estimate/i);
});

test("a fresh look cancels an old cleanup choice and Keep gets the first focus", async () => {
  let clears = 0;
  let focused = false;
  const ui = fixture(async action => {
    if (action === "cache") return { bytes: 2000 };
    if (action === "clear") {
      clears++;
      throw new Error("lost reply");
    }
    return { total: 1e11, available: 8e9, usable: 5e9, level: "low", cache_available: true };
  });
  ui.node("#storage-keep").focus = () => { focused = true; };
  await ui.load();
  await ui.node("#storage-check").click();
  assert.equal(focused, true);
  await ui.load();
  await ui.node("#storage-clear").click();
  assert.equal(clears, 0);
  await ui.node("#storage-check").click();
  await ui.node("#storage-clear").click();
  assert.equal(clears, 1);
  assert.match(ui.node("#storage-copies").textContent, /could not confirm/);
  assert.equal(ui.node("#storage-confirm").hidden, true);
  assert.equal(ui.node("#storage-check").disabled, false);
});
