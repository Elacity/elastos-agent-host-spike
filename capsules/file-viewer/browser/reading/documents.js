// Reads written documents: Word's .docx and the open .odt. What comes out is a
// plain list of blocks in reading order, never markup:
//
//   {is: "heading", level, runs}   {is: "words", runs, side, mark, indent}
//   {is: "table", rows: [[{blocks, across}]]}   {is: "picture", part, alt}
//   {is: "rule"}
//
// A run is {text} with any of bold, slanted, underlined, struck, raised,
// lowered and link.

import { MAX_BLOCKS } from "./limits.js";
import { openPackage } from "./package.js";
import { attribute, child, children, DamagedFile, nearest, tableRows, within, wordsOf } from "./xml.js";

const LETTERS = "abcdefghijklmnopqrstuvwxyz";
const ROMAN = [[1000, "m"], [900, "cm"], [500, "d"], [400, "cd"], [100, "c"], [90, "xc"],
  [50, "l"], [40, "xl"], [10, "x"], [9, "ix"], [5, "v"], [4, "iv"], [1, "i"]];

function roman(number) {
  let left = number;
  let words = "";
  for (const [worth, sign] of ROMAN) {
    while (left >= worth) {
      words += sign;
      left -= worth;
    }
  }
  return words;
}

/** The number of an entry in a list, as the list writes it. */
export function writeCount(number, format) {
  if (format === "decimalZero") return String(number).padStart(2, "0");
  if ((format === "lowerLetter" || format === "upperLetter") && number > 0) {
    const letter = LETTERS[(number - 1) % 26].repeat(Math.min(Math.floor((number - 1) / 26) + 1, 9));
    return format === "upperLetter" ? letter.toUpperCase() : letter;
  }
  if ((format === "lowerRoman" || format === "upperRoman") && number > 0 && number < 4000) {
    return format === "upperRoman" ? roman(number).toUpperCase() : roman(number);
  }
  return format === "none" ? "" : String(number);
}

/** A collector that ends quietly when a document has too many blocks. */
export function collector() {
  const state = { count: 0, cut: false };
  return {
    state,
    list() {
      const blocks = [];
      return {
        blocks,
        add(block) {
          if (state.count >= MAX_BLOCKS) state.cut = true;
          else {
            state.count += 1;
            blocks.push(block);
          }
        },
      };
    },
  };
}

function addRun(runs, run) {
  if (!run.text) return;
  const last = runs[runs.length - 1];
  const same = last && ["bold", "slanted", "underlined", "struck", "raised", "lowered", "link"]
    .every((key) => last[key] === run[key]);
  if (same) last.text += run.text;
  else runs.push(run);
}

// ---------------------------------------------------------------------------
// Word
// ---------------------------------------------------------------------------

const value = (node, name = "val") => node && attribute(node.attributes, name);
const isSaid = (node) => node !== undefined && !["0", "false", "none", "off"].includes(value(node) ?? "1");

async function wordStyles(file, links) {
  const link = [...links.values()].find((one) => one.type === "styles");
  const top = link && await file.xml(link.target);
  const known = new Map();
  for (const style of children(child(top, "styles"), "style")) {
    const id = attribute(style.attributes, "styleId");
    const name = (value(child(style, "name")) || "").toLowerCase();
    const paragraph = child(style, "pPr");
    const level = /^heading ([1-9])$/.exec(name)?.[1] ?? (name === "title" ? 1 : undefined);
    const outline = value(child(paragraph, "outlineLvl"));
    known.set(id, {
      level: level ? Math.min(Number(level), 6) : outline !== undefined && Number(outline) < 6
        ? Number(outline) + 1 : 0,
      from: value(child(style, "basedOn")),
      list: child(paragraph, "numPr"),
      run: child(style, "rPr"),
    });
  }
  return {
    level(id) {
      for (let at = 0, one = known.get(id); one && at < 12; at += 1, one = known.get(one.from)) {
        if (one.level) return one.level;
      }
      return 0;
    },
    list(id) {
      for (let at = 0, one = known.get(id); one && at < 12; at += 1, one = known.get(one.from)) {
        if (one.list) return one.list;
      }
      return undefined;
    },
    run: (id) => known.get(id)?.run,
  };
}

async function wordLists(file, links) {
  const link = [...links.values()].find((one) => one.type === "numbering");
  const top = link && await file.xml(link.target);
  const numbering = child(top, "numbering");
  const shapes = new Map(children(numbering, "abstractNum").map((one) => [
    attribute(one.attributes, "abstractNumId"),
    new Map(children(one, "lvl").map((level) => [Number(attribute(level.attributes, "ilvl")), {
      format: value(child(level, "numFmt")) || "decimal",
      words: value(child(level, "lvlText")) ?? "",
      start: Number(value(child(level, "start")) ?? 1),
    }])),
  ]));
  const lists = new Map(children(numbering, "num").map((one) => {
    const shape = value(child(one, "abstractNumId"));
    const again = new Map(children(one, "lvlOverride").map((level) => [
      Number(attribute(level.attributes, "ilvl")), value(child(level, "startOverride")),
    ]).filter(([, start]) => start !== undefined));
    return [attribute(one.attributes, "numId"), { shape, again }];
  }));
  // Lists of one shape go on counting; one that says so begins again.
  const counts = new Map();
  const begun = new Set();
  return function next(id, level) {
    const list = lists.get(id);
    const shape = list && shapes.get(list.shape);
    const own = shape?.get(level);
    if (!own) return "";
    if (own.format === "bullet") return "•";
    if (!counts.has(list.shape)) counts.set(list.shape, []);
    const count = counts.get(list.shape);
    if (!begun.has(id)) {
      begun.add(id);
      for (const [at, start] of list.again) count[at] = Number(start) - 1;
    }
    count[level] = (count[level] ?? own.start - 1) + 1;
    count.length = level + 1;
    return own.words.replace(/%([1-9])/g, (whole, digit) => {
      const at = Number(digit) - 1;
      const one = shape.get(at);
      return one ? writeCount(count[at] ?? one.start, at === level ? own.format : one.format) : "";
    });
  };
}

function wordRun(node, styles, context) {
  const wish = child(node, "rPr");
  const style = styles.run(value(child(wish, "rStyle")));
  const has = (name) => {
    const own = child(wish, name);
    return own ? isSaid(own) : isSaid(child(style, name));
  };
  if (has("vanish")) return;
  const raised = value(child(wish, "vertAlign"));
  const look = {
    bold: has("b") || undefined,
    slanted: has("i") || undefined,
    underlined: (child(wish, "u") && isSaid(child(wish, "u"))) || undefined,
    struck: has("strike") || has("dstrike") || undefined,
    raised: raised === "superscript" || undefined,
    lowered: raised === "subscript" || undefined,
  };
  const { fields } = context;
  const write = (text) => addRun(context.runs, { text, ...look, link: context.link ?? fields.at(-1)?.link });
  for (const part of children(node)) {
    // A link can also be an order to the program, with its words behind it.
    if (part.name === "fldChar") {
      const step = attribute(part.attributes, "fldCharType");
      if (step === "begin") fields.push({ order: "", link: undefined });
      else if (step === "end") fields.pop();
      else if (fields.length) fields.at(-1).link = /^\s*HYPERLINK\s+"([^"]+)"/.exec(fields.at(-1).order)?.[1];
    } else if (part.name === "instrText") {
      if (fields.length) fields.at(-1).order += wordsOf(part);
    } else if (part.name === "t") write(wordsOf(part));
    else if (part.name === "tab") write("\t");
    else if (part.name === "br" || part.name === "cr") write("\n");
    else if (part.name === "noBreakHyphen") write("\u2011");
    else if (part.name === "footnoteReference" || part.name === "endnoteReference") {
      const note = context.notes.refer(part.name === "endnoteReference" ? "end" : "foot",
        attribute(part.attributes, "id"));
      if (note) addRun(context.runs, { text: String(note), raised: true });
    } else if (["drawing", "pict", "object", "AlternateContent"].includes(part.name)) {
      drawing(part, context);
    }
  }
}

// A picture, or a box with words of its own, that stands in a line.
function drawing(node, context) {
  // The same thing is written twice, for newer and for older programs.
  const inside = node.name === "AlternateContent"
    ? child(node, "Choice") || child(node, "Fallback") : node;
  if (!inside) return;
  for (const part of nearest(inside, "blip", "imagedata", "txbxContent", "AlternateContent")) {
    if (part.name === "txbxContent") context.boxes.push(part);
    else if (part.name === "AlternateContent") drawing(part, context);
    else {
      const link = context.links.get(attribute(part.attributes, "embed") ?? attribute(part.attributes, "id"));
      if (!link || link.outside) continue;
      const about = [...nearest(inside, "docPr")][0];
      context.after.push({ is: "picture", part: link.target, alt: attribute(about?.attributes || {}, "descr") || "" });
    }
  }
}

function wordRuns(node, styles, context) {
  for (const part of children(node)) {
    if (part.name === "r") wordRun(part, styles, context);
    else if (part.name === "hyperlink") {
      const link = context.links.get(attribute(part.attributes, "id"));
      wordRuns(part, styles, { ...context, link: link?.outside ? link.target : undefined });
    } else if (["ins", "smartTag", "sdt", "sdtContent", "fldSimple", "moveTo", "dir", "bdo"].includes(part.name)) {
      wordRuns(part, styles, context);
    } else if (part.name === "oMath" || part.name === "oMathPara") {
      const words = [...within(part, "t")].map(wordsOf).join("");
      addRun(context.runs, { text: words, slanted: true });
    }
  }
}

function wordBlocks(node, into, know) {
  for (const part of children(node)) {
    if (part.name === "p") {
      const wish = child(part, "pPr");
      const style = value(child(wish, "pStyle"));
      const context = { links: know.links, notes: know.notes, fields: know.fields, runs: [], after: [], boxes: [], link: undefined };
      wordRuns(part, know.styles, context);
      const own = child(wish, "outlineLvl");
      const level = own && Number(value(own)) < 6 ? Number(value(own)) + 1 : know.styles.level(style);
      const list = child(wish, "numPr") || know.styles.list(style);
      const id = value(child(list, "numId"));
      const deep = Number(value(child(list, "ilvl")) || 0);
      const mark = id && id !== "0" && context.runs.length ? know.lists(id, deep) : "";
      const side = value(child(wish, "jc"));
      if (level && context.runs.length) {
        if (mark) context.runs.unshift({ text: `${mark} ` });
        into.add({ is: "heading", level, runs: context.runs });
      } else if (context.runs.length) {
        into.add({
          is: "words",
          runs: context.runs,
          side: side === "center" ? "middle" : side === "right" || side === "end" ? "end" : undefined,
          mark: mark || undefined,
          indent: mark ? Math.min(deep, 8) : undefined,
        });
      }
      for (const picture of context.after) into.add(picture);
      for (const box of context.boxes) wordBlocks(box, into, know);
    } else if (part.name === "tbl") {
      const rows = [];
      for (const row of children(part, "tr")) {
        const cells = [];
        for (const cell of children(row, "tc")) {
          const wish = child(cell, "tcPr");
          const inside = know.collector.list();
          wordBlocks(cell, inside, know);
          const goesOn = child(wish, "vMerge");
          cells.push({
            blocks: goesOn && value(goesOn) !== "restart" ? [] : inside.blocks,
            across: Math.min(Math.max(Number(value(child(wish, "gridSpan")) || 1), 1), 100),
          });
        }
        if (cells.length) rows.push(cells);
      }
      if (rows.length) into.add({ is: "table", rows });
    } else if (part.name === "sdt") {
      wordBlocks(child(part, "sdtContent"), into, know);
    } else if (["ins", "moveTo", "customXml"].includes(part.name)) {
      wordBlocks(part, into, know);
    }
  }
}

async function readWord(file) {
  const top = await file.links("");
  const first = [...top.values()].find((one) => one.type === "officeDocument");
  const at = first ? first.target : "word/document.xml";
  const body = child(child(await file.xml(at), "document"), "body");
  if (!body) throw new DamagedFile();
  const links = await file.links(at);
  const gather = collector();
  const asked = [];
  const know = {
    links,
    styles: await wordStyles(file, links),
    lists: await wordLists(file, links),
    collector: gather,
    fields: [],
    notes: {
      refer(where, id) {
        asked.push({ where, id });
        return asked.length;
      },
    },
  };
  const page = gather.list();
  wordBlocks(body, page, know);
  // The notes at the foot of a page stand together at the end.
  if (asked.length) {
    page.add({ is: "rule" });
    const parts = new Map();
    for (const [where, kind] of [["foot", "footnotes"], ["end", "endnotes"]]) {
      const link = [...links.values()].find((one) => one.type === kind);
      const notes = link && asked.some((one) => one.where === where) ? await file.xml(link.target) : null;
      const noteLinks = notes ? await file.links(link.target) : new Map();
      for (const note of children(child(notes, kind))) {
        parts.set(`${where}:${attribute(note.attributes, "id")}`, { note, links: noteLinks });
      }
    }
    for (const [index, one] of asked.slice().entries()) {
      const found = parts.get(`${one.where}:${one.id}`);
      if (!found) continue;
      const inside = gather.list();
      wordBlocks(found.note, inside, { ...know, links: found.links, fields: [], notes: { refer: () => 0 } });
      inside.blocks.forEach((block, line) => page.add(line === 0 && block.is === "words"
        ? { ...block, mark: String(index + 1), indent: 0 } : block));
    }
  }
  return { blocks: page.blocks, cut: gather.state.cut };
}

// ---------------------------------------------------------------------------
// The open format
// ---------------------------------------------------------------------------

/** What a named style of an open file does to words. */
export function openStyles(...tops) {
  const known = new Map();
  for (const top of tops) {
    for (const style of top ? within(top, "style") : []) {
      const text = child(style, "text-properties")?.attributes || {};
      const paragraph = child(style, "paragraph-properties")?.attributes || {};
      const line = attribute(text, "text-underline-style");
      const through = attribute(text, "text-line-through-style");
      const place = attribute(text, "text-position") || "";
      const side = attribute(paragraph, "text-align");
      known.set(attribute(style.attributes, "name"), {
        from: attribute(style.attributes, "parent-style-name"),
        look: {
          bold: /^(?:bold|[6-9]00)$/.test(attribute(text, "font-weight") || "") || undefined,
          slanted: /^(?:italic|oblique)$/.test(attribute(text, "font-style") || "") || undefined,
          underlined: (line && line !== "none") || undefined,
          struck: (through && through !== "none") || undefined,
          raised: /^(?:super|[1-9])/.test(place) || undefined,
          lowered: /^(?:sub|-)/.test(place) || undefined,
        },
        side: side === "center" ? "middle" : side === "end" || side === "right" ? "end" : undefined,
      });
    }
  }
  return {
    look: (name) => known.get(name)?.look || {},
    side: (name) => known.get(name)?.side,
  };
}

function openRuns(node, context, look) {
  for (const part of node.children) {
    if (typeof part === "string") {
      // A line break in the file is a space; the file writes real ones as tags.
      addRun(context.runs, { text: part.replace(/[ \t\r\n]+/g, " "), ...look });
      continue;
    }
    if (part.name === "span") {
      const own = context.styles.look(attribute(part.attributes, "style-name"));
      const next = { ...look };
      for (const key of Object.keys(own)) if (own[key]) next[key] = own[key];
      openRuns(part, context, next);
    } else if (part.name === "a") {
      const link = attribute(part.attributes, "href") || "";
      openRuns(part, context, { ...look, link: /^https?:/i.test(link) ? link : undefined });
    } else if (part.name === "s") {
      const count = Math.min(Math.max(Number(attribute(part.attributes, "c") || 1), 0), 200);
      addRun(context.runs, { text: " ".repeat(count), ...look });
    } else if (part.name === "tab") addRun(context.runs, { text: "\t", ...look });
    else if (part.name === "line-break") addRun(context.runs, { text: "\n", ...look });
    else if (part.name === "note") {
      context.notes.push(child(part, "note-body"));
      addRun(context.runs, { text: String(context.notes.length), raised: true });
    } else if (part.name === "frame" || part.name === "g") openFrame(part, context);
    else if (!["annotation", "annotation-end", "bookmark", "tracked-changes"].includes(part.name)) {
      openRuns(part, context, look);
    }
  }
}

// A frame holds one thing: a picture, a table, or a box with words of its own.
// The same thing in other kinds may stand behind it, for other programs.
export function openFrame(node, context) {
  let known = false;
  for (const part of nearest(node, "image", "table", "text-box", "frame", "g", "custom-shape", "rect", "ellipse")) {
    if (part.name === "frame" || part.name === "g") openFrame(part, context);
    else if (part.name === "table") {
      context.boxes.push({ children: [part] });
      known = true;
    } else if (part.name !== "image") context.boxes.push(part);
    else if (!known) {
      const address = attribute(part.attributes, "href");
      if (!address || /^[a-z]+:/i.test(address)) continue;
      const about = child(node, "title") || child(node, "desc");
      context.after.push({ is: "picture", part: address.replace(/^\.\//, ""), alt: about ? wordsOf(about) : "" });
      known = true;
    }
  }
}

export function openBlocks(node, into, know, depth = -1) {
  for (const part of children(node)) {
    if (part.name === "p" || part.name === "h") {
      const context = { runs: [], after: [], boxes: [], notes: know.notes, styles: know.styles };
      const style = attribute(part.attributes, "style-name");
      const own = part.name === "p" ? know.styles.look(style) : {};
      const look = {};
      for (const key of Object.keys(own)) if (own[key]) look[key] = own[key];
      openRuns(part, context, look);
      const first = context.runs[0];
      if (first && !first.text.trim() && context.runs.length === 1) context.runs.length = 0;
      if (context.runs.length) {
        const level = Number(attribute(part.attributes, "outline-level") || 1);
        const mark = know.mark || "";
        know.mark = "";
        into.add(part.name === "h"
          ? { is: "heading", level: Math.min(Math.max(level, 1), 6), runs: context.runs }
          : {
            is: "words",
            runs: context.runs,
            side: know.styles.side(style),
            mark: mark || undefined,
            indent: depth >= 0 ? Math.min(depth, 8) : undefined,
          });
      }
      for (const picture of context.after) into.add(picture);
      for (const box of context.boxes) openBlocks(box, into, know);
    } else if (part.name === "list") {
      const counted = know.counted(attribute(part.attributes, "style-name"), depth + 1);
      let count = 0;
      for (const item of children(part)) {
        if (item.name === "list-item") count += 1;
        else if (item.name !== "list-header") continue;
        know.mark = item.name === "list-item" ? (counted ? `${count}.` : "•") : "";
        openBlocks(item, into, know, depth + 1);
      }
      know.mark = "";
    } else if (part.name === "table") {
      const rows = [];
      const { state } = know.collector;
      for (const row of tableRows(part)) {
        const cells = [];
        for (const cell of children(row, "table-cell")) {
          const inside = know.collector.list();
          const before = state.count;
          openBlocks(cell, inside, know);
          const worth = state.count - before + 1;
          const again = Math.min(Number(attribute(cell.attributes, "number-columns-repeated") || 1), 100);
          const across = Math.min(Math.max(Number(attribute(cell.attributes, "number-columns-spanned") || 1), 1), 100);
          cells.push({ blocks: inside.blocks, across });
          // A cell that stands there again counts again, with all it holds.
          for (let at = 1; at < again && !state.cut; at += 1) {
            if (state.count + worth > MAX_BLOCKS) state.cut = true;
            else {
              state.count += worth;
              cells.push({ blocks: inside.blocks, across });
            }
          }
        }
        if (cells.length) rows.push(cells);
      }
      if (rows.length) into.add({ is: "table", rows });
    } else if (part.name === "frame" || part.name === "g") {
      const context = { after: [], boxes: [] };
      openFrame(part, context);
      for (const picture of context.after) into.add(picture);
      for (const box of context.boxes) openBlocks(box, into, know);
    } else if (["section", "index-body", "table-of-content", "text-box", "soft-page-break",
      "alphabetical-index", "illustration-index", "table-index", "bibliography", "user-index",
      "object-index", "index-title"].includes(part.name)) {
      openBlocks(part, into, know, depth);
    }
  }
}

/** Whether the lists of a style count, and what else reading an open file needs. */
export function openKnowledge(content, styles) {
  const numbered = new Map();
  for (const top of [styles, content]) {
    for (const list of top ? within(top, "list-style") : []) {
      const levels = new Set(children(list, "list-level-style-number")
        .filter((one) => attribute(one.attributes, "num-format"))
        .map((one) => Number(attribute(one.attributes, "level")) - 1));
      numbered.set(attribute(list.attributes, "name"), levels);
    }
  }
  const above = [];
  return {
    styles: openStyles(styles, content),
    collector: collector(),
    notes: [],
    mark: "",
    // A list inside a list keeps the style of the outer one unless it has its own.
    counted(name, depth) {
      above.length = depth;
      above[depth] = name || above[depth - 1];
      return numbered.get(above[depth])?.has(depth) || false;
    },
  };
}

async function readOpen(file) {
  const content = await file.xml("content.xml");
  const body = child(child(child(content, "document-content"), "body"), "text");
  if (!body) throw new DamagedFile();
  const know = openKnowledge(content, await file.xml("styles.xml"));
  const page = know.collector.list();
  openBlocks(body, page, know);
  const notes = know.notes.slice();
  if (notes.length) {
    page.add({ is: "rule" });
    notes.forEach((note, index) => {
      const inside = know.collector.list();
      if (note) openBlocks(note, inside, { ...know, notes: [] });
      inside.blocks.forEach((block, line) => page.add(line === 0 && block.is === "words"
        ? { ...block, mark: String(index + 1), indent: 0 } : block));
    });
  }
  return { blocks: page.blocks, cut: know.collector.state.cut };
}

/** `{blocks, cut, picture(part)}` */
export async function readDocument(bytes) {
  const file = openPackage(bytes);
  const found = file.has("content.xml") ? await readOpen(file) : await readWord(file);
  return { ...found, picture: file.picture };
}
