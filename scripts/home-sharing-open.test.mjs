// Sharing is a part of System: it is in no list of apps, System opens it with
// one of its two pages, and nothing else can.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";

const read = (path) => readFileSync(new URL(path, import.meta.url), "utf8");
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
  piece("const WALLET_CONNECTOR_TARGET_TITLES", "});"),
  piece("const WALLET_CONNECTOR_TARGETS = ", ");"),
  piece("const SHELL_MESSAGE_OPEN_TARGET_SOURCES", "\n});"),
  piece("const PARTS_OF_AN_APP", "\n});"),
  piece("function canOpenTargetFromHomeMessage(", "\n}"),
  piece("function partOfApp(", "\n}"),
  piece("function isQueryOfPart(", "\n}"),
].join("\n"), context);

const may = (targetId, target, kind = "app-frame") =>
  context.canOpenTargetFromHomeMessage({ kind, targetId }, target);

test("only System opens Sharing", () => {
  assert.equal(may("system", "services"), true);
  for (const app of ["assistant", "people", "inbox", "wallet", "library", "services", "unknown"]) {
    assert.equal(may(app, "services"), false, app);
  }
  // Marketplace may name any app, but the desktop launches one that is in no
  // list only with the grant that its owner app gets here.
  const grant = piece("  if (context.kind === \"app-frame\" &&\n      (part ||", "\n  }");
  assert.match(grant, /\(part \|\| marketplaceViewer \|\| SHELL_MESSAGE_OPEN_TARGET_SOURCES\[context\.targetId\] instanceof Set\)/);
  assert.equal(context.partOfApp({ kind: "app-frame", targetId: "marketplace" }, "services"), null);
  assert.equal(vm.runInContext("SHELL_MESSAGE_OPEN_TARGET_SOURCES.marketplace instanceof Set", context), false);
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
  const page = read("../capsules/system/browser/index.html");
  const script = read("../capsules/system/browser/system.js");
  assert.match(page, /data-settings="sharing">[\s\S]*?<span class="settings-sidebar-text">Sharing<\/span>/);
  // They wait until System has connected them, so no press is lost while it loads.
  for (const view of ["mine", "people"]) assert.match(page, new RegExp(`<button id="sharing-${view}"[^>]* disabled>`));
  assert.match(script, /addEventListener\("click", \(\) => openCapsuleTarget\("services", \{ view \}\)\);\n {2}button\.disabled = false;/);
  assert.match(script, /openCapsuleTarget\("services", \{ view \}\)/);
  assert.match(script, /\n {2}sharing: \[/);
});
