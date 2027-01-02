import assert from "node:assert/strict";

// Whether these words can be seen. Pictures decide, whatever may hide the words: the place where they are changes when
// only the paint of the letters is taken away, and is the same again afterwards. That holds at the beginning, middle and end of
// every line, so half covered words do not count.
export async function visible(page, frame, words) {
  const { width, height } = page.viewportSize();
  for (const element of await frame.getByText(words, { exact: true }).elementHandles()) {
    const box = await element.boundingBox();
    if (!box) continue;
    const spots = await element.evaluate((node, box) => {
      const own = node.getBoundingClientRect();
      const range = document.createRange();
      range.selectNodeContents(node);
      // A browser can give the space at the end of a line as a piece of its own, and a space alone shows nothing.
      const lines = [];
      for (const { left, right, top, width, height } of range.getClientRects()) {
        if (!width || !height) continue;
        const line = lines.find((one) => Math.abs(one.top - top) < height / 2);
        if (!line) lines.push({ left, right, top, height });
        else Object.assign(line, { left: Math.min(line.left, left), right: Math.max(line.right, right) });
      }
      return lines.flatMap((line) => [0, 0.5, 1].map((part) => {
        const wide = Math.min(24, line.right - line.left); // room for a letter
        const x = box.x + line.left - own.left + (line.right - line.left - wide) * part;
        return { x, y: box.y + line.top - own.top, width: wide, height: line.height };
      }));
    }, box);
    const inside = spots.every((spot) => spot.x >= 0 && spot.y >= 0 && spot.x + spot.width <= width && spot.y + spot.height <= height);
    if (!spots.length || !inside) continue;
    const look = async () => {
      const pictures = [];
      for (const clip of spots) pictures.push((await page.screenshot({ clip })).toString("base64"));
      return pictures;
    };
    const before = await look();
    const style = await element.evaluate((node) => {
      const style = node.style.cssText;
      node.style.setProperty("transition", "none", "important");
      node.style.setProperty("-webkit-text-fill-color", "transparent", "important");
      return style;
    });
    const without = await look();
    // Home's page refuses a style attribute that is set as text, so it is put back this way.
    await element.evaluate((node, style) => { node.style.cssText = style; }, style);
    const after = await look();
    if (before.every((picture, at) => picture !== without[at] && picture === after[at])) return true;
  }
  return false;
}

// A person can read these words, twice in a row, in a page of this width.
export async function readable(page, frame, words, wait) {
  const end = Date.now() + wait.timeout;
  for (let steady = 0; steady < 2;) {
    assert(Date.now() < end, `nobody could read "${words}" at a width of ${page.viewportSize().width}`);
    // The page may draw the words anew at this moment. Then they are looked for again, within the same time.
    const there = await frame.getByText(words, { exact: true }).first().scrollIntoViewIfNeeded(wait).then(() => true, (error) => {
      if (!/not attached to the DOM/.test(error.message)) throw error;
      return false;
    });
    await page.waitForTimeout(200);
    steady = there && await visible(page, frame, words) ? steady + 1 : 0;
  }
}
