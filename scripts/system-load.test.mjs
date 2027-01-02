import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import vm from "node:vm";
import {
  SYSTEM_MODULE_SPECIFIERS,
  loadSystemModules,
  moduleAttemptSpecifier,
} from "../capsules/home/browser/settings/system-load.mjs";
import { spoken } from "./words.mjs";

const served = readFileSync(new URL("../capsules/home/browser/settings/index.html", import.meta.url), "utf8");
const page = spoken(served);
const tabs = spoken(readFileSync(new URL("../capsules/home/browser/settings/system-tabs.js", import.meta.url), "utf8"));

test("a refused system module loads once the signed files are served", async () => {
  const seen = [];
  let systemRefusals = 2;
  await loadSystemModules(async (specifier) => {
    seen.push(specifier);
    if (specifier.startsWith(SYSTEM_MODULE_SPECIFIERS[2]) && systemRefusals > 0) {
      systemRefusals -= 1;
      throw new Error("capsule 'system' closure cannot be verified");
    }
  }, async () => {});
  assert.equal(systemRefusals, 0);
  assert.deepEqual(seen, [
    SYSTEM_MODULE_SPECIFIERS[0],
    SYSTEM_MODULE_SPECIFIERS[1],
    SYSTEM_MODULE_SPECIFIERS[2],
    moduleAttemptSpecifier(SYSTEM_MODULE_SPECIFIERS[2], 0, 1),
    moduleAttemptSpecifier(SYSTEM_MODULE_SPECIFIERS[2], 0, 2),
  ]);
});

test("a later try does not reuse the refused module url", async () => {
  const seen = [];
  await loadSystemModules(async (specifier) => {
    seen.push(specifier);
  }, async () => {}, 2);
  assert.deepEqual(seen, [
    moduleAttemptSpecifier(SYSTEM_MODULE_SPECIFIERS[0], 2, 0),
    moduleAttemptSpecifier(SYSTEM_MODULE_SPECIFIERS[1], 2, 0),
    moduleAttemptSpecifier(SYSTEM_MODULE_SPECIFIERS[2], 2, 0),
  ]);
  assert.notEqual(seen[0], SYSTEM_MODULE_SPECIFIERS[0]);
});

test("a module that stays refused does not start System", async () => {
  await assert.rejects(
    loadSystemModules(async () => {
      throw new Error("capsule 'system' closure cannot be verified");
    }, async () => {}),
    /cannot be verified/,
  );
});

/** The section that System opens: `active` stands open on the page, and Home asked for `asked`. */
function openedSection(active, asked) {
  const system = spoken(readFileSync(new URL("../capsules/home/browser/settings/system.js", import.meta.url), "utf8"));
  const piece = (start, end) => system.slice(system.indexOf(start), system.indexOf(end, system.indexOf(start)) + end.length);
  const boot = system.slice(system.indexOf("configureSettingsSearch();", system.indexOf("async function boot()")));
  const opens = boot.slice(0, boot.indexOf('readQueryParam("focus"));')) + 'readQueryParam("focus"));';
  let shown;
  vm.runInNewContext([
    piece("const ALLOWED_SETTINGS_TABS", ";"),
    piece("const requestedSettingsTab =", ";"),
    piece("function normalizedRequestedSettingsTab(", "\n}"),
    piece("function settingsTabChosenWhileLoading(", "\n}"),
    opens,
  ].join("\n"), {
    SETTINGS_SEARCH_KEYWORDS: { account: [], security: [], sharing: [], about: [] },
    readText: (value) => String(value ?? "").trim(),
    readQueryParam: (name) => name === "settings" ? asked : "",
    document: { querySelector: (selector) => {
      assert.equal(selector, ".settings-sidebar-item.active");
      return active ? { dataset: { settings: active } } : null;
    } },
    configureSettingsSearch() {},
    activateSettingsTab: (tab) => { shown = tab; },
  });
  return shown;
}

test("a section that the person chose before System had started stays", () => {
  assert.equal(openedSection("security", ""), "security", "System went back to its first section");
  assert.equal(openedSection("account", ""), "account");
  assert.equal(openedSection(null, ""), "account");
  assert.equal(openedSection("account", "about"), "about", "the section that Home asked for lost");
  assert.equal(openedSection("security", "about"), "security", "the person's own choice lost");
});

test("the system document retries its loader instead of a one-shot module tag", () => {
  assert.equal(page.includes('src="./system.js?v=home-20261227b"'), false);
  assert.equal(page.includes('src="./model-management.js?v=download-progress-20261112"'), false);
  assert.match(page, /data-system-cutover-retry/);
  assert.match(page, /system-load\.mjs\?v=update-hop-1/);
  assert.match(page, /startSystemAfterCutover/);
  assert.match(page, /&retry=/);
  assert.match(page, /history\.replaceState/);
  assert.match(page, /location\.reload/);
  assert.match(page, /searchParams\.set\("cutover"/);
  assert.match(page, /__elastosSystemCutover/);
});

test("system-tabs.js loads through the cutover module list", () => {
  assert.equal(
    SYSTEM_MODULE_SPECIFIERS[0],
    "./system-tabs.js?v=download-progress-20261112",
  );
  assert.equal(page.includes('src="./system-tabs.js?v=download-progress-20261112"'), false);
  assert.equal(tabs.includes("startSystemAfterCutover"), false);
  assert.equal(tabs.includes("__elastosSystemCutover"), false);
});

test("a section that a person chose while System loads stays open", () => {
  const system = spoken(readFileSync(new URL("../capsules/home/browser/settings/system.js", import.meta.url), "utf8"));
  // The page starts with Accounts, and Home can ask for another section.
  assert.equal(openedSection("account", ""), "account");
  assert.equal(openedSection("account", "security"), "security");
  assert.equal(openedSection("sharing", ""), "sharing");
  assert.equal(openedSection("sharing", "security"), "sharing");
  assert.equal(openedSection(null, "nothing"), "account");
  assert.match(system, /\n {2}activateSettingsTab\(requestedSettingsTab \|\| "account"/);
  assert.match(page, /settings-sidebar-item [^>]*\bactive" [^>]*data-settings="account"/);
});

test("a refused system-tabs.js retries with a fresh module url", async () => {
  const seen = [];
  let tabRefusals = 1;
  await loadSystemModules(async (specifier) => {
    seen.push(specifier);
    if (specifier.startsWith(SYSTEM_MODULE_SPECIFIERS[0]) && tabRefusals > 0) {
      tabRefusals -= 1;
      throw new Error("capsule 'system' closure cannot be verified");
    }
  }, async () => {});
  assert.equal(tabRefusals, 0);
  assert.deepEqual(seen.slice(0, 2), [
    SYSTEM_MODULE_SPECIFIERS[0],
    moduleAttemptSpecifier(SYSTEM_MODULE_SPECIFIERS[0], 0, 1),
  ]);
});

test("cutover retries stay short enough to reload after a stuck child import", () => {
  assert.match(page, /cutoverAttempts = 2/);
  assert.match(page, /location\.reload\(\)/);
  assert.match(page, /window\.name/);
});

// The page's own script, run as the browser runs it, against a Home that is down or restarting.
async function runPageRetry(answers, { token = "signed", files = false } = {}) {
  const source = page.match(/<script type="module" data-system-cutover-retry>\n([\s\S]*?)<\/script>/)[1];
  assert.equal(source.split("await import(").length, 2);
  const run = Object.getPrototypeOf(async () => {}).constructor(
    "window", "document", "location", "history", "fetch", "importModule", "setTimeout", "Date", "console",
    source.replace("await import(", "await importModule("),
  );
  const events = [];
  // The page keeps this message hidden in its own text until it needs it.
  const node = { hidden: true, textContent: /class="system-start-failed"[^>]*\shidden[^>]*>([^<]*)</.exec(page)[1] };
  let now = 0;
  await run(
    { name: "" },
    { querySelector: () => node },
    { href: "http://localhost/apps/system/", hash: token && `#home_token=${token}`,
      reload: () => events.push("reload") },
    { replaceState() {} },
    async (url, options) => {
      if (url.startsWith("./system-load.mjs")) {
        if (!files) throw new TypeError("Failed to fetch");
        return { ok: true };
      }
      const answer = answers.length > 1 ? answers.shift() : answers[0];
      events.push(answer);
      assert.equal(url, "/api/apps/system/summary");
      assert.equal(options.headers["x-elastos-home-token"], "signed");
      if (answer === "down") throw new TypeError("Failed to fetch");
      return { status: answer };
    },
    async () => { throw new TypeError("Failed to fetch dynamically imported module"); },
    (resume, delay) => { now += delay; resume(); },
    { now: () => now },
    { error() {} },
  );
  return { events, node, waited: now };
}

test("the page reloads itself only when Home answers again", async () => {
  const { events, node } = await runPageRetry([503, "down", 502, "down", 200]);
  assert.deepEqual(events, [503, "down", 502, "down", 200, "reload"]);
  assert.equal(node.hidden, true);
});

test("a Home that does not come back leaves a message, not a browser error page", async () => {
  const { events, node, waited } = await runPageRetry(["down"]);
  assert.equal(events.includes("reload"), false);
  assert.equal(waited >= 300_000 && waited < 310_000, true);
  assert.equal(node.hidden, false);
  assert.match(node.textContent, /Reload Home to try again/);
});

test("a window without a usable token shows the message at once", async () => {
  const refused = await runPageRetry(["down"], { files: true });
  assert.equal(refused.events.includes("reload"), false);
  assert.equal(refused.waited < 10_000, true, `waited ${refused.waited} ms`);
  assert.equal(refused.node.hidden, false);
  const missing = await runPageRetry(["down"], { token: "" });
  assert.deepEqual(missing.events, []);
  assert.equal(missing.node.hidden, false);
});

test("System opened during an update asks as long as an open window does, then stops", async () => {
  const system = spoken(readFileSync(new URL("../capsules/home/browser/settings/system.js", import.meta.url), "utf8"));
  const wait = system.slice(system.indexOf("function homeEndsUpdate("), system.indexOf("function runtimeUpdatePollLimit("));
  const run = (answer) => {
    const held = Object.assign(new Error("held"), { status: 503, detail: "Home is finishing the update." });
    const seen = { asks: 0, waited: 0, reloads: 0, notice: { hidden: true } };
    const start = new Function("RUNTIME_UPDATE_RESTART_POLLS", "window", "errorNode", "shellHeaders", "fetch",
      "fetchRuntimeUpdateJson", "reloadForRuntimeUpdate",
      `let runtimeUpdateActive = true; ${wait}; return (error) => reloadWhenUpdateEnds(error).finally(() => {
        if (runtimeUpdateActive) throw new Error("System still polls"); });`)(
      150, { setTimeout: (resume, delay) => { seen.waited += delay; queueMicrotask(resume); } }, seen.notice, () => ({}),
      async () => { throw new TypeError("Failed to fetch"); },
      async () => {
        seen.asks += 1;
        // Ends a wait that has no limit, so that the count below names the fault.
        if (seen.asks > 1_000) throw Object.assign(held, { status: 499 });
        return answer(seen.asks, held);
      },
      () => { seen.reloads += 1; });
    return { seen, held, ended: start(held) };
  };
  const stuck = run((_ask, held) => { throw held; });
  await assert.rejects(stuck.ended, (error) => error === stuck.held);
  assert.deepEqual([stuck.seen.asks, stuck.seen.waited, stuck.seen.reloads], [150, 300_000, 0]);
  const late = run((ask, held) => { if (ask < 150) throw held; return {}; });
  await Promise.race([late.ended, new Promise((resolve) => { setTimeout(resolve, 200); })]);
  assert.deepEqual([late.seen.asks, late.seen.reloads], [150, 1]);
});

test("a page pressed while System loads stays open when it starts", () => {
  const system = readFileSync(new URL("../capsules/home/browser/settings/system.js", import.meta.url), "utf8");
  const parts = ["readText", "normalizedRequestedSettingsTab", "settingsTabChosenWhileLoading"]
    .map((name) => system.match(new RegExp(`^function ${name}\\([\\s\\S]*?^}`, "m"))?.[0] ?? "");
  parts.push(system.match(/^const requestedSettingsTab = .*$/m)[0], "requestedSettingsTab");
  const first = (pressed, asked) => vm.runInNewContext(parts.join("\n"), {
    ALLOWED_SETTINGS_TABS: new Set(["account", "shell", "about"]),
    document: { querySelector: () => (pressed ? { dataset: { settings: pressed } } : null) },
    readQueryParam: () => asked,
  });
  assert.equal(first("shell", ""), "shell");
  assert.equal(first("shell", "about"), "shell", "the person's press is newer than the address");
  assert.equal(first("account", "about"), "about");
  assert.equal(first(null, "about"), "about");
  assert.equal(first("account", ""), "");
});

test("a requested control gets focus when ready, while a later choice keeps it", async () => {
  const source = readFileSync(new URL("../capsules/home/browser/settings/system.js", import.meta.url), "utf8");
  const activate = source.match(/^function activateSettingsTab\([\s\S]*?^}/m)[0];
  const focused = [];
  const control = (name) => ({ focus() { focused.push(name); } });
  const notices = { open: false, close() { this.open = false; } };
  let finish;
  const document = {
    querySelectorAll: () => [],
    querySelector: (key) => key === "#connection-choice" ? control("connection")
      : key === "#notices" ? notices
      : key === "#open-notices" ? { click() { notices.open = true; focused.push("licences"); } } : {},
    activeElement: {},
  };
  const show = vm.runInNewContext(activate + "\nactivateSettingsTab", {
    document, readText: (value) => value, languageChoice: control("language"),
    models: { setVisible() {} }, loadSleep() {}, loadSpeed() {}, loadNumber() {},
    agents: null, loadMove() {}, loadAppRights() {}, showLockFacts() {}, loadIdentityKey() {},
    syncSearchHit() {}, showChainNetworks() {},
    loadConnection: () => new Promise((resolve) => { finish = resolve; }),
  });
  show("personalization", "language");
  show("about", "connection");
  assert.deepEqual(focused, ["language"]);
  finish();
  await Promise.resolve();
  assert.deepEqual(focused, ["language", "connection"]);
  show("about", "connection");
  document.activeElement = {};
  finish();
  await Promise.resolve();
  assert.deepEqual(focused, ["language", "connection"]);
  show("about", "licences");
  assert.deepEqual(focused, ["language", "connection", "licences"]);
  for (const tab of ["account", "security"]) {
    assert.equal(notices.open, true);
    show(tab);
    assert.equal(notices.open, false, `Licences still blocks ${tab}`);
    show("about", "licences");
  }
  show("about", "connection");
  assert.equal(notices.open, false, "Licences still blocks Connection");
  finish();
  await Promise.resolve();
  assert.equal(focused.at(-1), "connection");
});
