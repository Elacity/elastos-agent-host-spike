import assert from "node:assert/strict";
import test from "node:test";
import {
  assertBusV1RemovalDateStated,
  checkBusWit,
  extractTable,
} from "./check-elastos-bus-wit.mjs";

// The eight-interface authority table the v2 WIT world and both Rust
// allowlists (componentize tool and runtime admission) must carry.
const v2AuthorityTable = [
  "elastos:bus/types@2.0.0",
  "elastos:bus/runtime@2.0.0",
  "elastos:bus/identity@2.0.0",
  "elastos:bus/capabilities@2.0.0",
  "elastos:bus/providers@2.0.0",
  "elastos:bus/clock@2.0.0",
  "elastos:bus/random@2.0.0",
  "elastos:bus/ui@2.0.0",
].sort();

const rustTableSource = (entries) => `
const ALLOWED_BUS_V2_INTERFACES: &[&str] = &[
${entries.map((entry) => `    "${entry}",`).join("\n")}
];
`;

test("the Bus v2 gate reads the encoder allowlist the componentize tool includes", () => {
  checkBusWit();
});

test("extractTable reads every literal in the allowlist slice", () => {
  const source = rustTableSource(v2AuthorityTable);
  assert.deepEqual(extractTable(source, "ALLOWED_BUS_V2_INTERFACES"), v2AuthorityTable);
});

test("extractTable surfaces a planted foreign authority instead of skipping it", () => {
  // Both shapes below were silently dropped by the earlier pre-filter, so a
  // smuggled entry left the comparison untouched and the gate stayed green.
  const planted = rustTableSource([
    ...v2AuthorityTable,
    "wasi:filesystem/types@0.2.0",
    "elastos:bus/runtime@1.0.0",
  ]);
  const extracted = extractTable(planted, "ALLOWED_BUS_V2_INTERFACES");
  assert.ok(
    extracted.includes("wasi:filesystem/types@0.2.0"),
    "a WASI authority must reach the comparison",
  );
  assert.ok(
    extracted.includes("elastos:bus/runtime@1.0.0"),
    "a v1 authority must reach the comparison",
  );
  assert.notDeepEqual(extracted, v2AuthorityTable);
});

test("extractTable refuses a table that is not a slice literal", () => {
  assert.throws(
    () => extractTable("const ALLOWED_BUS_V2_INTERFACES: Vec<String> = Vec::new();", "ALLOWED_BUS_V2_INTERFACES"),
    /must be a slice literal/,
  );
});

for (const tableName of ["ALLOWED_BUS_V2_INTERFACES", "ALLOWED_BUS_V2_IMPORTS"]) {
  const valid = rustTableSource(v2AuthorityTable).replaceAll("ALLOWED_BUS_V2_INTERFACES", tableName);
  const refuses = (source) => assert.throws(() => extractTable(source, tableName),
    (error) => error.message.includes(tableName), `${tableName} must name the refused table`);

  for (const entry of ["EXTRA", '""', 'concat!("wasi:", "filesystem/types@0.2.0")',
    'r"wasi:filesystem/types@0.2.0"', 'b"wasi:filesystem/types@0.2.0"',
    '"wasi:filesystem/types@0.2.0".trim()', "42", '"bad\\q"']) {
    test(`${tableName} refuses planted entry ${entry}`, () => {
      const planted = `const EXTRA: &str = "wasi:filesystem/types@0.2.0";\n${valid}`
        .replace("];", `    ${entry},\n];`);
      refuses(planted);
      assert.deepEqual(extractTable(valid, tableName), v2AuthorityTable);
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
      assert.deepEqual(extractTable(valid, tableName), v2AuthorityTable);
    });
  }

  test(`${tableName} permits line comments and a final entry without a comma`, () => {
    const source = valid.replace("= &[", '= &[ // "comment is not an entry",\n')
      .replace(/,\n\];/, " // final entry\n];");
    assert.deepEqual(extractTable(source, tableName), v2AuthorityTable);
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
