# Media Viewer

Pictures (PNG, JPEG, WebP, GIF), comics (CBZ), books (EPUB), models in three
dimensions (GLB, OBJ, STL) and uncompressed sounds (WAV) of a person, one file
in one window. A sealed app with the larger screen, `elastos:ui@0.3`: Home
draws it, and it reads only the file that the person opened.

- A picture goes from Home to the window. The app never has its bytes.
- A comic or a book is read whole, up to 88 MiB, and unpacked inside the app.
  Nothing of a book's own markup reaches Home; it becomes headings, paragraphs,
  lists and pictures, and what could load, ask or run something is left out.
- A model becomes its triangles, up to a million, and the app draws them itself
  whenever the person turns it. Surfaces have one colour, without pictures on
  them. A model that names other files is refused.
- A sound is read as it is heard, so it can be of any length.

Protected files open in Elacity Reader and Elacity Player, not here. Films,
compressed sounds and PDF files need programs that this app does not have; they
stay with Library.

Tests: `cargo test --locked` in this folder. They need no browser.
