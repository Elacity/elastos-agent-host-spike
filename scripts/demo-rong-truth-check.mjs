import { createHash } from "node:crypto";
import fs, { realpathSync, statSync } from "node:fs";
import { basename, dirname, isAbsolute, relative, resolve, sep } from "node:path";
import { parseArgs } from "node:util";
const here = realpathSync(import.meta.filename), limit = 256 * 1024, oversized = "Each input file must fit in 256 KiB.";
class Refusal extends Error {}
function refuse(message) { throw new Refusal(message); }
function input(root, path, kind = "source", missing) {
  const label = kind === "matrix" ? "the matrix" : basename(path), unreadable = missing ?? `Check that ${label} is readable UTF-8.`;
  let fd;
  try {
    const file = realpathSync(resolve(root, path)), local = relative(root, file);
    if (isAbsolute(local) || local === ".." || local.startsWith(".." + sep))
      refuse(missing ?? (kind === "matrix" ? "Select a matrix inside the repository." : `Keep ${label} inside the repository.`));
    const stat = statSync(file, { bigint: true });
    if (!stat.isFile()) refuse(unreadable);
    if (kind === "proof") return local.split(sep).join("/");
    if (stat.size > BigInt(limit)) refuse(oversized);
    fd = fs.openSync(file, fs.constants.O_RDONLY | fs.constants.O_NONBLOCK);
    const opened = fs.fstatSync(fd, { bigint: true }), changed = `Check ${label} again. The file changed during the check.`;
    if (opened.dev !== stat.dev || opened.ino !== stat.ino || realpathSync(file) !== file) refuse(changed);
    const buffer = Buffer.allocUnsafe(limit + 1), data = buffer.subarray(0, fs.readSync(fd, buffer));
    if (data.length > limit) refuse(oversized);
    if (BigInt(data.length) !== stat.size) refuse(changed);
    const text = new TextDecoder("utf-8", { fatal: true }).decode(data);
    return kind === "matrix" ? { text, data } : text;
  } catch (error) { if (error instanceof Refusal) throw error; refuse(unreadable); }
  finally { if (fd !== undefined) fs.closeSync(fd); }
}
function defaultAgents(source) {
  const invalid = "Check the Cargo feature defaults.", features = new Map(), sections = source.replace(/#.*$/gm, "").split(/^\s*\[features\]\s*$/m);
  if (sections.length !== 2) refuse(invalid);
  const rest = sections[1].split(/^\s*\[/m)[0].replace(/^[ \t]*([\w-]+)[ \t]*=[ \t]*\[([^\]]*)\][ \t]*\r?$/gm, (_, key, list) => {
    const names = list.split(",").map(name => name.trim()); if (!names.at(-1)) names.pop();
    if (features.has(key) || !names.every(name => /^(["'])[\w.+:/?-]+\1$/.test(name))) refuse(invalid);
    features.set(key, names.map(name => name.slice(1, -1))); return "";
  });
  if (rest.trim() || !features.has("default")) refuse(invalid);
  const enabled = new Set(["default"]); // Visit each local feature once, including cycles.
  for (const key of enabled) for (const name of features.get(key) ?? []) enabled.add(name);
  return enabled.has("prototype-agents");
}
const key = name => name.toLowerCase().replace(/[-_ ]/g, "");
function catalog(source) {
  try {
    const { external = {}, capsules = {}, profiles: { home: { components: home } } } = JSON.parse(source);
    if (!Array.isArray(home) || [external, capsules].some(m => !m || typeof m !== "object" || Array.isArray(m))) throw new Error();
    const names = new Set(["custody-provider", "services", ...Object.keys(external), ...Object.keys(capsules), ...home]);
    if (![...names].every(n => typeof n === "string" && /^[a-z0-9]+(?:[-_][a-z0-9]+)*$/i.test(n))) throw new Error();
    const pattern = [...names].sort((a, b) => b.length - a.length).map(n => n.toLowerCase().replace(/[-_]/g, " ?")).join("|");
    return { pattern: `\\b(?:(?:prototype *)?agent|${pattern})s?\\b`, installed: new Set(home.map(key)) };
  } catch { refuse("Check the Home component list."); }
}
function proofArguments(span, line) {
  const [head, ...flags] = span.replace(/^(?:node|bash|sh|python3?|perl)\s+/, "").split(/\s+(?=-)/), paths = head.split(/\s+(?=[^\s/]+\/)/);
  for (const flag of flags) {
    const [option, ...args] = flag.replace(/^(-+[\w-]+)=/, "$1 ").match(/"[^"]*"|'[^']*'|\S+/g), value = /^--(mode|commit|digest)$/.test(option);
    if (/^--(matrix|file)$/.test(option) && !args.length) paths.push("");
    if (/^--(?:file|matrix|mode|commit|digest)=\s/.test(flag) || (value && (!args.length || /^(["'])\s*\1$/.test(args[0])))) refuse(`${line} needs a value for ${option}.`);
    if (value && /^(?:sha256:)?[\w-]+$/.test(args[0])) args.shift();
    for (const arg of args) paths.push(arg);
  }
  return paths.map(path => path.replace(/^(["'])(.*)\1$/, "$2"));
}
function proofs(root, proof, required, line) {
  const spans = proof.split("`"), missing = `${line} needs an existing file inside the repository.`;
  if (spans.length % 2 === 0) refuse(`${line} has an incomplete proof citation.`);
  let found = false;
  for (const span of spans.filter((s, i) => i % 2 && s.trim() !== "default")) for (const path of proofArguments(span.trim(), line)) {
    if (/[?#\\]/.test(path) || path.split("/").some(part => !part || part === "." || part === "..")) refuse(missing);
    const file = input(root, path, "proof", missing);
    found ||= /^(scripts|docs|tests)\/|\.md$|(?:^|[./_-])tests?\./i.test(file);
  }
  if (required && !found) refuse(`${line} needs a test, script or document as proof.`);
}
const findings = [[178, /\btrusted *display/], [209, /\bhosted *(operator|protection)/], [210, /\blocked *home *(os *user|protection)|os *users?.*locked *home/]];
// A verb governs the list until a new predicate, as in “includes Wallet, services stay optional”.
function denied(before, after) {
  if (/\b(?:no|omits|excludes|no default on) $/.test(before)) return true;
  const predicate = after.replace(/^(?:components? )?(?:is|are|stays?) /, "");
  const verb = /^.*(?<!\bnot )\b(?:installs?|installed|includes?|included|ships?|shipped|enables?|enabled|default on)\b(.*)$/.exec(before);
  if (verb && (predicate === after || /^ #?$/.test(verb[1]))) return false;
  return /^not (?:installed|enabled|on)(?: by default)?(?: in (?:home|v3 0))?$/.test(predicate) ||
    /^(?:not in default home|hidden from default home|off (?:by|the) default|with only(?: hidden from default home(?: with an installed proof harness)?)?|optional|available on request)$/.test(predicate);
}
function claims(text, area, proved, facts, line) {
  const positive = /\bdefault\b/.test(text.replace(/\b(?:no|off by|off the|hidden from) default\b/g, ""));
  if (area || proved || positive) for (const match of text.matchAll(facts.pattern)) {
    const name = key(match[0]), before = text.slice(0, match.index), after = text.slice(match.index + match[0].length).trim();
    if (!area && denied(before, after)) continue;
    // A provider named as the target of a namespace can recur in the same list.
    if (!area && !positive && before.includes("namespace for ") && !/\b(?:ships?|shipped|installs?|installed|enables?|enabled|includes?|included|bundles?|bundled|on)\b/.test(text) &&
        (before.endsWith("namespace for ") || (!after && before.includes(`namespace for ${match[0]} for `)))) continue;
    if (/^(prototype)?agents?$/.test(name)) {
      if (!facts.agents) refuse(`${line} claims agents that the default build omits.`);
    } else if (!facts.installed.has(name) && !facts.installed.has(name.replace(/s$/, ""))) {
      if ((name === "custody" && /\b(?:key|locked home) $/.test(before)) || (/^nodes?$/.test(name) && /\blocal $/.test(before)) ||
          (/^creators?$/.test(name) && /^names?\b/.test(after))) continue;
      refuse(`${line} claims a component outside the default Home profile.`);
    }
  }
  if (proved) for (const [id, gap] of facts.open)
    if (gap.test(text) || new RegExp(`#${id}\\b`).test(text)) refuse(`${line} claims protection still open under #${id}.`);
}
const words = text => text.toLowerCase().replace(/[^a-z0-9#]+/g, " ").trim();
const forms = raw => [words(raw), words(raw.replace(/([a-z])([A-Z])/g, "$1 $2"))];
const implied = /^(?:default )?(?:enabled|installed|included|on|ships?|shipped)(?:$| optional$| (?:by default|in|on|with|for|not)\b)/;
function checkRows(source, root, strict, facts) {
  const rows = source.split(/\r?\n/).map((s, i) => [`Line ${i + 1}`, ...s.split("|").map(c => c.trim())]).filter(r => r.length > 2);
  const invalid = "Check the matrix table and status values.";
  if (rows.length < 3 || rows[0].slice(1).join("|") !== "|ID|Area|Status|Shipped in v3.0 (proved)|Follows in v3.1 (not in v3.0)|Proof paths & commands|" ||
      !/^\|(?:-+\|){6}$/.test(rows[1].slice(1).join("|"))) refuse(invalid);
  for (const row of rows.slice(2)) {
    const [line,, id, area, status, shipped, follows, proof] = row, full = status === "shipped-v3.0", proved = full || status === "partial-v3.0-continued-v3.1";
    if (row.length !== 9 || row[1] || row[8] || !id || !area || !shipped || !follows || !proof ||
        !(proved || status === "planned-v3.1" || status === "pending-v3.0-check")) refuse(invalid);
    if (strict && status === "pending-v3.0-check") refuse(`${line} needs a final status.`);
    proofs(root, proof, proved, line);
    const inspect = (raw, isArea) => new Set(forms(raw)).forEach(text => claims(text, isArea, proved, facts, line));
    if (full) inspect(area, true);
    for (const clause of shipped.split(/;|\.\s+|\b(?:but|while|whereas)\b|(?<=default|optional)(?:,| and\b)/i)) {
      if (!full && forms(clause).some(text => implied.test(text))) inspect(area, true);
      inspect(clause, false);
    }
  }
}
export function checkTruthMatrix({ root = resolve(dirname(here), ".."), matrix = "docs/V3_TRUTH_IN_LABELING.md", strict = false } = {}) {
  let matrix_sha256 = null;
  try {
    root = realpathSync(root);
    const { text, data } = input(root, matrix, "matrix");
    matrix_sha256 = createHash("sha256").update(data).digest("hex");
    const agents = defaultAgents(input(root, "elastos/crates/elastos-server/Cargo.toml")), security = input(root, "SECURITY.md");
    if (!security.trim()) refuse("SECURITY.md needs a statement of current limits.");
    const open = findings.filter(([id]) => new RegExp(`(?:#|issues/)${id}\\b`).test(security));
    checkRows(text, root, strict, { agents, ...catalog(input(root, "components.json")), open });
    return { ok: true, matrix_sha256, errors: [] };
  } catch (error) { return { ok: false, matrix_sha256, errors: [error instanceof Refusal ? error.message : "Check the repository root."] }; }
}
if (import.meta.main ?? (process.argv[1] && realpathSync(process.argv[1]) === here)) {
  const string = { type: "string" }, boolean = { type: "boolean" }; let result;
  try { result = checkTruthMatrix(parseArgs({ options: { root: string, matrix: string, strict: boolean, json: boolean } }).values); }
  catch { result = { ok: false, matrix_sha256: null, errors: ["Check the command options."] }; }
  if (process.argv.includes("--json")) console.log(JSON.stringify(result));
  else result.ok ? console.log("Truth matrix passed.") : console.error(result.errors[0]);
  process.exitCode = result.ok ? 0 : 1;
}
