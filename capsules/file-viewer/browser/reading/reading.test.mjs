// The readers for tables, documents and slides, on files with known contents.
// Two of the files were written by a real program (`textutil` of macOS); the
// others are put together here, as office programs put them together.

import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import { buildStoredZip, buildZip, DEFLATE, deflateRaw, fixtureCrc32, text } from "../../../elacity-reader/browser/zip-fixture.test-helper.mjs";
import { readCsv, signBetweenCells } from "./csv.js";
import { readDocument, writeCount } from "./documents.js";
import { decodeText, looksLikeText } from "./letters.js";
import { MAX_BLOCKS, MAX_COLUMNS, MAX_ROWS } from "./limits.js";
import { isDateCode, plainNumber, writeCell } from "./numbers.js";
import { LockedFile, openPackage, resolvePart } from "./package.js";
import { columnName, placeOf, readSheets } from "./sheets.js";
import { readSlides } from "./slides.js";
import { DamagedFile, decodeEntities, MAX_DEPTH, tree, walk, wordsOf } from "./xml.js";

const pack = buildStoredZip;
const fixture = async (name) => new Uint8Array(await readFile(new URL(`../../../../scripts/fixtures/file-viewer/${name}`, import.meta.url)));
const RELATIONS = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const relations = (list) => `<Relationships xmlns="r">${list.map(([id, type, target, outside]) =>
  `<Relationship Id="${id}" Type="${RELATIONS}/${type}" Target="${target}"${outside ? " TargetMode=\"External\"" : ""}/>`).join("")}</Relationships>`;
const words = (block) => block.runs.map((run) => run.text).join("");
const wordsOfCells = (rows) => rows.map((row) => Array.from(row, (cell) => (cell === undefined ? "" : cell.words ?? cell)));

// ---------------------------------------------------------------------------
// XML
// ---------------------------------------------------------------------------

test("XML comes out as names, attributes and words", () => {
  const top = tree("<?xml version=\"1.0\"?><!-- a --><a:b c='1 &amp; 2' d=\"x > y\"><e/>t&#233;t&#x1F600;<![CDATA[<raw>]]></a:b>");
  const node = top.children[0];
  assert.equal(node.name, "b");
  assert.deepEqual(node.attributes, { c: "1 & 2", d: "x > y" });
  assert.equal(wordsOf(node), "tét😀<raw>");
  assert.equal(decodeEntities("&unknown; &constructor; &#0; &#xD800;"), "&unknown; &constructor;  ");
});

test("XML that defines names, is cut off or closes wrongly is refused", () => {
  for (const source of [
    "<!DOCTYPE a [<!ENTITY b \"bbbb\">]><a>&b;</a>",
    "<a><b></a></b>", "<a>", "<a", "<a><!-- never closed", "<a x=\"1></a>",
    `${"<a>".repeat(MAX_DEPTH + 1)}${"</a>".repeat(MAX_DEPTH + 1)}`,
  ]) assert.throws(() => tree(source), DamagedFile, source.slice(0, 40));
});

test("a word without a value is no attribute, however long it is", () => {
  const node = tree(`<a b ${"x".repeat(1_000_000)} c = "1" d=e f='2'/>`).children[0];
  assert.deepEqual(node.attributes, { c: "1", f: "2" });
});

test("a part that nobody wants is passed over, and the rest is read", () => {
  const seen = [];
  walk("<a><skip>no<b>no</b><c/></skip><b>yes</b></a>", {
    open(name) { seen.push(`<${name}`); return name !== "skip"; },
    close(name) { seen.push(`>${name}`); },
    text(part) { seen.push(part); },
  });
  assert.deepEqual(seen, ["<a", "<skip", ">skip", "<b", "yes", ">b", ">a"]);
});

// ---------------------------------------------------------------------------
// Tables as text
// ---------------------------------------------------------------------------

test("a table as text keeps every cell as it stands", () => {
  assert.deepEqual(readCsv("a,b\r\n\"x, \"\"y\"\"\",\"two\nlines\"\r\n,\r\n007,1e5\n").rows,
    [["a", "b"], ["x, \"y\"", "two\nlines"], ["", ""], ["007", "1e5"]]);
  assert.deepEqual(readCsv("﻿Monat;Miete\nMärz;1.200,00\n").rows, [["Monat", "Miete"], ["März", "1.200,00"]]);
  assert.deepEqual(readCsv("sep=;\r\na,b;c\n").rows, [["a,b", "c"]]);
  assert.deepEqual(readCsv("a\tb,c\n", "tsv").rows, [["a", "b,c"]]);
  assert.deepEqual(readCsv("a,b,\n1,2,\n\n\n").rows, [["a", "b", ""], ["1", "2", ""]]);
  assert.deepEqual(readCsv("").rows, []);
  assert.deepEqual(readCsv("\"open").rows, [["open"]]);
});

test("the sign between the cells is the one that cuts all lines alike", () => {
  assert.equal(signBetweenCells("Name;Price\nTea, green;2,50\nBread;3,10\n"), ";");
  assert.equal(signBetweenCells("a|b|c\n1|2|3\n"), "|");
  assert.equal(signBetweenCells("\"a;b\",c\n\"d;e\",f\n"), ",");
  assert.equal(signBetweenCells("just words\n"), ",");
});

test("a table with too many columns says that it was cut", () => {
  const found = readCsv(`${"x,".repeat(MAX_COLUMNS + 4)}x\n1\n`);
  assert.equal(found.rows[0].length, MAX_COLUMNS);
  assert.equal(found.rows[1][0], "1");
  assert.equal(found.cut, true);
});

test("letters are read as the file wrote them", () => {
  assert.equal(decodeText(text("Käse €")), "Käse €");
  assert.equal(decodeText(new Uint8Array([0x4b, 0xe4, 0x73, 0x65, 0x20, 0x80])), "Käse €");
  assert.equal(decodeText(new Uint8Array([0xff, 0xfe, 0x4b, 0, 0xe4, 0])), "Kä");
  assert.equal(looksLikeText("one\ttwo\r\n"), true);
  assert.equal(looksLikeText("\u0000\u0001\u0002PK\u0003\u0004"), false);
});

// ---------------------------------------------------------------------------
// Numbers
// ---------------------------------------------------------------------------

test("numbers are written the way their cells ask", () => {
  for (const [value, code, expected] of [
    [1234.5, "#,##0.00", "1,234.50"], [1234.5, "0", "1235"], [0.075, "0.0%", "7.5%"],
    [-1234.5, "#,##0.00", "-1,234.50"], [-12, "#,##0;(#,##0)", "(12)"], [0, "0;-0;\"none\"", "none"],
    [1200, "#,##0.00\\ [$€-407]", "1,200.00 €"], [5, "\"No. \"000", "No. 005"], [0.5, "#.##", ".5"],
    [1234567, "#,##0,", "1,235"], [12345, "0.00E+00", "1.23E+04"], [7, "General", "7"], [7, "@", "7"],
    [46380, "yyyy-mm-dd", "2026-12-24"], [46380, "dd.mm.yyyy", "24.12.2026"], [46380, "[$-409]d-mmm-yy", "24-Dec-26"],
    [46380, "dddd, mmmm d, yyyy", "Thursday, December 24, 2026"], [46380.5625, "h:mm AM/PM", "1:30 PM"],
    [46380.5625, "dd/mm/yyyy hh:mm", "24/12/2026 13:30"], [1.3020833333, "[h]:mm", "31:15"],
    [0.0007638889, "mm:ss", "01:06"], [1, "yyyy-mm-dd", "1900-01-01"], [61, "yyyy-mm-dd", "1900-03-01"],
    [1.75, "# ?/?", "1.75"], [Number.NaN, "0", ""],
  ]) assert.equal(writeCell(value, code), expected, `${value} as ${code}`);
  assert.equal(writeCell(44918, "yyyy-mm-dd", true), "2026-12-24");
  assert.equal(plainNumber(0.1 + 0.2), "0.3");
  assert.equal(plainNumber(1e21), "1E+21");
  assert.equal(isDateCode("#,##0.00 \"days\""), false);
  assert.equal(isDateCode("d.m.yy"), true);
});

// ---------------------------------------------------------------------------
// Spreadsheets
// ---------------------------------------------------------------------------

const BOOK = {
  "_rels/.rels": relations([["rId1", "officeDocument", "xl/workbook.xml"]]),
  "xl/workbook.xml": "<workbook xmlns:r=\"r\"><sheets><sheet name=\"Budget &amp; rent\" sheetId=\"1\" r:id=\"rId1\"/>"
    + "<sheet name=\"Secret\" sheetId=\"2\" state=\"hidden\" r:id=\"rId2\"/><sheet name=\"Empty\" sheetId=\"3\" r:id=\"rId3\"/></sheets></workbook>",
  "xl/_rels/workbook.xml.rels": relations([["rId1", "worksheet", "worksheets/sheet1.xml"], ["rId2", "worksheet", "worksheets/sheet2.xml"],
    ["rId3", "worksheet", "/xl/worksheets/sheet3.xml"], ["rId8", "sharedStrings", "sharedStrings.xml"], ["rId9", "styles", "styles.xml"]]),
  "xl/sharedStrings.xml": "<sst><si><t>Month</t></si><si><r><t>Re</t></r><r><rPr/><t xml:space=\"preserve\">nt </t></r><rPh sb=\"0\" eb=\"1\"><t>no</t></rPh></si></sst>",
  "xl/styles.xml": "<styleSheet><numFmts><numFmt numFmtId=\"170\" formatCode=\"#,##0.00\\ &quot;€&quot;\"/></numFmts>"
    + "<cellXfs><xf numFmtId=\"0\"/><xf numFmtId=\"14\"/><xf numFmtId=\"170\"/></cellXfs></styleSheet>",
  "xl/worksheets/sheet1.xml": "<worksheet><cols><col min=\"1\" max=\"1\" width=\"20\"/><col min=\"3\" max=\"3\" hidden=\"1\"/></cols><sheetData>"
    + "<row r=\"1\"><c r=\"A1\" t=\"s\"><v>0</v></c><c r=\"B1\" t=\"s\"><v>1</v></c></row>"
    + "<row r=\"2\" hidden=\"1\"><c r=\"A2\"><v>99</v></c></row>"
    + "<row r=\"4\"><c r=\"A4\" s=\"1\"><v>46380</v></c><c r=\"B4\" s=\"2\"><f>600*2</f><v>1200</v></c><c r=\"D4\" t=\"b\"><v>1</v></c>"
    + "<c r=\"E4\" t=\"inlineStr\"><is><t>in line</t></is></c><c r=\"F4\" t=\"e\"><v>#DIV/0!</v></c><c r=\"G4\"><f>A1+1</f></c></row></sheetData></worksheet>",
  "xl/worksheets/sheet2.xml": "<worksheet><sheetData/></worksheet>",
  "xl/worksheets/sheet3.xml": "<worksheet><sheetData/></worksheet>",
};

test("a spreadsheet shows its words, results and dates", async () => {
  const book = await readSheets(pack(BOOK));
  assert.deepEqual(book.sheets.map((sheet) => sheet.name), ["Budget & rent", "Empty"]);
  assert.equal(book.hidden, true, "a hidden sheet is said");
  const sheet = await book.sheets[0].read();
  assert.deepEqual(wordsOfCells(sheet.rows), [
    ["Month", "Rent "], [], ["2026-12-24", "1,200.00 €", "", "TRUE", "in line", "#DIV/0!", "=A1+1"]]);
  assert.deepEqual(sheet.numbers, [1, 3, 4], "the hidden row 2 keeps its number for itself");
  assert.equal(sheet.rows[2][1].isNumber, true);
  assert.deepEqual([sheet.hidden, [...sheet.hiddenColumns], sheet.widths[0]], [true, [2], 20]);
  assert.deepEqual((await book.sheets[1].read()).rows, []);
});

test("an open spreadsheet shows the same", async () => {
  const cell = (words, type = "string", more = "") => `<table:table-cell office:value-type="${type}"${more}><text:p>${words}</text:p></table:table-cell>`;
  const book = await readSheets(pack({
    mimetype: "application/vnd.oasis.opendocument.spreadsheet",
    "content.xml": "<office:document-content><office:body><office:spreadsheet><table:table table:name=\"Käse\">"
      + `<table:table-row>${cell("Month")}${cell("Rent")}</table:table-row>`
      + `<table:table-row table:number-rows-repeated="2"><table:table-cell table:number-columns-repeated="1024"/></table:table-row>`
      + `<table:table-row table:visibility="collapse">${cell("hidden")}</table:table-row>`
      + `<table:table-row>${cell("March")}${cell("1.200,00 €", "currency", " table:number-columns-repeated=\"2\"")}</table:table-row>`
      + "<table:table-row table:number-rows-repeated=\"1048570\"><table:table-cell table:number-columns-repeated=\"1024\"/></table:table-row>"
      + "</table:table></office:spreadsheet></office:body></office:document-content>",
  }));
  const sheet = await book.sheets[0].read();
  assert.equal(book.sheets[0].name, "Käse");
  assert.deepEqual(wordsOfCells(sheet.rows), [["Month", "Rent"], [], [], ["March", "1.200,00 €", "1.200,00 €"]]);
  assert.deepEqual(sheet.numbers, [1, 2, 3, 5]);
  assert.deepEqual([sheet.hidden, sheet.cut], [true, false], "a million empty rows are none");
});

test("empty and hidden rows below the last words are no rows, however many a file claims", async () => {
  const row = (more, inside = "") => `<table:table-row ${more}>${inside}</table:table-row>`;
  const words_ = "<table:table-cell><text:p>End</text:p></table:table-cell>";
  const open = async (rows) => (await readSheets(pack({
    "content.xml": `<office:document-content><office:body><office:spreadsheet><table:table>${rows}</table:table></office:spreadsheet></office:body></office:document-content>`,
  }))).sheets[0].read();
  const many = row("table:number-rows-repeated=\"999999999999\"");
  const hidden = row("table:number-rows-repeated=\"5\" table:visibility=\"collapse\"");
  const first = `<table:table-header-rows>${row("", words_)}</table:table-header-rows>`;
  const quiet = await open(first + many + hidden + many);
  assert.deepEqual([wordsOfCells(quiet.rows), quiet.cut, quiet.hidden], [[["End"]], false, true]);
  const far = await open(first + many + hidden + row("", words_));
  assert.deepEqual([wordsOfCells(far.rows), far.cut], [[["End"]], true]);

  const excel = await readSheets(pack({ ...BOOK,
    "xl/worksheets/sheet1.xml": `<worksheet><sheetData>${"<row r=\"1\"/>".repeat(MAX_ROWS + 1)}</sheetData></worksheet>` }));
  const sheet = await excel.sheets[0].read();
  assert.deepEqual([sheet.rows.length, sheet.cut], [MAX_ROWS, true]);
});

test("cells have the names of a spreadsheet", () => {
  assert.deepEqual([0, 25, 26, 701, 702].map(columnName), ["A", "Z", "AA", "ZZ", "AAA"]);
  assert.deepEqual(placeOf("AB12"), { row: 11, column: 27 });
  assert.equal(placeOf("12"), null);
  assert.equal(placeOf("A0"), null);
});

// ---------------------------------------------------------------------------
// Documents
// ---------------------------------------------------------------------------

const DOCUMENT = {
  "_rels/.rels": relations([["rId1", "officeDocument", "word/document.xml"]]),
  "word/_rels/document.xml.rels": relations([["rId1", "styles", "styles.xml"], ["rId2", "numbering", "numbering.xml"],
    ["rId3", "hyperlink", "https://example.org/house", true], ["rId4", "image", "media/plan.png"], ["rId5", "footnotes", "footnotes.xml"]]),
  "word/styles.xml": "<w:styles><w:style w:styleId=\"Titre1\"><w:name w:val=\"heading 1\"/></w:style>"
    + "<w:style w:styleId=\"Mine\"><w:name w:val=\"My own\"/><w:basedOn w:val=\"Titre1\"/></w:style></w:styles>",
  "word/numbering.xml": "<w:numbering><w:abstractNum w:abstractNumId=\"7\"><w:lvl w:ilvl=\"0\"><w:start w:val=\"1\"/><w:numFmt w:val=\"decimal\"/><w:lvlText w:val=\"§ %1\"/></w:lvl>"
    + "<w:lvl w:ilvl=\"1\"><w:start w:val=\"1\"/><w:numFmt w:val=\"lowerLetter\"/><w:lvlText w:val=\"%1.%2)\"/></w:lvl></w:abstractNum>"
    + "<w:abstractNum w:abstractNumId=\"8\"><w:lvl w:ilvl=\"0\"><w:numFmt w:val=\"bullet\"/><w:lvlText w:val=\"\"/></w:lvl></w:abstractNum>"
    + "<w:num w:numId=\"1\"><w:abstractNumId w:val=\"7\"/></w:num><w:num w:numId=\"2\"><w:abstractNumId w:val=\"8\"/></w:num></w:numbering>",
  "word/footnotes.xml": "<w:footnotes><w:footnote w:id=\"2\"><w:p><w:r><w:t>Without heating.</w:t></w:r></w:p></w:footnote></w:footnotes>",
  "word/media/plan.png": new Uint8Array([1, 2, 3]),
  "word/document.xml": "<w:document><w:body>"
    + "<w:p><w:pPr><w:pStyle w:val=\"Mine\"/></w:pPr><w:r><w:t>Rent contract</w:t></w:r></w:p>"
    + "<w:p><w:pPr><w:jc w:val=\"center\"/></w:pPr><w:r><w:rPr><w:b/></w:rPr><w:t>Elena</w:t></w:r><w:r><w:rPr><w:b/></w:rPr><w:t xml:space=\"preserve\"> Ruiz</w:t></w:r>"
    + "<w:r><w:rPr><w:b w:val=\"0\"/><w:i/></w:rPr><w:tab/><w:t>and</w:t><w:br/></w:r><w:del><w:r><w:delText>gone</w:delText></w:r></w:del><w:ins><w:r><w:t>new</w:t></w:r></w:ins></w:p>"
    + "<w:p><w:pPr><w:numPr><w:ilvl w:val=\"0\"/><w:numId w:val=\"1\"/></w:numPr></w:pPr><w:r><w:t>Rent</w:t></w:r><w:r><w:footnoteReference w:id=\"2\"/></w:r></w:p>"
    + "<w:p><w:pPr><w:numPr><w:ilvl w:val=\"1\"/><w:numId w:val=\"1\"/></w:numPr></w:pPr><w:r><w:t>First</w:t></w:r></w:p>"
    + "<w:p><w:pPr><w:numPr><w:ilvl w:val=\"1\"/><w:numId w:val=\"1\"/></w:numPr></w:pPr><w:r><w:t>Second</w:t></w:r></w:p>"
    + "<w:p><w:pPr><w:numPr><w:ilvl w:val=\"0\"/><w:numId w:val=\"1\"/></w:numPr></w:pPr><w:r><w:t>Garden</w:t></w:r></w:p>"
    + "<w:p><w:pPr><w:numPr><w:ilvl w:val=\"1\"/><w:numId w:val=\"1\"/></w:numPr></w:pPr><w:r><w:t>Roses</w:t></w:r></w:p>"
    + "<w:p><w:pPr><w:numPr><w:numId w:val=\"2\"/></w:numPr></w:pPr><w:hyperlink r:id=\"rId3\"><w:r><w:t>The house</w:t></w:r></w:hyperlink></w:p>"
    + "<w:p><w:r><w:drawing><wp:docPr id=\"1\" descr=\"The plan\"/><a:blip r:embed=\"rId4\"/></w:drawing></w:r></w:p>"
    + "<w:tbl><w:tr><w:tc><w:tcPr><w:gridSpan w:val=\"2\"/></w:tcPr><w:p><w:r><w:t>Both</w:t></w:r></w:p></w:tc></w:tr>"
    + "<w:tr><w:tc><w:p><w:r><w:t>March</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>1.200 €</w:t></w:r></w:p></w:tc></w:tr></w:tbl>"
    + "<w:p><w:r><w:fldChar w:fldCharType=\"begin\"/></w:r><w:r><w:instrText> HYPERLINK \"https://example.org/map\" \\o \"x\" </w:instrText></w:r>"
    + "<w:r><w:fldChar w:fldCharType=\"separate\"/></w:r><w:r><w:t>The map</w:t></w:r><w:r><w:fldChar w:fldCharType=\"end\"/></w:r><w:r><w:t>, folded</w:t></w:r></w:p>"
    + "<w:p/><w:sectPr/></w:body></w:document>",
};

test("a Word file comes out in reading order, with its lists, notes and tables", async () => {
  const found = await readDocument(pack(DOCUMENT));
  const [title, line, ...rest] = found.blocks;
  assert.deepEqual([title.is, title.level, words(title)], ["heading", 1, "Rent contract"]);
  assert.equal(line.side, "middle");
  assert.deepEqual(line.runs.map((run) => [run.text, run.bold, run.slanted]),
    [["Elena Ruiz", true, undefined], ["\tand\n", undefined, true], ["new", undefined, undefined]]);
  assert.deepEqual(rest.slice(0, 6).map((block) => [block.mark, block.indent, words(block)]), [
    ["§ 1", 0, "Rent1"], ["1.a)", 1, "First"], ["1.b)", 1, "Second"], ["§ 2", 0, "Garden"], ["2.a)", 1, "Roses"], ["•", 0, "The house"]]);
  assert.equal(rest[0].runs[1].raised, true);
  assert.equal(rest[5].runs[0].link, "https://example.org/house");
  assert.deepEqual(rest[6], { is: "picture", part: "word/media/plan.png", alt: "The plan" });
  assert.deepEqual((await found.picture("word/media/plan.png")), { type: "image/png", bytes: new Uint8Array([1, 2, 3]) });
  assert.deepEqual(rest[7].rows.map((row) => row.map((cell) => [cell.across, cell.blocks.map(words).join()])),
    [[[2, "Both"]], [[1, "March"], [1, "1.200 €"]]]);
  assert.deepEqual(rest[8].runs.map((run) => [run.text, run.link]), [["The map", "https://example.org/map"], [", folded", undefined]]);
  assert.equal(rest[9].is, "rule");
  assert.deepEqual([rest[10].mark, words(rest[10])], ["1", "Without heating."]);
  assert.equal(rest.length, 11);
  assert.equal(found.cut, false);
});

// `textutil` writes neither tables nor links into a Word file, only their words.
for (const [name, table, address] of [["rent.docx", "Month\nRent\nMarch\n1.200 €", undefined],
  ["rent.odt", "Month | Rent / March | 1.200 €", "https://example.org/rent"]]) {
  test(`${name}, written by a real program, shows all its words`, async () => {
    const { blocks } = await readDocument(await fixture(name));
    const all = blocks.map((block) => (block.is === "table"
      ? block.rows.map((row) => row.map((cell) => cell.blocks.map(words).join()).join(" | ")).join(" / ") : words(block)));
    const joined = all.join("\n");
    for (const wanted of ["Rent contract 2027", "Between Elena Ruiz and Tom Baker, signed in Vienna.", "Two rooms", "One garden",
      "First of March", "Last of June", table, "See the house."]) {
      assert.ok(joined.includes(wanted), `${wanted}\n---\n${joined}`);
    }
    const line = blocks.find((block) => block.runs && words(block).startsWith("Between"));
    assert.equal(line.runs.find((run) => run.text === "Elena Ruiz").bold, true);
    assert.equal(line.runs.find((run) => run.text === "Tom Baker").slanted, true);
    assert.equal(line.runs.find((run) => run.text === "signed").underlined, true);
    const link = blocks.flatMap((block) => block.runs || []).find((run) => run.link);
    assert.equal(link?.link, address);
  });
}

test("an open document counts its lists and keeps its notes", async () => {
  const { blocks } = await readDocument(pack({
    "content.xml": "<office:document-content><office:automatic-styles><style:style style:name=\"T1\"><style:text-properties fo:font-weight=\"bold\"/></style:style>"
      + "<text:list-style style:name=\"L1\"><text:list-level-style-number text:level=\"1\" style:num-format=\"1\"/><text:list-level-style-bullet text:level=\"2\"/></text:list-style></office:automatic-styles>"
      + "<office:body><office:text><text:h text:outline-level=\"2\">Rooms</text:h><text:list text:style-name=\"L1\"><text:list-item><text:p>Kitchen<text:note><text:note-citation>9</text:note-citation>"
      + "<text:note-body><text:p>With oven.</text:p></text:note-body></text:note></text:p><text:list><text:list-item><text:p>Sink</text:p></text:list-item></text:list></text:list-item>"
      + "<text:list-item><text:p>Bath</text:p></text:list-item></text:list><text:p>A<text:s text:c=\"3\"/><text:span text:style-name=\"T1\">B</text:span><text:line-break/>C</text:p>"
      + "<text:p><draw:frame><draw:image xlink:href=\"Pictures/1.png\"/><svg:title>A door</svg:title></draw:frame></text:p></office:text></office:body></office:document-content>",
  }));
  assert.deepEqual(blocks.map((block) => [block.is, block.mark, block.indent, block.runs && words(block)]), [
    ["heading", undefined, undefined, "Rooms"], ["words", "1.", 0, "Kitchen1"], ["words", "•", 1, "Sink"], ["words", "2.", 0, "Bath"],
    ["words", undefined, undefined, "A   B\nC"], ["picture", undefined, undefined, undefined], ["rule", undefined, undefined, undefined],
    ["words", "1", 0, "With oven."]]);
  assert.deepEqual([blocks[5].part, blocks[5].alt], ["Pictures/1.png", "A door"]);
  assert.equal(blocks[4].runs[1].bold, true);
});

test("a box in a box and a table in a table come once, with their pictures", async () => {
  const p = (inside) => `<w:p><w:r>${inside}</w:r></w:p>`;
  const box = (inside, more = "") => `<w:drawing><wp:docPr descr="A box"/>${more}<w:txbxContent>${inside}</w:txbxContent></w:drawing>`;
  const both = (inside) => `<mc:AlternateContent><mc:Choice>${inside}</mc:Choice><mc:Fallback>${inside}</mc:Fallback></mc:AlternateContent>`;
  let deep = p("<w:t>Inner</w:t>");
  for (let at = 0; at < 40; at += 1) deep = p(box(deep));
  const picture = "<w:drawing><wp:docPr descr=\"The plan\"/><a:blip r:embed=\"rId4\"/></w:drawing>";
  const word = await readDocument(pack({ ...DOCUMENT,
    "word/document.xml": `<w:document><w:body>${deep}${p(box(p(`<w:t>Outer</w:t>${picture}`), both(box(p("<w:t>Beside</w:t>")))))}</w:body></w:document>` }));
  assert.deepEqual(word.blocks.map((block) => (block.runs ? words(block) : block.alt)), ["Inner", "Beside", "Outer", "The plan"]);

  const cell = (inside, more = "") => `<table:table-cell${more}>${inside}</table:table-cell>`;
  const table = (inside) => `<table:table><table:table-row>${inside}</table:table-row></table:table>`;
  const frame = (inside) => `<draw:frame>${inside}</draw:frame>`;
  const image = (name) => `<draw:image xlink:href="Pictures/${name}"/>`;
  const open = async (inside) => readDocument(pack({
    "content.xml": `<office:document-content><office:body><office:text>${inside}</office:text></office:body></office:document-content>` }));
  let nested = "<text:p>Inner</text:p>";
  for (let at = 0; at < 40; at += 1) nested = table(cell(nested));
  const once = await open(nested);
  let inner = once.blocks;
  for (let at = 0; at < 40; at += 1) {
    assert.deepEqual([inner.length, inner[0].rows.length, inner[0].rows[0].length], [1, 1, 1]);
    inner = inner[0].rows[0][0].blocks;
  }
  assert.equal(words(inner[0]), "Inner");

  const { blocks } = await open(`${frame(`<draw:text-box><text:p>Under it</text:p>${frame(image("a.png"))}</draw:text-box>`)}<draw:g>${
    frame(image("b.svg") + image("b.png"))}${frame(image("c.png"))}<draw:custom-shape><text:p>In a shape</text:p></draw:custom-shape></draw:g>${
    frame(table(cell("<text:p>Cell</text:p>")) + image("preview.svm"))}`);
  assert.deepEqual(blocks.map((block) => block.part || (block.runs ? words(block) : block.is)),
    ["Under it", "Pictures/a.png", "Pictures/b.svg", "Pictures/c.png", "In a shape", "table"]);
});

test("a cell that a file repeats counts each time, so a small file stays a small page", async () => {
  const cell = (inside, more = "") => `<table:table><table:table-row><table:table-cell${more}>${inside}</table:table-cell></table:table-row></table:table>`;
  const open = async (inside) => readDocument(pack({
    "content.xml": `<office:document-content><office:body><office:text>${inside}</office:text></office:body></office:document-content>` }));
  const drawn = (blocks) => blocks.reduce((sum, block) => sum + 1 + (block.rows || []).flat()
    .reduce((inside, one) => inside + drawn(one.blocks), 0), 0);
  const three = await open(cell("<text:p>x</text:p>", " table:number-columns-repeated=\"3\""));
  assert.deepEqual([three.blocks[0].rows[0].length, drawn(three.blocks), three.cut], [3, 4, false]);
  let nested = "<text:p>x</text:p>";
  for (let at = 0; at < 6; at += 1) nested = cell(nested, " table:number-columns-repeated=\"100\"");
  const many = await open(nested);
  assert.equal(many.cut, true);
  assert.ok(drawn(many.blocks) <= MAX_BLOCKS, `${drawn(many.blocks)} parts`);
});

test("counts are written as letters, Roman numbers and digits", () => {
  assert.equal(writeCount(0, "lowerLetter"), "0");
  assert.deepEqual([["lowerLetter", 27], ["upperRoman", 1994], ["decimalZero", 3], ["none", 3], ["decimal", 12]]
    .map(([format, number]) => writeCount(number, format)), ["aa", "MCMXCIV", "03", "", "12"]);
});

// ---------------------------------------------------------------------------
// Slides
// ---------------------------------------------------------------------------

test("slides come in their order, each from the top", async () => {
  const shape = (y, body, more = "") => `<p:sp><p:nvSpPr><p:nvPr>${more}</p:nvPr></p:nvSpPr><p:spPr><a:xfrm><a:off x="1" y="${y}"/></a:xfrm></p:spPr><p:txBody>${body}</p:txBody></p:sp>`;
  const line = (words_, wish = "") => `<a:p>${wish}<a:r><a:rPr b="1"/><a:t>${words_}</a:t></a:r></a:p>`;
  const slide = (inside, more = "") => `<p:sld${more}><p:cSld><p:spTree>${inside}</p:spTree></p:cSld></p:sld>`;
  const found = await readSlides(pack({
    "_rels/.rels": relations([["rId1", "officeDocument", "ppt/presentation.xml"]]),
    "ppt/presentation.xml": "<p:presentation><p:sldIdLst><p:sldId id=\"256\" r:id=\"rId3\"/><p:sldId id=\"257\" r:id=\"rId2\"/><p:sldId id=\"258\" r:id=\"rId4\"/></p:sldIdLst></p:presentation>",
    "ppt/_rels/presentation.xml.rels": relations([["rId2", "slide", "slides/slide1.xml"], ["rId3", "slide", "slides/slide2.xml"], ["rId4", "slide", "slides/slide3.xml"]]),
    "ppt/slides/slide1.xml": slide(`${shape(9_000_000, line("Below", "<a:pPr lvl=\"1\"/>"))}${shape(2_000_000, line("Above"))}${shape(1, line("12"), "<p:ph type=\"sldNum\"/>")}`),
    "ppt/slides/slide2.xml": slide(`${shape(5, line("Plan", ""), "<p:ph type=\"body\"/>")}${shape(900_000, line("Our summer"), "<p:ph type=\"ctrTitle\"/>")}<p:pic><p:nvPicPr><p:cNvPr id=\"3\" descr=\"The sea\"/></p:nvPicPr><p:blipFill><a:blip r:embed=\"rId7\"/></p:blipFill><p:spPr><a:off x=\"0\" y=\"7000000\"/></p:spPr></p:pic>`),
    "ppt/slides/_rels/slide2.xml.rels": relations([["rId7", "image", "../media/sea.jpg"]]),
    "ppt/slides/slide3.xml": slide(shape(1, line("not shown")), " show=\"0\""),
  }));
  assert.equal(found.slides.length, 2);
  assert.deepEqual(found.slides[0].map((block) => [block.is, block.runs ? words(block) : block.part]),
    [["heading", "Our summer"], ["words", "Plan"], ["picture", "ppt/media/sea.jpg"]]);
  assert.deepEqual(found.slides[1].map((block) => [words(block), block.mark, block.indent]), [["Above", undefined, undefined], ["Below", "•", 1]]);
});

test("an open presentation gives one part for each page", async () => {
  const frame = (words_, more = "") => `<draw:frame${more}><draw:text-box><text:p>${words_}</text:p></draw:text-box></draw:frame>`;
  const found = await readSlides(pack({
    "content.xml": `<office:document-content><office:body><office:presentation><draw:page>${frame("Words")}${frame("Title", " presentation:class=\"title\"")}</draw:page>`
      + `<draw:page><draw:frame><table:table><table:table-row><table:table-cell><text:p>Cell</text:p></table:table-cell></table:table-row></table:table></draw:frame></draw:page></office:presentation></office:body></office:document-content>`,
  }));
  assert.deepEqual(found.slides.map((blocks) => blocks.map((block) => block.is)), [["heading", "words"], ["table"]]);
  assert.equal(words(found.slides[0][0]), "Title");
});

test("a table on an open slide stands there once, without the picture of itself", async () => {
  const found = await readSlides(pack({
    "content.xml": "<office:document-content><office:body><office:presentation><draw:page><draw:frame><table:table><table:table-row><table:table-cell><text:p>Cell</text:p></table:table-cell></table:table-row></table:table>"
      + "<draw:image xlink:href=\"Pictures/TablePreview1.svm\"/></draw:frame></draw:page></office:presentation></office:body></office:document-content>",
  }));
  assert.deepEqual(found.slides.map((blocks) => blocks.map((block) => block.is)), [["table"]]);
});

// ---------------------------------------------------------------------------
// Finding words in a PDF
// ---------------------------------------------------------------------------

test("Enter during a PDF search waits for the match on a later page", async () => {
  const { pdfFinder } = await import("./pages.js");
  let finish;
  const later = new Promise((resolve) => { finish = resolve; });
  let calls = 0;
  const find = pdfFinder(async (words) => {
    assert.equal(words, "receipt");
    calls += 1;
    if (calls === 1) await later;
    return { at: calls, of: 2 };
  });
  const first = find("Receipt");
  const repeated = find(" receipt ");
  assert.equal(calls, 1);
  finish();
  assert.deepEqual(await repeated, { at: 1, of: 2 });
  assert.deepEqual(await first, { at: 1, of: 2 });
  assert.deepEqual(await find("receipt"), { at: 2, of: 2 });
});

test("words are found over line ends, hyphens and drawn letters, and lead back to their place", async () => {
  const { searchable, placesOf } = await import("./pages.js");
  const { words, from } = searchable([{ str: "The \ufb01rst  Rent", hasEOL: true }, { str: "con\u00adtract \u2f06" }]);
  assert.equal(words, "the first rent contract \u4e8c");
  const [at] = placesOf(words, "first rent contract");
  assert.deepEqual([from[at], from[at + 18]], [[0, 4], [1, 8]]);
  assert.deepEqual([placesOf("aaaa", "aa"), placesOf("a", ""), placesOf("", "a")], [[0, 2], [], []]);
  assert.equal(from.length, words.length);
});

// ---------------------------------------------------------------------------
// Files that do harm, or are none
// ---------------------------------------------------------------------------

test("an office archive marked as locked reports that it is locked", async () => {
  const bytes = buildZip([{ name: "word/document.xml", flags: 1 }]);
  await assert.rejects(readDocument(bytes), (error) => error.why === "locked");
});

test("only a lock on the document content explains unreadable OpenDocument text", async () => {
  const file = (path) => pack({
    "META-INF/manifest.xml": `<manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0">
      <manifest:file-entry manifest:full-path="${path}"><manifest:encryption-data/></manifest:file-entry>
    </manifest:manifest>`,
    "content.xml": "unreadable",
  });
  for (const read of [readDocument, readSheets, readSlides]) {
    await assert.rejects(read(file("content.xml")), LockedFile);
    await assert.rejects(read(file("Pictures/one.png")), DamagedFile);
  }
});

test("a file with a password, a damaged one and a wrong one are told apart", async () => {
  const locked = new Uint8Array([0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1, 0, 0]);
  await assert.rejects(async () => readDocument(locked), LockedFile);
  await assert.rejects(async () => readSheets(text("no archive at all, only words in a file")));
  await assert.rejects(async () => readSheets(pack({ "word/document.xml": "<a/>" })), DamagedFile);
  await assert.rejects(async () => readDocument(pack({ "word/document.xml": "<!DOCTYPE a><a/>" })), DamagedFile);
  await assert.rejects(async () => readSlides(pack({ "content.xml": "<a/>" })), DamagedFile);
});

test("the parts of a file, unpacked together, have a limit", async () => {
  const plain = new Uint8Array(60 * 1024 * 1024);
  const stored = await deflateRaw(plain);
  const crc = fixtureCrc32(plain);
  const file = openPackage(buildZip([0, 1, 2, 3, 4].map((at) => (
    { name: `part${at}.xml`, data: plain, stored, crc, method: DEFLATE }))));
  for (let at = 0; at < 4; at += 1) await file.read(`part${at}.xml`).catch((error) => assert.fail(error));
  await assert.rejects(file.read("part4.xml"), /too large/);
});

test("a part is named from the part that asks for it", () => {
  assert.equal(resolvePart("ppt/slides/slide2.xml", "../media/sea.jpg"), "ppt/media/sea.jpg");
  assert.equal(resolvePart("xl/workbook.xml", "/xl/worksheets/a.xml"), "xl/worksheets/a.xml");
  assert.equal(resolvePart("word/document.xml", "../../../../etc/passwd"), "etc/passwd");
});
