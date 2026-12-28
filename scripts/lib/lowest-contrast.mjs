/** The lowest contrast of the visible texts that `selector` meets, and how many there are. */
export const lowestContrast = (selector) => {
  const parse = (value) => {
    const rgb = /^rgba?\(([^)]+)\)$/.exec(value);
    if (rgb) {
      const [r, g, b, a = 1] = rgb[1].split(/[ ,/]+/).map(Number);
      return [r, g, b, a];
    }
    const mixed = /^color\(srgb ([\d.]+) ([\d.]+) ([\d.]+)(?: \/ ([\d.]+))?\)$/.exec(value);
    if (!mixed) throw new Error(`unknown colour ${value}`);
    return [mixed[1] * 255, mixed[2] * 255, mixed[3] * 255, Number(mixed[4] ?? 1)];
  };
  const over = (top, under) => [0, 1, 2].map((i) => top[i] * top[3] + under[i] * (1 - top[3])).concat(1);
  const light = (colour) => [0.2126, 0.7152, 0.0722].reduce((sum, share, i) => {
    const part = colour[i] / 255;
    return sum + share * (part <= 0.03928 ? part / 12.92 : ((part + 0.055) / 1.055) ** 2.4);
  }, 0);
  let count = 0, lowest = Infinity, worst = "";
  for (const node of document.querySelectorAll(selector)) {
    const text = node.textContent.trim();
    if (!text || !node.getClientRects().length || getComputedStyle(node).visibility === "hidden") continue;
    const layers = [];
    let see = 1;
    for (let at = node; at; at = at.parentElement) {
      const style = getComputedStyle(at);
      see *= Number(style.opacity);
      const colour = parse(style.backgroundColor);
      if (layers.at(-1)?.[3] !== 1 && colour[3] > 0) layers.push(colour);
    }
    const ground = layers.reduceRight((under, top) => over(top, under), [255, 255, 255, 1]);
    const ink = parse(getComputedStyle(node).color);
    const [high, low] = [light(over([ink[0], ink[1], ink[2], ink[3] * see], ground)), light(ground)].sort((a, b) => b - a);
    const ratio = (high + 0.05) / (low + 0.05);
    count += 1;
    if (ratio < lowest) { lowest = ratio; worst = text.slice(0, 60); }
  }
  return { count, lowest, worst };
};
