// How fast this Home is, against the limits that its makers set themselves.
import "./words.js";
import { formatBytes } from "./byte-format.js";

const MIB = 1024 * 1024;
const NAMES = {
  open: "system.opening_an_app",
  cold: "system.slowest_cold_start",
  idle: "system.home_without_open_apps",
  helper: "system.the_program_each_app_runs_in",
  package: "system.the_largest_app",
};
const WORDS = {
  holds: "",
  tight: "system.close_to_the_most_it_should_need",
  lost: "system.more_than_it_should_need",
};
const UNREAD = {
  open: "system.open_an_app_then_look_here_again",
  cold: "system.cold_start_unread",
  helper: "system.no_app_is_open",
  idle: "system.home_reads_this_while_no_app_runs",
};

function seconds(ms, locale) {
  const digits = ms < 10000 ? 2 : 0;
  return `${(ms / 1000).toLocaleString(locale, { minimumFractionDigits: digits, maximumFractionDigits: digits })} s`;
}

/** One line for each limit: what it is, what it reads now, and what a person should know. */
export function speedRows(report, words = elastosWords, bytes = formatBytes) {
  const amount = (value, unit) => unit === "ms" ? seconds(value, words.locale()) : bytes(value * MIB);
  const rows = Array.isArray(report?.rows) ? report.rows : [];
  return Object.keys(NAMES).flatMap(limit => {
    const row = rows.find(one => one?.limit === limit);
    if (!row || !(row.most > 0)) return [];
    const read = Number.isFinite(row.value) && row.state !== "unread";
    // Without the weight of any program it is not an app that is in the way.
    const why = limit === "idle" && !report.programs?.length ? "" : UNREAD[limit];
    const note = read ? WORDS[row.state] : why || "system.home_could_not_read_this";
    return [{
      limit,
      name: words.say(NAMES[limit]),
      value: read ? words.say("system.amount_of_at_most_amount2", { amount: amount(row.value, row.unit), amount2: amount(row.most, row.unit) }) : words.say("system.not_known_yet"),
      note: note ? words.say(note) : "",
      lost: row.state === "lost",
    }];
  });
}

/** What to do about a lost limit. Home itself has no button for a faster computer. */
export function speedAdvice(rows, words = elastosWords) {
  const lost = rows.filter(row => row.lost).map(row => row.limit);
  if (!lost.length) return "";
  if (lost.includes("open") || lost.includes("cold")) return words.say("system.apps_open_slowly_now_other_programs_on_this");
  if (lost.includes("idle")) return words.say("system.home_uses_more_memory_than_it_should_restart");
  return words.say("system.an_app_is_larger_than_it_should_be_its");
}

export function bindSpeed(root, fetchJson, shellHeaders, signal, words = elastosWords, bytes = formatBytes) {
  const document = root.ownerDocument ?? root;
  const section = root.querySelector("#speed");
  const list = section.querySelector("dl");
  const status = section.querySelector("[role=status]");
  let loading = null;
  signal?.addEventListener("abort", () => {
    section.hidden = true;
    list.replaceChildren();
    status.textContent = "";
  }, { once: true });

  async function read() {
    try {
      const report = await fetchJson("/api/apps/system/speed", { signal, headers: shellHeaders() });
      if (signal?.aborted) return;
      const rows = speedRows(report, words, bytes);
      list.replaceChildren(...rows.map(row => {
        const line = document.createElement("div");
        const name = document.createElement("dt");
        const value = document.createElement("dd");
        name.textContent = row.name;
        value.textContent = row.note ? `${row.value}. ${row.note}` : row.value;
        line.dataset.state = row.lost ? "lost" : "ok";
        line.append(name, value);
        return line;
      }));
      status.textContent = speedAdvice(rows, words);
      section.hidden = rows.length === 0;
    } catch {
      if (!signal?.aborted) section.hidden = true;
    }
  }
  return () => {
    if (signal?.aborted) return Promise.resolve();
    loading ??= read().finally(() => { loading = null; });
    return loading;
  };
}
