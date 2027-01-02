import assert from "node:assert/strict";
import { inputSurfaceFixture } from "./lib/browser-input-surface-fixture.mjs";
import test from "node:test";
import { selkiesMessagesForInput } from "../capsules/browser/browser/browser-input.js";

for (const [width, height] of [[390, 1200], [844, 338], [320, 240], [1000, 700]]) {
  test(`${width}x${height}: contained decoded corners map to valid pixels and wheel preserves zero`, () => {
    const rect = { left: 20, top: 30, width: 1000, height: 900 };
    const f = inputSurfaceFixture(width, height, rect);
    const scale = Math.min(rect.width / width, rect.height / height);
    const x = rect.left + (rect.width - width * scale) / 2;
    const y = rect.top + (rect.height - height * scale) / 2;
    const points = [[x, y], [x + width * scale, y], [x, y + height * scale], [x + width * scale, y + height * scale]];
    for (const [index, [clientX, clientY]] of points.entries()) {
      f.video.emit("click", { clientX, clientY });
      const point = f.sent.at(-1);
      assert.deepEqual(point, { type: "click", x: index % 2 ? width - 1 : 0, y: index >= 2 ? height - 1 : 0 });
      assert.equal(selkiesMessagesForInput({ ...point, type: "wheel", delta_y: 120 }, { width, height })[0], `m,${point.x},${point.y},8,2`);
    }
    f.video.emit("click", { clientX: x - 10, clientY: y - 10 });
    assert.equal(f.sent.length, 4);
    f.block(true); f.video.emit("click", { clientX: x, clientY: y });
    assert.equal(f.sent.length, 4, "pending decoded geometry blocks pointer mapping");
    f.block(false); f.video.emit("click", { clientX: x, clientY: y });
    assert.equal(f.sent.length, 5);
  });
}
