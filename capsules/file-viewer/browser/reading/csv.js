// Reads a table that is written as text: a comma, a semicolon, a tab or an
// upright bar between the cells, and quotes around a cell that holds one.

import { MAX_CELLS, MAX_COLUMNS, MAX_ROWS } from "./limits.js";

const SIGNS = [",", ";", "\t", "|"];
// Some programs name the sign in a first line of its own.
const SAID = /^\ufeff?sep=(.)\r?\n/i;

// The sign that cuts the first lines most evenly. Signs inside quotes do not
// count, so "Rent, May" is one cell.
export function signBetweenCells(text, extension = "") {
  if (extension === "tsv") return "\t";
  const said = SAID.exec(text);
  if (said) return said[1];
  const lines = [];
  let counts = [0, 0, 0, 0];
  let quoted = false;
  let empty = true;
  const end = Math.min(text.length, 64 * 1024);
  for (let at = 0; at <= end && lines.length < 20; at += 1) {
    const sign = text[at];
    if (at === end || (sign === "\n" && !quoted)) {
      if (!empty) lines.push(counts);
      counts = [0, 0, 0, 0];
      empty = true;
      continue;
    }
    empty = false;
    if (sign === "\"") quoted = !quoted;
    else if (!quoted && SIGNS.includes(sign)) counts[SIGNS.indexOf(sign)] += 1;
  }
  let best = ",";
  let most = 0;
  SIGNS.forEach((sign, index) => {
    const first = lines[0]?.[index] || 0;
    if (!first) return;
    const same = lines.filter((line) => line[index] === first).length / lines.length;
    const worth = same * 1000 + Math.min(first, 100);
    if (worth > most) {
      most = worth;
      best = sign;
    }
  });
  return best;
}

/** `{rows, cut}`: every cell is text, exactly as it stands in the file. */
export function readCsv(text, extension = "") {
  const sign = signBetweenCells(text, extension);
  const said = extension === "tsv" ? null : SAID.exec(text);
  let at = said ? said[0].length : text.charCodeAt(0) === 0xfeff ? 1 : 0;
  const rows = [];
  let row = [];
  let cells = 0;
  let cut = false;
  const length = text.length;
  const keep = (cell) => {
    if (row.length < MAX_COLUMNS) {
      row.push(cell);
      cells += 1;
    } else cut = true;
  };
  while (at < length) {
    if (rows.length >= MAX_ROWS || cells >= MAX_CELLS) {
      cut = true;
      break;
    }
    let cell = "";
    if (text[at] === "\"") {
      at += 1;
      for (;;) {
        const quote = text.indexOf("\"", at);
        if (quote < 0) {
          cell += text.slice(at);
          at = length;
          break;
        }
        cell += text.slice(at, quote);
        at = quote + 1;
        if (text[at] !== "\"") break;
        cell += "\"";
        at += 1;
      }
    }
    let end = at;
    while (end < length && text[end] !== sign && text[end] !== "\n" && text[end] !== "\r") end += 1;
    cell += text.slice(at, end);
    keep(cell);
    at = end;
    if (text[at] === sign && at < length) {
      at += 1;
      // A sign at the very end has one more, empty, cell behind it.
      if (at < length && text[at] !== "\n" && text[at] !== "\r") continue;
      keep("");
    }
    if (text[at] === "\r") at += 1;
    if (text[at] === "\n") at += 1;
    rows.push(row);
    row = [];
  }
  if (row.length) rows.push(row);
  while (rows.length && rows[rows.length - 1].every((cell) => cell === "")) rows.pop();
  return { rows, cut };
}
