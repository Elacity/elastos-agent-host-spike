#!/usr/bin/env node
// What Home draws of its page for System: `node scripts/system-page.mjs build|check`.
// capsules/home/browser/settings/index.html is the source, and the tests open it by
// itself. Home serves only the part of it that is in page.js, and no document.
import { readFileSync, writeFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

const folder = new URL("../capsules/home/browser/settings/", import.meta.url);
export const SOURCE = new URL("index.html", folder);
export const MADE = new URL("page.js", folder);

export function madeFrom(html) {
  const start = html.indexOf('<section id="system-locked"');
  const end = html.lastIndexOf("</dialog>") + "</dialog>".length;
  if (start < 0 || end < start) throw new Error("the page of System has another shape");
  const part = html.slice(start, end);
  if (/<(?:script|link|style|iframe|base|meta)\b|\son[a-z]+=/i.test(part)) throw new Error("the part that Home draws has a script or a style of its own");
  const drawn = part.replace('<main class="settings-container"', '<main class="settings-container home-system"');
  if (drawn === part) throw new Error("the page of System has no main part");
  return `/* GENERATED from capsules/home/browser/settings/index.html by scripts/system-page.mjs - do not edit. */\nexport const MARKUP = ${JSON.stringify(drawn)};\n`;
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const made = madeFrom(readFileSync(SOURCE, "utf8"));
  if (process.argv[2] === "build") writeFileSync(MADE, made);
  else if (readFileSync(MADE, "utf8") !== made) {
    console.error("capsules/home/browser/settings/page.js is not made from index.html (node scripts/system-page.mjs build)");
    process.exitCode = 1;
  } else console.log("page.js is the part of index.html that Home draws");
}
