// One number for each thing a file could be too large for. The view says it
// when it shows only a part.

export const MAX_ROWS = 200_000;
export const MAX_COLUMNS = 1_000;
export const MAX_CELLS = 3_000_000;
export const MAX_SHEETS = 200;
/** Text of one file, in letters. */
export const MAX_TEXT = 4_000_000;
/** Paragraphs, pictures and tables of one document. */
export const MAX_BLOCKS = 40_000;
/** Slides of one presentation. */
export const MAX_SLIDES = 1_000;
/** The parts of one office file, unpacked, together. */
export const MAX_UNPACKED_BYTES = 256 * 1024 * 1024;
