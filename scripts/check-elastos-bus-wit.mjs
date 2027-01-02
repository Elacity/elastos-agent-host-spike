#!/usr/bin/env node
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync, readdirSync, readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const repoRoot = resolve(dirname(fileURLToPath(import.meta.url)), "..");

// Extracts the body of `kind name { ... }` from the given WIT text. Walks
// brace depth so nested records inside an interface or a one-line interface
// body both work.
const section = (text, kind, name) => {
  const open = new RegExp(`(?:^|\\n)\\s*${kind}\\s+${name}\\s*\\{`).exec(text);
  assert.ok(open, `${kind} ${name} must exist`);
  let depth = 1;
  let cursor = open.index + open[0].length;
  const bodyStart = cursor;
  while (depth > 0 && cursor < text.length) {
    const character = text[cursor];
    if (character === "{") depth += 1;
    else if (character === "}") depth -= 1;
    cursor += 1;
  }
  assert.equal(depth, 0, `${kind} ${name} braces must balance`);
  return text.slice(bodyStart, cursor - 1);
};

const includes = (text, value, message = `${value} missing`) => {
  assert.ok(text.includes(value), message);
};

// The removal paragraph must name the constant, the same calendar day, and
// the init refusal. A bare date elsewhere in the file does not count.
export function assertBusV1RemovalDateStated(doc, removalDate, label) {
  assert.match(removalDate, /^\d{4}-\d{2}-\d{2}$/, `${label} date must be YYYY-MM-DD`);
  const text = doc.replace(/\r\n/g, "\n");
  const marker = "BUS_V1_REMOVAL_DATE";
  const at = text.indexOf(marker);
  assert.ok(at >= 0, `${label} must name ${marker} beside ${removalDate}`);
  const before = text.lastIndexOf("\n\n", at);
  const after = text.indexOf("\n\n", at);
  const paragraph = text.slice(before < 0 ? 0 : before + 2, after < 0 ? text.length : after);
  assert.ok(
    paragraph.includes(removalDate),
    `${label} must state ${marker} ${removalDate} in the removal paragraph`,
  );
  assert.match(
    paragraph,
    /remov/i,
    `${label} must state removal in the same paragraph as ${marker}`,
  );
  const dates = paragraph.match(/\d{4}-\d{2}-\d{2}/g) ?? [];
  assert.deepEqual(
    dates,
    [removalDate],
    `${label} removal paragraph must name only ${removalDate}`,
  );
  const sentence = paragraph.replace(/\s+/g, " ");
  assert.ok(
    sentence.includes("`elastos init` refuses a Bus v1 scaffold"),
    `${label} must say elastos init refuses a Bus v1 scaffold on or after ${removalDate}`,
  );
}

// Parse the complete named Rust slice. Each entry owns one non-empty string
// literal; identifiers, expressions and unparsed syntax fail with the table name.
export const extractTable = (source, tableName) => {
  assert.match(tableName, /^[A-Za-z_]\w*$/, "table name must be a Rust identifier");
  const declarations = [...source.matchAll(new RegExp(`\\bconst\\s+${tableName}\\b`, "g"))];
  assert.equal(declarations.length, 1, `${tableName} table must exist exactly once`);
  let cursor = declarations[0].index + declarations[0][0].length;
  const prefix = /^\s*:\s*&\s*\[\s*&str\s*\]\s*=\s*&\s*\[/;
  const shape = prefix.exec(source.slice(cursor));
  assert.ok(shape, `${tableName} table must be a slice literal of type &[&str]`);
  cursor += shape[0].length;
  const skipSpace = () => {
    const ignored = /^(?:\s|\/\/[^\n]*)*/.exec(source.slice(cursor))[0];
    cursor += ignored.length;
  };
  const entries = [];
  skipSpace();
  while (source[cursor] !== "]") {
    const literal = /^"(?:[^"\\\r\n]|\\.)*"/.exec(source.slice(cursor));
    assert.ok(literal, `${tableName} entry must be a plain string literal near ${JSON.stringify(source.slice(cursor, cursor + 60))}`);
    let entry;
    try {
      entry = JSON.parse(literal[0]);
    } catch {
      assert.fail(`${tableName} entry must be a plain string literal: ${literal[0]}`);
    }
    assert.ok(entry.length > 0, `${tableName} entry must be a non-empty string literal`);
    entries.push(entry);
    cursor += literal[0].length;
    skipSpace();
    if (source[cursor] === "]") break;
    assert.equal(source[cursor], ",", `${tableName} entries must be separated by commas`);
    cursor += 1;
    skipSpace();
  }
  cursor += 1;
  skipSpace();
  assert.equal(source[cursor], ";", `${tableName} table must end with ];`);
  return entries.sort();
};

// Pin the complete proof interface, including the field order and async result.
function checkAccessProof(runtime, encoder) {
  const wit = readFileSync(resolve(repoRoot, "elastos/wit/packages/access-0.1/package.wit"), "utf8");
  const expected = `
    package elastos:access@0.1.0;
    interface proof {
      record access-proof {
        item-id: string, holder: string, block: u64, session: string,
        nonce: list<u8>, expires-at: u64, checked-at: u64, signer-did: string, signature: list<u8>,
      }
      variant access-error { denied(string), invalid(string), unavailable(string), }
      holder: func() -> string;
      check: async func(nonce: list<u8>) -> result<access-proof, access-error>;
    }
  `;
  // Whole comment lines explain the interface and are no part of it.
  const normalize = (text) => text.replace(/^\s*\/\/.*$/gm, "").trim().replace(/\s+/g, " ");
  const checkWit = (text) => assert.equal(normalize(text), normalize(expected), "access proof WIT drift");
  checkWit(wit);
  // Run the negative checks in the normal CI bus-wit step.
  for (const word of new Set(expected.match(/[\w.-]+/g))) {
    assert.throws(() => checkWit(normalize(wit).replace(word, "changed")), /access proof WIT drift/);
  }

  // The Runtime and the encoder each name it once.
  const name = "elastos:access/proof@0.1.0";
  includes(runtime, `const ELASTOS_ACCESS_IMPORT: &str = "${name}";`, "component.rs access import drift");
  includes(encoder, `("elastos:access@0.1", &["${name}"]),`, "encode.rs access import drift");
}

export function checkMessagingWit(messagingWit) {
  // Compare all declarations in order. A comment cannot supply a missing case
  // and a reserved name in a comment cannot authorize a new interface.
  const declarations = (wit) => wit.replace(/\/\/[^\n]*/g, "").trim().replace(/\s+/g, " ");
  assert.equal(declarations(messagingWit), declarations(`
    package elastos:messaging@0.1.0;
    interface types {
      use elastos:core/handles@0.1.0.{person};
      type message-id = string;
      type webspace-ref = string;
      variant messaging-error {
        unreachable(string),
        busy(string),
        rejected(string),
        no-capability(string),
        offline(string),
        timeout(string),
        payload-too-large(string),
      }
      variant delivery {
        waiting,
        delivered,
        shown,
        failed(string),
        expired,
      }
      record message {
        id: message-id,
        sender: person,
        body: string,
        attachments: list<webspace-ref>,
      }
      variant inbox-event {
        received(message),
        changed(tuple<message-id, delivery>),
      }
    }
    interface people {
      use elastos:core/handles@0.1.0.{person};
      use types.{messaging-error};
      choose: async func(reason: string) -> result<person, messaging-error>;
      again: async func(conversation: string) -> result<person, messaging-error>;
    }
    interface inbox {
      use elastos:core/handles@0.1.0.{grant, person};
      use types.{message-id, webspace-ref, messaging-error, inbox-event, delivery};
      send: async func(to: borrow<person>, permission: borrow<grant>, body: string, attachments: list<webspace-ref>) -> result<message-id, messaging-error>;
      look-up: async func(permission: borrow<grant>, message: message-id) -> result<delivery, messaging-error>;
      next-event: async func(permission: borrow<grant>) -> result<inbox-event, messaging-error>;
      shown: async func(permission: borrow<grant>, message: message-id) -> result<_, messaging-error>;
    }
  `), "messaging declarations changed from the elastos:messaging@0.1.0 contract");
  assert.ok(
    !messagingWit.includes("elastos:carrier"),
    "messaging WIT must not name a low-level call package",
  );
  assert.ok(!/\btarget-did\b/.test(messagingWit), "messaging WIT must address a person");
}

/** Each interface package: its folder, and what it must hold. A package is frozen with the release that brings it. */
const PACKAGES = {
  "core-0.1": ["package elastos:core@0.1.0;", {
    types: [
      "variant bus-error { denied(string), not-found(string), invalid(string), unavailable(string), timeout(string), conflict(string), internal(string) }",
    ],
    runtime: ["info: func() -> runtime-info;"],
    identity: ["context: func() -> identity-context;"],
    handles: [
      "request: async func(%resource: resource-uri, actions: list<string>, reason: string) -> result<grant, bus-error>;",
    ],
    providers: [
      "invoke: async func(request: invoke-request, body: option<stream<u8>>)",
      "-> result<tuple<invoke-status, stream<u8>, future<result<_, bus-error>>>, bus-error>;",
    ],
    clock: ["now-ms: func() -> u64;", "sleep-until-ms: async func(deadline: u64);"],
    random: ["fill: func(len: u32) -> list<u8>;"],
    lifecycle: ["run: async func(events: stream<event>) -> result<_, bus-error>;"],
  }],
  "ui-0.2": ["package elastos:ui@0.2.0;", {
    ui: ["present: async func(document: list<block>) -> result<u64, bus-error>;"],
  }],
  "ui-0.3": ["package elastos:ui@0.3.0;", {
    screen: [
      "present: async func(window: window-id, elements: list<element>) -> result<u64, bus-error>;",
      "next-events: async func(wait-ms: u32) -> result<list<event>, bus-error>;",
    ],
    files: ["start: async func(press: option<press-id>, file: new-file) -> result<u64, bus-error>;"],
    home: ["ask: async func(call: call) -> result<list<u8>, bus-error>;"],
  }],
  // Between Home and its own desktop. No app can name it.
  "home-view-0.1": ["package elastos:home-view@0.1.0;", {
    desk: ["show: async func(scene: list<u8>) -> result<_, bus-error>;"],
  }],
  // A first version, which Home knows only while its switch is on.
  "commands-0.1": ["package elastos:commands@0.1.0;", {}],
  "modules-0.1": ["package elastos:modules@0.1.0;", {
    modules: [
      "inputs: func() -> result<bundle-inputs, bus-error>;",
      "instantiate: async func(name: string, module: list<u8>, input: list<u8>) -> result<list<u8>, bus-error>;",
    ],
  }],
  "messaging-0.1": ["package elastos:messaging@0.1.0;", {}],
  "webspace-0.1": ["package elastos:webspace@0.1.0;", {
    files: [
      "is-unchanged(revision),",
      "read: async func(permission: borrow<grant>, file: resource-uri, start: u64, most: u32, same: option<revision>) -> result<piece, bus-error>;",
      "write: async func(permission: borrow<grant>, file: resource-uri, bytes: list<u8>, when: condition) -> result<revision, bus-error>;",
      "%list: async func(permission: borrow<grant>, folder: resource-uri, after: option<string>) -> result<listing, bus-error>;",
      "remove: async func(permission: borrow<grant>, file: resource-uri) -> result<_, bus-error>;",
    ],
  }],
  "carrier-0.1": ["package elastos:carrier@0.1.0;", {
    call: [
      "ask: async func(permission: borrow<grant>, to: borrow<person>, service: string, operation: string, body: list<u8>) -> result<reply, bus-error>;",
      "next: async func(permission: borrow<grant>, service: string) -> result<question, bus-error>;",
      "answer: async func(permission: borrow<grant>, service: string, id: question-id, answer: reply) -> result<_, bus-error>;",
    ],
  }],
  "access-0.1": ["package elastos:access@0.1.0;", {}],
};

const packageText = (folder, form = "packages") =>
  readFileSync(resolve(repoRoot, `elastos/wit/${form}/${folder}/package.wit`), "utf8");

/** Examples and test programs that still speak the earlier form (docs/BUS_V2.md). This list only gets shorter, and it is
 * empty before ElastOS 3.0 is released. */
const EARLIER = [
  "elastos/goods/3.0/",
  "elastos/tests/fixtures/components/bus-v2/",
  "elastos/tests/fixtures/components/bus-v2-paid/",
  "elastos/tests/fixtures/components/bus-v2-witnessed/",
  "elastos/tests/fixtures/components/owned-copy/",
  "examples/archive-viewer/",
  "examples/docs-viewer/",
  "examples/gba-viewer/",
  "examples/people-commands/",
  "examples/photo-viewer/",
  "examples/two-shelves/app/",
];
const speaksEarlier = (file) => EARLIER.some((folder) => file.startsWith(folder));

/** Every file name that git knows, or that is new and not ignored. */
const repoFiles = () => execFileSync("git", ["ls-files", "-co", "--exclude-standard", "-z"],
  { cwd: repoRoot, encoding: "utf8", maxBuffer: 1 << 26 }).split("\0").filter(Boolean);

/**
 * An app of this repository names each package that it uses by that package's own digest, and nothing names one file for
 * all of them any more. `text` reads a file, so a test can change one.
 */
export function checkNamedInterfaces(files, text) {
  const digest = (folder, form) => createHash("sha256").update(packageText(folder, form)).digest("hex");
  const digestsOf = (form) => Object.fromEntries(Object.keys(PACKAGES)
    .filter((folder) => existsSync(resolve(repoRoot, `elastos/wit/${form}/${folder}`)))
    .map((folder) => [`elastos:${folder.replace(/-(?=\d)/, "@")}`, digest(folder, form)]));
  const [agreed, earlier] = ["packages", "packages-earlier"].map(digestsOf);
  let apps = 0;
  for (const file of files) {
    assert.ok(!/(^|\/)elastos-bus-v2\.wit$/.test(file), `${file}: one file for all interfaces is back`);
    const copy = /(?:^|\/)wit\/([a-z-]+-\d+\.\d+)\/package\.wit$/.exec(file);
    const form = speaksEarlier(file) ? "packages-earlier" : "packages";
    if (copy) assert.equal(text(file), packageText(copy[1], form), `${file} must be the checked-in package`);
    if (!/(^|\/)capsule\.json$/.test(file)) continue;
    const manifest = JSON.parse(text(file));
    assert.notEqual(manifest.bus_contract, "elastos:bus@2.0.0", `${file} names one file for all interfaces`);
    // The Bus v1 conformance fixture is checked separately in checkBusWit.
    // Every component under examples is a current app, including nested guests.
    if (file.startsWith("examples/") && manifest.execution === "component") {
      assert.ok(Object.hasOwn(manifest.wit_interfaces ?? {}, "elastos:core@0.1"),
        `${file} must pin elastos:core@0.1 in wit_interfaces`);
      assert.ok(!("bus_contract" in manifest || "wit_world_sha256" in manifest),
        `${file} names the whole interface beside its packages`);
    }
    for (const [id, named] of Object.entries(manifest.wit_interfaces ?? {})) {
      assert.equal(named, (speaksEarlier(file) ? earlier : agreed)[id], `${file} must name ${id} by its digest`);
    }
    if (manifest.wit_interfaces) apps += 1;
  }
  return apps;
}

// What was agreed on 28 December 2026 (BUS-1, BUS-2): a right and a person are handles that only Home gives out, each
// call names its right, and an input names its screen. `text` gives the file of a package.
export function checkHandles(text) {
  const bare = (folder) => text(folder).replace(/\/\/[^\n]*/g, "").replace(/\s+/g, " ");
  const [core, small, larger, messaging, files, call] =
    ["core-0.1", "ui-0.2", "ui-0.3", "messaging-0.1", "webspace-0.1", "carrier-0.1"].map(bare);
  for (const [name, own] of [["grant", core], ["person", core]]) {
    includes(own, `resource ${name} {`, `${name} must be a handle`);
  }
  for (const [name, own] of [["core", core], ["ui@0.2", small], ["ui@0.3", larger], ["messaging", messaging], ["webspace", files], ["carrier", call]]) {
    assert.ok(!/\bgrant-id\b|\btype (?:grant|person|right) = |\bcapabilities\b/.test(own), `${name} must hold no right and no person as a text`);
    assert.ok(!/\b(?:grant|right|person|permission|on|to): (?:option<)?string\b/.test(own), `${name} must take no right and no person as a text`);
  }
  includes(core, "on: borrow<grant>,", "the general call must need a right");
  includes(core, "record input { revision: u64,", "an input must name its screen");
  includes(small, "present: async func(document: list<block>) -> result<u64, bus-error>;", "present must answer the revision");
  assert.match(larger, /record event \{[^}]*\brevision: u64\b/, "an event of the larger screen must name its screen");
  const written = text("messaging-0.1").replace(/\/\/[^\n]*/g, "");
  const inbox = section(written, "interface", "inbox");
  const calls = [...inbox.matchAll(/([a-z-]+): async func\(([^)]*)\)/g)];
  assert.deepEqual(calls.map(([, name]) => name), ["send", "look-up", "next-event", "shown"]);
  for (const [, name, needs] of calls) includes(needs, "permission: borrow<grant>", `${name} must need its right`);
  includes(calls[0][2], "to: borrow<person>", "a message must go to a person that Home gave");
  includes(section(written, "record", "message"), "sender: person", "Home must say who sent a message");
  for (const [name, own, count] of [["webspace", files, 4], ["carrier", call, 3]]) {
    const each = [...own.matchAll(/([a-z-]+): async func\(([^)]*)\)/g)];
    assert.equal(each.length, count);
    for (const [, one, needs] of each) includes(needs, "permission: borrow<grant>", `${name} ${one} must need its right`);
  }
  includes(call, "to: borrow<person>", "a question must go to a person that Home gave");
  includes(call, "%from: person", "Home must say who asks");
}

export function checkBusWit() {
  checkHandles((folder) => readFileSync(resolve(repoRoot, `elastos/wit/packages/${folder}/package.wit`), "utf8"));
  const witPath = resolve(repoRoot, "elastos/wit/elastos-bus-v1.wit");
  const fixtureRoot = resolve(repoRoot, "elastos/tests/fixtures/components/bus-v1");
  const wit = readFileSync(witPath, "utf8");
  const witSha256 = createHash("sha256").update(wit).digest("hex");
  const fixtureManifest = JSON.parse(readFileSync(resolve(fixtureRoot, "capsule.json"), "utf8"));
  const fixtureArtifact = readFileSync(resolve(fixtureRoot, fixtureManifest.entrypoint));
  const componentBuilder = readFileSync(resolve(repoRoot, "scripts/build-component-capsule.sh"), "utf8");
  const productCatalog = readFileSync(resolve(repoRoot, "components.json"), "utf8");

  includes(wit, "package elastos:bus@1.0.0;");
  includes(wit, "Manifest contract id: elastos:bus@v1.");

  const world = section(wit, "world", "product-capsule-v1");
  for (const imported of ["runtime", "identity", "capabilities", "providers"]) {
    includes(world, `import ${imported};`, `world must import ${imported}`);
  }
  includes(world, "export lifecycle;", "world must export lifecycle");

  const requiredInterfaces = {
    runtime: ["info: func() -> runtime-info;"],
    identity: ["context: func() -> identity-context;"],
    capabilities: ["request: func(request: capability-request) -> result<capability-grant, bus-error>;"],
    providers: ["invoke: func(request: invoke-request) -> result<invoke-response, bus-error>;"],
    lifecycle: ["run: func() -> result<_, bus-error>;"],
  };
  for (const [interfaceName, required] of Object.entries(requiredInterfaces)) {
    const body = section(wit, "interface", interfaceName);
    for (const value of required) includes(body, value, `${interfaceName} must define ${value}`);
  }

  const providerRequest = section(wit, "record", "invoke-request");
  assert.ok(!/\bprovider\b/.test(providerRequest), "invoke request must select a resource, not a provider");

  assert.equal(fixtureManifest.runtime_abi, "elastos.component/v1");
  assert.equal(fixtureManifest.bus_contract, "elastos:bus@v1");
  assert.equal(fixtureManifest.execution, "component");
  assert.equal(fixtureManifest.wit_world_sha256, witSha256, "fixture must bind the checked-in WIT");
  assert.ok(!productCatalog.includes("bus-v1-conformance"), "test fixture must not enter components.json");

  const artifactText = fixtureArtifact.toString("latin1");
  for (const hostPath of [/\/Users\/[^/\0]+\//, /\/home\/[^/\0]+\//, /[A-Za-z]:\\Users\\/]) {
    assert.ok(!hostPath.test(artifactText), "component artifact must not embed a developer home path");
  }

  const files = repoFiles();
  const apps = checkNamedInterfaces(files, (file) => readFileSync(resolve(repoRoot, file), "utf8"));
  assert.ok(apps >= 10, `only ${apps} apps name their interfaces`);
  // The abilities of an agent's tools are no interface of an app: Home itself runs those programs.
  assert.ok(!files.some((file) => file.startsWith("elastos/wit-") && !file.startsWith("elastos/wit-abilities/")),
    "an interface lies outside elastos/wit");
  const v2FixtureRoot = resolve(repoRoot, "elastos/tests/fixtures/components/bus-v2");
  const v2FixtureManifest = JSON.parse(
    readFileSync(resolve(v2FixtureRoot, "capsule.json"), "utf8"),
  );
  const v2FixtureArtifact = readFileSync(resolve(v2FixtureRoot, v2FixtureManifest.entrypoint));

  assert.equal(v2FixtureManifest.runtime_abi, "elastos.component/v1");
  assert.equal(v2FixtureManifest.execution, "component");
  assert.deepEqual(Object.keys(v2FixtureManifest.wit_interfaces).sort(), ["elastos:core@0.1", "elastos:ui@0.2"],
    "the test app must name what it uses");
  assert.ok(!productCatalog.includes("bus-v2-conformance"), "test fixture must not enter components.json");

  const v2ArtifactText = v2FixtureArtifact.toString("latin1");
  for (const hostPath of [/\/Users\/[^/\0]+\//, /\/home\/[^/\0]+\//, /[A-Za-z]:\\Users\\/]) {
    assert.ok(!hostPath.test(v2ArtifactText), "component artifact must not embed a developer home path");
  }

  for (const required of ["mktemp -d", "--locked", "--remap-path-prefix", "CARGO_TARGET_DIR"]) {
    includes(componentBuilder, required, `component builder must use ${required}`);
  }
  includes(
    componentBuilder,
    'COMPONENTIZE_ARGS+=("$BUS_CONTRACT")',
    "component builder must pass the bus contract to the componentize tool",
  );

  assert.deepEqual(readdirSync(resolve(repoRoot, "elastos/wit/packages")).sort(), Object.keys(PACKAGES).sort(),
    "a package stands in this list too");
  // The world must carry exactly these items: an extra import or export would
  // silently widen the authority the runtime binds.
  const worldItems = (body) => ({
    imports: [...body.matchAll(/\bimport\s+([^;{}]+);/g)].map((match) => match[1].trim()).sort(),
    exports: [...body.matchAll(/\bexport\s+([^;{}]+);/g)].map((match) => match[1].trim()).sort(),
  });
  const core = packageText("core-0.1");
  assert.deepEqual(worldItems(section(core, "world", "core")), {
    imports: ["clock", "handles", "identity", "providers", "random", "runtime"],
    exports: ["lifecycle"],
  }, "the core world must import and export exactly the interfaces the runtime binds");
  for (const [folder, [declaration, interfaces]] of Object.entries(PACKAGES)) {
    const text = packageText(folder);
    includes(text, declaration, `${folder} package declaration missing`);
    for (const [interfaceName, required] of Object.entries(interfaces)) {
      const body = section(text, "interface", interfaceName);
      for (const value of required) includes(body, value, `${folder} ${interfaceName} must define ${value}`);
    }
  }
  const messagingWit = packageText("messaging-0.1");
  checkMessagingWit(messagingWit);

  // The componentize binary and `elastos capsule build` both include this module.
  const encoderSource = readFileSync(
    resolve(repoRoot, "elastos/crates/elastos-server/src/build_cmd/encode.rs"),
    "utf8",
  );
  const componentizeTool = readFileSync(
    resolve(repoRoot, "elastos/tools/componentize/src/main.rs"),
    "utf8",
  );
  includes(
    componentizeTool,
    "crates/elastos-server/src/build_cmd/encode.rs",
    "componentize tool must include the encoder",
  );
  const runtimeValidator = readFileSync(
    resolve(repoRoot, "elastos/crates/elastos-server/src/component.rs"),
    "utf8",
  );
  checkAccessProof(runtimeValidator, encoderSource);
  assert.deepEqual(
    extractTable(runtimeValidator, "ALLOWED_BUS_IMPORTS"),
    ["capabilities", "identity", "providers", "runtime", "types"].map((name) => `elastos:bus/${name}@1.0.0`),
    "runtime admission table must match the Bus v1 world imports",
  );

  for (const stale of ["elastos.component-bus/v1", "component-bus-fixture"]) {
    assert.ok(!wit.includes(stale), `WIT contains stale identifier ${stale}`);
    assert.ok(!componentBuilder.includes(stale), `builder contains stale identifier ${stale}`);
  }

  const coreRequest = section(core, "record", "invoke-request");
  assert.ok(!/\bprovider\b/.test(coreRequest), "an app's request must select a resource, not a provider");

  const forbiddenAuthorityPatterns = [
    /\bwasi:/i,
    /\bfilesystem\b/i,
    /\bpreopen\b/i,
    /\bpath\b/i,
    /\bnetwork\b/i,
    /\bsocket\b/i,
    /\btcp\b/i,
    /\budp\b/i,
    /\bhttp\b/i,
    /\burl\b/i,
    /\bgateway\b/i,
    /\benv\b/i,
    /\bprovider-id\b/i,
  ];
  for (const forbidden of forbiddenAuthorityPatterns) {
    assert.ok(!forbidden.test(wit), `WIT must not expose ${forbidden}`);
    for (const folder of Object.keys(PACKAGES)) {
      // A comment that says what an app does not get exposes nothing.
      const said = packageText(folder).replace(/\/\/[^\n]*/g, "");
      assert.ok(!forbidden.test(said), `${folder} must not expose ${forbidden}`);
    }
  }

  // Bus v1 removal date: one constant in manifest.rs, the same calendar day in
  // the removal paragraph of both capsule docs, next to BUS_V1_REMOVAL_DATE.
  // The check fails closed when any of the three disagree.
  const manifestSource = readFileSync(
    resolve(repoRoot, "elastos/crates/elastos-common/src/manifest.rs"),
    "utf8",
  );
  const removalDateMatch = manifestSource.match(
    /\bpub const BUS_V1_REMOVAL_DATE\s*:\s*&str\s*=\s*"(\d{4}-\d{2}-\d{2})"\s*;/,
  );
  assert.ok(removalDateMatch, "BUS_V1_REMOVAL_DATE missing");
  const removalDate = removalDateMatch[1];
  const authoringDoc = readFileSync(
    resolve(repoRoot, "docs/CAPSULE_AUTHORING.md"),
    "utf8",
  );
  const modelDoc = readFileSync(resolve(repoRoot, "docs/CAPSULE_MODEL.md"), "utf8");
  // The constant is the removal day. Both capsule docs must state that same
  // day. This gate does not pin the wording of the Rust comment.
  assertBusV1RemovalDateStated(authoringDoc, removalDate, "CAPSULE_AUTHORING.md");
  assertBusV1RemovalDateStated(modelDoc, removalDate, "CAPSULE_MODEL.md");

  const kit = readFileSync(resolve(repoRoot, "examples/capsule-kit/PATTERNS.md"), "utf8");
  assert.doesNotMatch(kit, /`elastos:bus[\/@`]/, "The kit must name individual packages");
  const reader = kit.split("## 6. Bus v2 slices and stop")[1]?.split("**Runtime must")[0] ?? "";
  for (const pin of ["wit_interfaces", "elastos:core@0.1", "elastos:ui@0.2", "SHA-256"]) {
    includes(reader, pin, `The kit's reader checklist is missing ${pin}`);
  }

  console.log(`PASS ElastOS Bus WIT sha256=${witSha256}`);
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  checkBusWit();
}
