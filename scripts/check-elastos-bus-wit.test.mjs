import assert from "node:assert/strict";
import test from "node:test";
import { extractTable } from "./check-elastos-bus-wit.mjs";

// The nine-interface authority table the v2 WIT world and both Rust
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
  "elastos:bus/credentials@2.0.0",
].sort();

const rustTableSource = (entries) => `
const ALLOWED_BUS_V2_INTERFACES: &[&str] = &[
${entries.map((entry) => `    "${entry}",`).join("\n")}
];
`;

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
