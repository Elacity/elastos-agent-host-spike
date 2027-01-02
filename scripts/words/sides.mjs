// The sides of a style sheet: a language that reads from right to left needs
// the start and the end of a line, not left and right.

const NAMES = {
  "margin-left": "margin-inline-start", "margin-right": "margin-inline-end",
  "padding-left": "padding-inline-start", "padding-right": "padding-inline-end",
  left: "inset-inline-start", right: "inset-inline-end",
};
const BORDER = /^border-(left|right)((?:-(?:color|width|style))?)$/;
const CORNERS = {
  "border-top-left-radius": "border-start-start-radius", "border-top-right-radius": "border-start-end-radius",
  "border-bottom-left-radius": "border-end-start-radius", "border-bottom-right-radius": "border-end-end-radius",
};
// `padding: 6px 12px 6px 30px` names both sides without their names.
const FOUR = {
  padding: ["padding-block", "padding-inline"], margin: ["margin-block", "margin-inline"],
  inset: ["inset-block", "inset-inline"], "border-width": ["border-block-width", "border-inline-width"],
};
export const STAYS = "/* stays */";
const IMPORTANT = /\s*!important$/;
const turned = (value) => value.replace(/\b(left|right)\b/g, (side) => (side === "left" ? "right" : "left"));
const logical = (value) => value.replace(/env\(safe-area-inset-(left|right)(?:,\s*0(?:px)?)?\)/g, (_, side) => `var(--el-safe-${side === "left" ? "start" : "end"}, 0px)`);

function valuesOf(value) {
  const parts = value.replace(IMPORTANT, "").match(/(?:[^\s()]|\((?:[^()]|\((?:[^()]|\([^()]*\))*\))*\))+/g) || [];
  const [top, right = top, bottom = top, left = right] = parts;
  return [top, right, bottom, left];
}

// The four values of a shorthand, when its left and its right differ.
function lopsided({ name, value }) {
  if (name === "border-radius" && !value.includes("/")) {
    const [start, end, below, last] = valuesOf(value);
    return start !== end || below !== last ? [start, end, below, last] : null;
  }
  if (!(name in FOUR)) return null;
  const four = valuesOf(value);
  return four[1] !== four[3] && turned(four[1]) !== four[3] ? four : null;
}

// Each declaration: { name, value, start, end, line, rule }.
function declarationsOf(css) {
  const blank = css.replace(/\/\*[\s\S]*?\*\//g, (text) => text.replace(/[^\n]/g, " "));
  const found = [];
  let rule = 0;
  const part = /([{};])|([a-z-]+)(\s*:\s*)((?:"[^"]*"|'[^']*'|\([^()]*(?:\([^()]*(?:\([^()]*\)[^()]*)*\)[^()]*)*\)|[^;{}"'()])*)(?=[;}])/g;
  for (const match of blank.matchAll(part)) {
    if (match[1]) { if (match[1] !== ";") rule += 1; continue; }
    found.push({
      name: match[2], value: match[4].trim(), start: match.index, valueStart: match.index + match[2].length + match[3].length,
      valueEnd: match.index + match[2].length + match[3].length + match[4].trimEnd().length, rule,
      line: css.slice(0, match.index).split("\n").length,
      stays: css.slice(css.lastIndexOf("\n", match.index) + 1, (css.indexOf("\n", match.index) + 1 || css.length + 1) - 1).includes(STAYS),
    });
  }
  return found;
}

// What names one side only, and does not say that it stays there.
export function oneSided(css) {
  const all = declarationsOf(css);
  const rules = new Map();
  for (const entry of all) rules.set(entry.rule, [...(rules.get(entry.rule) || []), entry]);
  return all.filter((entry) => {
    if (entry.stays) return false;
    if (lopsided(entry)) return true;
    if (entry.name === "text-align") return /^(?:left|right)\b/.test(entry.value);
    // A movement to one side: the middle and --el-side fit every language.
    if (entry.name === "transform") return /translateX\(\s*(?!0\)|-?50%|calc\(-50%)/.test(entry.value) && !entry.value.includes("--el-side");
    if (BORDER.test(entry.name) || entry.name in CORNERS) return true;
    if (!(entry.name in NAMES)) return false;
    const swapped = entry.name.replace(/left|right/, (side) => (side === "left" ? "right" : "left"));
    const other = rules.get(entry.rule).findLast((next) => next.name === swapped);
    if (other && (other.value === entry.value || turned(other.value) === entry.value)) return false;
    // The middle is the middle in every language.
    return entry.value !== "50%";
  });
}

export function mirrored(css) {
  let made = "";
  let at = 0;
  for (const entry of oneSided(css)) {
    if (entry.name === "transform") continue; // by hand, with --el-side
    const four = lopsided(entry);
    if (four) {
      const [top, right, bottom, left] = four.map(logical);
      const end = IMPORTANT.test(entry.value) ? " !important" : "";
      const made4 = entry.name === "border-radius"
        ? [["border-start-start-radius", top], ["border-start-end-radius", right], ["border-end-end-radius", bottom], ["border-end-start-radius", left]]
        : [[FOUR[entry.name][0], top === bottom ? top : `${top} ${bottom}`], [FOUR[entry.name][1], `${left} ${right}`]];
      made += css.slice(at, entry.start) + made4.map(([name, value]) => `${name}: ${value}${end}`).join("; ");
      at = entry.valueEnd;
      continue;
    }
    const border = BORDER.exec(entry.name);
    const name = entry.name === "text-align" ? entry.name
      : border ? `border-inline-${border[1] === "left" ? "start" : "end"}${border[2]}`
        : NAMES[entry.name] || CORNERS[entry.name];
    const value = entry.name === "text-align" ? entry.value.replace(/^left/, "start").replace(/^right/, "end") : /safe-area-inset/.test(entry.value) ? logical(entry.value) : null;
    made += css.slice(at, entry.start) + name;
    at = entry.start + entry.name.length;
    if (value !== null) { made += css.slice(at, entry.valueStart) + value; at = entry.valueEnd; }
  }
  return made + css.slice(at);
}
