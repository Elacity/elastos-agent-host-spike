import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import test from "node:test";
import { createHash } from "node:crypto";
import { mkdtempSync, mkdirSync, readFileSync, cpSync, writeFileSync, rmSync, symlinkSync } from "node:fs";
import { tmpdir } from "node:os";
import { resolve } from "node:path";
import { checkBusV2CapsuleWits, checkBusWit, extractTable } from "./check-elastos-bus-wit.mjs";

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


for (const fault of ["ignored dirs", "none", "trailing comma", "missing attributes", "text attribute", "elastos capsule", "hostile git", "global attributes", "extra wit", "extra wit dir", "symlink dir", "fixture drift", "fixture only", "one byte", "missing", "symlink", "hash", "parent binding", "zero capsules", "second capsule"]) {
  test(`product Bus v2 WIT gate: ${fault}`, () => {
    const root = mkdtempSync(resolve(tmpdir(), "bus-v2-wit-"));
    try {
      const env = Object.fromEntries(Object.entries(process.env).filter(([key]) => !key.startsWith("GIT_") && key !== "XDG_CONFIG_HOME"));
      Object.assign(env, { GIT_CONFIG_NOSYSTEM: "1", GIT_CONFIG_GLOBAL: "/dev/null" });
      execFileSync("git", ["init", "-q", root], { env });
      const attributes = readFileSync(new URL("../.gitattributes", import.meta.url), "utf8");
      if (fault !== "missing attributes") writeFileSync(resolve(root, ".gitattributes"), attributes);
      if (fault === "text attribute") writeFileSync(resolve(root, ".gitattributes"), attributes + "\ncapsules/**/wit/*.wit text\n");
      const wit = Buffer.from("Bus v2 fixture\n");
      mkdirSync(resolve(root, "elastos/wit-bus-v2"), { recursive: true });
      mkdirSync(resolve(root, "elastos/capsules"), { recursive: true });
      mkdirSync(resolve(root, "elastos/tests/fixtures/components"), { recursive: true });
      mkdirSync(resolve(root, "capsules/renamed/wit"), { recursive: true });
      mkdirSync(resolve(root, "capsules/renamed/src"));
      const runtimeWit = resolve(root, "elastos/wit-bus-v2/elastos-bus-v2.wit");
      writeFileSync(runtimeWit, wit);
      const local = resolve(root, "capsules/renamed/wit/elastos-bus-v2.wit");
      if (fault === "symlink dir") {
        rmSync(resolve(root, "capsules/renamed/wit"), { recursive: true });
        symlinkSync(resolve(root, "elastos/wit-bus-v2"), resolve(root, "capsules/renamed/wit"));
      } else if (fault === "symlink") symlinkSync(runtimeWit, local);
      else if (fault !== "missing") writeFileSync(local, fault === "one byte" ? Buffer.from("Bus v2 fixture!") : wit);
      if (fault === "extra wit") writeFileSync(resolve(root, "capsules/renamed/wit/extra.wit"), "extra");
      if (fault === "extra wit dir") mkdirSync(resolve(root, "capsules/renamed/wit/deps"));
      writeFileSync(resolve(root, "capsules/renamed/capsule.json"), JSON.stringify({
        bus_contract: ["zero capsules", "fixture only"].includes(fault) ? "elastos:bus@v1" : "elastos:bus@2.0.0",
        wit_world_sha256: fault === "hash" ? "bad" : createHash("sha256").update(wit).digest("hex"),
      }));
      writeFileSync(resolve(root, "capsules/renamed/src/lib.rs"),
        `wit_bindgen::generate!({ path: "${fault === "parent binding" ? "../../elastos/wit-bus-v2" : "wit"}", world: "product-capsule-v2"${fault === "trailing comma" ? ",\n" : ""} });`);
      if (["fixture drift", "fixture only"].includes(fault)) {
        const fixture = resolve(root, "elastos/tests/fixtures/components/bus-v2");
        mkdirSync(resolve(fixture, "wit"), { recursive: true });
        writeFileSync(resolve(fixture, "capsule.json"), JSON.stringify({ bus_contract: "elastos:bus@2.0.0", wit_world_sha256: createHash("sha256").update(wit).digest("hex") }));
        mkdirSync(resolve(fixture, "src"));
        writeFileSync(resolve(fixture, "src/lib.rs"), 'wit_bindgen::generate!({ path: "wit", world: "product-capsule-v2", });');
        writeFileSync(resolve(fixture, "wit/elastos-bus-v2.wit"), fault === "fixture drift" ? "drift" : wit);
      }
      if (fault === "ignored dirs") {
        for (const base of ["capsules", "elastos/capsules", "elastos/tests/fixtures/components"]) {
          for (const name of ["target", "target-build", "target-capsules", "node_modules", ".git"]) {
            const nested = resolve(root, base, name, "nested");
            mkdirSync(nested, { recursive: true });
            writeFileSync(resolve(nested, "capsule.json"), "invalid JSON: scan must skip this directory");
          }
        }
      }
      if (fault === "second capsule") {
        mkdirSync(resolve(root, "elastos/capsules/another"));
        writeFileSync(resolve(root, "elastos/capsules/another/capsule.json"),
          JSON.stringify({ bus_contract: "elastos:bus@2.0.0" }));
      }
      if (fault === "elastos capsule") cpSync(resolve(root, "capsules/renamed"), resolve(root, "elastos/capsules/another"), { recursive: true });
      if (["hostile git", "global attributes"].includes(fault)) {
        const saved = { ...process.env };
        try {
          process.env.HOME = root;
          writeFileSync(resolve(root, ".gitconfig"), `[core]\nattributesFile = ${resolve(root, "global-attributes")}\n`);
          process.env.GIT_DIR = "/absent-hostile-repository";
          process.env.GIT_CONFIG_COUNT = "1";
          process.env.GIT_CONFIG_KEY_0 = "core.attributesfile";
          process.env.GIT_CONFIG_VALUE_0 = resolve(root, "global-attributes");
          writeFileSync(resolve(root, "global-attributes"), "* -text\n");
          if (fault === "global attributes") rmSync(resolve(root, ".gitattributes"));
          if (fault === "hostile git") checkBusV2CapsuleWits(root);
          else assert.throws(() => checkBusV2CapsuleWits(root), /must have -text/);
        } finally {
          for (const key of Object.keys(process.env)) if (!(key in saved)) delete process.env[key];
          Object.assign(process.env, saved);
        }
      } else if (["ignored dirs", "none", "trailing comma", "elastos capsule"].includes(fault)) checkBusV2CapsuleWits(root);
      else if (["missing attributes", "text attribute"].includes(fault)) assert.throws(() => checkBusV2CapsuleWits(root), /must have -text/);
      else if (["extra wit", "extra wit dir"].includes(fault)) {
        assert.throws(() => checkBusV2CapsuleWits(root), /must contain only elastos-bus-v2\.wit/);
      } else if (fault === "symlink dir") {
        assert.throws(() => checkBusV2CapsuleWits(root), /wit must be a directory/);
      } else if (fault === "fixture only") {
        assert.throws(() => checkBusV2CapsuleWits(root), /at least one product Bus v2 capsule/);
      } else if (fault === "fixture drift") {
        assert.throws(() => checkBusV2CapsuleWits(root), /byte-identical WIT.*fixtures\/components\/bus-v2/);
      } else assert.throws(() => checkBusV2CapsuleWits(root));
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });
}
