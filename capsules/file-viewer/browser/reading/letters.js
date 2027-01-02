// Turns the bytes of a text file into letters. Files say so when they are
// UTF-16; the others are UTF-8, or the older Western set when they are not.

export function decodeText(bytes) {
  if (bytes.length >= 2 && bytes[0] === 0xff && bytes[1] === 0xfe) {
    return new TextDecoder("utf-16le").decode(bytes);
  }
  if (bytes.length >= 2 && bytes[0] === 0xfe && bytes[1] === 0xff) {
    return new TextDecoder("utf-16be").decode(bytes);
  }
  try {
    return new TextDecoder("utf-8", { fatal: true }).decode(bytes);
  } catch {
    return new TextDecoder("windows-1252").decode(bytes);
  }
}

/** A file with many signs that no text has is not text. */
export function looksLikeText(text) {
  const sample = text.slice(0, 4096);
  let strange = 0;
  for (const sign of sample) {
    const code = sign.codePointAt(0);
    if (code === 0xfffd || (code < 32 && code !== 9 && code !== 10 && code !== 12 && code !== 13)) {
      strange += 1;
    }
  }
  return strange * 20 <= sample.length;
}
