// Reads our own style sheets without a browser: which rule counts for a selector
// as it is written, and how many px its lengths are on a screen. It knows no
// cascade of its own: a caller names the selector and the media, and the last
// rule wins. What a browser draws is for the smoke tests.
import { readFileSync } from "node:fs";

const flat = (text) => text.replace(/\s+/g, " ").trim();

/** Each rule as its media, its selector and what it says. */
export function rulesOf(address) {
  const css = readFileSync(address, "utf8").replace(/\/\*[\s\S]*?\*\//g, "");
  const found = [], open = [];
  let from = 0;
  for (const { 0: sign, index } of css.matchAll(/[{}]/g)) {
    if (sign === "{") {
      open.push({ name: flat(css.slice(from, index).split(";").at(-1)), at: index + 1 });
    } else {
      const { name, at } = open.pop();
      const body = css.slice(at, index);
      if (!name.startsWith("@") && !body.includes("{")) {
        const says = body.split(/;(?![^(]*\))/).map((line) => line.split(/:(.*)/s)).filter(([, value]) => value !== undefined);
        found.push({ media: open.map((outer) => outer.name).filter((outer) => outer.startsWith("@")).join(" "), selector: name,
          says: Object.fromEntries(says.map(([what, value]) => [what.trim(), flat(value).replace(/ ?!important$/, "")])) });
      }
    }
    from = index + 1;
  }
  return found;
}

/** What the rules with one of these selectors say together. `media` is a part of the media that count too. */
export const saysOf = (rules, selectors, media = null) => Object.assign({}, ...rules
  .filter((rule) => (rule.media === "" || (media && rule.media.startsWith(media)))
    && rule.selector.split(/, ?(?![^(]*\))/).some((one) => [selectors].flat().includes(one))).map((rule) => rule.says));

/** A length in px. `screen` has width, height, its safe areas, and `vars` with what the custom properties say. */
export function px(text, screen) {
  const part = (name) => {
    const side = name.match(/^safe-area-inset-(top|right|bottom|left)$/)?.[1];
    return side && `${screen.safe?.[side] ?? 0}px`;
  };
  let now = String(text);
  for (let left = 200; /[a-z-]*\(/.test(now); left -= 1) {
    if (left === 0) throw new Error(`no length: ${text}`);
    now = now.replace(/([a-z-]*)\(([^()]*)\)/, (_, what, inner) => {
      const [first, ...rest] = inner.split(",").map((one) => one.trim());
      if (what === "env" || what === "var") {
        const known = what === "env" ? part(first) : screen.vars?.[first];
        if (known === undefined && rest.length === 0) throw new Error(`nobody says ${first}: ${text}`);
        return `${px(known ?? rest.join(","), screen)}px`;
      }
      if (what === "max" || what === "min") return `${Math[what](...[first, ...rest].map((one) => px(one, screen)))}px`;
      if (what === "calc" || what === "") return `${sum(inner, screen)}px`;
      throw new Error(`not known here: ${what}() in ${text}`);
    });
  }
  return sum(now, screen);
}

function sum(text, { width, height }) {
  const units = { px: 1, dvh: height / 100, vh: height / 100, vw: width / 100, "": 1 };
  const plain = text.replace(/(-?[\d.]+)([a-z]*)/g, (_, number, unit) => {
    if (!(unit in units)) throw new Error(`not known here: ${number}${unit}`);
    return `(${Number(number) * units[unit]})`;
  });
  if (!/^[\d.()e+*/\s-]+$/.test(plain)) throw new Error(`no length: ${text}`);
  return Math.round(Function(`return ${plain}`)() * 1000) / 1000;
}
