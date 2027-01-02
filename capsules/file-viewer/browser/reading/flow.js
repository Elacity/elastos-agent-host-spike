// Puts the blocks of a document or of slides on the page. Every word goes in as
// text, every picture as a picture, and nothing of a file is ever markup.

import "../words.js";
import { MAX_BLOCKS } from "./limits.js";

/** Blocks put on the page in one go, before the page may draw and answer. */
const AT_ONCE = 400;

export function add(parent, tag, className = "", text = "") {
  const element = document.createElement(tag);
  if (className) element.className = className;
  if (text) element.textContent = text;
  parent.append(element);
  return element;
}

function runElement(run, { onLink }) {
  let tag = "span";
  if (run.raised) tag = "sup";
  else if (run.lowered) tag = "sub";
  else if (run.bold) tag = "strong";
  else if (run.slanted) tag = "em";
  let element = document.createElement(tag);
  element.textContent = run.text;
  if (run.slanted && tag !== "em") element.style.fontStyle = "italic";
  if (run.bold && tag !== "strong") element.style.fontWeight = "650";
  const lines = [run.underlined && "underline", run.struck && "line-through"].filter(Boolean);
  if (lines.length) element.style.textDecoration = lines.join(" ");
  if (run.link) {
    const link = document.createElement("button");
    link.type = "button";
    link.className = "link";
    link.title = run.link.slice(0, 300);
    link.append(element);
    link.addEventListener("click", () => onLink(run.link));
    element = link;
  }
  return element;
}

function fill(element, runs, know) {
  element.dir = "auto";
  for (const run of runs) element.append(runElement(run, know));
  return element;
}

export function createFlow({ picture, onLink = () => {} }) {
  const addresses = new Set();
  const know = { onLink };
  const known = new Map();

  // One picture may stand on every slide; it is unpacked once.
  function address(part) {
    if (!known.has(part)) {
      known.set(part, picture(part).then((found) => {
        if (!found) return "";
        const made = URL.createObjectURL(new Blob([found.bytes], { type: found.type }));
        addresses.add(made);
        return made;
      }).catch(() => ""));
    }
    return known.get(part);
  }

  // Pictures are unpacked when they come near the part that is in view.
  const near = new IntersectionObserver((entries) => {
    for (const entry of entries) {
      if (!entry.isIntersecting) continue;
      near.unobserve(entry.target);
      const figure = entry.target;
      address(figure.dataset.part).then((made) => {
        const image = figure.querySelector("img");
        const missing = () => {
          image?.remove();
          figure.classList.add("missing");
          figure.textContent = figure.dataset.alt
            ? say("file-viewer.picture_not_shown_alt", { alt: figure.dataset.alt }) : say("file-viewer.a_picture_here_is_of_a_kind_that_is_not_shown");
        };
        if (!made || !image) return missing();
        image.addEventListener("error", missing);
        image.addEventListener("load", () => figure.classList.remove("waiting"));
        image.src = made;
        return undefined;
      });
    }
  }, { rootMargin: "1200px" });

  function block(parent, one) {
    if (one.is === "heading") {
      fill(add(parent, `h${Math.min(one.level + 1, 6)}`, `level-${one.level}`), one.runs, know);
    } else if (one.is === "words") {
      if (one.mark !== undefined || one.indent !== undefined) {
        const row = add(parent, "div", "entry");
        row.style.marginInlineStart = `${(one.indent || 0) * 1.6}em`;
        add(row, "span", "mark", one.mark || "");
        fill(add(row, "p"), one.runs, know);
      } else {
        const words = fill(add(parent, "p"), one.runs, know);
        if (one.side) words.dataset.side = one.side;
      }
    } else if (one.is === "table") {
      const around = add(parent, "div", "table");
      around.tabIndex = 0;
      around.setAttribute("role", "region");
      around.setAttribute("aria-label", say("file-viewer.table"));
      const body = add(add(around, "table"), "tbody");
      for (const row of one.rows) {
        const line = add(body, "tr");
        for (const cell of row) {
          const place = add(line, "td");
          if (cell.across > 1) place.colSpan = cell.across;
          for (const inside of cell.blocks) block(place, inside);
        }
      }
    } else if (one.is === "picture") {
      const figure = add(parent, "figure", "waiting");
      figure.dataset.part = one.part;
      figure.dataset.alt = one.alt || "";
      const image = add(figure, "img");
      image.alt = one.alt || say("file-viewer.picture_in_the_document");
      near.observe(figure);
    } else if (one.is === "rule") add(parent, "hr");
  }

  return {
    /** Draws all blocks and lets the page breathe between large parts. */
    async draw(parent, blocks) {
      for (let at = 0; at < Math.min(blocks.length, MAX_BLOCKS); at += 1) {
        block(parent, blocks[at]);
        if (at % AT_ONCE === AT_ONCE - 1) await new Promise((next) => { setTimeout(next, 0); });
      }
    },
    release() {
      near.disconnect();
      for (const made of addresses) URL.revokeObjectURL(made);
      addresses.clear();
    },
  };
}
