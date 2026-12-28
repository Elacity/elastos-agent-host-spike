// The picture in an invite, and what Home reads in a picture: our own code against another program's
// codes, and against photos as a phone takes them. No browser. people-invite.test.mjs clicks through the page.
import assert from "node:assert/strict";
import test from "node:test";
import { isDeepStrictEqual } from "node:util";
import { inflateSync } from "node:zlib";
import QRCode from "../capsules/wallet-walletconnect/browser/qrcode.mjs";
import { decodeQrCode, encodeQrCode } from "../capsules/home/browser/qr-code.js";
import { qrPictureUrl, readQrDots } from "../capsules/home/browser/qr-picture.js";
import { dice, photo } from "./lib/code-photo.mjs";

const ID = "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK";
const theirs = (text, options) => {
  const { size, data } = QRCode.create(text, options).modules;
  return { size, dark: Uint8Array.from(data, Number) };
};
const asBytes = (text) => [{ data: text, mode: "byte" }];

test("our code is the other program's code, square for square", () => {
  for (const [text, levels] of [[ID, "LMQH"], ["a", "LMQH"], ["Grüße, 你好", "MQ"], ["x".repeat(300), "LH"], ["y".repeat(2331), "M"]]) {
    for (const level of levels) {
      const other = [0, 1, 2, 3, 4, 5, 6, 7].map((mask) => theirs(asBytes(new TextEncoder().encode(text)),
        { errorCorrectionLevel: level, maskPattern: mask }));
      const what = `${text.slice(0, 12)}, level ${level}`;
      other.forEach((code, mask) => assert(isDeepStrictEqual(encodeQrCode(text, { level, mask }), code), `${what}, mask ${mask}`));
      // Which of the eight is the clearest is a matter of taste. Every reader takes each of them.
      const own = encodeQrCode(text, { level });
      assert(other.some((code) => isDeepStrictEqual(code, own)), `${what}, the mask of our choice`);
    }
  }
  assert.equal(encodeQrCode(ID).size, 33, "an ID fits the small code that a phone reads easily");
  assert.throws(() => encodeQrCode("z".repeat(2332)), /too long/);
});

test("the other program's codes are read, of every size and level, and each way of writing", () => {
  for (let version = 1; version <= 40; version += 1) {
    for (const [at, errorCorrectionLevel] of ["L", "M", "Q", "H"].entries()) {
      const text = `v${version}`;
      const code = theirs(text, { version, errorCorrectionLevel, maskPattern: (version + at) % 8 });
      assert.equal(decodeQrCode(code), text, `version ${version}, level ${errorCorrectionLevel}`);
    }
  }
  for (const text of ["01234567", "8901", "12345", "HELLO WORLD", "HELLO", "https://example.com/menu?table=7", "Grüße, 你好",
    "WIFI:S:Our Café;T:WPA;P:0123456789012;;"]) {
    assert.equal(decodeQrCode(theirs(text, { errorCorrectionLevel: "M" })), text);
  }
});

test("a damaged code gives the whole ID or nothing, never another ID", () => {
  const random = dice(5);
  const whole = encodeQrCode(ID);
  const told = { whole: 0, nothing: 0 };
  for (let round = 0; round < 400; round += 1) {
    const dark = Uint8Array.from(whole.dark);
    // A spot over a part of the code, and single wrong squares.
    const wide = Math.floor(random() * 14);
    const [left, top] = [random(), random()].map((where) => Math.floor(where * (33 - wide)));
    for (let y = top; y < top + wide; y += 1) for (let x = left; x < left + wide; x += 1) dark[y * 33 + x] = round % 2;
    for (let wrong = Math.floor(random() * 12); wrong > 0; wrong -= 1) dark[Math.floor(random() * dark.length)] ^= 1;
    const text = decodeQrCode({ size: 33, dark });
    assert(text === ID || text === null, `round ${round} gave ${text}`);
    told[text === ID ? "whole" : "nothing"] += 1;
  }
  assert(told.whole > 100 && told.nothing > 100, JSON.stringify(told));
  assert.equal(decodeQrCode({ size: 33, dark: new Uint8Array(33 * 33) }), null);
  assert.equal(decodeQrCode({ size: 20, dark: new Uint8Array(400) }), null);
});

test("an ID is read in photos as a phone takes them", () => {
  const code = encodeQrCode(ID);
  const table = (x, y) => (Math.sin(x * 1.7) + Math.cos(y * 2.3 + x) > 0.6 ? 60 : 150);
  const photos = {
    "straight on": {},
    "small in the picture": { square: 3, width: 1000, height: 750 },
    "a very small picture": { square: 2, width: 120, height: 100 },
    "no margin but two squares": { square: 14, width: 530, height: 530, margin: 2 },
    "not sharp": { blur: 2.5 },
    "grainy": { noise: 40 },
    "half in deep shadow": { shade: 0.9, square: 11 },
    "pale": { low: 110, high: 150 },
    "on a table with a pattern": { room: table },
    "in a mirror": { mirror: true },
    "from above": { tiltX: 30 },
    "from the side": { tiltY: -40 },
    "from a corner, turned, dim and not sharp": { tiltX: 20, tiltY: 15, turn: 33, blur: 1.3, noise: 15, shade: 0.5, room: table },
  };
  for (const [what, how] of Object.entries(photos)) assert.equal(readQrDots(photo(code, how)), ID, what);
  for (let turn = 0; turn < 360; turn += 23) {
    assert.equal(readQrDots(photo(code, { turn, width: 420, height: 420, noise: 8 })), ID, `turned by ${turn}`);
  }
  const link = "https://example.com/a-longer-link-of-somebody-else/with/a/path?and=words&more=words";
  assert.equal(readQrDots(photo(encodeQrCode(link), { turn: 10, tiltY: 10 })), link);
});

test("nothing is read where there is no whole code", () => {
  const random = dice(3);
  const plain = (width, height, colour) => ({ width, height,
    data: Uint8ClampedArray.from({ length: width * height * 4 }, (_, at) => colour((at >> 2) % width, Math.floor((at >> 2) / width))) });
  for (const [what, picture] of Object.entries({
    "white": plain(640, 480, () => 255), "black": plain(640, 480, () => 0), "grain": plain(640, 480, () => random() * 256),
    "a chess board": plain(640, 480, (x, y) => (((x >> 3) + (y >> 3)) % 2) * 255), "one dot": plain(1, 1, () => 0),
    "a line": plain(900, 1, (x) => (x % 2) * 255),
  })) assert.equal(readQrDots(picture), null, what);
  const code = encodeQrCode(ID);
  assert.equal(readQrDots(photo(code, { square: 16 })), null, "a code that the picture cuts off");
  const torn = { size: 33, dark: code.dark.map((square, at) => (at % 33 > 12 && at % 33 < 22 ? 0 : square)) };
  assert.equal(readQrDots(photo(torn)), null, "a code with a strip missing");
});

test("the picture is a whole PNG of the code with four light squares around it", () => {
  const url = qrPictureUrl(ID);
  assert(url.startsWith("data:image/png;base64,"));
  const png = Buffer.from(url.slice(url.indexOf(",") + 1), "base64");
  assert.equal(png.subarray(0, 8).toString("latin1"), "\x89PNG\r\n\x1a\n");
  const parts = {};
  for (let at = 8; at < png.length; at += 12 + png.readUInt32BE(at)) {
    parts[png.toString("latin1", at + 4, at + 8)] = png.subarray(at + 8, at + 8 + png.readUInt32BE(at));
  }
  assert.deepEqual(Object.keys(parts), ["IHDR", "IDAT", "IEND"]);
  const side = parts.IHDR.readUInt32BE(0);
  assert.equal(parts.IHDR.readUInt32BE(4), side);
  assert.deepEqual([...parts.IHDR.subarray(8)], [1, 0, 0, 0, 0], "one bit for a dot, grey");
  const lines = inflateSync(parts.IDAT);
  const row = Math.ceil(side / 8) + 1;
  assert.equal(lines.length, side * row);
  const code = encodeQrCode(ID);
  const dots = side / (code.size + 8);
  assert(Number.isInteger(dots) && dots >= 8);
  for (let y = 0; y < side; y += 1) {
    for (let x = 0; x < side; x += 1) {
      const light = (lines[y * row + 1 + (x >> 3)] >> (7 - (x % 8))) & 1;
      const [a, b] = [x, y].map((dot) => Math.floor(dot / dots) - 4);
      const dark = a >= 0 && b >= 0 && a < code.size && b < code.size && code.dark[b * code.size + a];
      if (light === (dark ? 1 : 0)) assert.fail(`dot ${x}, ${y} has the wrong colour`);
    }
  }
});
