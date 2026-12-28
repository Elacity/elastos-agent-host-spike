// Photos of a square code, as a phone would take them: turned, taken from the side, not sharp, in bad light. The same
// words always give the same photo.
export function photo({ size, dark }, {
  width = 640, height = 480, square = 8, turn = 0, tiltX = 0, tiltY = 0, blur = 0, noise = 0, shade = 0,
  low = 30, high = 225, mirror = false, margin = 4, room = () => 120,
} = {}) {
  const FAR = 1000; // how far the camera is, in dots
  const cut = (angle) => [Math.cos(angle), Math.sin(angle)];
  const [[ct, st], [cx, sx], [cy, sy]] = [turn, tiltX, tiltY].map((degrees) => cut((degrees * Math.PI) / 180));
  let grey = new Float64Array(width * height);
  for (let y = 0; y < height; y += 1) {
    for (let x = 0; x < width; x += 1) {
      for (const [ax, ay] of [[0.25, 0.25], [0.75, 0.25], [0.25, 0.75], [0.75, 0.75]]) {
        const px = x + ax - width / 2;
        const py = y + ay - height / 2;
        // Where the line through this dot meets the paper.
        const [a, b, c, d] = [FAR * cy - px * sy, -px * sx, -py * sy, FAR * cx - py * sx];
        const whole = a * d - b * c;
        const u = (px * FAR * d - b * py * FAR) / whole;
        const v = (a * py * FAR - px * FAR * c) / whole;
        let qx = (u * ct + v * st) / square + size / 2;
        const qy = (v * ct - u * st) / square + size / 2;
        if (mirror) qx = size - qx;
        const on = (edge) => qx >= -edge && qy >= -edge && qx < size + edge && qy < size + edge;
        const value = on(0) ? (dark[Math.floor(qy) * size + Math.floor(qx)] ? low : high) : on(margin) ? high : room(qx, qy);
        grey[y * width + x] += value / 4;
      }
    }
  }
  if (blur) {
    const reach = Math.ceil(blur * 2.5);
    const weights = Array.from({ length: 2 * reach + 1 }, (_, at) => Math.exp(-((at - reach) ** 2) / (2 * blur * blur)));
    const sum = weights.reduce((total, weight) => total + weight, 0);
    for (const step of [1, width]) {
      const from = grey;
      grey = from.map((own, at) => weights.reduce((total, weight, part) => total + weight * (from[at + (part - reach) * step] ?? own), 0) / sum);
    }
  }
  const random = dice(1);
  const data = new Uint8ClampedArray(width * height * 4).fill(255);
  grey.forEach((value, at) => {
    const seen = value * (1 - (shade * (at % width)) / width) + (random() + random() + random() - 1.5) * 2 * noise;
    data.fill(seen, at * 4, at * 4 + 3);
  });
  return { data, width, height };
}

export function dice(seed) {
  let state = seed >>> 0;
  return () => {
    state = (Math.imul(state, 1664525) + 1013904223) >>> 0;
    return state / 0x100000000;
  };
}
