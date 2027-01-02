// Reads presentations: PowerPoint's .pptx and the open .odp. Each slide comes
// out as the blocks of `documents.js`, in the order in which a person reads
// them: from the top, and from the left.

import { collector, openBlocks, openKnowledge } from "./documents.js";
import { MAX_SLIDES } from "./limits.js";
import { openPackage } from "./package.js";
import { attribute, child, children, DamagedFile, within, wordsOf } from "./xml.js";

function runsOf(paragraph, links) {
  const runs = [];
  for (const part of children(paragraph)) {
    if (part.name === "r" || part.name === "fld") {
      const wish = child(part, "rPr");
      const on = (name) => ["1", "true"].includes(attribute(wish?.attributes || {}, name)) || undefined;
      const link = links.get(attribute(child(wish, "hlinkClick")?.attributes || {}, "id"));
      const text = wordsOf(child(part, "t"));
      const line = attribute(wish?.attributes || {}, "u");
      if (text) {
        runs.push({
          text,
          bold: on("b"),
          slanted: on("i"),
          underlined: (line && line !== "none") || undefined,
          link: link?.outside ? link.target : undefined,
        });
      }
    } else if (part.name === "br") runs.push({ text: "\n" });
  }
  return runs;
}

function wordsIn(body, links, into) {
  for (const paragraph of children(body, "p")) {
    const runs = runsOf(paragraph, links);
    if (!runs.some((run) => run.text.trim())) continue;
    const wish = child(paragraph, "pPr");
    const depth = Number(attribute(wish?.attributes || {}, "lvl") || 0);
    const side = attribute(wish?.attributes || {}, "algn");
    const mark = child(wish, "buAutoNum") ? "–" : child(wish, "buChar") || depth ? "•" : undefined;
    into.add({
      is: "words",
      runs,
      side: side === "ctr" ? "middle" : side === "r" ? "end" : undefined,
      mark,
      indent: mark ? Math.min(depth, 8) : undefined,
    });
  }
}

function placeOf(node) {
  const place = [...within(node, "off")][0]?.attributes || {};
  return { x: Number(attribute(place, "x") || 0), y: Number(attribute(place, "y") || 0) };
}

function shapes(node, found) {
  for (const part of children(node)) {
    if (part.name === "grpSp") shapes(part, found);
    else if (part.name === "AlternateContent") shapes(child(part, "Choice") || child(part, "Fallback"), found);
    else if (["sp", "pic", "graphicFrame"].includes(part.name)) {
      const about = [...within(part, "ph")][0];
      const type = attribute(about?.attributes || {}, "type") || "";
      // The date, the number and the line at the foot say nothing here.
      if (["dt", "ftr", "sldNum"].includes(type)) continue;
      found.push({ part, isTitle: type === "title" || type === "ctrTitle", ...placeOf(part) });
    }
  }
}

function slideBlocks(slide, links, gather) {
  const into = gather.list();
  const found = [];
  shapes(child(child(slide, "cSld"), "spTree"), found);
  // Things that begin at nearly the same height are read from the left.
  const line = 300_000;
  found.sort((one, two) => Number(two.isTitle) - Number(one.isTitle)
    || Math.round(one.y / line) - Math.round(two.y / line) || one.x - two.x);
  for (const { part, isTitle } of found) {
    if (part.name === "sp") {
      const body = child(part, "txBody");
      if (isTitle) {
        const runs = children(body, "p").flatMap((paragraph, at) => (at
          ? [{ text: " " }, ...runsOf(paragraph, links)] : runsOf(paragraph, links)));
        if (runs.some((run) => run.text.trim())) into.add({ is: "heading", level: 2, runs });
      } else wordsIn(body, links, into);
    } else if (part.name === "pic") {
      const blip = [...within(part, "blip")][0];
      const link = links.get(attribute(blip?.attributes || {}, "embed"));
      const about = [...within(part, "cNvPr")][0];
      if (link && !link.outside) {
        into.add({ is: "picture", part: link.target, alt: attribute(about?.attributes || {}, "descr") || "" });
      }
    } else {
      for (const table of within(part, "tbl")) {
        const rows = children(table, "tr").map((row) => children(row, "tc")
          .filter((cell) => !["1", "true"].includes(attribute(cell.attributes, "hMerge")))
          .map((cell) => {
            const inside = gather.list();
            wordsIn(child(cell, "txBody"), links, inside);
            return {
              blocks: inside.blocks,
              across: Math.min(Math.max(Number(attribute(cell.attributes, "gridSpan") || 1), 1), 100),
            };
          }));
        if (rows.some((row) => row.length)) into.add({ is: "table", rows });
      }
    }
  }
  return into.blocks;
}

async function readPowerPoint(file) {
  const top = await file.links("");
  const first = [...top.values()].find((one) => one.type === "officeDocument");
  const at = first ? first.target : "ppt/presentation.xml";
  const main = child(await file.xml(at), "presentation");
  if (!main) throw new DamagedFile();
  const links = await file.links(at);
  const gather = collector();
  const listed = children(child(main, "sldIdLst"), "sldId");
  const slides = [];
  for (const one of listed.slice(0, MAX_SLIDES)) {
    // The slide's own number has the name `id` as well, without a prefix.
    const key = Object.keys(one.attributes).find((name) => name.endsWith(":id"));
    const link = links.get(one.attributes[key]);
    if (!link) continue;
    const slide = child(await file.xml(link.target), "sld");
    if (!slide) throw new DamagedFile();
    if (["0", "false"].includes(attribute(slide.attributes, "show"))) continue;
    slides.push(slideBlocks(slide, await file.links(link.target), gather));
  }
  return { slides, cut: gather.state.cut || listed.length > MAX_SLIDES };
}

async function readOpen(file) {
  const content = await file.xml("content.xml");
  const body = child(child(child(content, "document-content"), "body"), "presentation");
  if (!body) throw new DamagedFile();
  const know = openKnowledge(content, await file.xml("styles.xml"));
  const pages = children(body, "page");
  const slides = pages.slice(0, MAX_SLIDES).map((page) => {
    const into = know.collector.list();
    const frames = children(page).filter((one) => ["frame", "g", "custom-shape", "rect", "ellipse"].includes(one.name));
    const title = frames.find((one) => attribute(one.attributes, "class") === "title");
    for (const frame of title ? [title, ...frames.filter((one) => one !== title)] : frames) {
      const inside = know.collector.list();
      if (frame.name === "frame" || frame.name === "g") openBlocks({ children: [frame] }, inside, know);
      else openBlocks(frame, inside, know);
      inside.blocks.forEach((block) => into.add(frame === title && block.is === "words"
        ? { is: "heading", level: 2, runs: block.runs } : block));
    }
    return into.blocks;
  });
  return { slides, cut: know.collector.state.cut || pages.length > MAX_SLIDES };
}

/** `{slides: [blocks], cut, picture(part)}` */
export async function readSlides(bytes) {
  const file = openPackage(bytes);
  const found = file.has("content.xml") ? await readOpen(file) : await readPowerPoint(file);
  if (!found.slides.length) throw new DamagedFile();
  return { ...found, picture: file.picture };
}
