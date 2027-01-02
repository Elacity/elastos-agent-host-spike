import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";
import test from "node:test";
import {
  assertBusV1RemovalDateStated,
  checkBusWit,
  checkHandles,
  checkMessagingWit,
  checkNamedInterfaces,
  extractTable,
} from "./check-elastos-bus-wit.mjs";

// The interfaces of Bus v1, which the Runtime keeps for apps of ElastOS 2.0.2.
const v1AuthorityTable = ["types", "runtime", "identity", "capabilities", "providers"]
  .map((name) => `elastos:bus/${name}@1.0.0`).sort();

const rustTableSource = (entries) => `
const ALLOWED_BUS_IMPORTS: &[&str] = &[
${entries.map((entry) => `    "${entry}",`).join("\n")}
];
`;

test("the interface packages, their names in every app and Bus v1 agree", () => {
  checkBusWit();
});

test("each component example counts as a package-pinned app", () => {
  const root = new URL("../", import.meta.url);
  const text = (file) => readFileSync(new URL(file, root), "utf8");
  const files = execFileSync("git", ["ls-files", "-co", "--exclude-standard", "-z", "examples/*capsule.json"],
    { cwd: root, encoding: "utf8" }).split("\0").filter(Boolean);
  const apps = files.filter((file) => JSON.parse(text(file)).execution === "component");
  assert.ok(apps.length >= 13);
  assert.equal(checkNamedInterfaces(apps, text), apps.length);
});

test("an app of this repository cannot name one file for all interfaces, a wrong digest or a changed copy", () => {
  const root = new URL("../", import.meta.url);
  const text = (file) => readFileSync(new URL(file, root), "utf8");
  const app = "capsules/documents/capsule.json";
  const copy = "examples/app-parts/wit/core-0.1/package.wit";
  assert.equal(checkNamedInterfaces([app, copy], text), 1);
  const changed = (file, change) => (name) => name === file ? change(text(name)) : text(name);
  const manifest = (change) => changed(app, (value) => {
    const parsed = JSON.parse(value);
    change(parsed);
    return JSON.stringify(parsed);
  });
  for (const [reader, refusal] of [
    [manifest((it) => it.bus_contract = "elastos:bus@2.0.0"), /names one file for all interfaces/],
    [manifest((it) => it.wit_interfaces["elastos:core@0.1"] = "0".repeat(64)), /must name elastos:core@0\.1 by its digest/],
    [manifest((it) => it.wit_interfaces["elastos:later@0.1"] = "0".repeat(64)), /must name elastos:later@0\.1 by its digest/],
    [changed(copy, (value) => `${value}// mine\n`), /must be the checked-in package/],
  ]) assert.throws(() => checkNamedInterfaces([app, copy], reader), refusal);
  assert.throws(() => checkNamedInterfaces(["examples/new/wit/elastos-bus-v2.wit"], text), /one file for all interfaces is back/);
});

test("a right and a person cannot become a text again", () => {
  const read = (folder) => readFileSync(new URL(`../elastos/wit/packages/${folder}/package.wit`, import.meta.url), "utf8");
  checkHandles(read);
  for (const [folder, was, now, why] of [
    ["core-0.1", "on: borrow<grant>", "on: option<borrow<grant>>", /must need a right/],
    ["core-0.1", "record input { revision: u64,", "record input {", /must name its screen/],
    ["core-0.1", "request: async func(", "request: async func(on: string, ", /as a text/],
    ["ui-0.2", "result<u64, bus-error>", "result<_, bus-error>", /answer the revision/],
    ["messaging-0.1", "send: async func(to: borrow<person>, ", "send: async func(to: string, ", /as a text/],
    ["messaging-0.1", "shown: async func(permission: borrow<grant>, ", "shown: async func(", /shown must need its right/],
    ["messaging-0.1", "sender: person", "sender: string", /who sent/],
  ]) {
    const changed = (name) => {
      const text = read(name);
      if (name !== folder) return text;
      assert.ok(text.includes(was), was);
      return text.replace(was, now);
    };
    assert.throws(() => checkHandles(changed), why);
  }
});

const messaging = readFileSync(new URL(
  "../elastos/wit/packages/messaging-0.1/package.wit", import.meta.url,
), "utf8");
const received = "attachments: list<webspace-ref>,\n  }";

test("messaging accepts the contract and a comment", () => {
  checkMessagingWit(messaging.replace("interface types {", "interface types { // Person: Ada Li 👋"));
});

test("messaging requires WebSpace references in received events", () => {
  const bodyOnly = messaging.replace(received, "}");
  assert.throws(() => checkMessagingWit(bodyOnly), {
    code: "ERR_ASSERTION", message: /^messaging declarations changed from the elastos:messaging@0\.1\.0 contract\b/,
  });
  assert.notEqual(bodyOnly, messaging);
  checkMessagingWit(messaging);
});

test("messaging rejects changed declarations", () => {
  for (const item of [
    "no-capability(string),", "delivered,", "package elastos:messaging@0.1.0;",
    "sender: person,", "type message-id = string;", "type webspace-ref = string;",
    "unreachable(string),", "busy(string),", "rejected(string),",
    "offline(string),", "timeout(string),", "payload-too-large(string),",
    received, "received(message),", "shown: async", "look-up: async", "again: async",
    "send: async", "next-event: async", "attachments: list<webspace-ref>",
    "result<message-id, messaging-error>", "result<inbox-event, messaging-error>",
  ]) {
    assert.ok(messaging.includes(item), item);
    // Retain the deleted text in a comment to catch substring-only checks.
    const changed = messaging.replace(item, "") + `\n// ${item}\n`;
    assert.throws(() => checkMessagingWit(changed), /messaging declarations changed/, item);
  }
});

test("messaging rejects extra authorities", () => {
  const extraWorld = messaging + "\nworld extra { import inbox; }\n";
  assert.throws(() => checkMessagingWit(extraWorld), /messaging declarations changed/);
  for (const name of ["voicecall", "videocall", "email", "streaming"]) {
    const changed = messaging + `\ninterface ${name} {}\n`;
    assert.throws(() => checkMessagingWit(changed), /messaging declarations changed/, name);
  }
  for (const item of ["extra: func();", "resource handle;", "record route { ip: string }"]) {
    const changed = messaging.replace("interface inbox {", `interface inbox { ${item}`);
    assert.throws(() => checkMessagingWit(changed), /messaging declarations changed/, item);
  }
});

test("messaging rejects replacement fields and payloads", () => {
  for (const field of ["IP", "Ip", "hosts", "peerIp", "ports", "ticket", "address", "?", "#", "", ".", "..", "::1"]) {
    const changed = messaging.replace("to: borrow<person>", `${field}: borrow<person>`);
    assert.throws(() => checkMessagingWit(changed), /messaging declarations changed/, field);
  }
  for (const [from, to] of [
    [received, "attachments: list<list<u8>>,\n  }"],
    ["sender: person", "sender: string"],
    ["received(message)", "received(string)"],
    ["busy(string)", "busy(u32)"],
    ["send: async func", "send: func"],
    ["next-event: async func", "next-event: func"],
  ]) {
    const changed = messaging.replace(from, to);
    assert.throws(() => checkMessagingWit(changed), /messaging declarations changed/, from);
  }
});

test("extractTable reads every literal in the allowlist slice", () => {
  const source = rustTableSource(v1AuthorityTable);
  assert.deepEqual(extractTable(source, "ALLOWED_BUS_IMPORTS"), v1AuthorityTable);
});

test("extractTable surfaces a planted foreign authority instead of skipping it", () => {
  // Both shapes below were silently dropped by the earlier pre-filter, so a
  // smuggled entry left the comparison untouched and the gate stayed green.
  const planted = rustTableSource([
    ...v1AuthorityTable,
    "wasi:filesystem/types@0.2.0",
    "elastos:core/runtime@0.1.0",
  ]);
  const extracted = extractTable(planted, "ALLOWED_BUS_IMPORTS");
  assert.ok(
    extracted.includes("wasi:filesystem/types@0.2.0"),
    "a WASI authority must reach the comparison",
  );
  assert.ok(
    extracted.includes("elastos:core/runtime@0.1.0"),
    "an authority of another kind of app must reach the comparison",
  );
  assert.notDeepEqual(extracted, v1AuthorityTable);
});

test("extractTable refuses a table that is not a slice literal", () => {
  assert.throws(
    () => extractTable("const ALLOWED_BUS_IMPORTS: Vec<String> = Vec::new();", "ALLOWED_BUS_IMPORTS"),
    /must be a slice literal/,
  );
});

for (const tableName of ["ALLOWED_BUS_IMPORTS"]) {
  const valid = rustTableSource(v1AuthorityTable);
  const refuses = (source) => assert.throws(() => extractTable(source, tableName),
    (error) => error.message.includes(tableName), `${tableName} must name the refused table`);

  for (const entry of ["EXTRA", '""', 'concat!("wasi:", "filesystem/types@0.2.0")',
    'r"wasi:filesystem/types@0.2.0"', 'b"wasi:filesystem/types@0.2.0"',
    '"wasi:filesystem/types@0.2.0".trim()', "42", '"bad\\q"']) {
    test(`${tableName} refuses planted entry ${entry}`, () => {
      const planted = `const EXTRA: &str = "wasi:filesystem/types@0.2.0";\n${valid}`
        .replace("];", `    ${entry},\n];`);
      refuses(planted);
      assert.deepEqual(extractTable(valid, tableName), v1AuthorityTable);
    });
  }

  const malformed = {
    "non-literal binding followed by unrelated slice": valid.replace("= &[", "= OTHER;\nconst UNRELATED: &[&str] = &["),
    "unexpected type": valid.replace(": &[&str]", ": Vec<&str>"),
    "missing terminator": valid.replace("];", "]"),
    "missing closing bracket": valid.replace("];", ";"),
    "missing comma": valid.replace('",', '"'),
    "empty entry": valid.replace("= &[", "= &[,"),
    "extra comma": valid.replace("];", ",];"),
    "unparsed tail": valid.replace("];", "] EXTRA;"),
    "duplicate binding": valid + valid,
    "prefix name only": valid.replaceAll(tableName, `${tableName}_OTHER`),
  };
  for (const [shape, planted] of Object.entries(malformed)) {
    test(`${tableName} refuses ${shape}`, () => {
      refuses(planted);
      assert.deepEqual(extractTable(valid, tableName), v1AuthorityTable);
    });
  }

  test(`${tableName} permits line comments and a final entry without a comma`, () => {
    const source = valid.replace("= &[", '= &[ // "comment is not an entry",\n')
      .replace(/,\n\];/, " // final entry\n];");
    assert.deepEqual(extractTable(source, tableName), v1AuthorityTable);
  });
}

test("Bus v1 removal check refuses a bare date that is not the removal paragraph", () => {
  assert.throws(
    () =>
      assertBusV1RemovalDateStated(
        "An unrelated note mentions 2027-03-31.\n\nBus v1 stays.\n",
        "2027-03-31",
        "sample",
      ),
    /BUS_V1_REMOVAL_DATE/,
  );
});

test("Bus v1 removal check refuses a second date beside BUS_V1_REMOVAL_DATE", () => {
  assert.throws(
    () =>
      assertBusV1RemovalDateStated(
        "Bus v1 removal date: 2027-06-30 (`BUS_V1_REMOVAL_DATE`). Also 2027-03-31.\n",
        "2027-03-31",
        "sample",
      ),
    /must name only 2027-03-31/,
  );
});

test("Bus v1 removal check refuses a paragraph that does not refuse the init scaffold", () => {
  assert.throws(
    () =>
      assertBusV1RemovalDateStated(
        "Runtime removes Bus v1 on 2027-03-31 (`BUS_V1_REMOVAL_DATE`).\n",
        "2027-03-31",
        "sample",
      ),
    /refuses a Bus v1 scaffold/,
  );
});

test("Bus v1 removal check reads a CRLF removal paragraph", () => {
  const doc = [
    "Earlier date 2026-01-01 stays outside.",
    "",
    "Runtime removes Bus v1 on 2027-03-31 (`BUS_V1_REMOVAL_DATE`).",
    "`elastos init` refuses a Bus v1 scaffold on or after that day.",
    "",
    "Later date 2028-01-01 stays outside.",
  ].join("\r\n");
  assertBusV1RemovalDateStated(doc, "2027-03-31", "sample");
});
