// KaTeX and its style, which come with the first formula: together they are more
// than half of all bytes of this page, and most answers hold no formula. Without
// the style a formula would be shown twice, so it has to be there first.
let style = null;

function styleOfMath() {
  const page = globalThis.document;
  if (!page?.head || typeof page.createElement !== "function") return Promise.resolve();
  style ||= new Promise((resolve, reject) => {
    const link = page.createElement("link");
    link.rel = "stylesheet";
    link.href = new URL("./vendor/katex/katex.min.css", import.meta.url).href;
    link.addEventListener("load", () => resolve(), { once: true });
    link.addEventListener("error", () => {
      link.remove();
      style = null; // the next formula tries again
      reject(new Error("katex_style_unavailable"));
    }, { once: true });
    // Before the page's own sheets, which have the last word on its size.
    const own = page.head.querySelector('link[rel="stylesheet"][href*="home-agent.css"]');
    page.head.insertBefore(link, own);
  });
  return style;
}

export async function loadMath() {
  const [math] = await Promise.all([import("./vendor/katex/katex.mjs"), styleOfMath()]);
  return math.renderToString;
}
