// Sharing is a part of System: it is in no list of apps, System opens it with
// one of its two pages, and nothing else can.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";
import { spoken } from "./words.mjs";

const read = (path) => spoken(readFileSync(new URL(path, import.meta.url), "utf8"));
const host = read("../capsules/home/browser/home-shell-host.js");

function piece(start, end) {
  const from = host.indexOf(start);
  assert.ok(from >= 0, start);
  return host.slice(from, host.indexOf(end, from) + end.length);
}

const context = vm.createContext({ shellState: { currentSummary: null }, HOME_GUI_SHELL_ID: "home-gui" });
vm.runInContext([
  "const targetById = (_summary, target) => target === 'wallet' ? {} : null;",
  "const normalizedActiveShellName = (name) => name;",
  piece("const WALLET_CONNECTOR = ", ";"),
  piece("const WALLET_CONNECTIONS = ", ";"),
  piece("const SHELL_MESSAGE_OPEN_TARGET_SOURCES", "\n});"),
  piece("const PARTS_OF_AN_APP", "\n});"),
  piece("function canOpenTargetFromHomeMessage(", "\n}"),
  piece("function partOfApp(", "\n}"),
  piece("function isQueryOfPart(", "\n}"),
].join("\n"), context);

const may = (targetId, target, kind = "app-frame") =>
  context.canOpenTargetFromHomeMessage({ kind, targetId }, target);

test("Library can open only Storage in System when an upload needs room", () => {
  const open = vm.runInContext([
    piece("function hasExactMessageKeys(", "\n}"),
    piece("function isBoundedOpenTargetRequestId(", "\n}"),
    piece("function openTargetMessageData(", "\n}"),
    "(data, postOpenTargetResult) => {",
    'const context = { kind: "app-frame", targetId: "library" }, event = {};',
    piece('  if (data.type !== "home:open-target")', '  const part = partOfApp(context, target);'),
    "return true; }",
  ].join("\n"), context);
  const ask = (query, extra) => open({
    type: "home:open-target", target: "system", query, homeToken: "token", requestId: "save-1", ...extra,
  }, () => {});
  assert.equal(ask({ settings: "storage" }), true);
  for (const query of [undefined, null, {}, [], { settings: "security" }, { settings: ["storage"] },
    { settings: "storage", view: "app" }]) assert.equal(ask(query), undefined);
  assert.equal(ask({ settings: "storage" }, { payload: {} }), undefined);
});

test("only System opens Sharing", () => {
  assert.equal(may("system", "services"), true);
  for (const app of ["assistant", "people", "inbox", "wallet", "library", "services", "unknown"]) {
    assert.equal(may(app, "services"), false, app);
  }
  // Marketplace may name any app, but the desktop launches one that is in no
  // list only with the grant that its owner app gets here.
  const grant = piece("  if (context.kind === \"app-frame\" &&\n      (part ||", "\n  }");
  assert.match(grant, /\(part \|\| SHELL_MESSAGE_OPEN_TARGET_SOURCES\[context\.targetId\] instanceof Set\)/);
  assert.equal(context.partOfApp({ kind: "app-frame", targetId: "marketplace" }, "services"), null);
  assert.equal(vm.runInContext("SHELL_MESSAGE_OPEN_TARGET_SOURCES.marketplace instanceof Set", context), false);
  // Player and Reader have a browser tab, which asks the desktop for nothing.
  const viewer = piece("  const marketplaceViewer = ", ";");
  assert.match(viewer, /context\.targetId === "marketplace"\s+&& \(target === "elacity-player" \|\| target === "elacity-reader"\)/);
  // The shells show what is in the list. Sharing is not.
  for (const shell of ["home-gui", "home-cli"]) assert.equal(may(shell, "services", "shell-frame"), false, shell);
  assert.equal(may("system", "services", "shell-frame"), false);
  assert.equal(may("system", "toString"), false);
});

test("System names one of the two pages of Sharing", () => {
  const pages = context.partOfApp({ kind: "app-frame", targetId: "system" }, "services");
  for (const view of ["mine", "people"]) assert.equal(context.isQueryOfPart(pages, { view }), true, view);
  for (const query of [undefined, null, {}, [], { view: "all" }, { view: "mine", x: "1" }, { view: ["mine"] }, { did: "x" }]) {
    assert.equal(context.isQueryOfPart(pages, query), false, JSON.stringify(query));
  }
  const listener = piece("  const part = partOfApp(context, target);", "    return;\n  }");
  assert.match(listener, /hasExactMessageKeys\(data, \["type", "target", "query", "homeToken"\]\)/);
  assert.match(listener, /!isQueryOfPart\(part, data\.query\)/);
});

test("System shows both ways into Sharing", () => {
  const page = read("../capsules/home/browser/settings/index.html");
  const script = read("../capsules/home/browser/settings/system.js");
  assert.match(page, /data-settings="sharing">[\s\S]*?<span class="settings-sidebar-text">Sharing<\/span>/);
  // They wait until System has connected them, so no press is lost while it loads.
  for (const view of ["mine", "people"]) assert.match(page, new RegExp(`<button id="sharing-${view}"[^>]* disabled>`));
  const calls = [];
  const buttons = new Map(["mine", "people"].map(view => ["sharing-" + view, {
    disabled: true,
    addEventListener(event, run) {
      assert.equal(this.disabled, true);
      assert.equal(event, "click");
      this.click = run;
    },
  }]));
  const bind = script.slice(script.indexOf('for (const view of ["mine", "people"])'), script.indexOf("boot().catch"));
  vm.runInNewContext(bind, {
    document: { getElementById: id => buttons.get(id) },
    openCapsuleTarget: (target, query) => calls.push([target, { ...query }]),
  });
  for (const button of buttons.values()) {
    assert.equal(button.disabled, false);
    button.click();
    assert.deepEqual(calls.shift(), ["system", { view: "app", settings: "sharing" }]);
  }
  assert.doesNotMatch(script, /openCapsuleTarget\("services"/);
  assert.match(script, /\n {2}sharing: \[/);
});
