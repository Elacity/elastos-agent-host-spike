// Check the working files, including new source before it is staged.
// Print locations only. A diagnostic must not publish the text it found.
import { execFileSync } from "node:child_process";
import { lstatSync, readFileSync } from "node:fs";
import { resolve } from "node:path";
import { fileURLToPath } from "node:url";

const model = /(?:claude|codex|gpt[-\w.]*|deepseek|gemini|grok|opus|cursor)/;
const credit = new RegExp([
  String.raw`\b(?:(?:built|written|judged|reviewed|approved|authored|generated)[ -]by:?|(?:reviewer|judge|author):)\s+${model.source}\b`,
  String.raw`\b${model.source}(?:'s|’s)?\s+(?:review(?:er|ed|s)?|verdict|probe|findings?|fail(?:ed)?|pass|fix(?:es)?|wrote|authored|approved)\b`,
  String.raw`\b(?:Co-authored-by|Reviewed-by|Built-by):`,
  String.raw`\breviews? pass(?:ed)?:\s*${model.source}\b`,
  String.raw`\b${model.source}(?:'s|’s)\s+(?:case|repros?|two|open|round)\b`,
  String.raw`\b${model.source}\s+(?:follow-?up|r\d+)\b`,
].join("|"), "i");
// Who decided it, and when. The rule and its reason stand without them.
const day = String.raw`(?:20\d\d-\d\d-\d\d|\d{1,2} (?:Jan|Feb|Mar|Apr|May|Jun|Jul|Aug|Sep|Oct|Nov|Dec)[a-z]*)`;
const signOff = new RegExp([
  String.raw`\b(?:[Uu]ser|[Oo]wner|[Ll]ead|[Cc]ontroller|[Oo]perator)(?: (?:decision|decided|rule|ruling|approved))? ${day}`,
  String.raw`\b(?:[Uu]ser|[Oo]wner|[Ll]ead|[Cc]ontroller|[Oo]perator|[A-Z][a-z]+(?:'s|’s)) ruling\b`,
  String.raw`\b(?:[Rr]emoval|[Dd]ecision|[Cc]hange) approved ${day}`,
  String.raw`\b[A-Za-z]+-ruling-[a-z\d]`,
  String.raw`\(?\b[A-Z][a-z]+ \d{4} (?:sec\.|section|option)`,
  String.raw`\b(?:[Ww]aits? for|[Nn]eeds) (?!Home|Runtime|Wallet|Browser|System|Library)[A-Z][a-z]+(?:'s|’s) (?:yes|answer|ruling|approval)\b`,
  String.raw`\b(?:[Rr]eviewer|[Bb]uilder)(?:'s|’s) (?:Mac|laptop|case)\b`,
  String.raw`\b(?:[Ff]ix|[Dd]esign|[Ss]econd review) round\b|\b[Pp]er reviewer\b`,
].join("|"));
const approval = new RegExp(String.raw`\bapproved ${day}`);
// The computers and the private folders of the people who build this.
const workplace = /\bROG\b|\b(?:cc|cu|cx)-(?:agent|bus|model|wasm)-[a-z]|\bSparks model\b|~\/(?!Library|Applications|Downloads|Documents|Desktop|Pictures)[A-Z]\w*\/|\.superpowers\/|\blima\d\b|\b(?:Bangkok|Berlin|London|New York|Hanoi) time\b|\b\d\d:\d\d (?:Bangkok|Hanoi)\b/;
// Notes that a session keeps for the next one, and what a reviewer said of a change.
// A released change is in the changelog.
const diary = /(?:^|\/)(?:(?:HANDOFF|HAND-OVER|HANDOVER|KICKOFF|BACKLOG|OVERNIGHT[\w-]*|TASKS|LOG|(?:[\w-]+-)?REVIEW(?:-RERUN)?)\.md$|handoff\/)/;
const verdict = new RegExp(String.raw`\b${model.source}\s+judged\b`, "i");
const home = /(?:^|[\s"'(=\x60])(?:\/(?:Users|home)\/[\w.-]+\/|[A-Za-z]:\\Users\\[\w.-]+\\)/g;
const mail = /[\w.+-]{1,80}@([a-z\d-]+(?:\.[a-z\d-]+)*\.[a-z]{2,})\b/gi;
const host = /\b(?:10\.\d+|192\.168|172\.(?:1[6-9]|2\d|3[01])|100\.(?:6[4-9]|[7-9]\d|1[01]\d|12[0-7]))\.\d+\.\d+\b/g;
const hostname = /(?:^|[\s"'(=/\x60])([\w-]+)\.local(?![\w.-])/gi;
const literalHost = /(?:\/\/|["'\x60])([\w-]+)\.local(?=[:/"'\x60])/gi;
const login = /(?:\b(?:ssh|scp|rsync)\s+|ssh:\/\/)[a-z][\w.-]*@[\w.-]+|(?:^|\s)[a-z][\w.-]*@(?!sha\d+:)[a-z][\w-]*(?=[:/])/;
const account = /(?:^|[\s/*#])(?:[Aa]uthor|[Rr]eviewer|[Bb]uilt by|[Rr]eviewed by):\s+[A-Z][a-z]+ [A-Z][a-z]+\b/;
const branch = /(?<![-.\w\/])(?:origin\/|refs\/heads\/)?(?:(?:claude|codex|cursor|spike|spark|feat|fix)\/|[\w.-]+\/(?:local-test-|w\d+-))[\w.-]+/i;
const handover = /^\s*(?:[#/*>-]+\s*)?(?:READY|HOLD)\b/;
// Pull requests of the development have numbers that the public repository does not have. The
// size budget says so itself.
const pull = /(?<![\w&])#[12]\d{3}\b/;
const notes = /\bCTO\b|\b(?:last night|night shift)\b|\b(?:pack|reader|review round|design round|fix round)[ -]#?[a-z]?\d+\b(?!\.|\s*ms)/i;

// Home routes and the hosted runner's workspace are part of their contracts.
const route = /\/home\/(?:runner|linuxbrew|custody|browser|kept)\/|\/Users\/runner\//;
const sample = /\/(?:home|Users)\/(?:fixture|alice|a|x|one|me|test|ana|ada|Jane|someone|somebody|ci-person|jo_ann|owner|private|new|old|tester|person|\.\.)\//;

// VM gateways, the two isolated CI subnets and the sample proxy use fixed addresses.
function fixedAddress(path, address) {
  if (path.startsWith("ops/studio-runner/"))
    return /^(?:192\.168\.5\.[02]|(?:10\.0|172\.16|192\.168|100\.64)\.0\.0)$/.test(address);
  if (path === "scripts/browser-runtime-turn.mjs") return /^192\.168\.65\.[12]$/.test(address);
  if (/^scripts\/ci-(?:installed-journeys|two-nat-network)\.py$/.test(path))
    return /^10\.0\.[12]\.2$/.test(address);
  return path === "deploy/public-web-viewer/nginx.conf.example" && /^10\.20\.0\.(?:0|1[123])$/.test(address);
}

// Count only structural delimiters. Preserve the column where production code resumes.
function rustTestEnds(source) {
  const literal = /\/\/[^\n]*|\/\*[\s\S]*?\*\/|\bb?r(#*)"[\s\S]*?"\1|"(?:\\[\s\S]|[^"\\])*"|'(?:\\.|[^'\\\n])'/g;
  const syntax = source.replace(literal, text => text.replace(/[^\n]/g, " "));
  let depth = null;
  return syntax.split("\n").map(line => {
    if (depth === null) {
      if (!/^\s*#\[(?:cfg\(test\)|(?:tokio::)?test)\]/.test(line)) return 0;
      depth = 0;
    }
    for (const token of line.matchAll(/[{};]/g)) {
      if (token[0] === "{") depth++;
      else if (token[0] === "}") depth--;
      if (depth <= 0) {
        depth = null;
        return token.index + 1;
      }
    }
    return line.length;
  });
}

export function* findings(path, source) {
  // The tests of the lab read the measured facts of this one log.
  if (diary.test(path) && path !== "lab/wasm-capsule/LOG.md")
    yield [1, "handover"];
  // Upstream sources retain attribution. Mutation inputs belong to the separate test suite.
  if (/(?:^|\/)(?:vendor|third-party)\/|\/falsifiers\.json$/.test(path)) return;
  const fixture = /(?:^|[./_-])(?:tests?|fixtures?|smoke)(?:[./_-]|$)/.test(path);
  const prose = /\.(?:md|txt)$/.test(path) || path.endsWith("CORE-BUDGET");
  let number = 0;
  const testEnds = path.endsWith(".rs") ? rustTestEnds(source) : null;
  for (const line of source.split("\n")) {
    number++;
    const sampleEnd = fixture ? line.length : testEnds?.[number - 1] ?? 0;
    const note = prose || /^\s*(?:#|\/\/|\/\*|\*)/.test(line);
    if (account.test(line) || login.test(line)) yield [number, "personal account"];
    if (/\/office\//.test(line)) yield [number, "work directory"];
    if (line.includes("/Users/") || line.includes("/home/") || line.includes("\\Users\\")) {
      for (const hit of line.matchAll(home)) {
        const [value] = hit;
        if (path === "justfile" && /\/home\/ci\//.test(value)) continue;
        if (route.test(value) || (hit.index < sampleEnd && sample.test(value))) continue;
        if (path === "examples/gba-viewer/page/browser/mgba.js" && /\/home\/mgba\//.test(value)) continue;
        yield [number, "home directory"];
      }
    }
    if (line.includes("@")) {
      for (const hit of line.matchAll(mail)) {
        const domain = hit[1];
        if (/(?:^|\.)(?:example(?:\.com|\.net|\.org)?|test|invalid)$/i.test(domain)) continue;
        if (/^\d+\./.test(domain) || domain.endsWith(".service")) continue;
        if (path === "scripts/home-icon/package.py" && line.startsWith("CONTACT = ")) continue;
        // The licences of parts from outside keep the addresses of their authors.
        if (path === "capsules/home/browser/settings/assets/notices.json") continue;
        if (/:\/\/[^\s/]*$/.test(line.slice(0, hit.index))) continue;
        yield [number, "mailbox"];
      }
    }
    if (note) {
      if (branch.test(line)) yield [number, "work branch"];
      if (pull.test(line) && !path.endsWith("CORE-BUDGET")) yield [number, "private number"];
      if (notes.test(line) || handover.test(line) || (prose && /\bround[ -]\d+\b/i.test(line)))
        yield [number, "work note"];
    }
    if (credit.test(line) || (note && verdict.test(line))) yield [number, "review credit"];
    // The text of a Python module or function is a note too, without a mark on each line.
    if ((note && signOff.test(line)) || (path.endsWith(".py") && approval.test(line))) yield [number, "sign-off"];
    if (workplace.test(line)) yield [number, "workplace"];
    const production = line.slice(sampleEnd);
    if (production.includes(".")) {
      const privateIP = [...production.matchAll(host)].some(([address]) => !fixedAddress(path, address));
      // These labels identify services and a TURN realm.
      const localName = [...production.matchAll(note ? hostname : literalHost)].some(([, name]) =>
        !/^(?:marketplace|terminal|browser-engine|elastos-browser-vm)$/.test(name));
      if (privateIP || localName) yield [number, "local host"];
    }
  }
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const paths = execFileSync("git", ["ls-files", "-z", "--cached", "--others", "--exclude-standard"],
    { encoding: "utf8", maxBuffer: 16 * 1024 * 1024 });
  for (const path of paths.split("\0")) {
    if (!path || !lstatSync(path, { throwIfNoEntry: false })?.isFile()) continue;
    const bytes = readFileSync(path);
    if (bytes.includes(0)) continue;
    for (const [line, kind] of findings(path, bytes.toString("utf8"))) {
      console.error(path + ":" + line + ": " + kind);
      process.exitCode = 1;
    }
  }
}
