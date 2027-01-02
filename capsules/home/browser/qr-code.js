// Square codes (QR, ISO/IEC 18004): text to squares and squares to text. Our own, with no outside package.
// A code is { size, dark }: `dark` holds size x size bytes, row by row, 1 for a dark square.

// Per level L, M, Q, H, for version 1 to 40: how many check bytes a block has, and how many blocks there are.
import "./words.js";
const CHECK_BYTES = [
  [7, 10, 15, 20, 26, 18, 20, 24, 30, 18, 20, 24, 26, 30, 22, 24, 28, 30, 28, 28,
    28, 28, 30, 30, 26, 28, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30],
  [10, 16, 26, 18, 24, 16, 18, 22, 22, 26, 30, 22, 22, 24, 24, 28, 28, 26, 26, 26,
    26, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28],
  [13, 22, 18, 26, 18, 24, 18, 22, 20, 24, 28, 26, 24, 20, 30, 24, 28, 28, 26, 30,
    28, 30, 30, 30, 30, 28, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30],
  [17, 28, 22, 16, 22, 28, 26, 26, 24, 28, 24, 28, 22, 24, 24, 30, 28, 28, 26, 28,
    30, 24, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30],
];
const BLOCKS = [
  [1, 1, 1, 1, 1, 2, 2, 2, 2, 4, 4, 4, 4, 4, 6, 6, 6, 6, 7, 8,
    8, 9, 9, 10, 12, 12, 12, 13, 14, 15, 16, 17, 18, 19, 19, 20, 21, 22, 24, 25],
  [1, 1, 1, 2, 2, 4, 4, 4, 5, 5, 5, 8, 9, 9, 10, 10, 11, 13, 14, 16,
    17, 17, 18, 20, 21, 23, 25, 26, 28, 29, 31, 33, 35, 37, 38, 40, 43, 45, 47, 49],
  [1, 1, 2, 2, 4, 4, 6, 6, 8, 8, 8, 10, 12, 16, 12, 17, 16, 18, 21, 20,
    23, 23, 25, 27, 29, 34, 34, 35, 38, 40, 43, 45, 48, 51, 53, 56, 59, 62, 65, 68],
  [1, 1, 2, 4, 4, 4, 5, 6, 8, 8, 11, 11, 16, 16, 18, 16, 19, 21, 25, 25,
    25, 34, 30, 32, 35, 37, 40, 42, 45, 48, 51, 54, 57, 60, 63, 66, 70, 74, 77, 81],
];
const LEVELS = "LMQH";
// How a code writes its level: L is 01, M is 00, Q is 11, H is 10.
const LEVEL_BITS = [1, 0, 3, 2];
// Which data squares a mask turns over.
const MASKS = [
  (x, y) => (x + y) % 2 === 0,
  (x, y) => y % 2 === 0,
  (x) => x % 3 === 0,
  (x, y) => (x + y) % 3 === 0,
  (x, y) => (Math.floor(y / 2) + Math.floor(x / 3)) % 2 === 0,
  (x, y) => ((x * y) % 2) + ((x * y) % 3) === 0,
  (x, y) => (((x * y) % 2) + ((x * y) % 3)) % 2 === 0,
  (x, y) => (((x + y) % 2) + ((x * y) % 3)) % 2 === 0,
];
const DIGITS_AND_CAPITALS = "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ $%*+-./:";

// Arithmetic with bytes as the check bytes use it: powers of 2 modulo 0x11d.
const POWER = new Uint8Array(510);
const LOG = new Uint8Array(256);
for (let exponent = 0, value = 1; exponent < 255; exponent += 1) {
  POWER[exponent] = POWER[exponent + 255] = value;
  LOG[value] = exponent;
  value = (value << 1) ^ (value & 0x80 ? 0x11d : 0);
}
const times = (a, b) => (a && b ? POWER[LOG[a] + LOG[b]] : 0);
const over = (a, b) => (a ? POWER[LOG[a] + 255 - LOG[b]] : 0);

/** The code for a text: the smallest one at this level. `mask` is for tests; without it the clearest one is taken. */
export function encodeQrCode(text, { level = "M", mask } = {}) {
  const bytes = new TextEncoder().encode(text);
  const rank = LEVELS.indexOf(level);
  let version = 1;
  while (version <= 40 && 4 + lengthBits(4, version) + bytes.length * 8 > dataBytes(version, rank) * 8) version += 1;
  if (version > 40) throw new RangeError(say.english("home.the_text_is_too_long_for_one_code"));

  const bits = [];
  const put = (value, count) => {
    for (let bit = count - 1; bit >= 0; bit -= 1) bits.push((value >> bit) & 1);
  };
  const room = dataBytes(version, rank) * 8;
  put(4, 4);
  put(bytes.length, lengthBits(4, version));
  for (const byte of bytes) put(byte, 8);
  put(0, Math.min(4, room - bits.length));
  while (bits.length % 8) bits.push(0);
  for (let fill = 0xec; bits.length < room; fill ^= 0xec ^ 0x11) put(fill, 8);

  const layout = layoutOf(version);
  const stream = new Uint8Array(layout.path.length >> 3);
  let taken = 0;
  for (const places of blockPlaces(version, rank, stream.length)) {
    const check = CHECK_BYTES[rank][version - 1];
    const data = places.slice(0, -check).map(() => {
      const byte = bits.slice(taken, taken + 8).reduce((sum, bit) => sum * 2 + bit, 0);
      taken += 8;
      return byte;
    });
    [...data, ...checkBytes(data, check)].forEach((byte, at) => {
      stream[places[at]] = byte;
    });
  }

  let best = null;
  for (const [number, turns] of MASKS.entries()) {
    if (mask !== undefined && mask !== number) continue;
    const dark = Uint8Array.from(layout.dark);
    layout.path.forEach((square, at) => {
      const bit = at >> 3 < stream.length ? (stream[at >> 3] >> (7 - (at % 8))) & 1 : 0;
      dark[square] = bit ^ (turns(square % layout.size, Math.floor(square / layout.size)) ? 1 : 0);
    });
    const format = formatBits(LEVEL_BITS[rank] * 8 + number);
    for (const copy of formatPlaces(layout.size)) {
      copy.forEach((square, bit) => {
        dark[square] = (format >> bit) & 1;
      });
    }
    const code = { size: layout.size, dark };
    const cost = mask === undefined ? confusion(code) : 0;
    if (!best || cost < best.cost) best = { cost, code };
  }
  return best.code;
}

/** The text in a code, also when the code is seen in a mirror; null when too much of it is wrong to be sure. */
export function decodeQrCode({ size, dark }) {
  if (size < 21 || size > 177 || size % 4 !== 1) return null;
  const mirrored = new Uint8Array(size * size);
  for (let at = 0; at < dark.length; at += 1) mirrored[(at % size) * size + Math.floor(at / size)] = dark[at];
  return decodeUpright(size, dark) ?? decodeUpright(size, mirrored);
}

function decodeUpright(size, dark) {
  const version = (size - 17) / 4;
  const layout = layoutOf(version);
  for (const { rank, mask } of readFormats(size, dark)) {
    const stream = new Uint8Array(layout.path.length >> 3);
    layout.path.slice(0, stream.length * 8).forEach((square, at) => {
      const turned = MASKS[mask](square % size, Math.floor(square / size)) ? 1 : 0;
      stream[at >> 3] |= (dark[square] ^ turned) << (7 - (at % 8));
    });
    const check = CHECK_BYTES[rank][version - 1];
    const data = [];
    const whole = blockPlaces(version, rank, stream.length).every((places) => {
      const block = repair(places.map((place) => stream[place]), check);
      if (block) data.push(...block.slice(0, -check));
      return block;
    });
    const text = whole ? readText(data, version) : null;
    if (text !== null) return text;
  }
  return null;
}

// What the data says. A code that holds something else than letters, such as the start of a code in parts, says nothing.
function readText(data, version) {
  let at = 0;
  const left = () => data.length * 8 - at;
  const take = (count) => {
    let value = 0;
    for (let bit = 0; bit < count; bit += 1, at += 1) value = value * 2 + ((data[at >> 3] >> (7 - (at % 8))) & 1);
    return value;
  };
  const bytes = [];
  const add = (text) => bytes.push(...new TextEncoder().encode(text));
  while (left() >= 4) {
    const mode = take(4);
    if (mode === 0) break;
    if (mode === 7 && left() >= 8) {
      // Which alphabet the bytes use. Every text of ours is UTF-8.
      const first = take(8);
      if (first >= 0x80) at += first < 0xc0 ? 8 : 16;
      continue;
    }
    if (![1, 2, 4].includes(mode)) return "";
    if (left() < lengthBits(mode, version)) return null;
    let count = take(lengthBits(mode, version));
    const needs = mode === 4 ? count * 8
      : mode === 2 ? Math.floor(count / 2) * 11 + (count % 2) * 6
        : Math.floor(count / 3) * 10 + [0, 4, 7][count % 3];
    if (left() < needs) return null;
    for (; mode === 4 && count > 0; count -= 1) bytes.push(take(8));
    for (; mode === 2 && count > 0; count -= 2) {
      const pair = take(count > 1 ? 11 : 6);
      add((count > 1 ? DIGITS_AND_CAPITALS.charAt(Math.floor(pair / 45)) : "") + DIGITS_AND_CAPITALS.charAt(pair % 45));
    }
    for (; mode === 1 && count > 0; count -= 3) {
      const digits = Math.min(count, 3);
      add(String(take([0, 4, 7, 10][digits])).padStart(digits, "0"));
    }
  }
  return new TextDecoder().decode(Uint8Array.from(bytes));
}

function lengthBits(mode, version) {
  const step = version < 10 ? 0 : version < 27 ? 1 : 2;
  return { 1: [10, 12, 14], 2: [9, 11, 13], 4: [8, 16, 16] }[mode][step];
}

function dataBytes(version, rank) {
  return (layoutOf(version).path.length >> 3) - CHECK_BYTES[rank][version - 1] * BLOCKS[rank][version - 1];
}

// The squares that are the same in every code of a version, and the way through all others, two columns at a time from
// the right, up and down in turn.
const layouts = new Map();
function layoutOf(version) {
  if (layouts.has(version)) return layouts.get(version);
  const size = 17 + 4 * version;
  const dark = new Uint8Array(size * size);
  const fixed = new Uint8Array(size * size);
  const set = (x, y, value) => {
    if (x < 0 || y < 0 || x >= size || y >= size) return;
    dark[y * size + x] = value ? 1 : 0;
    fixed[y * size + x] = 1;
  };
  for (let at = 0; at < size; at += 1) {
    set(at, 6, at % 2 === 0);
    set(6, at, at % 2 === 0);
  }
  const last = size - 7;
  for (const [left, top] of [[0, 0], [last, 0], [0, last]]) {
    for (let y = -1; y <= 7; y += 1) {
      for (let x = -1; x <= 7; x += 1) {
        const ring = Math.max(Math.abs(x - 3), Math.abs(y - 3));
        set(left + x, top + y, ring < 2 || ring === 3);
      }
    }
  }
  if (version > 1) {
    const steps = Math.floor(version / 7) + 1;
    const step = Math.floor((version * 8 + steps * 3 + 8) / (steps * 4)) * 2;
    const centres = [6, ...Array.from({ length: steps }, (_, at) => last - (steps - 1 - at) * step)];
    for (const cy of centres) {
      for (const cx of centres) {
        if ((cx === 6 && cy === 6) || (cx === 6 && cy === last) || (cx === last && cy === 6)) continue;
        for (let y = -2; y <= 2; y += 1) {
          for (let x = -2; x <= 2; x += 1) set(cx + x, cy + y, Math.max(Math.abs(x), Math.abs(y)) !== 1);
        }
      }
    }
  }
  if (version > 6) {
    const bits = version * 0x1000 + remainder(version * 0x1000, 0x1f25);
    for (let bit = 0; bit < 18; bit += 1) {
      const near = Math.floor(bit / 3);
      const far = size - 11 + (bit % 3);
      set(near, far, (bits >> bit) & 1);
      set(far, near, (bits >> bit) & 1);
    }
  }
  for (const copy of formatPlaces(size)) for (const square of copy) fixed[square] = 1;
  set(8, size - 8, 1);

  const path = [];
  for (let right = size - 1, up = true; right > 0; right -= 2, up = !up) {
    if (right === 6) right = 5;
    for (let step = 0; step < size; step += 1) {
      const y = up ? size - 1 - step : step;
      for (const x of [right, right - 1]) if (!fixed[y * size + x]) path.push(y * size + x);
    }
  }
  const layout = { size, dark, path };
  layouts.set(version, layout);
  return layout;
}

// Where the bytes of each block stand: the data bytes of all blocks in turn, then the check bytes of all blocks in turn.
// The last blocks may have one data byte more.
function blockPlaces(version, rank, total) {
  const count = BLOCKS[rank][version - 1];
  const check = CHECK_BYTES[rank][version - 1];
  const short = Math.floor(total / count) - check;
  const places = Array.from({ length: count }, () => []);
  let next = 0;
  for (let at = 0; at <= short + check; at += 1) {
    for (let block = 0; block < count; block += 1) {
      if (at === short && block < count - (total % count)) continue;
      places[block].push(next);
      next += 1;
    }
  }
  return places;
}

// What is left of `value` after division by `divisor`, both read as rows of bits without carry.
function remainder(value, divisor) {
  const width = 31 - Math.clz32(divisor);
  let rest = value;
  for (let bit = 31 - Math.clz32(rest); rest && bit >= width; bit = 31 - Math.clz32(rest)) rest ^= divisor << (bit - width);
  return rest;
}

const formatBits = (value) => (value * 0x400 + remainder(value * 0x400, 0x537)) ^ 0x5412;

// The two copies of the format, lowest bit first: around the corner at the top left, and beside the two other corners.
function formatPlaces(size) {
  const column = (y) => y * size + 8;
  const row = (x) => 8 * size + x;
  return [
    [...[0, 1, 2, 3, 4, 5, 7, 8].map(column), ...[7, 5, 4, 3, 2, 1, 0].map(row)],
    [...[1, 2, 3, 4, 5, 6, 7, 8].map((back) => row(size - back)), ...[7, 6, 5, 4, 3, 2, 1].map((back) => column(size - back))],
  ];
}

// The formats that a code may mean, the nearest first. Up to three wrong squares in a copy are certain to be repaired.
function readFormats(size, dark) {
  const found = [];
  for (const copy of formatPlaces(size)) {
    const seen = copy.reduce((bits, square, bit) => bits | (dark[square] << bit), 0);
    for (let value = 0; value < 32; value += 1) {
      const wrong = [...((formatBits(value) ^ seen) >>> 0).toString(2)].filter((bit) => bit === "1").length;
      if (wrong <= 3) found.push({ wrong, value, rank: LEVEL_BITS.indexOf(value >> 3), mask: value & 7 });
    }
  }
  found.sort((one, other) => one.wrong - other.wrong);
  return found.filter((one, at) => found.findIndex((other) => other.value === one.value) === at);
}

function checkBytes(data, count) {
  let divisor = [1];
  for (let power = 0; power < count; power += 1) {
    divisor = [...divisor, 0].map((value, at) => value ^ times(at ? divisor[at - 1] : 0, POWER[power]));
  }
  const rest = [...data, ...new Array(count).fill(0)];
  for (let at = 0; at < data.length; at += 1) {
    const factor = rest[at];
    divisor.forEach((value, step) => {
      rest[at + step] ^= times(value, factor);
    });
  }
  return rest.slice(data.length);
}

// Repairs one block (Reed-Solomon; Berlekamp-Massey, then Forney). Null when more bytes are wrong than the check bytes
// can point at.
function repair(block, check) {
  const at = (polynomial, x) => polynomial.reduceRight((sum, value) => times(sum, x) ^ value, 0);
  const signs = (bytes) => Array.from({ length: check }, (_, power) => bytes.reduce((sum, byte) => times(sum, POWER[power]) ^ byte, 0));
  const syndromes = signs(block);
  if (syndromes.every((value) => value === 0)) return block;

  let locator = [1];
  let previous = [1];
  let errors = 0;
  let gap = 1;
  let scale = 1;
  for (let step = 0; step < check; step += 1) {
    let off = syndromes[step];
    for (let term = 1; term <= errors; term += 1) off ^= times(locator[term] || 0, syndromes[step - term]);
    if (off === 0) {
      gap += 1;
      continue;
    }
    const before = locator;
    const factor = over(off, scale);
    locator = Array.from({ length: Math.max(locator.length, previous.length + gap) },
      (_, term) => (locator[term] || 0) ^ times(factor, previous[term - gap] || 0));
    if (2 * errors <= step) {
      errors = step + 1 - errors;
      previous = before;
      scale = off;
      gap = 1;
    } else {
      gap += 1;
    }
  }
  while (locator.at(-1) === 0) locator.pop();
  if (locator.length - 1 !== errors || errors * 2 > check) return null;

  const evaluator = Array.from({ length: check }, (_, term) => {
    let sum = 0;
    for (let part = 0; part <= term; part += 1) sum ^= times(syndromes[part], locator[term - part] || 0);
    return sum;
  });
  const slope = locator.map((value, term) => (term % 2 ? value : 0)).slice(1);
  const repaired = [...block];
  let places = 0;
  for (let place = 0; place < block.length; place += 1) {
    const back = POWER[(255 - ((block.length - 1 - place) % 255)) % 255];
    if (at(locator, back) !== 0) continue;
    const steep = at(slope, back);
    if (steep === 0) return null;
    repaired[place] ^= times(over(1, back), over(at(evaluator, back), steep));
    places += 1;
  }
  return places === errors && signs(repaired).every((value) => value === 0) ? repaired : null;
}

// How easily a camera could mistake the code, by the four rules of the standard: long runs, full squares of two by two,
// anything that looks like a corner, and far more dark than light.
function confusion({ size, dark }) {
  let cost = 0;
  let darkSquares = 0;
  const corner = ["10111010000", "00001011101"];
  for (const get of [(line, at) => dark[line * size + at], (line, at) => dark[at * size + line]]) {
    for (let line = 0; line < size; line += 1) {
      let text = "";
      for (let at = 0; at < size; at += 1) text += get(line, at);
      for (const [run] of text.matchAll(/0{5,}|1{5,}/g)) cost += run.length - 2;
      for (let at = 0; at + 11 <= size; at += 1) if (corner.includes(text.slice(at, at + 11))) cost += 40;
    }
  }
  for (let y = 0; y < size; y += 1) {
    for (let x = 0; x < size; x += 1) {
      const here = dark[y * size + x];
      darkSquares += here;
      if (x + 1 < size && y + 1 < size && here === dark[y * size + x + 1]
        && here === dark[(y + 1) * size + x] && here === dark[(y + 1) * size + x + 1]) cost += 3;
    }
  }
  return cost + Math.floor(Math.abs(darkSquares * 20 - size * size * 10) / (size * size)) * 10;
}
