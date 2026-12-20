import { createHash } from "node:crypto";
import { readFileSync, realpathSync, statSync } from "node:fs";
import { dirname, isAbsolute, relative, resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";

const here = fileURLToPath(import.meta.url);
const limit = 256 * 1024;
class Refusal extends Error {}

// All four inputs are checkout files. Never echo their contents or host paths.
function input(path, description) {
  const oversized = new Refusal("Each input file must fit in 256 KiB.");
  try {
    const stat = statSync(path);
    if (!stat.isFile()) throw new Error();
    if (stat.size > limit) throw oversized;
    const data = readFileSync(path);
    if (data.length > limit) throw oversized;
    return { data, text: new TextDecoder("utf-8", { fatal: true }).decode(data) };
  } catch (error) {
    if (error === oversized) throw error;
    throw new Refusal(`Check that ${description} is readable UTF-8.`);
  }
}

function defaultAgents(source) {
  // Only the string array in [features] counts, including multiline lists and comments.
  const invalid = new Refusal("Check the Cargo feature defaults.");
  const sections = source.replace(/#.*$/gm, "").split(/^\s*\[features\]\s*$/m);
  if (sections.length !== 2) throw invalid;
  const section = sections[1].split(/^\s*\[/m)[0];
  const defaults = section.match(/^\s*default\s*=\s*\[([^\]]*)\]\s*$/m);
  if (!defaults || section.match(/^\s*default\s*=/gm).length !== 1) throw invalid;
  const names = defaults[1].trim().split(",").map(name => name.trim());
  if (!names.at(-1)) names.pop();
  if (!names.every(name => /^(["'])[\w.+:/?-]+\1$/.test(name))) throw invalid;
  return names.some(name => name.slice(1, -1) === "prototype-agents");
}

function hiddenComponents(source) {
  try {
    const manifest = JSON.parse(source);
    const home = manifest.profiles.home.components;
    if (!Array.isArray(home) || !home.every(name => typeof name === "string" && name)) throw new Error();
    const catalog = new Set(["custody-provider", "services", ...Object.keys(manifest.external ?? {}),
      ...Object.keys(manifest.capsules ?? {})]);
    // Match the longest name first so "custody" and "custody-provider" stay distinct.
    const names = [...new Set([...catalog, ...home])].sort((a, b) => b.length - a.length);
    if (!names.every(name => /^[a-z0-9]+(?:[-_][a-z0-9]+)*$/i.test(name))) throw new Error();
    const pattern = new RegExp(`\\b(?:${names.map(name => name.replace(/[-_]/g, " ?")).join("|")})s?\\b`, "g");
    const key = name => name.toLowerCase().replace(/[-_ ]/g, "");
    const installed = new Set(home.map(key));
    return text => (text.match(pattern) ?? []).some(name =>
      !installed.has(key(name)) && !installed.has(key(name).replace(/s$/, "")));
  } catch {
    throw new Refusal("Check the Home component list.");
  }
}

function proofFiles(root, proof, required, line) {
  const spans = proof.split("`");
  if (spans.length % 2 === 0) throw new Refusal(`${line} has an incomplete proof citation.`);
  let found = false;
  for (let i = 1; i < spans.length; i += 2) {
    const span = spans[i].trim();
    if (span === "default") continue; // Cargo key in the agents row.
    const command = span.replace(/^(?:node|bash|sh|python3?|perl)\s+/, "").replace(/\s+--[\w-]+=(?=[^\s/]+\/)/g, " ");
    const paths = command.split(/\s+(?=-|[^\s/]+\/)/).filter(arg => !arg.startsWith("-"));
    if (!paths.length) paths.push("");
    for (const path of paths) {
      try {
        if (/[?#\\]/.test(path) || path.split("/").some(part => !part || part === "." || part === "..")) throw new Error();
        const file = realpathSync(resolve(root, path));
        const local = relative(root, file);
        if (isAbsolute(local) || local.startsWith(".." + sep) || !statSync(file).isFile()) throw new Error();
        found ||= /^(scripts|docs|tests)\/|\.md$|(?:^|[./_-])tests?\./i.test(local.split(sep).join("/"));
      } catch {
        throw new Refusal(`${line} needs an existing file inside the repository.`);
      }
    }
  }
  if (required && !found) throw new Refusal(`${line} needs a test, script or document as proof.`);
}

const findings = [
  [178, /\btrusted *display/],
  [209, /\bhosted *(operator|protection)/],
  [210, /\blocked *home *(os *user|protection)|os *users?.*locked *home/],
];

function claims(area, shipped, status, facts, line) {
  const full = status === "shipped-v3.0";
  const partial = status === "partial-v3.0-continued-v3.1";
  const words = text => text.toLowerCase().replace(/[^a-z0-9#]+/g, " ").trim();
  const agent = /\b(?:prototype *)?agents?\b/;
  const agentError = new Refusal(`${line} claims agents that the default build omits.`);
  // The matrix defines a fully shipped area as default product behaviour.
  if (!facts.agents && full && agent.test(words(area))) throw agentError;
  // Keep a qualification on one item from masking a separate claim.
  const clauses = shipped.split(/;|\.\s+|\b(?:but|while|whereas)\b|(?<=default|optional)(?:,| and\b)/i);
  for (const clause of clauses) {
    const text = words(clause);
    if (/^(no|optional)\b|\boptional$|\b(not installed|not enabled|not on|not in|hidden from|omits|excludes|off (by|the) default|with only)\b/.test(text)) continue;
    const raw = area + " " + clause;
    const subject = words(raw) + " " + words(raw.replace(/([a-z])([A-Z])/g, "$1 $2"));
    const byDefault = /\bdefault\b/.test(subject);
    if (!facts.agents && (full || byDefault) && agent.test(subject)) throw agentError;
    if ((byDefault || full) && facts.hidden(subject)) {
      throw new Refusal(`${line} claims a component outside the default Home profile.`);
    }
    if (!full && !partial) continue;
    for (const [id, gap] of facts.open) {
      if (gap.test(subject) || new RegExp(`#${id}\\b`).test(subject)) {
        throw new Refusal(`${line} claims protection still open under #${id}.`);
      }
    }
  }
}

function checkRows(source, root, strict, facts) {
  const table = source.split(/\r?\n/).map(s => s.trim()).map((line, i) => ({
    cells: line.split("|").map(cell => cell.trim()), line: `Line ${i + 1}`,
  })).filter(row => row.cells.length > 1);
  const invalid = new Refusal("Check the matrix table and status values.");
  if (table.length < 3 || table[0].cells.join("|") !==
    "|ID|Area|Status|Shipped in v3.0 (proved)|Follows in v3.1 (not in v3.0)|Proof paths & commands|" ||
    !/^\|(?:-+\|){6}$/.test(table[1].cells.join("|"))) throw invalid;
  for (const { cells, line } of table.slice(2)) {
    const [, id, area, status, shipped, follows, proof] = cells;
    if (cells.length !== 8 || cells[0] || cells[7] || !id || !area || !shipped || !follows ||
      !["shipped-v3.0", "partial-v3.0-continued-v3.1", "planned-v3.1", "pending-v3.0-check"].includes(status)) throw invalid;
    if (strict && status === "pending-v3.0-check") throw new Refusal(`${line} needs a final status.`);
    proofFiles(root, proof, status === "shipped-v3.0" || status === "partial-v3.0-continued-v3.1", line);
    claims(area, shipped, status, facts, line);
  }
}

export function checkTruthMatrix({ root = resolve(dirname(here), ".."), matrix = "docs/V3_TRUTH_IN_LABELING.md", strict = false } = {}) {
  let matrix_sha256 = null;
  try {
    root = realpathSync(root);
    const { text, data } = input(resolve(root, matrix), "the matrix");
    matrix_sha256 = createHash("sha256").update(data).digest("hex");
    const agents = defaultAgents(input(resolve(root, "elastos/crates/elastos-server/Cargo.toml"), "Cargo.toml").text);
    const hidden = hiddenComponents(input(resolve(root, "components.json"), "components.json").text);
    const security = input(resolve(root, "SECURITY.md"), "SECURITY.md").text;
    if (!security.trim()) throw new Refusal("SECURITY.md needs a statement of current limits.");
    const open = findings.filter(([id]) => new RegExp(`(?:#|issues/)${id}\\b`).test(security));
    checkRows(text, root, strict, { agents, hidden, open });
    return { ok: true, matrix_sha256, errors: [] };
  } catch (error) {
    const message = error instanceof Refusal ? error.message : "Check the repository root.";
    return { ok: false, matrix_sha256, errors: [message] };
  }
}

if (import.meta.main ?? (process.argv[1] && realpathSync(process.argv[1]) === here)) {
  let result;
  try {
    const { values } = parseArgs({ options: {
      root: { type: "string" }, matrix: { type: "string" }, strict: { type: "boolean" }, json: { type: "boolean" },
    } });
    result = checkTruthMatrix(values);
  } catch {
    result = { ok: false, matrix_sha256: null, errors: ["Check the command options."] };
  }
  if (process.argv.includes("--json")) console.log(JSON.stringify(result));
  else if (result.ok) console.log("Truth matrix passed.");
  else console.error(result.errors[0]);
  process.exitCode = result.ok ? 0 : 1;
}
