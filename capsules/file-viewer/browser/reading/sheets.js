// Reads spreadsheets: Excel's .xlsx and the open .ods. A cell comes out as the
// words that stood in it, a formula as its last result.

import { MAX_CELLS, MAX_COLUMNS, MAX_ROWS, MAX_SHEETS } from "./limits.js";
import { formatCode, writeCell } from "./numbers.js";
import { openPackage } from "./package.js";
import { attribute, child, children, DamagedFile, localName, tableRows, walk, wordsOf } from "./xml.js";

/** "AB12" is `{row: 11, column: 27}`. */
export function placeOf(name) {
  let column = 0;
  let at = 0;
  for (; at < name.length; at += 1) {
    const code = name.charCodeAt(at) & 0xdf;
    if (code < 65 || code > 90) break;
    column = column * 26 + (code - 64);
  }
  const row = Number(name.slice(at));
  return at > 0 && Number.isSafeInteger(row) && row > 0 ? { row: row - 1, column: column - 1 } : null;
}

/** 0 is "A", 27 is "AB". */
export function columnName(index) {
  let name = "";
  for (let left = index + 1; left > 0; left = Math.floor((left - 1) / 26)) {
    name = String.fromCharCode(65 + ((left - 1) % 26)) + name;
  }
  return name;
}

const isOn = (value) => value === "1" || value === "true";

async function sharedWords(book, links) {
  const link = [...links.values()].find((one) => one.type === "sharedStrings");
  const source = link && await book.text(link.target);
  const words = [];
  if (!source) return words;
  let current = "";
  let inside = 0;
  let writing = false;
  walk(source, {
    open(name) {
      const local = localName(name);
      if (local === "si") {
        current = "";
        inside += 1;
      } else if (local === "t") writing = true;
      // How a word is read aloud is no part of the word.
      return local !== "rPh";
    },
    text(part) { if (inside && writing) current += part; },
    close(name) {
      const local = localName(name);
      if (local === "t") writing = false;
      else if (local === "si") {
        inside -= 1;
        words.push(current);
      }
    },
  });
  return words;
}

async function formats(book, links) {
  const link = [...links.values()].find((one) => one.type === "styles");
  const top = link && await book.xml(link.target);
  const sheet = child(top, "styleSheet");
  const own = new Map(children(child(sheet, "numFmts"), "numFmt").map((one) => [
    Number(attribute(one.attributes, "numFmtId")), attribute(one.attributes, "formatCode") || "General",
  ]));
  const bold = children(child(sheet, "fonts"), "font").map((font) => {
    const said = child(font, "b");
    return said !== undefined && !["0", "false"].includes(attribute(said.attributes, "val"));
  });
  return children(child(sheet, "cellXfs"), "xf").map((one) => ({
    code: formatCode(Number(attribute(one.attributes, "numFmtId") || 0), own),
    isBold: bold[Number(attribute(one.attributes, "fontId") || 0)] || false,
  }));
}

function excelSheet(source, { shared, codes, since1904 }) {
  const rows = [];
  const numbers = [];
  const widths = [];
  const hiddenColumns = new Set();
  let hidden = false;
  let cut = false;
  let cells = 0;
  let row = null;
  let rowAt = -1;
  let expected = 0;
  let next = 0;
  let cell = null;
  let part = "";
  walk(source, {
    open(name, attributes) {
      const local = localName(name);
      if (local === "col") {
        const from = Number(attributes.min) - 1;
        const to = Math.min(Number(attributes.max), MAX_COLUMNS);
        for (let at = Math.max(from, 0); at < to; at += 1) {
          if (attributes.width) widths[at] = Number(attributes.width);
          if (isOn(attributes.hidden)) hiddenColumns.add(at);
        }
      } else if (local === "row") {
        rowAt = attributes.r ? Number(attributes.r) - 1 : rowAt + 1;
        next = 0;
        if (!Number.isSafeInteger(rowAt) || rowAt < 0) throw new DamagedFile();
        if (rowAt >= MAX_ROWS || rows.length >= MAX_ROWS || cells >= MAX_CELLS) {
          cut = true;
          return false;
        }
        // Rows that the file leaves out are empty rows. Hidden ones are not shown.
        for (; expected < rowAt; expected += 1) {
          rows.push([]);
          numbers.push(expected + 1);
        }
        expected = rowAt + 1;
        if (isOn(attributes.hidden)) {
          hidden = true;
          return false;
        }
        row = [];
      } else if (local === "c" && row) {
        const place = attributes.r ? placeOf(attributes.r) : null;
        const column = place ? place.column : next;
        next = column + 1;
        cell = { column, type: attributes.t || "n", style: Number(attributes.s || 0), value: "", text: "", formula: "" };
      } else if (cell) part = local;
      return local !== "rPh";
    },
    text(words) {
      if (!cell) return;
      if (part === "v") cell.value += words;
      else if (part === "t") cell.text += words;
      else if (part === "f") cell.formula += words;
    },
    close(name) {
      const local = localName(name);
      if (local === "c" && cell && row) {
        if (cell.column >= MAX_COLUMNS) cut = true;
        else {
          const [words, isNumber] = excelCell(cell, { shared, codes, since1904 });
          if (words) {
            const isBold = codes[cell.style]?.isBold;
            row[cell.column] = isNumber || isBold ? { words, isNumber, isBold } : words;
            cells += 1;
          }
        }
        cell = null;
      } else if (local === "row") {
        if (row) {
          rows.push(row);
          numbers.push(rowAt + 1);
        }
        row = null;
      } else part = "";
    },
  });
  return { rows, numbers, widths, hiddenColumns, hidden: hidden || hiddenColumns.size > 0, cut };
}

function excelCell(cell, { shared, codes, since1904 }) {
  if (cell.type === "s") return [shared[Number(cell.value)] ?? "", false];
  if (cell.type === "inlineStr") return [cell.text, false];
  if (cell.type === "str" || cell.type === "e") return [cell.value, false];
  if (cell.type === "b") return [cell.value === "1" ? "TRUE" : cell.value === "0" ? "FALSE" : "", false];
  if (cell.type === "d") return [cell.value, false];
  if (cell.value === "") return [cell.formula ? `=${cell.formula}` : "", false];
  const number = Number(cell.value);
  if (!Number.isFinite(number)) return [cell.value, false];
  return [writeCell(number, codes[cell.style]?.code, since1904), true];
}

async function readExcel(book) {
  const top = await book.links("");
  const first = [...top.values()].find((one) => one.type === "officeDocument");
  const at = first ? first.target : "xl/workbook.xml";
  const main = child(await book.xml(at), "workbook");
  if (!main) throw new DamagedFile();
  const links = await book.links(at);
  const listed = children(child(main, "sheets"), "sheet");
  const shown = listed.filter((one) => !["hidden", "veryHidden"].includes(attribute(one.attributes, "state")));
  const know = {
    shared: await sharedWords(book, links),
    codes: await formats(book, links),
    since1904: isOn(attribute(child(main, "workbookPr")?.attributes || {}, "date1904")),
  };
  return {
    hidden: shown.length < listed.length,
    sheets: shown.slice(0, MAX_SHEETS).map((one) => ({
      name: attribute(one.attributes, "name") || "",
      async read() {
        const link = links.get(attribute(one.attributes, "id"));
        // A sheet that holds one drawing has no cells.
        if (!link || link.type !== "worksheet") return emptySheet();
        const source = await book.text(link.target);
        if (source === null) throw new DamagedFile();
        return excelSheet(source, know);
      },
    })),
  };
}

function emptySheet() {
  return { rows: [], numbers: [], widths: [], hiddenColumns: new Set(), hidden: false, cut: false };
}

function openSheet(table) {
  const rows = [];
  const numbers = [];
  let cut = false;
  let cells = 0;
  let hidden = false;
  // Empty and hidden rows wait here until a row with words stands below them.
  let gaps = [];
  let waiting = 0;
  let empty = 0;
  let number = 0;
  const keep = (row) => {
    number += 1;
    rows.push(row);
    numbers.push(number);
  };
  for (const row of tableRows(table)) {
    const again = Number(attribute(row.attributes, "number-rows-repeated") || 1);
    const visibility = attribute(row.attributes, "visibility");
    if (visibility === "collapse" || visibility === "filter") {
      hidden = true;
      gaps.push({ empty: waiting, passed: again });
      waiting = 0;
      continue;
    }
    const found = [];
    let column = 0;
    for (const cell of children(row)) {
      if (cell.name !== "table-cell" && cell.name !== "covered-table-cell") continue;
      const times = Number(attribute(cell.attributes, "number-columns-repeated") || 1);
      const words = children(cell, "p").map(wordsOf).join("\n");
      const isNumber = ["float", "currency", "percentage", "date", "time"]
        .includes(attribute(cell.attributes, "value-type"));
      if (words) {
        for (let at = 0; at < times && column + at < MAX_COLUMNS; at += 1) {
          found[column + at] = isNumber ? { words, isNumber } : words;
          cells += 1;
        }
        if (column + times > MAX_COLUMNS) cut = true;
      }
      column += times;
    }
    // The empty rows behind the last one are written as one row, a million times.
    if (!found.length) {
      waiting += again;
      empty += again;
      continue;
    }
    if (!(rows.length + empty + again <= MAX_ROWS) || cells > MAX_CELLS) {
      cut = true;
      break;
    }
    for (const gap of [...gaps, { empty: waiting, passed: 0 }]) {
      for (let at = 0; at < gap.empty; at += 1) keep([]);
      number += gap.passed;
    }
    gaps = [];
    waiting = 0;
    empty = 0;
    for (let at = 0; at < again; at += 1) keep(found);
  }
  return { rows, numbers, widths: [], hiddenColumns: new Set(), hidden, cut };
}

async function readOpen(book) {
  const top = await book.xml("content.xml");
  const body = child(child(child(top, "document-content"), "body"), "spreadsheet");
  if (!body) throw new DamagedFile();
  return {
    hidden: false,
    sheets: children(body, "table").slice(0, MAX_SHEETS).map((table) => ({
      name: attribute(table.attributes, "name") || "",
      read: async () => openSheet(table),
    })),
  };
}

/**
 * `{sheets: [{name, read()}], hidden}`; `read` gives
 * `{rows, numbers, widths, hiddenColumns, hidden, cut}`.
 */
export async function readSheets(bytes) {
  const book = openPackage(bytes);
  const found = book.has("content.xml") ? await readOpen(book) : await readExcel(book);
  if (!found.sheets.length) throw new DamagedFile();
  return found;
}
