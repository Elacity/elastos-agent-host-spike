// Draws every picture of the icon from pictures/home.svg: the app's icon for a
// Mac (home.icns) and for Linux (home-512.png), and the three signs for the
// menu bar and the tray. Run after the mark has changed, then commit the files:
//   node elastos/crates/elastos-home-icon/pictures/make.mjs
import { readFileSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";

const here = new URL("./", import.meta.url);
const { chromium } = createRequire(import.meta.url)(process.env.ELASTOS_PLAYWRIGHT_MODULE || "playwright");
const mark = readFileSync(new URL("home.svg", here), "utf8");
const [low, top] = [...mark.matchAll(/<path d="([^"]+)"/g)].map((found) => found[1]);
const SIZE = 36;

/** One sign: the two layers of the mark, with a gap between them so that they
 *  can be told apart in one colour. `dot` says: look here. */
function sign({ colours, outline = false, dot = "" }) {
  const scale = (SIZE - (outline ? 4.6 : 2.4)) / 693;
  const [x, y] = [(SIZE - 693 * scale) / 2, (SIZE - 485 * scale) / 2];
  const width = 2.6 / scale;
  const layer = (path, colour) => outline
    ? `<path d="${path}" fill="none" stroke="${colour}" stroke-width="${width.toFixed(1)}" stroke-linejoin="round"/>`
    : `<path d="${path}" fill="${colour}"/>`;
  const gap = `<mask id="gap" maskUnits="userSpaceOnUse" x="-60" y="-60" width="820" height="620"><rect x="-60" y="-60" width="820" height="620" fill="#fff"/><path d="${top}" fill="#000" stroke="#000" stroke-width="${(outline ? 2.2 : 3.4) * 2 / scale / 2}"/></mask>`;
  const near = dot ? `<mask id="near"><rect width="${SIZE}" height="${SIZE}" fill="#fff"/><circle cx="28.6" cy="28.4" r="8.4" fill="#000"/></mask>` : "";
  const layers = `<g transform="translate(${x.toFixed(3)} ${y.toFixed(3)}) scale(${scale.toFixed(5)})"><g mask="url(#gap)">${layer(low, colours[1])}</g>${layer(top, colours[0])}</g>`;
  return `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${SIZE} ${SIZE}"><defs>${gap}${near}</defs>${dot ? `<g mask="url(#near)">${layers}</g><circle cx="28.6" cy="28.4" r="6" fill="${dot}"/>` : layers}</svg>\n`;
}

const black = ["#000", "#000"];
const orange = ["#ffa53a", "#cf680c"];
const signs = {
  "sign-running.svg": sign({ colours: orange }),
  "sign-stopped.svg": sign({ colours: ["#8d929b", "#8d929b"], outline: true }),
  "sign-look.svg": sign({ colours: orange, dot: "#e5484d" }),
};
const bar = {
  "bar-running.png": sign({ colours: black }),
  "bar-stopped.png": sign({ colours: black, outline: true }),
  "bar-look.png": sign({ colours: black, dot: "#000" }),
};

const browser = await chromium.launch();
const page = await browser.newPage({ deviceScaleFactor: 1 });
async function draw(svg, size) {
  await page.setViewportSize({ width: size, height: size });
  await page.setContent(`<style>*{margin:0}svg{display:block;width:${size}px;height:${size}px}</style>${svg}`);
  return page.screenshot({ omitBackground: true });
}

const made = {};
for (const [name, svg] of Object.entries(signs)) made[name] = Buffer.from(svg);
for (const [name, svg] of Object.entries(bar)) made[name] = await draw(svg, SIZE);
// A Mac's app icon is a rounded square of 824 in a field of 1024.
const inField = mark.replace('viewBox="0 0 512 512"', 'viewBox="-62.14 -62.14 636.28 636.28"');
const parts = [];
for (const [kind, size] of [["ic11", 32], ["ic12", 64], ["ic07", 128], ["ic13", 256], ["ic14", 512], ["ic10", 1024]]) {
  const png = await draw(inField, size);
  const head = Buffer.alloc(8);
  head.write(kind, "latin1");
  head.writeUInt32BE(png.length + 8, 4);
  parts.push(head, png);
}
const whole = Buffer.concat(parts);
const head = Buffer.alloc(8);
head.write("icns", "latin1");
head.writeUInt32BE(whole.length + 8, 4);
made["home.icns"] = Buffer.concat([head, whole]);
made["home-512.png"] = await draw(mark, 512);
await browser.close();
for (const [name, bytes] of Object.entries(made)) {
  writeFileSync(new URL(name, here), bytes);
  console.log(name, bytes.length);
}
