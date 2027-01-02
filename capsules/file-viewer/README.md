# Viewer

Viewer opens one file to read, look or listen: a PDF, a picture, a film, a
sound, a table, a document, slides or a text file. It opens from Library, from
the desktop and from any app that asks Home to show a file. It is in no list of
apps, because without a file it has nothing to show.

## What it may do

Opening a file is the permission, for that one file.

| Part | What it has |
| --- | --- |
| Home | names the file in the launch grant. `GET /api/viewers/file-viewer/opened-file` and `.../content` take no file name; Home reads the one of the grant |
| `index.html`, `viewer.js` | the grant, and so the bytes of that file. The bar, the questions and the sentences. It does not look into the file |
| `reading/` | the bytes, once, through a port. No grant, no address, no storage, no download, no window. It takes the file apart and draws it |

What `reading/` says back is a short list of messages (`hear` in `viewer.js`),
and each is checked. A link in a file goes to Home, which shows the address and
asks. The page rules of both parts are in `elastos-server/src/file_viewer.rs`.

"Open in another program" hands Home a copy of the file. Home asks, in its own
page, and the person's browser saves the copy, or a phone offers its apps.

## What reads what

| File | Read by |
| --- | --- |
| `.pdf` | pdf.js 4.10.38, the copy this project already has for Elacity Reader |
| pictures, films, sounds | the browser itself |
| `.csv`, `.tsv` | `csv.js` |
| `.xlsx`, `.ods` | `sheets.js`, `numbers.js` |
| `.docx`, `.odt` | `documents.js` |
| `.pptx`, `.odp` | `slides.js` |
| the packing of office files | `zip.js`, the copy of Elacity Reader, and `package.js`, `xml.js` |

`scripts/vendor-ui-tokens.sh` keeps the copies equal to their sources.

## What it does not show

- Office files are a reading view: words, lists, tables, pictures and links in
  order. Pages, columns, colours, charts and formulas are not drawn as the
  program of the file draws them. The app says so above the file.
- Office files of before 2007 (`.doc`, `.xls`, `.ppt`) and files with a
  password of their own open only in their program. A PDF with a password opens.
- A PDF that names a font without carrying it is drawn with one of the device.
  Chinese, Japanese or Korean words without a font in the file may be missing.
- HEIC and TIFF pictures, and some films, open only in a browser that knows
  them. Viewer says so and offers the other program.

## Tests

```bash
node --test capsules/file-viewer/browser/*.test.mjs capsules/file-viewer/browser/reading/*.test.mjs
node scripts/file-viewer-smoke.mjs
```
