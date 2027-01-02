#!/usr/bin/env node
// What a page of Home asks for before it can show its first picture: every
// script, style and module, found by following the page and its static imports.
//   node scripts/page-files.mjs    the table
// Home answers each file after a whole check of the app, so the number of files
// is most of the wait. page-files.test.mjs holds the numbers.
import { existsSync, readFileSync, readdirSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

export const capsules = join(dirname(fileURLToPath(import.meta.url)), "..", "capsules");

/** The file behind an address of a page. */
export function fileOf(url) {
  const [, app, path] = /^\/apps\/([^/]+)\/(.*)$/.exec(url.pathname) || [];
  return app ? join(capsules, app, "browser", path || "index.html") : "";
}

function staticImports(source) {
  const code = source.replace(/\/\*[\s\S]*?\*\//g, "").replace(/^\s*\/\/.*$/gm, "");
  return [...code.matchAll(/(?:^|[;}\n])\s*(?:import|export)\s*(?:[\w$*{}\s,]+?\s*from\s*)?["']([./][^"'\n]*)["']/g)]
    .map((match) => match[1]);
}

/** The desktop, which Home's page loads for somebody who has signed in. */
export const DESKTOP = "/apps/home/gui/desk/here.js?v=home-desk-1";
/** What draws a website, which comes with the first window of Browser. */
export const WEBSITE = "/apps/home/gui/screen/service-display.js";

/** Page imports use literals, templates (including Date.now()) and conditionals. */
export function lateCalls(source) {
  const code = source.replace(/\/\*[\s\S]*?\*\//g, "").replace(/^\s*\/\/.*$/gm, "");
  const calls = /(?:\blateFile\(\s*\(([^()]*)\)\s*=>\s*)?\bimport\s*\(\s*((?:[^();]|\([^()]*\))*)\)/g;
  return [...code.matchAll(calls)].map(([, parameters, argument]) => ({
    parameters: parameters?.split(",").map(name => name.trim()) ?? [],
    argument: argument.trim(),
  }));
}

/** Check each literal path, including both arms of a conditional import. */
export function lateImports(source) {
  return lateCalls(source).flatMap(({ argument }) =>
    [...argument.matchAll(/["'`]([./][^"'`$?\n]*\.m?js)/g)].map(match => match[1]));
}

/** Every page under capsules/<app>/browser/index.html. */
export function pages() {
  return readdirSync(capsules).filter((app) => existsSync(join(capsules, app, "browser", "index.html"))).sort();
}

/** What one page asks for: `{ files: [{ url, bytes }], unused: [url] }`, the last being what it preloads and never imports.
 * `later` is a module that the page loads after its first picture: then the files are those that come with it. */
export function pageFiles(app, later = null) {
  const html = readFileSync(join(capsules, app, "browser", "index.html"), "utf8");
  const page = new URL(`http://home/apps/${app}/`);
  const found = new Set([page.href]);
  const entries = [], listed = [], modules = new Set(), imported = new Set();
  for (const [tag] of html.replace(/<!--[\s\S]*?-->/g, "").matchAll(/<(?:script|link)\b[^>]*>/g)) {
    const address = /\b(?:src|href)="([^"]+)"/.exec(tag)?.[1];
    const kind = /\brel="([^"]+)"/.exec(tag)?.[1] || "script";
    if (!address || !["script", "stylesheet", "modulepreload", "preload"].includes(kind)) continue;
    const url = new URL(address, page).href;
    if (kind === "modulepreload") listed.push(url);
    else found.add(url);
    if (kind === "script" && /\btype="module"/.test(tag)) entries.push(url);
  }
  const follow = (from) => {
    for (const address of staticImports(readFileSync(fileOf(new URL(from)), "utf8"))) {
      const url = new URL(address, from).href;
      imported.add(url);
      if (modules.has(url) || entries.includes(url)) continue;
      modules.add(url);
      follow(url);
    }
  };
  // A page whose start script stands in the page itself (System) names its modules in the list.
  [...entries, ...listed].forEach(follow);
  for (const url of [...modules, ...listed]) found.add(url);
  const first = new Set(found);
  if (later) {
    const start = new URL(later, page).href;
    modules.add(start);
    follow(start);
    for (const url of modules) found.add(url);
    // It names its styles in one list.
    const styles = /const STYLES = (\[[^\]]*\]);/.exec(readFileSync(fileOf(new URL(start)), "utf8"))?.[1] || "[]";
    for (const address of JSON.parse(styles)) found.add(new URL(address, start).href);
  }
  const files = [...found].filter((url) => !later || !first.has(url)).map((url) => ({ url: url.slice("http://home".length),
    bytes: existsSync(fileOf(new URL(url))) ? readFileSync(fileOf(new URL(url))).length : 0 }));
  const unused = listed.filter((url) => entries.length && !entries.includes(url) && !imported.has(url));
  return { files, unused };
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  for (const [app, later] of [...pages().map((app) => [app]), ["home", DESKTOP], ["home", WEBSITE]]) {
    const { files } = pageFiles(app, later);
    const kib = Math.ceil(files.reduce((sum, file) => sum + file.bytes, 0) / 1024);
    console.log(`${({ [DESKTOP]: "home, its desktop", [WEBSITE]: "home, with Browser" }[later] || app).padEnd(22)} ${String(files.length).padStart(3)} files ${String(kib).padStart(5)} KiB`);
  }
}
