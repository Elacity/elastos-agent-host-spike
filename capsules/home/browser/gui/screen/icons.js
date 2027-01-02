// The icons an app may name (docs/UI_V03.md). Each is one path on a 24 by 24
// field, drawn as a line in the colour of the text beside it.
const PATHS = {
  home: "M4 11l8-7 8 7M6 10v10h12V10M10 20v-6h4v6",
  back: "M19 12H5M11 6l-6 6 6 6",
  forward: "M5 12h14M13 6l6 6-6 6",
  up: "M12 19V5M6 11l6-6 6 6",
  down: "M12 5v14M6 13l6 6 6-6",
  close: "M6 6l12 12M18 6L6 18",
  check: "M5 13l4 4L19 7",
  plus: "M12 5v14M5 12h14",
  minus: "M5 12h14",
  search: "M10.5 17a6.5 6.5 0 100-13 6.5 6.5 0 000 13zM15.5 15.5L20 20",
  menu: "M4 7h16M4 12h16M4 17h16",
  more: "M6 12h.01M12 12h.01M18 12h.01",
  settings: "M4 7h9M17 7h3M4 17h3M11 17h9M15 5v4M9 15v4",
  edit: "M4 20h4L19 9l-4-4L4 16v4zM13 7l4 4",
  trash: "M4 7h16M9 7V4h6v3M6 7l1 13h10l1-13M10 11v5M14 11v5",
  restore: "M4 8a8 8 0 11-1 6M4 4v4h4",
  copy: "M9 9h10v11H9zM5 15V4h10",
  cut: "M7 18a2 2 0 100-4 2 2 0 000 4zM17 18a2 2 0 100-4 2 2 0 000 4zM8.5 14.5L16 4M15.5 14.5L8 4",
  paste: "M8 5H6v15h12V5h-2M9 3h6v4H9z",
  save: "M5 4h11l3 3v13H5zM8 4v5h7V4M8 20v-6h8v6",
  download: "M12 4v11M7 11l5 5 5-5M5 20h14",
  upload: "M12 16V5M7 9l5-5 5 5M5 20h14",
  share: "M7 14.5a2.5 2.5 0 100-5 2.5 2.5 0 000 5zM17 8a2.5 2.5 0 100-5 2.5 2.5 0 000 5zM17 21a2.5 2.5 0 100-5 2.5 2.5 0 000 5zM9.2 10.8l5.6-3.6M9.2 13.2l5.6 3.6",
  link: "M10 14a4 4 0 005.7 0l3-3A4 4 0 0013 5.3l-1 1M14 10a4 4 0 00-5.7 0l-3 3a4 4 0 005.7 5.7l1-1",
  open: "M14 4h6v6M20 4l-9 9M18 14v6H4V6h6",
  folder: "M3 6h6l2 3h10v10H3z",
  file: "M6 3h8l4 4v14H6zM14 3v4h4",
  document: "M6 3h8l4 4v14H6zM14 3v4h4M9 12h6M9 16h6",
  picture: "M4 5h16v14H4zM8.5 11a1.5 1.5 0 100-3 1.5 1.5 0 000 3zM4 17l5-4 4 3 3-3 4 4",
  music: "M9 18V5l10-2v13M9 18a2.5 2.5 0 11-5 0 2.5 2.5 0 015 0zM19 16a2.5 2.5 0 11-5 0 2.5 2.5 0 015 0z",
  video: "M3 6h12v12H3zM15 10l6-3v10l-6-3",
  archive: "M4 4h16v5H4zM5 9v11h14V9M10 13h4",
  person: "M12 11a4 4 0 100-8 4 4 0 000 8zM4 21c0-4 3.6-6 8-6s8 2 8 6",
  people: "M9 11a3.5 3.5 0 100-7 3.5 3.5 0 000 7zM2 20c0-3.5 3-5.500 7-5.500s7 2 7 5.500M16 4.500a3.500 3.500 0 010 6.500M18.500 15c2 .8 3.500 2.400 3.500 5",
  chat: "M4 5h16v11H10l-5 4v-4H4z",
  mail: "M3 6h18v12H3zM3 7l9 7 9-7",
  bell: "M6 16V11a6 6 0 1112 0v5l2 2H4zM10 21h4",
  star: "M12 3l2.700 5.700 6.300.8-4.600 4.300 1.200 6.200L12 17l-5.600 3 1.200-6.200L3 9.500l6.300-.8z",
  heart: "M12 20S4 15 4 9a4 4 0 018-1.500A4 4 0 0120 9c0 6-8 11-8 11z",
  lock: "M6 11h12v9H6zM8.500 11V8a3.500 3.500 0 017 0v3",
  unlock: "M6 11h12v9H6zM8.500 11V8a3.500 3.500 0 016.800-1.200",
  key: "M8 16a4 4 0 100-8 4 4 0 000 8zM12 12h9M17 12v4M20.500 12v3",
  shield: "M12 3l8 3v6c0 5-3.500 8-8 9-4.500-1-8-4-8-9V6z",
  wallet: "M4 7h15v12H4zM4 7l12-3v3M15 13h4",
  card: "M3 6h18v12H3zM3 10h18M6 15h4",
  send: "M4 12l16-8-6 16-3-7z",
  receive: "M12 4v12M7 11l5 5 5-5M4 20h16",
  refresh: "M20 11a8 8 0 10-2 6M20 5v6h-6",
  play: "M7 5l12 7-12 7z",
  pause: "M8 5v14M16 5v14",
  stop: "M6 6h12v12H6z",
  next: "M6 5l9 7-9 7zM18 5v14",
  previous: "M18 5l-9 7 9 7zM6 5v14",
  volume: "M4 10v4h4l5 4V6L8 10zM16 9a4 4 0 010 6M18.500 6.500a8 8 0 010 11",
  mute: "M4 10v4h4l5 4V6L8 10zM17 10l4 4M21 10l-4 4",
  keyboard: "M3 7h18v10H3zM7 11h.01M11 11h.01M15 11h.01M8 14h8",
  game: "M7 8h10a5 5 0 015 5c0 3-1 5-3 5s-2.500-3-4-3H9c-1.500 0-2 3-4 3s-3-2-3-5a5 5 0 015-5zM8 11v3M6.500 12.500h3M15.500 12h.01M17.500 13.500h.01",
  globe: "M12 21a9 9 0 100-18 9 9 0 000 18zM3 12h18M12 3c3 3 3 15 0 18M12 3c-3 3-3 15 0 18",
  calendar: "M4 6h16v14H4zM4 10h16M8 3v4M16 3v4",
  clock: "M12 21a9 9 0 100-18 9 9 0 000 18zM12 7v5l3 3",
  info: "M12 21a9 9 0 100-18 9 9 0 000 18zM12 11v5M12 8h.01",
  warning: "M12 4l9 16H3zM12 10v4M12 17h.01",
  error: "M12 21a9 9 0 100-18 9 9 0 000 18zM9 9l6 6M15 9l-6 6",
  question: "M12 21a9 9 0 100-18 9 9 0 000 18zM9.500 9.500a2.500 2.500 0 114 2c-1 .7-1.500 1.200-1.500 2.500M12 17h.01",
  eye: "M2 12s4-7 10-7 10 7 10 7-4 7-10 7S2 12 2 12zM12 15a3 3 0 100-6 3 3 0 000 6z",
  "eye-off": "M4 4l16 16M9 5.500A10 10 0 0112 5c6 0 10 7 10 7a17 17 0 01-3 3.700M6 8a16 16 0 00-4 4s4 7 10 7c1.500 0 2.800-.4 4-1",
  filter: "M4 5h16l-6 8v6l-4-2v-4z",
  sort: "M8 5v14M4 9l4-4 4 4M16 19V5M12 15l4 4 4-4",
  list: "M8 6h12M8 12h12M8 18h12M4 6h.01M4 12h.01M4 18h.01",
  grid: "M4 4h7v7H4zM13 4h7v7h-7zM4 13h7v7H4zM13 13h7v7h-7z",
  table: "M4 5h16v14H4zM4 10h16M4 14.500h16M10 5v14",
  code: "M8 7l-5 5 5 5M16 7l5 5-5 5M14 5l-4 14",
  terminal: "M3 5h18v14H3zM7 10l3 2-3 2M12 15h4",
  pin: "M9 4h6l-1 6 3 3H7l3-3zM12 13v7",
  flag: "M6 21V4h12l-3 4 3 4H6",
  tag: "M4 4h8l8 8-8 8-8-8zM8.500 8.500h.01",
  sun: "M12 16a4 4 0 100-8 4 4 0 000 8zM12 3v2M12 19v2M3 12h2M19 12h2M5.600 5.600L7 7M17 17l1.400 1.400M18.400 5.600L17 7M7 17l-1.400 1.400",
  moon: "M20 14A8 8 0 0110 4a8 8 0 1010 10z",
};

/** An icon beside words. The words name the control, so it says nothing. */
// These point along the line, so they turn with it.
const ALONG = new Set(["back", "forward", "send", "open", "list"]);

export function icon(name, doc = document) {
  const picture = doc.createElementNS("http://www.w3.org/2000/svg", "svg");
  picture.setAttribute("viewBox", "0 0 24 24");
  picture.setAttribute("class", ALONG.has(name) ? "s-icon s-along" : "s-icon");
  picture.setAttribute("aria-hidden", "true");
  const path = doc.createElementNS("http://www.w3.org/2000/svg", "path");
  path.setAttribute("d", PATHS[name] || "");
  picture.append(path);
  return picture;
}
