// Writes a number of a spreadsheet the way its cell asks for it: "1,234.50",
// "24.12.2026", "7%". The codes are those that office programs store.

import "../words.js";
const BUILT_IN = {
  0: "General", 1: "0", 2: "0.00", 3: "#,##0", 4: "#,##0.00", 9: "0%", 10: "0.00%",
  11: "0.00E+00", 12: "# ?/?", 13: "# ??/??", 14: "yyyy-mm-dd", 15: "d-mmm-yy", 16: "d-mmm",
  17: "mmm-yy", 18: "h:mm AM/PM", 19: "h:mm:ss AM/PM", 20: "h:mm", 21: "h:mm:ss",
  22: "yyyy-mm-dd h:mm", 37: "#,##0;(#,##0)", 38: "#,##0;(#,##0)", 39: "#,##0.00;(#,##0.00)",
  40: "#,##0.00;(#,##0.00)", 45: "mm:ss", 46: "[h]:mm:ss", 47: "mm:ss.0", 48: "##0.0E+0", 49: "@",
};
const MONTHS = [say("file-viewer.january"), say("file-viewer.february"), say("file-viewer.march"), say("file-viewer.april"), say("file-viewer.may"), say("file-viewer.june"), say("file-viewer.july"), say("file-viewer.august"),
  say("file-viewer.september"), say("file-viewer.october"), say("file-viewer.november"), say("file-viewer.december")];
const DAYS = [say("file-viewer.sunday"), say("file-viewer.monday"), say("file-viewer.tuesday"), say("file-viewer.wednesday"), say("file-viewer.thursday"), say("file-viewer.friday"), say("file-viewer.saturday")];
const TIME_WORD = /^(?:[ymdhs]+|\[[hms]+\])$/;

export function formatCode(id, own = new Map()) {
  return own.get(id) ?? BUILT_IN[id] ?? "General";
}

/** A number without a wish of its own: at most 11 digits, as office programs do. */
export function plainNumber(value) {
  if (!Number.isFinite(value)) return "";
  if (Number.isInteger(value) && Math.abs(value) < 1e15) return String(value);
  const size = Math.abs(value);
  if (size !== 0 && (size >= 1e15 || size < 1e-9)) {
    return value.toExponential(5).replace(/\.?0+e/, "e").replace("e", "E");
  }
  return String(Number(value.toPrecision(11)));
}

// The parts of a code, cut at each ";" that stands outside quotes.
function sections(code) {
  const parts = [""];
  for (let at = 0; at < code.length; at += 1) {
    const sign = code[at];
    if (sign === "\"") {
      const end = code.indexOf("\"", at + 1);
      const stop = end < 0 ? code.length : end;
      parts[parts.length - 1] += code.slice(at, stop + 1);
      at = stop;
    } else if (sign === "\\") {
      parts[parts.length - 1] += code.slice(at, at + 2);
      at += 1;
    } else if (sign === ";") parts.push("");
    else parts[parts.length - 1] += sign;
  }
  return parts;
}

// `{letters}` to write as they are, or `{sign}` with a meaning.
function tokens(section) {
  const found = [];
  const write = (letters) => {
    const last = found[found.length - 1];
    if (last?.letters !== undefined) last.letters += letters;
    else found.push({ letters });
  };
  let at = 0;
  while (at < section.length) {
    const sign = section[at];
    const rest = section.slice(at);
    if (sign === "\"") {
      const end = section.indexOf("\"", at + 1);
      write(section.slice(at + 1, end < 0 ? section.length : end));
      at = end < 0 ? section.length : end + 1;
    } else if (sign === "\\") {
      write(section[at + 1] || "");
      at += 2;
    } else if (sign === "_") {
      write(" ");
      at += 2;
    } else if (sign === "*") {
      at += 2;
    } else if (sign === "[") {
      const end = section.indexOf("]", at);
      const inside = section.slice(at + 1, end < 0 ? section.length : end);
      if (/^[hms]+$/i.test(inside)) found.push({ sign: `[${inside.toLowerCase()}]` });
      else if (inside[0] === "$") write(inside.slice(1).split("-")[0]);
      at = end < 0 ? section.length : end + 1;
    } else if (/^(?:am\/pm|a\/p)/i.test(rest)) {
      found.push({ sign: "am/pm" });
      at += /^am/i.test(rest) ? 5 : 3;
    } else if (/^general/i.test(rest)) {
      found.push({ sign: "general" });
      at += 7;
    } else if (/^E[+-]/i.test(rest)) {
      found.push({ sign: "E" });
      at += 2;
    } else if (/^[ymdhs]/i.test(sign)) {
      let end = at;
      while (end < section.length && section[end].toLowerCase() === sign.toLowerCase()) end += 1;
      found.push({ sign: section.slice(at, end).toLowerCase() });
      at = end;
    } else if (/^[0#?.,%@]/.test(sign)) {
      found.push({ sign });
      at += 1;
    } else {
      write(sign);
      at += 1;
    }
  }
  return found;
}

const isTime = (token) => token.sign !== undefined && TIME_WORD.test(token.sign);

export function isDateCode(code) {
  return tokens(sections(code)[0]).some(isTime);
}

function writeTime(value, parts, since1904) {
  // The older count has a 29 February 1900 that never was.
  const days = since1904 ? value + 1462 : value < 60 ? value + 1 : value;
  const parted = parts.some((token, at) => token.sign === "." && parts[at + 1]?.sign === "0");
  const seconds = parted ? days * 86400 : Math.round(days * 86400);
  const date = new Date(Date.UTC(1899, 11, 30) + Math.round(seconds * 1000));
  if (Number.isNaN(date.getTime())) return "";
  const half = parts.some((token) => token.sign === "am/pm");
  const two = (number) => String(number).padStart(2, "0");
  const wished = parts.map((token) => token.sign || "");
  // An "m" is minutes beside hours or seconds, and a month everywhere else.
  const isMinute = (at) => {
    const before = wished.slice(0, at).reverse().find((sign) => TIME_WORD.test(sign)) || "";
    const after = wished.slice(at + 1).find((sign) => TIME_WORD.test(sign)) || "";
    return before.includes("h") || after.includes("s");
  };
  return parts.map((token, at) => {
    if (token.letters !== undefined) return token.letters;
    const sign = token.sign;
    const long = sign.length > 1;
    const hours = date.getUTCHours();
    if (sign[0] === "y") {
      return sign.length > 2 ? String(date.getUTCFullYear()) : two(date.getUTCFullYear() % 100);
    }
    if (sign[0] === "m") {
      if (sign.length < 3 && isMinute(at)) {
        return long ? two(date.getUTCMinutes()) : String(date.getUTCMinutes());
      }
      const month = date.getUTCMonth();
      if (sign.length < 3) return long ? two(month + 1) : String(month + 1);
      if (sign.length === 3) return MONTHS[month].slice(0, 3);
      return sign.length === 5 ? MONTHS[month][0] : MONTHS[month];
    }
    if (sign[0] === "d") {
      if (sign.length < 3) return long ? two(date.getUTCDate()) : String(date.getUTCDate());
      const name = DAYS[date.getUTCDay()];
      return sign.length === 3 ? name.slice(0, 3) : name;
    }
    if (sign[0] === "h") {
      const shown = half ? (hours % 12) || 12 : hours;
      return long ? two(shown) : String(shown);
    }
    if (sign[0] === "s") return long ? two(date.getUTCSeconds()) : String(date.getUTCSeconds());
    if (sign[0] === "[") {
      // Hours that go on past a day, such as 31:15.
      const part = { h: 3600, m: 60, s: 1 }[sign[1]];
      return String(Math.floor(Math.round(value * 86400) / part));
    }
    if (sign === "am/pm") return hours < 12 ? "AM" : "PM";
    if (sign === ".") return ".";
    if (sign === "0" && wished[at - 1] === ".") return String(Math.floor(date.getUTCMilliseconds() / 100));
    return sign === "," ? "," : "";
  }).join("");
}

function groups(digits) {
  return digits.replace(/\B(?=(?:\d{3})+(?!\d))/g, ",");
}

function writeNumber(value, all) {
  // The zeros behind an "E" belong to it: 1.23E+04.
  const power = all.findIndex((token) => token.sign === "E");
  const parts = power < 0 ? all : all.slice(0, power);
  const isDigit = (token) => token.sign !== undefined && /^[0#?.]$/.test(token.sign);
  const at = parts.findIndex(isDigit);
  if (at < 0) return parts.map((token) => token.letters ?? "").join("");
  const wish = parts.filter((token) => token.sign !== undefined && /^[0#?.,]$/.test(token.sign))
    .map((token) => token.sign);
  const point = wish.indexOf(".");
  const whole = (point < 0 ? wish : wish.slice(0, point)).join("");
  const behind = (point < 0 ? [] : wish.slice(point + 1)).filter((sign) => sign !== ",");
  const percent = parts.filter((token) => token.sign === "%").length;
  let shown = Math.abs(value) * 100 ** percent;
  if (power >= 0) {
    const places = behind.filter((sign) => sign === "0").length;
    const [front, back] = shown.toExponential(Math.min(places, 20)).split("e");
    return `${front}E${Number(back) < 0 ? "-" : "+"}${String(Math.abs(Number(back))).padStart(2, "0")}`;
  }
  // A comma behind the last digit counts in thousands.
  shown /= 1000 ** (/,+$/.exec(whole)?.[0].length || 0);
  const most = Math.min(behind.length, 20);
  const least = behind.filter((sign) => sign === "0").length;
  let [front, back = ""] = shown.toFixed(most).split(".");
  while (back.length > least && back.endsWith("0")) back = back.slice(0, -1);
  const zeros = whole.replace(/[^0]/g, "").length;
  if (front === "0" && zeros === 0) front = "";
  front = front.padStart(zeros, "0");
  if (/[0#?],+[0#?]/.test(whole)) front = groups(front);
  const number = back ? `${front}.${back}` : front;
  return parts.map((token, index) => {
    if (index === at) return number;
    if (token.letters !== undefined) return token.letters;
    return token.sign === "%" ? "%" : "";
  }).join("");
}

/** The cell's own words for a number. */
export function writeCell(value, code = "General", since1904 = false) {
  if (!Number.isFinite(value)) return "";
  const parts = sections(code || "General");
  const forMinus = parts.length > 1 && value < 0 && parts[1] !== "";
  const own = forMinus ? parts[1] : value === 0 && parts.length > 2 ? parts[2] : parts[0];
  const wished = tokens(own);
  if (wished.some((token) => token.sign === "general" || token.sign === "@")) {
    const number = plainNumber(forMinus ? Math.abs(value) : value);
    return wished.map((token) => token.letters
      ?? (token.sign === "general" || token.sign === "@" ? number : "")).join("");
  }
  if (wished.some(isTime)) return value < 0 ? plainNumber(value) : writeTime(value, wished, since1904);
  // A fraction such as 1 3/4 is written as the number it is.
  if (/[#?0]\/[#?0-9]/.test(own)) return plainNumber(value);
  const written = writeNumber(value, wished);
  return value < 0 && !forMinus && /[1-9]/.test(written) ? `-${written}` : written;
}
