// A square code as a picture that a person can show, keep or send, and the text in a picture that somebody took.
import { decodeQrCode, encodeQrCode } from "./qr-code.js?v=home-invite-1";

const DOTS = 12; // on a side of one square
const MARGIN = 4; // light squares around the code, which readers need to find it
const LONGEST_SIDE = 2400; // of a photo, in dots: more only costs a phone its memory
const FIRST_LOOK = 1200;
const MOST_CORNERS = 400; // so that a picture full of stripes does not take long

/** The code for a text as the address of a PNG picture, black on white. */
export function qrPictureUrl(text) {
  const { size, dark } = encodeQrCode(text);
  const side = (size + 2 * MARGIN) * DOTS;
  const row = Math.ceil(side / 8);
  const lines = new Uint8Array(side * (row + 1)).fill(0xff);
  for (let y = 0; y < side; y += 1) {
    lines[y * (row + 1)] = 0;
    const squareY = Math.floor(y / DOTS) - MARGIN;
    if (squareY < 0 || squareY >= size) continue;
    for (let x = MARGIN * DOTS; x < (MARGIN + size) * DOTS; x += 1) {
      if (dark[squareY * size + Math.floor(x / DOTS) - MARGIN]) lines[y * (row + 1) + 1 + (x >> 3)] &= ~(0x80 >> (x % 8));
    }
  }
  const png = [
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a,
    ...pngPart("IHDR", [...number(side), ...number(side), 1, 0, 0, 0, 0]),
    ...pngPart("IDAT", stored(lines)),
    ...pngPart("IEND", []),
  ];
  return `data:image/png;base64,${btoa(png.map((byte) => String.fromCharCode(byte)).join(""))}`;
}

const number = (value) => [value >>> 24, (value >>> 16) & 255, (value >>> 8) & 255, value & 255];

function pngPart(name, content) {
  const named = [...new TextEncoder().encode(name), ...content];
  let sum = -1;
  for (const byte of named) {
    sum ^= byte;
    for (let bit = 0; bit < 8; bit += 1) sum = (sum >>> 1) ^ (sum & 1 ? 0xedb88320 : 0);
  }
  return [...number(content.length), ...named, ...number(~sum >>> 0)];
}

// The zlib form that PNG asks for, without making anything smaller.
function stored(bytes) {
  const out = [0x78, 0x01];
  let low = 1;
  let high = 0;
  for (let from = 0; from < bytes.length; from += 0xffff) {
    const piece = bytes.subarray(from, from + 0xffff);
    out.push(from + piece.length === bytes.length ? 1 : 0);
    out.push(piece.length & 255, piece.length >> 8, ~piece.length & 255, (~piece.length >> 8) & 255);
    for (const byte of piece) {
      out.push(byte);
      low = (low + byte) % 65521;
      high = (high + low) % 65521;
    }
  }
  return [...out, high >> 8, high & 255, low >> 8, low & 255];
}

/** The text in the code of a picture that the page has loaded; null when there is none. */
export function readQrPicture(image) {
  // A drawing may have no size of its own.
  const width = image.naturalWidth || 1000;
  const height = image.naturalHeight || 1000;
  const scale = Math.min(1, LONGEST_SIDE / Math.max(width, height));
  const canvas = document.createElement("canvas");
  canvas.width = Math.max(1, Math.round(width * scale));
  canvas.height = Math.max(1, Math.round(height * scale));
  const paper = canvas.getContext("2d", { willReadFrequently: true });
  paper.fillStyle = "white";
  paper.fillRect(0, 0, canvas.width, canvas.height);
  paper.drawImage(image, 0, 0, canvas.width, canvas.height);
  return readQrDots(paper.getImageData(0, 0, canvas.width, canvas.height));
}

/** The text in the code of a picture, given its dots as red, green, blue and cover; null when there is none. */
export function readQrDots({ data, width, height }) {
  const grey = new Uint8Array(width * height);
  for (let at = 0; at < grey.length; at += 1) grey[at] = (data[at * 4] * 77 + data[at * 4 + 1] * 151 + data[at * 4 + 2] * 28) >> 8;
  const sizes = [{ grey, width, height }];
  while (Math.min(sizes.at(-1).width, sizes.at(-1).height) >= 120) sizes.push(half(sizes.at(-1)));
  // A middle size first: it is quick, and small faults of a photo are gone. Then every dot, for a code that is small in
  // its picture. Then the smaller ones, for a picture that is not sharp.
  const first = Math.max(0, sizes.findIndex((one) => Math.max(one.width, one.height) <= FIRST_LOOK));
  const order = [first, ...sizes.keys()].filter((one, at, all) => all.indexOf(one) === at);
  for (const one of order) {
    for (const share of [8, 3]) {
      const text = readAt(blackAndWhite(sizes[one], share));
      if (text !== null) return text;
    }
  }
  return null;
}

function half({ grey, width, height }) {
  const small = { width: width >> 1, height: height >> 1 };
  small.grey = new Uint8Array(small.width * small.height);
  for (let y = 0; y < small.height; y += 1) {
    for (let x = 0; x < small.width; x += 1) {
      const at = 2 * y * width + 2 * x;
      small.grey[y * small.width + x] = (grey[at] + grey[at + 1] + grey[at + width] + grey[at + width + 1] + 2) >> 2;
    }
  }
  return small;
}

// A dot is dark when it is darker than what is around it, so that a shadow over half of the picture does no harm.
// `share`: which part of the picture's longer side counts as around it.
function blackAndWhite({ grey, width, height }, share) {
  const sums = new Float64Array((width + 1) * (height + 1));
  for (let y = 0; y < height; y += 1) {
    let line = 0;
    for (let x = 0; x < width; x += 1) {
      line += grey[y * width + x];
      sums[(y + 1) * (width + 1) + x + 1] = sums[y * (width + 1) + x + 1] + line;
    }
  }
  const reach = Math.max(8, Math.round(Math.max(width, height) / share / 2));
  const dark = new Uint8Array(width * height);
  for (let y = 0; y < height; y += 1) {
    const top = Math.max(0, y - reach) * (width + 1);
    const bottom = Math.min(height, y + reach + 1) * (width + 1);
    for (let x = 0; x < width; x += 1) {
      const left = Math.max(0, x - reach);
      const right = Math.min(width, x + reach + 1);
      const mean = (sums[bottom + right] - sums[bottom + left] - sums[top + right] + sums[top + left])
        / ((right - left) * ((bottom - top) / (width + 1)));
      if (grey[y * width + x] < mean * 0.88) dark[y * width + x] = 1;
    }
  }
  return { dark, width, height };
}

function readAt(picture) {
  for (const corners of threeCorners(findCorners(picture))) {
    for (const places of layCodeOver(picture, corners)) {
      const text = decodeQrCode(takeSquares(picture, places));
      if (text !== null) return text;
    }
  }
  return null;
}

// The three big squares in the corners: through the middle of one, in any direction, dark and light stripes are
// 1, 1, 3, 1 and 1 wide.
function findCorners({ dark, width, height }) {
  const found = [];
  const isCorner = (stripes) => {
    const square = stripes.reduce((sum, stripe) => sum + stripe, 0) / 7;
    // Five stripes of one width are a pattern, not a corner.
    return square >= 1 && stripes.every((stripe, at) => stripe > 0
      && (at === 2 ? Math.abs(stripe - 3 * square) < 1.5 * square : Math.abs(stripe - square) < 0.6 * square));
  };
  // The five stripes through a dark dot, straight up and down or from side to side, and the middle of the third.
  const across = (x, y, stepX, stepY, longest) => {
    const at = (steps) => {
      const px = x + stepX * steps;
      const py = y + stepY * steps;
      return px < 0 || py < 0 || px >= width || py >= height ? -1 : dark[py * width + px];
    };
    const walk = (way) => {
      const ends = [];
      let steps = 0;
      for (const colour of [1, 0, 1]) {
        while (at(steps) === colour && Math.abs(steps) <= longest) steps += way;
        ends.push(Math.abs(steps));
      }
      return ends;
    };
    if (at(0) !== 1) return null;
    const [before, after] = [walk(-1), walk(1)];
    const stripes = [before[2] - before[1], before[1] - before[0], before[0] + after[0] - 1, after[1] - after[0], after[2] - after[1]];
    return isCorner(stripes) ? { stripes, middle: (after[0] - before[0]) / 2 } : null;
  };
  for (let y = 0; y < height; y += 1) {
    const stripes = [0, 0, 0, 0, 0];
    let colour = 0;
    for (let x = 0; x <= width; x += 1) {
      const here = x < width ? dark[y * width + x] : 0;
      if (here === colour && x < width) {
        stripes[4] += 1;
        continue;
      }
      if (colour === 1 && isCorner(stripes)) {
        const middle = Math.floor(x - stripes[4] - stripes[3] - stripes[2] / 2);
        const wide = stripes.reduce((sum, stripe) => sum + stripe, 0);
        const upright = across(middle, y, 0, 1, wide * 2);
        const cy = upright ? Math.round(y + upright.middle) : y;
        const level = upright && across(middle, cy, 1, 0, wide * 2);
        if (level) add(middle + level.middle, y + upright.middle, wide / 7);
      }
      stripes.shift();
      stripes.push(1);
      colour = here;
    }
  }
  function add(x, y, square) {
    const same = found.find((one) => Math.hypot(one.x - x, one.y - y) < one.square * 2);
    if (!same) {
      if (found.length < MOST_CORNERS) found.push({ x, y, square, seen: 1 });
      return;
    }
    for (const [name, value] of Object.entries({ x, y, square })) same[name] += (value - same[name]) / (same.seen + 1);
    same.seen += 1;
  }
  return found.sort((one, other) => other.seen - one.seen).slice(0, 12);
}

// Which three belong to one code: about as large as each other, two sides about as long, and a right angle between them,
// less strictly than on paper because a photo is taken from the side. The best guesses first, each in the order corner,
// right, down.
function threeCorners(found) {
  const guesses = [];
  for (let a = 0; a < found.length; a += 1) {
    for (let b = a + 1; b < found.length; b += 1) {
      for (let c = b + 1; c < found.length; c += 1) {
        const three = [found[a], found[b], found[c]];
        const across = (at) => Math.hypot(three[(at + 1) % 3].x - three[(at + 2) % 3].x, three[(at + 1) % 3].y - three[(at + 2) % 3].y);
        const lengths = [0, 1, 2].map(across);
        const longest = lengths.indexOf(Math.max(...lengths));
        const [corner, one, two] = [three[longest], three[(longest + 1) % 3], three[(longest + 2) % 3]];
        const sides = [lengths[(longest + 2) % 3], lengths[(longest + 1) % 3]];
        const squares = three.map((each) => each.square);
        const slant = Math.abs(sides[0] - sides[1]) / Math.max(...sides);
        const angle = Math.abs(lengths[longest] ** 2 - sides[0] ** 2 - sides[1] ** 2) / lengths[longest] ** 2;
        const unlike = Math.max(...squares) / Math.min(...squares) - 1;
        if (slant > 0.5 || angle > 0.5 || unlike > 1.2 || Math.min(...sides) < Math.min(...squares) * 10) continue;
        const turn = (one.x - corner.x) * (two.y - corner.y) - (one.y - corner.y) * (two.x - corner.x);
        guesses.push({ cost: slant + angle + unlike, corners: turn > 0 ? [corner, one, two] : [corner, two, one] });
      }
    }
  }
  return guesses.sort((one, other) => one.cost - other.cost).slice(0, 6).map((guess) => guess.corners);
}

// Ways to lay a code over the picture: how many squares it has on a side, and which point of the picture each one is.
function layCodeOver(picture, [corner, right, down]) {
  const along = [[corner, right], [right, corner], [corner, down], [down, corner]]
    .map(([from, to]) => cornerWidth(picture, from, to)).filter(Boolean);
  const square = along.length ? along.reduce((sum, width) => sum + width, 0) / along.length / 7 : corner.square;
  const between = (Math.hypot(right.x - corner.x, right.y - corner.y) + Math.hypot(down.x - corner.x, down.y - corner.y)) / 2;
  const guess = Math.round((between / square + 7 - 17) / 4);
  const ways = [];
  for (const version of [guess, guess + 1, guess - 1, guess + 2, guess - 2]) {
    if (version < 1 || version > 40) continue;
    const size = 17 + 4 * version;
    const three = [[3.5, 3.5, corner], [size - 3.5, 3.5, right], [3.5, size - 3.5, down]];
    const straight = { x: right.x + down.x - corner.x, y: right.y + down.y - corner.y };
    // The small square near the fourth corner says how the picture is slanted.
    const mark = version > 1 ? findMark(picture, corner, right, down, size) : null;
    for (const fourth of [mark && [size - 6.5, size - 6.5, mark], [size - 3.5, size - 3.5, straight]]) {
      const place = fourth && projection([...three, fourth]);
      if (place && stripesFit(picture, place, size)) ways.push({ size, place });
    }
  }
  return ways;
}

const darkAt = ({ dark, width, height }, { x, y }) => {
  const px = Math.floor(x);
  const py = Math.floor(y);
  return px >= 0 && py >= 0 && px < width && py < height ? dark[py * width + px] : 0;
};

// How wide a corner square is on the line to another one.
function cornerWidth(picture, from, to) {
  const far = Math.hypot(to.x - from.x, to.y - from.y);
  const edge = (way) => {
    let steps = 0;
    for (const colour of [1, 0, 1]) {
      while (darkAt(picture, {
        x: from.x + 0.5 + ((to.x - from.x) * way * steps) / far,
        y: from.y + 0.5 + ((to.y - from.y) * way * steps) / far,
      }) === colour && steps < far) steps += 0.5;
    }
    return steps;
  };
  const width = edge(1) + edge(-1);
  return width < far ? width : 0;
}

function findMark(picture, corner, right, down, size) {
  const step = (to) => ({ x: (to.x - corner.x) / (size - 7), y: (to.y - corner.y) / (size - 7) });
  const [u, v] = [step(right), step(down)];
  const point = (a, b) => ({ x: corner.x + 0.5 + u.x * a + v.x * b, y: corner.y + 0.5 + u.y * a + v.y * b });
  let best = { fit: 0 };
  const look = (a, b, each) => {
    let fit = 0;
    for (let y = -2; y <= 2; y += 1) {
      for (let x = -2; x <= 2; x += 1) {
        if (darkAt(picture, point(a + x, b + y)) === (Math.max(Math.abs(x), Math.abs(y)) === 1 ? 0 : 1)) fit += 1;
      }
    }
    each(fit);
  };
  const middle = size - 10;
  const reach = Math.min(8, 2 + size / 8);
  for (let b = middle - reach; b <= middle + reach; b += 0.4) {
    for (let a = middle - reach; a <= middle + reach; a += 0.4) {
      const far = Math.hypot(a - middle, b - middle);
      look(a, b, (fit) => {
        if (fit > best.fit || (fit === best.fit && far < best.far)) best = { fit, far, a, b };
      });
    }
  }
  if (best.fit < 21) return null;
  // The middle of all places near it that fit as well.
  const sum = { a: 0, b: 0, count: 0, fit: best.fit };
  for (let b = best.b - 1; b <= best.b + 1; b += 0.1) {
    for (let a = best.a - 1; a <= best.a + 1; a += 0.1) {
      look(a, b, (fit) => {
        if (fit < sum.fit) return;
        if (fit > sum.fit) Object.assign(sum, { a: 0, b: 0, count: 0, fit });
        sum.a += a;
        sum.b += b;
        sum.count += 1;
      });
    }
  }
  const { x, y } = point(sum.a / sum.count, sum.b / sum.count);
  return { x: x - 0.5, y: y - 0.5 };
}

// The one flat view from the side in which four points of the code are four points of the picture.
function projection(pairs) {
  const rows = pairs.flatMap(([a, b, { x, y }]) => [
    [a, b, 1, 0, 0, 0, -a * x, -b * x, x],
    [0, 0, 0, a, b, 1, -a * y, -b * y, y],
  ]);
  for (let column = 0; column < 8; column += 1) {
    const pivot = rows.slice(column).reduce((top, row, at) => (Math.abs(row[column]) > Math.abs(rows[top][column]) ? column + at : top), column);
    [rows[column], rows[pivot]] = [rows[pivot], rows[column]];
    if (Math.abs(rows[column][column]) < 1e-9) return null;
    rows.forEach((row, at) => {
      if (at === column) return;
      const factor = row[column] / rows[column][column];
      for (let cell = column; cell < 9; cell += 1) row[cell] -= factor * rows[column][cell];
    });
  }
  const [a, b, c, d, e, f, g, h] = rows.map((row, at) => row[8] / row[at]);
  return (x, y) => {
    const depth = g * x + h * y + 1;
    return { x: (a * x + b * y + c) / depth + 0.5, y: (d * x + e * y + f) / depth + 0.5 };
  };
}

// The two dotted lines between the corners must be where they belong.
function stripesFit(picture, place, size) {
  let fit = 0;
  for (let at = 8; at < size - 8; at += 1) {
    const dark = at % 2 === 0 ? 1 : 0;
    fit += darkAt(picture, place(at + 0.5, 6.5)) === dark ? 1 : 0;
    fit += darkAt(picture, place(6.5, at + 0.5)) === dark ? 1 : 0;
  }
  return fit >= (size - 16) * 2 * 0.7;
}

// The colour of each square: what most of nine places around its middle have.
function takeSquares(picture, { size, place }) {
  const dark = new Uint8Array(size * size);
  for (let y = 0; y < size; y += 1) {
    for (let x = 0; x < size; x += 1) {
      let votes = 0;
      for (const b of [0.3, 0.5, 0.7]) for (const a of [0.3, 0.5, 0.7]) votes += darkAt(picture, place(x + a, y + b));
      dark[y * size + x] = votes > 4 ? 1 : 0;
    }
  }
  return { size, dark };
}
