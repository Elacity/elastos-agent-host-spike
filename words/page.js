/* The words of a page. Every sentence that a person sees lives in the folder
 * words/ of the repository, once for each language. `node scripts/words.mjs
 * build` writes this file into each app as browser/words.js, together with the
 * sentences of that app. Do not edit a words.js; edit words/ and build again.
 *
 *   say("library.open_name", { name })   the sentence, in the person's language
 *   say("library.items", { count })      the right form for that number
 *   say.parts("library.from", { sender })   the parts, when a value is no text
 *   say.english("library.gone")         the English text, for an error
 *   say.again(error.message)            such a text, in the person's language
 *   say.again(label, "people")          the same, only for what this app says
 *   say.marked(label, "people")         ... of an app that marks every name
 *   say.againParts(question.title)      ... of words and names { name } of Home
 *   say.request(text)                   ... of a request that Home puts to the person
 *   data-say="library.save"              the same for text in an HTML file
 *   data-say-title="library.close"       ... and for one of its attributes
 *
 * Which language: Home tells a frame in the frame's address, because a frame of
 * an app has no storage and needs the answer before it draws. The address says
 * nothing when the browser would choose the same. Home's own page says what the
 * person chose the last time
 * (home-language.js). Otherwise the browser decides.
 */
(function (root) {
  "use strict";
  // Two scripts of one page may load this file; the first one stays.
  if (root.elastosWords) return;

  const IN_ADDRESS = /[?&]elastos_language=([A-Za-z-]+)/;
  const RIGHT_TO_LEFT_TEST = "ar-XB";
  const LANGUAGES = Object.freeze(["en", "de", RIGHT_TO_LEFT_TEST]);
  // Text and attributes of an HTML file that a person sees or hears.
  const SEEN_ATTRIBUTES = [
    "title", "aria-label", "aria-description", "aria-valuetext", "aria-roledescription",
    "placeholder", "alt", "label", "value", "content",
  ];
  const MARKED = ["[data-say]", ...SEEN_ATTRIBUTES.map((name) => `[data-say-${name}]`)].join(",");
  const sentences = new Map();
  // Modules that draw nothing load this file too, where there is no page.
  const page = (() => { try { return root.document; } catch { return undefined; } })();
  let language = "en";
  let rules = null;
  let watcher = null;

  // The nearest language that Home speaks, or "" when it speaks none of them.
  function nearest(wanted) {
    for (const entry of wanted) {
      const tag = String(entry || "").toLowerCase();
      if (!tag) continue;
      const exact = LANGUAGES.find((name) => name.toLowerCase() === tag);
      if (exact) return exact;
      const base = LANGUAGES.find((name) => name === tag.split("-")[0]);
      if (base) return base;
    }
    return "";
  }

  function systemLanguages() {
    const known = root.navigator?.languages;
    return known?.length ? [...known] : [root.navigator?.language || ""];
  }

  const system = () => nearest(systemLanguages()) || "en";

  // The language of Home, or "" when only the browser can tell.
  function told() {
    if (!page) return "";
    const inAddress = IN_ADDRESS.exec(root.location?.search || "")?.[1];
    if (inAddress) return nearest([inAddress]);
    return root.parent === root ? nearest([root.elastosHomeLanguage]) : "";
  }

  function filled(text, values) {
    // {{wallet}} belongs to the page that fills it in itself.
    return text.replace(/(?<!\{)\{([A-Za-z_][A-Za-z0-9_]*)\}(?!\})/g, (whole, name) => {
      if (!values || !(name in values)) return whole;
      return `${values[name]}`;
    });
  }

  // The test language: each English word in Arabic letters, right to left, a
  // little longer than the word it stands for, with every form that Arabic has.
  // Nobody has to translate it, so it is always complete.
  const LETTERS = {
    a: "ا", b: "ب", c: "ث", d: "د", e: "ي", f: "ف", g: "غ", h: "ه", i: "ئ", j: "ج", k: "ك", l: "ل", m: "م",
    n: "ن", o: "و", p: "پ", q: "ق", r: "ر", s: "س", t: "ت", u: "ع", v: "ڤ", w: "ؤ", x: "خ", y: "ى", z: "ز",
  };
  const FORMS = ["zero", "one", "two", "few", "many", "other"];
  function mirrored(text) {
    // Commands, placeholders, markup, entities and addresses stay as they are.
    return text.split(/(`[^`]*`|\{+[A-Za-z_][A-Za-z0-9_]*\}+|<[^>]*>|&[#A-Za-z0-9]+;|[a-z]+:\/\/\S+)/).map((part, index) => (
      index % 2 ? part : part.replace(/[A-Za-z]+/g, (word) => {
        const letters = [...word.toLowerCase()].map((letter) => LETTERS[letter]).join("");
        return word.length > 4 ? `${letters}ـ${letters.slice(-1)}` : letters;
      }).replace(/\?/g, "؟").replace(/,/g, "،").replace(/;/g, "؛")
    )).join("");
  }
  function mirroredEntry(entry) {
    if (typeof entry === "string") return mirrored(entry);
    const forms = { by: entry.by };
    for (const form of FORMS) forms[form] = mirrored(form === "one" ? entry.one : entry.other);
    return forms;
  }

  function entryOf(key, code) {
    const known = sentences.get(key);
    if (!known) return null;
    if (code === RIGHT_TO_LEFT_TEST) return known[code] ||= mirroredEntry(known.en);
    return known[code] || known.en;
  }

  function form(entry, values, code) {
    if (typeof entry === "string") return entry;
    const amount = Number(values?.[entry.by]);
    if (code !== language || !rules) return entry[amount === 1 ? "one" : "other"];
    return entry[rules.select(amount)] ?? entry.other;
  }

  function say(key, values) {
    const entry = entryOf(key, language);
    // A page and its sentences come from one build, and a test holds them
    // together. A draft that has no key yet is said as it stands.
    if (!entry) return filled(String(key), values);
    return filled(form(entry, values, language), values);
  }

  // The same as a list of texts and values in the order of this language, for
  // a sentence that holds more than words: append(...say.parts(key, { name: node })).
  say.parts = (key, values) => {
    const entry = entryOf(key, language);
    const text = entry ? form(entry, values, language) : key;
    return text.split(/(?<!\{)(\{[A-Za-z_][A-Za-z0-9_]*\})(?!\})/).filter(Boolean).map((part) => {
      const name = /^\{(\w+)\}$/.exec(part)?.[1];
      return name && values && name in values ? values[name] : part;
    });
  };

  // The English sentence. A program that hands a text on or compares it keeps
  // it in English, and `say.again` puts it into the person's language at the end.
  say.english = (key, values) => {
    const entry = entryOf(key, "en");
    return entry ? filled(form(entry, values, "en"), values) : filled(String(key), values);
  };

  // An English text that another part of Home made, in the language of the
  // person. A text that Home does not know stays as it is.
  // With an area only its sentences count: what an app says, not what a
  // person wrote in it.
  const known = new Map();
  // The values that hold words of Home: why something failed, what to do next.
  // Any other value is a name, a search or a text that somebody wrote, and it
  // stays as it is, also when it is spelled like a word of Home.
  // The same list is in elastos-common/src/words.rs.
  const WORDS_OF_HOME = new Set([
    "action", "approval_effect", "cause", "change", "detail", "err", "error", "items", "kind", "message",
    "next", "note", "notice", "problem", "reason", "record", "sentence", "state", "status", "step",
    "summary", "was", "what", "why", "word",
  ]);
  const SENTENCE_END = /(?<=[.!?…؟])\s+(?=\S)/;
  // Sentences about a right of an app are short, and only say.againParts knows them.
  const ONLY_PARTS = "rights.";
  // What Home asks in Inbox and before an app does something: only say.request knows it.
  const ONLY_REQUESTS = "requests.";
  function learn(area) {
    const whole = new Map();
    const single = new Map();
    const open = [];
    const short = [];
    const each = (spelled, key, theirs) => {
      // A sentence that is appended begins with a space.
      const english = typeof spelled === "string" ? spelled.trim() : "";
      if (!english || !/\p{L}{2}/u.test(english.replace(/\{+\w+\}+/g, ""))) return;
      const holes = english.match(/(?<!\{)\{\w+\}(?!\})/g);
      if (holes) {
        const names = [];
        const pattern = english.split(/(?<!\{)(\{\w+\})(?!\})/).map((part) => {
          const name = /^\{(\w+)\}$/.exec(part)?.[1];
          if (!name) return part.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
          names.push(name);
          return "([\\s\\S]*?)";
        }).join("");
        // Two letters between two names are no sentence that can be known again.
        const form = { test: new RegExp(`^${pattern}$`), names, theirs, weight: english.replace(/\{\w+\}/g, "").length };
        if (english.replace(/\{\w+\}|\P{L}/gu, "").length < (area ? 3 : 6)) {
          // An app that marks its names can have shorter ones, where each value is a name or a number.
          if (area) short.push(form);
          return;
        }
        open.push(form);
        return;
      }
      if (!whole.has(english)) whole.set(english, theirs);
      const mine = english.split(SENTENCE_END);
      const other = typeof theirs === "string" ? theirs.split(SENTENCE_END) : [];
      if (mine.length > 1 && mine.length === other.length) mine.forEach((part, index) => { if (!single.has(part)) single.set(part, other[index]); });
    };
    for (const key of sentences.keys()) {
      if (area ? !key.startsWith(`${area}.`) : key.startsWith(ONLY_PARTS) || key.startsWith(ONLY_REQUESTS)) continue;
      const english = entryOf(key, "en");
      const theirs = entryOf(key, language);
      if (typeof english === "string") each(english, key, theirs);
      else for (const amount of ["one", "other"]) each(english[amount], key, theirs);
    }
    for (const forms of [open, short]) forms.sort((left, right) => right.weight - left.weight);
    return { language, size: sentences.size, whole, single, open, short };
  }
  function said(text, area = "", marked = false, depth = 0) {
    if (language === "en" || typeof text !== "string" || !text.trim() || depth > 3) return text;
    let learnt = known.get(area);
    if (learnt?.language !== language || learnt.size !== sentences.size) known.set(area, learnt = learn(area));
    const core = text.trim();
    const around = (made) => text.slice(0, text.indexOf(core)) + made + text.slice(text.indexOf(core) + core.length);
    const exact = learnt.whole.get(core) ?? learnt.single.get(core);
    if (exact !== undefined) return around((typeof exact === "string" ? exact : exact.other).trim());
    for (const { test, names, theirs } of learnt.open) {
      const match = test.exec(core);
      if (!match) continue;
      const values = {};
      names.forEach((name, index) => {
        const value = match[index + 1];
        values[name] ??= marked || WORDS_OF_HOME.has(name) ? innerSaid(value, name, area, marked, depth + 1) : value;
      });
      return around(filled(form(theirs, values, language), values).trim());
    }
    const parts = core.split(SENTENCE_END);
    if (parts.length < 2) return text;
    return around(parts.map((part) => said(part, area, marked, depth + 1)).join(" "));
  }

  // A value inside a sentence. What a right of Home is about can be a word
  // that Home has in another area, such as the name of a service. An app that
  // marks its names can put a size there.
  function innerSaid(value, name, area, marked, depth) {
    const own = said(value, area, marked, depth);
    if (own !== value || !marked || !area) return own;
    if (`${area}.` === ONLY_PARTS) return WORDS_OF_HOME.has(name) ? said(value, "", true, depth) : own;
    return sizeOf(value, known.get(area).short) ?? own;
  }

  // A size of one app, such as "4.5 MB": a sentence of it with numbers only.
  function sizeOf(text, ...lists) {
    for (const forms of lists) {
      for (const { test, names, theirs } of forms) {
        const match = test.exec(text);
        if (!match || !match.slice(1).every((value) => /^\d+$/.test(value))) continue;
        const values = Object.fromEntries(names.map((name, index) => [name, match[index + 1]]));
        return filled(form(theirs, values, language), values).trim();
      }
    }
    return null;
  }

  // [Only where Home draws an app itself: the builder leaves this out of every other page.
  // A short sentence of one app whose values are all held names, numbers or sizes.
  function saidShort(text, area) {
    if (language === "en" || typeof text !== "string" || !text.trim()) return text;
    let learnt = known.get(area);
    if (learnt?.language !== language || learnt.size !== sentences.size) known.set(area, learnt = learn(area));
    const core = text.trim();
    for (const { test, names, theirs } of learnt.short) {
      const match = test.exec(core);
      if (!match) continue;
      const held = match.slice(1).map((value) => (/^(?:\ue000\d+\ue001|\d+)$/.test(value) ? value : sizeOf(value, learnt.short, learnt.open)));
      if (held.includes(null)) continue;
      const values = Object.fromEntries(names.map((name, index) => [name, held[index]]));
      const at = text.indexOf(core);
      return text.slice(0, at) + filled(form(theirs, values, language), values).trim() + text.slice(at + core.length);
    }
    return text;
  }

  // The same for an app that puts every text of somebody's own choosing between
  // the marks U+2068 and U+2069. Such a text stays as it is, and the marks go.
  function saidMarked(text, area) {
    const theirs = [];
    const held = text.replace(/\u2068([^\u2069]*)\u2069?/g, (_, name) => `\u2068${theirs.push(name) - 1}\u2069`);
    return said(held, area, true).replace(/\u2068(\d+)\u2069/g, (_, at) => theirs[at]).replace(/[\u2068\u2069]/g, "");
  }

  // The same for a sentence of Home that comes as texts and names { name }.
  // The names stay as they are, in the order of this language.
  function saidParts(parts) {
    if (language === "en" || !Array.isArray(parts)) return parts;
    const names = [];
    // The two signs that hold a name are taken out of the words before.
    const held = parts.map((part) => (typeof part === "string" ? part.replace(/[\ue000\ue001]/g, "") : `\ue000${names.push(part) - 1}\ue001`)).join("");
    let made = said(held, ONLY_PARTS.slice(0, -1), true);
    if (made === held) made = said(held);
    if (made === held) return parts;
    return made.split(/(\ue000\d+\ue001)/).filter(Boolean).map((part) => {
      const at = /^\ue000(\d+)\ue001$/.exec(part)?.[1];
      return at === undefined ? part : names[at] ?? part;
    });
  }

  // Sentences of requests that only stand inside another one.
  const INNER = /^requests\.(?:do_|noun_|and$|asks_line$|publisher_key$|own_folder$|in_own_folder$|something_in$|in_library$|old_files$|everything_with$|one_with$|all_of_service$|the_service$|all_personal$|personal_|requested)/;
  const INNER_VALUES = new Set(["who", "place", "other", "what", "status", "reason"]);
  let requests = null;
  function learnRequests() {
    if (requests?.language === language && requests.size === sentences.size) return requests;
    const outer = { whole: new Map(), open: [] };
    const inner = { whole: new Map(), open: [] };
    const verbs = new Map();
    const nouns = new Map();
    for (const key of sentences.keys()) {
      if (!key.startsWith(ONLY_REQUESTS)) continue;
      const english = entryOf(key, "en");
      const theirs = entryOf(key, language);
      if (key.startsWith("requests.do_") && !english.includes("{")) { verbs.set(english, theirs); continue; }
      if (key.startsWith("requests.noun_")) { nouns.set(english, theirs); continue; }
      if (key === "requests.and" || key === "requests.asks_line") continue;
      const into = INNER.test(key) ? inner : outer;
      if (!english.includes("{")) { into.whole.set(english, theirs); continue; }
      const names = [];
      const pattern = english.split(/(\{\w+\})/).map((part) => {
        const name = /^\{(\w+)\}$/.exec(part)?.[1];
        if (!name) return part.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
        names.push(name);
        return ["count", "days", "number", "of"].includes(name) ? "(\\d+)" : "([\\s\\S]+?)";
      }).join("");
      into.open.push({ test: new RegExp(`^${pattern}$`), names, theirs, weight: english.replace(/\{\w+\}/g, "").length });
    }
    for (const { open } of [outer, inner]) open.sort((left, right) => right.weight - left.weight);
    return requests = { language, size: sentences.size, outer, inner, verbs, nouns };
  }
  function matchRequest(text, { whole, open }, depth = 0) {
    const exact = whole.get(text);
    if (exact !== undefined) return exact;
    for (const { test, names, theirs } of open) {
      const match = test.exec(text);
      // A value is no sentence of its own, unless it is a place with a dot in it.
      if (!match || match.slice(1).some((value, index) => names[index] !== "reason" && SENTENCE_END.test(value))) continue;
      const values = {};
      names.forEach((name, index) => {
        const value = match[index + 1];
        values[name] ??= INNER_VALUES.has(name) && depth < 3 ? innerValue(name, value, depth + 1) : value;
      });
      return filled(form(theirs, values, language), values);
    }
    return null;
  }
  function innerValue(name, value, depth) {
    const { inner, nouns } = learnRequests();
    if (name === "other") return nouns.get(value) ?? value;
    const own = matchRequest(value, inner, depth);
    if (own !== null) return own;
    if (name === "place") return value;
    const outer = matchRequest(value, learnRequests().outer, depth);
    return outer ?? said(value, "", true);
  }
  // "Read and write its own folder.": what an app asks for before it is installed.
  function asksLine(text) {
    const { inner, verbs } = learnRequests();
    if (!text.endsWith(".")) return null;
    const verb = (word) => {
      const other = /^use \(([^)]*)\)$/.exec(word);
      return other ? say("requests.do_use_of", { name: other[1] }) : verbs.get(word);
    };
    const words = [];
    let rest = text.slice(0, -1);
    for (;;) {
      const [, word, between, after] = /^([A-Za-z]+(?: through| \([^)]*\))?)(, | and | )([\s\S]+)$/.exec(rest) || [];
      const said = word && verb(word[0].toLowerCase() + word.slice(1));
      if (!said) return null;
      words.push(said);
      rest = after;
      if (between === " ") break;
    }
    const place = matchRequest(rest, inner);
    if (place === null) return null;
    const actions = words.length > 1 ? say("requests.and", { first: words.slice(0, -1).join(", "), last: words.at(-1) }) : words[0];
    return say("requests.asks_line", { actions: actions[0].toUpperCase() + actions.slice(1), place });
  }
  function oneRequest(text) {
    const { outer } = learnRequests();
    const exact = outer.whole.get(text);
    if (exact !== undefined) return exact;
    // A whole sentence that Home knows elsewhere goes before a short form here.
    let learnt = known.get("");
    if (learnt?.language !== language || learnt.size !== sentences.size) known.set("", learnt = learn(""));
    if (learnt.whole.has(text)) return null;
    return matchRequest(text, outer) ?? asksLine(text);
  }
  // A text of a request in the person's language, or the text as it is.
  function request(text) {
    if (language === "en" || typeof text !== "string" || !text.trim()) return text;
    const core = text.trim();
    const around = (made) => text.slice(0, text.indexOf(core)) + made + text.slice(text.indexOf(core) + core.length);
    if (core.includes("\n")) return around(core.split("\n").map((line) => request(line)).join("\n"));
    const whole = oneRequest(core);
    if (whole !== null) return around(whole);
    // Home's own sentences behind a request are said by themselves.
    const parts = core.split(SENTENCE_END);
    if (parts.length < 2) return text;
    const made = [];
    let found = false;
    for (let at = 0; at < parts.length;) {
      let end = Math.min(parts.length, at + 3);
      let one = null;
      for (; end > at && one === null; end -= 1) one = oneRequest(parts.slice(at, end).join(" "));
      if (one === null) { made.push(said(parts[at], "", true)); at += 1; continue; }
      found = true;
      made.push(one);
      at = end + 1;
    }
    return found ? around(made.join(" ")) : text;
  }
  // ]

  const squeezed = (text) => text.replace(/\s+/g, " ").trim();
  const stamped = new WeakMap();

  // Puts the sentences of this language into the marked elements of an HTML
  // file. What the page itself has written there since then stays.
  function fillElement(element) {
    const seen = stamped.get(element) || {};
    const put = (place, key, now, write) => {
      const english = entryOf(key, "en");
      if (typeof english !== "string") return;
      const current = squeezed(now);
      if (current !== squeezed(english) && current !== seen[place]) return;
      const text = say(key);
      if (current !== squeezed(text)) write(text);
      seen[place] = squeezed(text);
    };
    const keys = (element.getAttribute("data-say") || "").split(" ").filter(Boolean);
    if (keys.length) {
      const own = element.localName === "template" ? element.content : element;
      const texts = [...own.childNodes].filter((node) => node.nodeType === 3 && node.data.trim());
      texts.forEach((node, index) => {
        if (!keys[index]) return;
        put(`text ${index}`, keys[index], node.data, (text) => {
          node.data = /^\s*/.exec(node.data)[0] + text + /\s*$/.exec(node.data)[0];
        });
      });
    }
    for (const name of SEEN_ATTRIBUTES) {
      const key = element.getAttribute(`data-say-${name}`);
      if (key) put(name, key, element.getAttribute(name) || "", (text) => element.setAttribute(name, text));
    }
    stamped.set(element, seen);
  }

  function fill(within) {
    const from = within || page;
    if (!from?.querySelectorAll) return;
    if (from.matches?.(MARKED)) fillElement(from);
    from.querySelectorAll(MARKED).forEach(fillElement);
  }

  function watch() {
    // English stands in the HTML file already, so an English page does no work.
    if (watcher || language === "en" || typeof root.MutationObserver !== "function") return;
    watcher = new root.MutationObserver((changes) => {
      for (const change of changes) {
        // While the file is read, an element can come before its text.
        if (change.target.nodeType === 1 && change.target.matches(MARKED)) fillElement(change.target);
        for (const node of change.addedNodes) if (node.nodeType === 1) fill(node);
      }
    });
    watcher.observe(page, { childList: true, subtree: true });
  }

  // A part of a page that is built by itself writes English. What it writes
  // within `root` is said again at once; what a person wrote stays, and `except`
  // says where that is.
  const followed = [];
  function follow(root, area, except) {
    const last = new WeakMap();
    const again = (node, place, now, write) => {
      const seen = last.get(node) || {};
      const english = seen[place]?.shown === now ? seen[place].english : now;
      const shown = said(english, area);
      if (shown !== now) write(shown);
      seen[place] = { english, shown };
      last.set(node, seen);
    };
    const visit = (node) => {
      if (node.nodeType === 3) {
        if (!node.parentElement?.closest(except)) again(node, "text", node.data, (text) => { node.data = text; });
        return;
      }
      if (node.nodeType !== 1 || node.closest(except)) return;
      for (const name of ["title", "aria-label", "placeholder", "alt"]) {
        if (node.hasAttribute(name)) again(node, name, node.getAttribute(name), (text) => node.setAttribute(name, text));
      }
      node.childNodes.forEach(visit);
    };
    const all = () => visit(root);
    followed.push(all);
    new globalThis.MutationObserver((changes) => {
      for (const change of changes) {
        change.addedNodes.forEach(visit);
        if (change.type !== "childList") visit(change.target);
      }
    }).observe(root, { subtree: true, childList: true, characterData: true, attributes: true, attributeFilter: ["title", "aria-label", "placeholder", "alt"] });
    all();
  }

  const direction = () => (language === RIGHT_TO_LEFT_TEST ? "rtl" : "ltr");

  function apply() {
    rules = typeof Intl === "object" && Intl.PluralRules
      ? new Intl.PluralRules(language === RIGHT_TO_LEFT_TEST ? "ar" : language)
      : null;
    const html = page?.documentElement;
    if (!html) return;
    html.setAttribute?.("lang", language);
    if (direction() === "rtl") html.setAttribute?.("dir", "rtl");
    else html.removeAttribute?.("dir");
    fill(page);
    watch();
    followed.forEach((again) => again());
  }

  function notifyLanguage() {
    if (page && typeof root.CustomEvent === "function") {
      root.dispatchEvent(new root.CustomEvent("elastos:language", { detail: { language } }));
    }
  }

  // "auto" is the language of the browser. A language Home does not know
  // changes nothing.
  function set(wanted) {
    const next = wanted === "auto" ? system() : nearest([wanted]);
    if (!next || next === language) return language;
    language = next;
    apply();
    notifyLanguage();
    return language;
  }

  // The address of a frame, with the language that its page shall speak.
  function addressed(address) {
    if (language === system()) return address;
    const [, before, hash] = /^([^#]*)(#[\s\S]*)?$/.exec(address);
    return `${before}${before.includes("?") ? "&" : "?"}elastos_language=${language}${hash || ""}`;
  }

  // What the Runtime answers is English, also inside a record that it kept for
  // months. A page in another language loads the sentences of those answers
  // from Home alongside the first request. Redraw when the sentences arrive.
  let answers = null;
  const loadAnswers = () => (answers ||= import("@answers").then((module) => {
    root.elastosWords.add(module.default);
    followed.forEach((again) => again());
    if (language !== "en") notifyLanguage();
  }, () => {
    // Without them the answers stay English. The next one tries again.
    answers = null;
  }));

  root.elastosWords = Object.freeze({
    languages: LANGUAGES,
    add(more) {
      for (const [key, entry] of Object.entries(more)) {
        // A page's own words come as one text for each language, in this order.
        sentences.set(key, Array.isArray(entry) ? Object.fromEntries(entry.map((text, at) => [LANGUAGES[at], text])) : { ...entry });
      }
      // As a module this file runs when the whole page has been read, so nothing
      // changes there any more that would bring its texts up.
      if (language !== "en") fill(page);
      return root.elastosWords;
    },
    say,
    fill,
    follow,
    set,
    system,
    language: () => language,
    direction,
    // A step to the right, as this language counts it: from right to left the
    // next page, tab or pixel of a width lies to the left.
    along: (step) => (direction() === "rtl" ? -step : step),
    // For dates and numbers. Nothing when the browser's own language is the
    // language of the page: then its own ways of writing them stay.
    locale: () => {
      const own = String(systemLanguages()[0] || "").toLowerCase().split("-")[0];
      return own === language.toLowerCase().split("-")[0] || (!page && language === "en") ? undefined : language;
    },
    addressed,
    // For a page that gets what the Runtime said from another page of Home.
    answers: () => (language === "en" ? Promise.resolve() : loadAnswers()),
    has: (key) => sentences.has(key),
  });
  say.again = (text, area) => said(text, area);
  // [Only where Home draws an app itself: the builder leaves this out of every other page.
  say.marked = saidMarked;
  say.againParts = saidParts;
  say.request = request;
  say.short = saidShort;
  // ]
  root.say = say;

  language = told() || (page ? system() : "en");
  apply();

  if (!page || typeof root.addEventListener !== "function") return;
  // Home tells its open windows when the person chooses another language.
  root.addEventListener("message", (event) => {
    if (event.source !== root.parent || event.origin !== "null") return;
    const message = event.data || {};
    if (message.type === "elastos:ui-preference" && typeof message.preferences?.language === "string") {
      set(message.preferences.language);
    }
  });
  const asked = (target) => {
    try {
      const address = new root.URL(typeof target === "object" && target.url ? target.url : `${target}`, root.location.href);
      return address.host === root.location.host && address.pathname.startsWith("/api/");
    } catch {
      return false;
    }
  };
  // The request names the language, for the few answers that are pages. Any
  // page may set this header, so an app needs no further right for it.
  const named = (headers) => {
    const all = new root.Headers(headers || undefined);
    if (!all.has("accept-language")) all.set("accept-language", language);
    return all;
  };
  if (typeof root.fetch === "function" && typeof root.Headers === "function") {
    const send = root.fetch;
    root.fetch = function (target, options) {
      const own = options?.headers || (typeof target === "object" ? target?.headers : undefined);
      const answer = language === system()
        ? send.apply(this, arguments)
        : send.call(this, target, { ...options, headers: named(own) });
      if (language !== "en" && asked(target)) void loadAnswers();
      return answer;
    };
  }
  if (typeof root.XMLHttpRequest === "function") {
    const send = root.XMLHttpRequest.prototype.send;
    root.XMLHttpRequest.prototype.send = function (...body) {
      if (language !== system()) this.setRequestHeader("accept-language", language);
      return send.apply(this, body);
    };
  }
})(globalThis);
