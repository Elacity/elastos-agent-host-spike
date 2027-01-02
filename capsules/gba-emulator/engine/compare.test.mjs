// The engine of the sealed app beside the program it was made from.
//
// Both play Nonogram with the same keys. Every picture, every sound, every
// saved game and a kept state must be the same bytes, and each one must be able
// to go on from what the other kept: that is what a person has on the disk.
//
//   ./verify.sh        builds the harness and runs this

import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { existsSync, readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const program = ["mgba.wasm"].map((it) => resolve(here, it)).find(existsSync);
const harness = process.env.GBA_ENGINE_HARNESS;
const PINNED = "9e43a33a8477cca6c277cbaa809ea2c519d6085dd844758b5cbe8e9503251a27";
const NOW = Date.UTC(2026, 11, 24, 21, 5, 7);
const NOWHERE = -44;

const hash = (bytes) => createHash("sha256").update(bytes).digest("hex");
const game = (path) => new Uint8Array(readFileSync(resolve(here, "../..", path)));
const NONOGRAM = game("gba-nonogram/nonogram.gba");
/** The same game on a cartridge of another size: to Home and to the engine it is another game. */
const padded = (size) => {
  const cartridge = new Uint8Array(size);
  cartridge.set(NONOGRAM);
  return cartridge;
};
const GAMES = new Map([["Nonogram", NONOGRAM], ["Nonogram on a cartridge of 4 MiB", padded(4 * 1024 * 1024)]]);

/** Select opens Nonogram's settings, A switches the sounds of the keys off and Start closes them: then it writes its
 * saved game. After that, keys that open puzzles, menus and settings and press things there. */
const SETTINGS = 260;
const SWITCHED = 320;
const keys = (frame) => {
  if (frame < 400) {
    const pressed = [[200, 4], [SETTINGS, 1], [SWITCHED + 20, 8]].find(([first]) => frame >= first && frame < first + 5);
    return pressed ? pressed[1] : 0;
  }
  return frame % 120 < 10 ? 8 : frame % 50 < 5 ? 1 : frame % 200 > 150 ? 16 : 0;
};
/** How Nonogram's saved game begins: its own mark and numbers, music on, sounds off, two kinds of help. */
const SOUNDS_OFF = Uint8Array.of(3, 1, 1, 1, 1, 1, 1, 1, 0, 2);

/** The program as Home's page started it, with files in memory and no window. */
function page() {
  const files = new Map();
  const folders = new Set(["/", "/data", "/data/games", "/data/saves", "/data/states", "/data/cheats"]);
  const open = [null, { screen: true }, { screen: true }];
  let instance;
  const memory = () => new DataView(instance.exports.memory.buffer);
  const bytes = () => new Uint8Array(instance.exports.memory.buffer);
  const word = (at) => memory().getUint32(at, true);
  const setWord = (at, value) => memory().setUint32(at, value, true);
  const text = (at) => {
    const from = bytes().subarray(at);
    return Buffer.from(from.subarray(0, from.indexOf(0))).toString();
  };
  const table = (number) => instance.exports.__indirect_function_table.get(number);
  const about = (at, size, mode) => {
    bytes().fill(0, at, at + 96);
    for (const [place, value] of [[0, 1], [4, mode], [8, 1], [24, size], [32, 4096]]) setWord(at + place, value);
    return 0;
  };
  const resize = (file, size) => {
    const grown = new Uint8Array(size);
    grown.set(file.content.subarray(0, size));
    file.content = grown;
  };
  const inParts = (list, count, answer, move) => {
    let total = 0;
    for (let part = 0; part < count; part += 1) total += move(word(list + part * 8), word(list + part * 8 + 4));
    setWord(answer, total);
    return 0;
  };
  const inline = (code, shapes, values) => {
    if (code === 275403) return 32768;
    if (code === 274470) return 1;
    if (code === 283047) return 240;
    if (code === 283077) return 160;
    return 0;
  };
  const answers = {
    emscripten_get_now: () => 0,
    emscripten_date_now: () => NOW,
    _emscripten_get_now_is_monotonic: () => 1,
    _emscripten_memcpy_js: (to, from, size) => void bytes().copyWithin(to, from, from + size),
    emscripten_asm_const_int: inline,
    emscripten_asm_const_int_sync_on_main_thread: inline,
    _localtime_js: (low, high, to) => {
      const date = new Date((low + high * 2 ** 32) * 1000);
      const start = Date.UTC(date.getUTCFullYear(), 0, 1);
      [date.getUTCSeconds(), date.getUTCMinutes(), date.getUTCHours(), date.getUTCDate(), date.getUTCMonth(),
        date.getUTCFullYear() - 1900, date.getUTCDay(), Math.floor((date - start) / 86_400_000), 0, 0]
        .forEach((value, place) => setWord(to + place * 4, value));
    },
    __syscall_getcwd: (at) => (bytes().set([47, 0], at), 2),
    __syscall_openat: (_folder, name, flags) => {
      const path = text(name);
      if (folders.has(path)) return open.push({ folder: true }) - 1;
      if (!files.has(path)) {
        if (!(flags & 0o100)) return NOWHERE;
        files.set(path, { content: new Uint8Array(0) });
      }
      if (flags & 0o1000) files.get(path).content = new Uint8Array(0);
      return open.push({ file: files.get(path), at: 0 }) - 1;
    },
    __syscall_stat64: (name, at) => (folders.has(text(name)) ? about(at, 4096, 0o40755) : NOWHERE),
    __syscall_fstat64: (number, at) => {
      const it = open[number];
      return it.folder ? about(at, 4096, 0o40755) : about(at, it.file.content.length, 0o100644);
    },
    __syscall_ftruncate64: (number, size) => (resize(open[number].file, size), 0),
    fd_read: (number, list, count, answer) => inParts(list, count, answer, (at, size) => {
      const it = open[number];
      const part = it.file.content.subarray(it.at, it.at + size);
      bytes().set(part, at);
      it.at += part.length;
      return part.length;
    }),
    fd_write: (number, list, count, answer) => inParts(list, count, answer, (at, size) => {
      const it = open[number];
      if (it.screen) return size;
      if (it.at + size > it.file.content.length) resize(it.file, it.at + size);
      it.file.content.set(bytes().subarray(at, at + size), it.at);
      it.at += size;
      return size;
    }),
    fd_seek: (number, low, high, whence, answer) => {
      const it = open[number];
      if (it.screen) return 70;
      it.at = [0, it.at, it.file.content.length][whence] + low;
      memory().setBigInt64(answer, BigInt(it.at), true);
      return 0;
    },
    _mmap_js: (size, _rights, _flags, number, low, _high, allocated, answer) => {
      const at = instance.exports.emscripten_builtin_memalign(65536, size);
      bytes().fill(0, at, at + size);
      bytes().set(open[number].file.content.subarray(low, low + size), at);
      setWord(allocated, 1);
      setWord(answer, at);
      return 0;
    },
    _msync_js: (at, size, _rights, flags, number, low) => {
      if (!(flags & 2)) open[number].file.content.set(bytes().subarray(at, at + size), low);
      return 0;
    },
  };
  const outside = {};
  const module = new WebAssembly.Module(readFileSync(program));
  for (const { module: from, name } of WebAssembly.Module.imports(module)) {
    const invoke = name.startsWith("invoke_") && ((number, ...values) => table(number)(...values));
    (outside[from] ??= {})[name] = answers[name] || invoke || (() => 0);
  }
  instance = new WebAssembly.Instance(module, outside);
  const { exports } = instance;
  exports.__wasm_call_ctors();
  const string = (value) => {
    const at = exports.malloc(value.length + 1);
    bytes().set([...Buffer.from(value), 0], at);
    return at;
  };
  let core;
  const call = (place, ...values) => table(word(core + place))(core, ...values);
  let video;
  return {
    files,
    start(rom, save) {
      exports.main(0, 0);
      files.set("/data/games/x.gba", { content: rom });
      if (save) files.set("/data/saves/x.sav", { content: save });
      assert.equal(exports.loadGame(string("/data/games/x.gba")), 1);
      core = word(265752);
      // Without a window the page's program has no picture. It gets one here.
      video = exports.malloc(256 * 256 * 4);
      call(4560, video, 256);
      call(4644);
    },
    frame(pressed) {
      call(4680, pressed);
      call(4648);
    },
    picture() {
      const lines = new Uint8Array(240 * 160 * 4);
      for (let line = 0; line < 160; line += 1) {
        lines.set(bytes().subarray(video + line * 1024, video + line * 1024 + 960), line * 960);
      }
      return lines;
    },
    sound() {
      const at = call(4580);
      const [ring, room, size, from, to] = [0, 4, 8, 12, 16].map((place) => word(at + place));
      const heard = Uint8Array.from({ length: size }, (_, index) => bytes()[ring + ((from - ring + index) % room)]);
      setWord(at + 8, 0);
      setWord(at + 12, to);
      return heard;
    },
    keepState: () => (assert.equal(exports.saveState(1), 1), files.get("/data/states/x.ss1").content),
    takeState(state) {
      files.set("/data/states/x.ss1", { content: state });
      return exports.loadState(1) === 1;
    },
  };
}

/** The engine as the sealed app has it. */
function sealed() {
  const module = new WebAssembly.Module(readFileSync(harness));
  assert.deepEqual(WebAssembly.Module.imports(module), [], "the engine asks nobody outside");
  const { exports } = new WebAssembly.Instance(module, {});
  const give = (content) => {
    const at = exports.shared(content.length);
    new Uint8Array(exports.memory.buffer).set(content, at);
  };
  const told = (answer) => {
    const [at, size] = [Number(answer >> 32n), Number(answer & 0xffffffffn)];
    return new Uint8Array(exports.memory.buffer).slice(at >>> 0, (at >>> 0) + size);
  };
  exports.clock(NOW, 0);
  return {
    exports,
    cartridge: (rom) => (give(rom), exports.cartridge()),
    powerOn: (save = new Uint8Array(0)) => (give(save), exports.power_on()),
    restart: (save) => (give(save), exports.restart()),
    start(rom, save) {
      assert.equal(this.cartridge(rom), 0);
      assert.equal(this.powerOn(save), 0);
    },
    frame: (pressed) => exports.frame(pressed),
    picture() {
      const picture = told(exports.picture());
      assert.deepEqual([...new Uint32Array(picture.slice(0, 8).buffer)], [240, 160]);
      return picture.subarray(8);
    },
    sound: () => told(exports.sound()).subarray(4),
    newSave: () => told(exports.new_save()),
    keepState: () => told(exports.keep_state()),
    takeState: (state) => (give(state), exports.take_state() === 1),
  };
}

const same = (left, right, what) => assert.equal(hash(left), hash(right), what);

test("the harness and the pinned program are there", () => {
  assert.ok(harness && existsSync(harness), "run ./verify.sh, which builds the harness first");
  assert.equal(hash(readFileSync(program)), PINNED);
});

for (const [name, rom] of GAMES) {
  test(`${name}: every picture, sound and saved game is the same`, () => {
    const [old, own] = [page(), sealed()];
    old.start(rom);
    own.start(rom);
    let saves = 0;
    for (let frame = 0; frame < 1500; frame += 1) {
      old.frame(keys(frame));
      const work = own.frame(keys(frame));
      assert.ok(work > 0 && work < 280_896, `frame ${frame} ran ${work} instructions`);
      same(own.picture(), old.picture(), `picture ${frame}`);
      same(own.sound(), old.sound(), `sound ${frame}`);
      const save = own.newSave();
      if (save.length) {
        same(save, old.files.get("/data/saves/x.sav").content, `saved game at ${frame}`);
        saves += 1;
      }
    }
    assert.ok(saves > 0, "the game saves when a setting changes");
    assert.deepEqual(old.files.get("/data/saves/x.sav").content.slice(0, 10), SOUNDS_OFF);
  });

  test(`${name}: a state goes from one to the other and back`, () => {
    const [old, own] = [page(), sealed()];
    old.start(rom);
    own.start(rom);
    const play = (it, from, to) => {
      for (let frame = from; frame < to; frame += 1) it.frame(keys(frame));
    };
    play(old, 0, 400);
    play(own, 0, 400);
    const [kept, ownKept] = [old.keepState(), own.keepState()];
    same(ownKept, kept, "the kept state");
    play(old, 400, 700);
    play(own, 400, 900);
    assert.ok(own.takeState(kept));
    assert.ok(old.takeState(ownKept));
    play(old, 0, 90);
    play(own, 0, 90);
    same(own.picture(), old.picture(), "the picture after both went back");

    // A broken state is refused and the game goes on as it was.
    for (const broken of [kept.slice(0, 5000), kept.slice(1), kept.map((it, at) => (at === 9000 ? it ^ 1 : it)), new Uint8Array(0)]) {
      assert.equal(own.takeState(broken), false);
    }
    play(old, 90, 100);
    play(own, 90, 100);
    same(own.picture(), old.picture(), "the picture after a refused state");
  });
}

test("a saved game of the page goes on in the sealed app", () => {
  const rom = NONOGRAM;
  const before = page();
  before.start(rom);
  // The settings as a new game has them and after the change: the open window, before and after A.
  let fresh;
  let changed;
  for (let frame = 0; frame < 400; frame += 1) {
    if (frame === SETTINGS) fresh = before.picture();
    if (frame === SWITCHED) changed = before.picture();
    before.frame(keys(frame));
  }
  const save = before.files.get("/data/saves/x.sav").content;
  assert.equal(save.length, 32768);
  assert.deepEqual(save.slice(0, 10), SOUNDS_OFF);
  save[100] ^= 0xff;
  const [old, own] = [page(), sealed()];
  old.start(rom, save.slice());
  own.start(rom, save);
  for (let frame = 0; frame < 300; frame += 1) {
    if (frame === SETTINGS) {
      assert.notEqual(hash(fresh), hash(changed), "the settings show no change");
      same(own.picture(), changed, "the sealed app lost the changed setting");
    }
    old.frame(keys(frame));
    own.frame(keys(frame));
    same(own.picture(), old.picture(), `picture ${frame}`);
  }
  // The same game again with that saved game is where it was the first time.
  const again = page();
  again.start(rom, save.slice());
  assert.equal(own.restart(save), 0);
  for (let frame = 0; frame < 120; frame += 1) {
    again.frame(keys(frame));
    own.frame(keys(frame));
  }
  same(own.picture(), again.picture(), "the picture after the restart");
});

test("what is no game is refused, and another game goes in after it", () => {
  const own = sealed();
  const [NOT_A_GAME, TOO_LARGE] = [1, 2];
  assert.equal(own.cartridge(new Uint8Array(0)), NOT_A_GAME);
  for (const other of [new Uint8Array(300), new TextEncoder().encode("PK a letter ".repeat(50))]) {
    assert.equal(own.cartridge(other), 0);
    assert.equal(own.powerOn(), NOT_A_GAME);
    own.frame(0);
    assert.equal(own.newSave().length + own.keepState().length + own.sound().length, 0);
    assert.equal(own.takeState(new Uint8Array(400_000)), false);
  }
  assert.equal(own.cartridge(new Uint8Array(64 * 1024 * 1024 + 1)), TOO_LARGE);
  // Changing games again and again leaves the memory as it was.
  const roms = [...GAMES.values()];
  let first;
  for (let round = 0; round < 12; round += 1) {
    own.start(roms[round % 2]);
    for (let frame = 0; frame < 30; frame += 1) own.frame(0);
    const picture = hash(own.picture());
    if (round === 0) first = picture;
    if (round === 10) assert.equal(picture, first);
  }
});

test("a game with a cartridge of 32 MiB and of an odd size fits", () => {
  const own = sealed();
  for (const size of [32 * 1024 * 1024, 31 * 1024 * 1024 + 4096]) {
    own.start(padded(size));
    for (let frame = 0; frame < 60; frame += 1) own.frame(0);
    assert.ok(own.keepState().length > 1000);
  }
});
