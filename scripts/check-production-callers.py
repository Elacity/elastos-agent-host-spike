#!/usr/bin/env python3
"""Fail when v3 code is built but the shipped program cannot reach it.

A call graph is read from the Rust source, starting at `main` of the shipped `elastos` binary and
built the way a release is built: no tests, default Cargo features only. Findings:

  dead-module      a source file whose functions nobody in the shipped program can reach
  dead-crate       a workspace library crate that no shipped binary depends on
  unreachable-fn   a v3 function (its file is in the config's `v3_files`) that cannot be reached
  entry-point      a v3 entry point in the config that is missing, unreachable or switched off
  fn-reference     `const _: T = some_function;` or `let _x = path::function;`: named, never called
  discard          `let _ = self.field()` or a tuple of fields: a value read only to throw it away
  allow-dead-code  allow/expect of dead_code or unused on code that ships
  test-only-item   `#[cfg(all(test, ...))]` on a module, or on an item of a v3 file, that is no test helper
  feature-gated    code behind a Cargo feature that the shipped build leaves off

Known cases are in scripts/production-callers-allow.json, each with an owner and a reason. That list
may only shrink: a listed case that is fixed must be removed, and `--base REF` refuses a new line.
One exchange is allowed, because it narrows the list: when a part of a listed dead file is connected, the
dead-module line of that file goes, and the functions that are still unreached get a line each. Each of them
must have been in that file on the base already.

REPORT ONLY for now: a public function that nobody in the shipped program reaches, in a file where something else
is reached. The ones of 22 Dec 2026 are in scripts/production-callers-unreached.txt. A new one is printed and fails
nothing while the core of v3 lands. The scoreboard owner sets UNREACHED_BLOCKS to True on the day the last core
check is on main, and then also refuses new lines in that file against --base.

  check-production-callers.py                check, exit 1 on a finding that is not listed
  check-production-callers.py --base REF     also refuse lines REF's list does not have
  check-production-callers.py --prune        remove the fixed lines from the list
  check-production-callers.py --unreached    every such public function, as that file lists them
  check-production-callers.py --json         every finding as JSON
  check-production-callers.py --why FILE:FN  how main reaches a function
  check-production-callers.py --entry-points only the v3 entry points, as a table

Limits, on purpose. The graph is read by name, not by the compiler, so CONNECTED means "no proof that it is
cut off" and never that a check works. It cannot know the type of x in `x.lock()`, follow a value, or decide
a condition such as `cfg!(test) && ready`; a function that is only named (`let _f: fn() = idle;`) can look
called; and it does not see a call that exists and never runs, such as one in the `else` of
`if !cfg!(test)`. Answering those needs the compiler or a trace
of the running program. It finds what was forgotten, not what was hidden on purpose: a change of the config
or of the allow-list is for the reviewer to read. Only scripts/v3-installed-binary-acceptance.sh, passed on
Mac ARM64, Linux ARM64 and Linux x86-64, closes a check.
"""
import argparse
import functools
import json
import re
import subprocess
import sys
import tempfile
from collections import defaultdict
from pathlib import Path

try:
    import tomllib
except ImportError:
    raise SystemExit("check-production-callers: needs Python 3.11 or later, to read Cargo.toml (tomllib). This is "
                     f"Python {sys.version.split()[0]}, so NOTHING WAS CHECKED here. GitHub and the Linux machines "
                     "have it.") from None

ROOT = Path(__file__).resolve().parent.parent
CONFIG = "scripts/production-callers.json"
ALLOW = "scripts/production-callers-allow.json"
UNREACHED = "scripts/production-callers-unreached.txt"
UNREACHED_BLOCKS = False

TOKEN = re.compile(r"""
    (?P<space>\s+) | (?P<line>//[^\n]*) | (?P<block>/\*)
  | (?P<raw>(?:br|cr|r)(?P<hash>\#*)"(?:.|\n)*?"(?P=hash))
  | (?P<str>[bc]?"(?:\\(?:.|\n)|[^"\\])*")
  | (?P<char>b?'(?:\\(?:u\{[0-9a-fA-F_]*\}|x..|.)|[^\\'\n])')
  | (?P<life>'\w+) | (?P<word>(?:r\#)?[^\W\d]\w*) | (?P<num>\d\w*(?:\.\d\w*)?)
  | (?P<path>::) | (?P<punct>.)
""", re.X)
COMMENT = re.compile(r"/\*|\*/")
OPEN, CLOSE = {"{", "(", "["}, {"}", ")", "]"}
MODIFIERS = {"pub", "async", "unsafe", "default", "extern", "const", "safe", "auto"}
KEYWORDS = set("""as break const continue crate else enum extern false fn for if impl in let loop match
    mod move mut pub ref return self Self static struct super trait true type unsafe use where while
    async await dyn""".split())
ITEMS = {"fn", "struct", "enum", "union", "trait", "impl", "mod", "use", "type", "static", "const",
         "macro_rules", "extern"}
HOOK = re.compile(r"(^|::)(set|take|run|note|kill|hold|injected|charge|arm)_|pause|hook|plant|trace|gate$|fault"
                  r"|observe|_pass|_checkpoint|_refuses?_")  # a lever that only a test pulls, not a feature
TEST_WORD = re.compile(r"test|fixture|falsifier|mock|fake|stub|harness")


class Tokens:
    """One file as parallel lists of token text, kind and line, comments left out."""

    def __init__(self, text):
        self.text, self.kind, self.line = [], [], []
        i, line = 0, 1
        match = TOKEN.match
        while i < len(text):
            found = match(text, i)
            kind, value = found.lastgroup, found.group()
            if kind == "hash":
                kind = "raw"
            if kind == "block":
                depth, end = 0, len(text)
                for mark in COMMENT.finditer(text, i):
                    depth += 1 if mark.group() == "/*" else -1
                    if not depth:
                        end = mark.end()
                        break
                value = text[i:end]
            elif kind not in ("space", "line"):
                self.text.append(value[2:] if kind == "word" and value.startswith("r#") else value)
                self.kind.append("str" if kind == "raw" else kind)
                self.line.append(line)
            line += value.count("\n")
            i += len(value)
        self.close = {}
        stack = []
        for index, (value, kind) in enumerate(zip(self.text, self.kind)):
            if kind != "punct":
                continue
            if value in OPEN:
                stack.append(index)
            elif value in CLOSE and stack:
                self.close[stack.pop()] = index


def cfg(text, i, end, features):
    """The cfg predicate at text[i] in a release build: (True, False or None for unknown, next)."""
    word = text[i]
    if i + 1 < end and word in ("all", "any", "not") and text[i + 1] == "(":
        parts, i = [], i + 2
        while text[i] != ")":
            value, i = cfg(text, i, end, features)
            parts.append(value)
            i += text[i] == ","
        if word == "not":
            return (None if parts[0] is None else not parts[0]), i + 1
        decisive = word == "any"
        if decisive in parts:
            return decisive, i + 1
        return (None if None in parts else not decisive), i + 1
    if i + 1 < end and text[i + 1] == "=":
        name = text[i + 2].strip('"')
        if word == "feature":
            return name in features, i + 3
        return (False if name == "windows" else None), i + 3
    # Releases are built for Linux and macOS.
    return {"test": False, "debug_assertions": False, "windows": False, "unix": True}.get(word), i + 1


class Item:
    __slots__ = ("kind", "name", "module", "owner", "trait", "file", "line", "refs", "methods",
                 "macro", "key")

    def __init__(self, kind, name, module, file, line, owner=None, trait=None):
        self.kind, self.name, self.module, self.file, self.line = kind, name, module, file, line
        self.owner, self.trait = owner, trait
        self.refs, self.methods = set(), set()
        self.key = "::".join(module + ((owner,) if owner else ()) + (name,))


class Module:
    def __init__(self, path, file, twin=None):
        """A twin is the same path under another cfg, such as `mod imp` for Linux and for macOS."""
        self.path, self.file, self.inline = path, file, False
        self.items, self.uses, self.globs, self.children = (
            (twin.items, twin.uses, twin.globs, twin.children) if twin else (defaultdict(list), {}, [], {}))


class Source:
    """Every item the shipped crates compile, plus the findings that need no call graph."""

    def __init__(self, root, v3):
        self.root, self.v3 = root, v3
        self.modules, self.items, self.findings = {}, [], {}
        self.by_name = defaultdict(list)       # free items
        self.methods = defaultdict(list)       # impl and trait functions
        self.impl_refs = defaultdict(list)     # type name -> impl header items
        self.strings = defaultdict(set)        # item -> string literals
        self.tokens = {}
        self.file_modules = defaultdict(list)

    def find(self, rule, file, name, line, text):
        key = f"{rule} {file} {name}"
        self.findings.setdefault(key, {"rule": rule, "file": file, "name": name, "line": line, "text": text})

    def load(self, crate, file, features):
        self.features = features
        self.module((crate,), file, file.parent, scan=True)

    def module(self, path, file, directory, scan=True):
        relative = file.relative_to(self.root).as_posix()
        if file not in self.tokens:
            self.tokens[file] = Tokens(file.read_text(encoding="utf-8"))
        module = self.modules[path] = Module(path, relative, self.modules.get(path))
        self.file_modules[relative].append(path)
        self.body(self.tokens[file], 0, len(self.tokens[file].text), module, directory, None, None)
        return module

    # -- attributes -------------------------------------------------------------------------------
    def attributes(self, tokens, i, end):
        """Read attributes at i: (next index, ships, only in tests, [(start, stop)])."""
        text, ships, test, spans = tokens.text, True, False, []
        while i < end and text[i] == "#":
            inner = text[i + 1] == "!"
            start = i + 1 + inner
            if start >= end or text[start] != "[":
                break
            stop = tokens.close.get(start, end - 1)
            name = text[start + 1]
            if name == "cfg" and text[start + 2] == "(":
                value, _ = cfg(text, start + 3, stop, self.features)
                if value is False:
                    ships = False
                    as_test = cfg_in_test(text, start + 3, stop, self.features)
                    test = test or as_test
            if name == "test" or (text[stop - 1] == "test" and "::" in text[start:stop]) \
                    or name in ("rstest", "test_case"):
                ships, test = False, True
            spans.append((start, stop))
            i = stop + 1
        return i, ships, test, spans

    def allocator_ships(self, tokens, spans):
        """True for #[global_allocator], or cfg_attr whose cfg holds in a release build."""
        text = tokens.text
        for start, stop in spans:
            if text[start + 1:stop] == ["global_allocator"]:
                return True
            if text[start + 1] != "cfg_attr" or start + 2 >= stop or text[start + 2] != "(":
                continue
            value, after = cfg(text, start + 3, stop, self.features)
            marked = text[after + 1:stop] == ["global_allocator", ")"]
            if value is True and after < stop and text[after] == "," and marked:
                return True
        return False

    def silencers(self, tokens, spans, file, name):
        """allow(dead_code) and friends on something that ships."""
        for start, stop in spans:
            words = tokens.text[start + 1:stop]
            if not {"allow", "expect"} & set(words):
                continue
            quiet = {"dead_code", "unused"} & set(words)
            if words[0] == "cfg_attr":
                value, _ = cfg(tokens.text, start + 3, stop, self.features)
                quiet = quiet and value is True
            if quiet:
                self.find("allow-dead-code", file, name, tokens.line[start],
                          "the compiler's dead-code warning is switched off here")

    def gated(self, tokens, spans, file, name, test, module=False):
        """An item left out of the shipped build that is not a test."""
        for start, stop in spans:
            words = tokens.text[start + 1:stop]
            if words[0] != "cfg":
                continue
            value, _ = cfg(tokens.text, start + 3, stop, self.features)
            if value is not False:
                continue
            off = [words[p + 2].strip('"') for p, word in enumerate(words[:-2])
                   if word == "feature" and words[p + 1] == "="
                   and words[p + 2].strip('"') not in self.features and words[max(0, p - 2)] != "not"]
            off = [feature for feature in off if not TEST_WORD.search(feature)]
            if off:
                self.find("feature-gated", file, name, tokens.line[start],
                          f"only built with the `{off[0]}` feature, which the shipped build leaves off")
            elif test and words[1:4] == ["(", "all", "("] and (module or file in self.v3) \
                    and not TEST_WORD.search(f"{file} {name}".lower()) and not HOOK.search(name.lower()):
                self.find("test-only-item", file, name, tokens.line[start],
                          "compiled only under `cargo test`; the shipped build leaves it out")

    # -- items ------------------------------------------------------------------------------------
    def body(self, tokens, i, end, module, directory, owner, trait):
        """The items in tokens[i:end]: a module, an impl block or a trait."""
        text, kind, close = tokens.text, tokens.kind, tokens.close
        file = module.file
        while i < end:
            i, ships, test, spans = self.attributes(tokens, i, end)
            if i >= end:
                return
            start, public = i, False
            while i < end and text[i] in MODIFIERS:
                if text[i] == "const" and not (text[i + 1] in ("fn", "unsafe", "async", "extern")):
                    break
                if text[i] == "extern" and text[i + 1] == "crate":
                    break
                public = public or text[i] == "pub"
                i += 1
                if i < end and text[i] == "(" and text[i - 1] == "pub":
                    i = close[i] + 1
                elif i < end and kind[i] == "str":
                    i += 1
            word = text[i] if i < end else ""
            if word not in ITEMS:
                if word == "{":  # extern "C" { ... }
                    i = close[i] + 1
                    continue
                if kind[i] == "word" and i + 1 < end and (text[i + 1] in ("!", "::")):
                    stop = self.end(tokens, i, end)
                    if ships and word == "include" and text[i + 3].endswith('.rs"'):
                        self.include(self.root / file, text[i + 3].strip('"'), module, directory)
                    if ships:
                        item = Item("macro-call", text[i], module.path, file, tokens.line[i])
                        self.scan(tokens, i, stop, item, module)
                        item.name = f"{text[i]}!:{tokens.line[i]}"
                        self.items.append(item)
                        self.impl_refs[""].append(item)
                    i = stop
                    continue
                i += 1
                continue
            stop = self.end(tokens, i, end)
            name = self.item_name(text, i, word)
            if not ships:
                if name != "use":
                    self.gated(tokens, spans, file, f"{owner}::{name}" if owner else name, test, word == "mod")
                i = stop
                continue
            self.silencers(tokens, spans, file, f"{owner}::{name}" if owner else name)
            line = tokens.line[start]
            if word == "use":
                # `use linux as platform` and `use macos as platform`: each system has its own, so both count.
                twin = any(text[a + 1:a + 3] == ["cfg", "("] and cfg(text, a + 3, b, self.features)[0] is None
                           for a, b in spans)
                self.use(tokens, i + 1, stop - 1, module, [], twin)
            elif word == "mod":
                self.child(tokens, i, stop, module, directory, name, spans)
            elif word == "impl":
                self.impl(tokens, i, stop, module, directory, spans)
            elif word == "extern":
                pass
            elif word == "const" and name == "_":
                self.const_reference(tokens, i, stop, file)
            else:
                item = Item(word, name, module.path, file, line, owner, trait)
                for a, b in spans:
                    self.scan(tokens, a, b, item, module, attribute=True)
                if word == "trait":
                    brace = self.brace(tokens, i, stop)
                    self.scan(tokens, i + 2, brace, item, module)
                    self.add(item, module)
                    if brace < stop:
                        self.body(tokens, brace + 1, close[brace], module, directory, name, name)
                else:
                    self.scan(tokens, i + 2, stop, item, module)
                    self.add(item, module)
                    # The program's allocator is called by every allocation, and by no line of code.
                    if word == "static" and self.allocator_ships(tokens, spans):
                        self.impl_refs[""].append(item)
            i = stop

    def add(self, item, module):
        self.items.append(item)
        if item.owner:
            self.methods[item.name].append(item)
        else:
            module.items[item.name].append(item)
            self.by_name[item.name].append(item)

    @staticmethod
    def item_name(text, i, word):
        if word == "impl":  # impl Drop for Guard
            words = []
            while text[i + 1] not in ("{", "where", ";"):
                i += 1
                words.append(text[i])
            return "impl " + re.sub(r"<.*>", "", "".join(f" {w} " if w == "for" else w for w in words))
        if word == "use":
            return "use"
        if word == "macro_rules":
            return text[i + 2]
        if word in ("static", "const") and text[i + 1] == "mut":
            return text[i + 2]
        return text[i + 1]

    @staticmethod
    def brace(tokens, i, end):
        """The `{` that opens the body of the item at i, or end."""
        while i < end:
            if tokens.text[i] == "{":
                return i
            i = tokens.close[i] + 1 if tokens.text[i] in ("(", "[") and tokens.kind[i] == "punct" else i + 1
        return end

    @staticmethod
    def end(tokens, i, end):
        """One past the last token of the item at i."""
        text, close, word = tokens.text, tokens.close, tokens.text[i]
        to_semicolon = word in ("use", "static", "const", "type")
        while i < end:
            value = text[i]
            if tokens.kind[i] == "punct":
                if value == ";":
                    return i + 1
                if value in OPEN:
                    i = close.get(i, end - 1) + 1
                    if value == "{" and not to_semicolon:
                        return i + 1 if i < end and text[i] == ";" else i
                    continue
            i += 1
        return end

    def child(self, tokens, i, stop, module, directory, name, spans):
        path = module.path + (name,)
        named = None
        for start, end in spans:
            if tokens.text[start + 1] == "path":
                named = tokens.text[start + 3].strip('"')
        brace = self.brace(tokens, i, stop)
        if brace < stop:
            child = self.modules[path] = Module(path, module.file, self.modules.get(path))
            module.children[name] = path
            child.inline = True
            self.body(tokens, brace + 1, tokens.close[brace], child, directory / name, None, None)
            return
        if named:
            file = (self.root / module.file).parent / named
            if module.inline:
                file = directory / named
            below = file.parent if file.name == "mod.rs" else file.parent
        else:
            file, below = directory / f"{name}.rs", directory / name
            if not file.is_file():
                file = directory / name / "mod.rs"
        if not file.is_file():
            return
        module.children[name] = path
        self.module(path, file, below)

    def include(self, file, name, module, directory):
        """include!("part.rs"): that file's items belong to this module."""
        part = file.parent / name
        if part not in self.tokens:
            self.tokens[part] = Tokens(part.read_text(encoding="utf-8"))
        tokens = self.tokens[part]
        here = Module(module.path, part.resolve().relative_to(self.root).as_posix(), module)
        self.body(tokens, 0, len(tokens.text), here, directory, None, None)

    def impl(self, tokens, i, stop, module, directory, spans):
        text = tokens.text
        brace = self.brace(tokens, i, stop)
        header = Item("impl", f"impl:{tokens.line[i]}", module.path, module.file, tokens.line[i])
        depth, names, trait, words = 0, [], None, []
        p = i + 1
        while p < brace:
            value = text[p]
            if value == "<" and text[p - 1] != "-":
                depth += 1
            elif value == ">" and text[p - 1] not in ("-", "="):
                depth -= 1
            elif not depth and value == "for":
                trait, words = (words[-1] if words else None), []
            elif not depth and value == "where":
                break
            elif not depth and tokens.kind[p] == "word" and value not in KEYWORDS:
                words.append(value)
            p += 1
        owner = words[-1] if words else (trait or "?")
        header.owner, header.trait = owner, trait
        self.scan(tokens, i + 1, brace, header, module)
        for a, b in spans:
            self.scan(tokens, a, b, header, module, attribute=True)
        self.items.append(header)
        self.impl_refs[owner].append(header)
        self.body(tokens, brace + 1, tokens.close.get(brace, stop), module, directory, owner, trait or "")

    def const_reference(self, tokens, i, stop, file):
        """const _: T = function;  `const _: () = assert!(..)` is a real compile-time check."""
        text = tokens.text
        equal = next((p for p in range(i, stop) if text[p] == "="), stop)
        value = [word for word in text[equal + 1:stop - 1] if word not in ("&", "(", ")", ",")]
        if text[i + 3:i + 5] == ["(", ")"] and "!" in value or "{" in value:
            return
        if value and all(word == "::" or re.fullmatch(r"\w+", word) for word in value):
            self.find("fn-reference", file, value[-1], tokens.line[i],
                      "named only in a `const _` so the compiler does not report it unused")

    def use(self, tokens, i, end, module, prefix, twin=False):
        """Record `use a::{b, c as d, e::*}`. A twin stands beside the same name for another system."""
        text, path = tokens.text, list(prefix)
        while i < end:
            value = text[i]
            if value == "{":
                stop, start, depth = tokens.close[i], i + 1, 0
                for p in range(i + 1, stop + 1):
                    if (text[p] == "," and not depth) or p == stop:
                        if start < p:
                            self.use(tokens, start, p, module, path, twin)
                        start = p + 1
                    depth += (text[p] in OPEN) - (text[p] in CLOSE)
                return
            if value == "*":
                module.globs.append(tuple(path))
                return
            if value == "as":
                if len(path) > 1 and path[-1] == "self":  # use a::{self as b}
                    path.pop()
                if text[i + 1] != "_":
                    before = module.uses.get(text[i + 1], []) if twin else []
                    module.uses[text[i + 1]] = before + [tuple(path)]
                return
            if value != "::":
                path.append(value)
            i += 1
        if path and path[-1] == "self":
            path.pop()
        if path:
            targets = module.uses.setdefault(path[-1], [])
            if twin or not targets:
                targets.append(tuple(path))

    # -- bodies -----------------------------------------------------------------------------------
    def scan(self, tokens, i, end, item, module, attribute=False):
        """Add every path, method call and string in tokens[i:end] to the item."""
        text, kind, close = tokens.text, tokens.kind, tokens.close
        strings = self.strings[item]
        while i < end:
            value, what = text[i], kind[i]
            if what == "punct":
                if value == "#" and i + 1 < end and text[i + 1] in ("[", "!"):
                    after, ships, test, spans = self.attributes(tokens, i, end)
                    if after == i:
                        i += 1
                        continue
                    where = f"{item.owner}::{item.name}" if item.owner else item.name
                    if not ships:
                        self.gated(tokens, spans, item.file, f"{where} (inside)", False)
                        i = self.statement(tokens, after, end)
                    else:
                        self.silencers(tokens, spans, item.file, f"{where} (inside)")
                        for a, b in spans:
                            self.scan(tokens, a, b, item, module, attribute=True)
                        i = after
                    continue
                i += 1
                continue
            if what == "str":
                strings.add(value)
                if attribute:
                    words = re.findall(r"\w+", value)
                    if words and re.fullmatch(r'"[\w:]+"', value):
                        item.refs.add(tuple(words))
                elif "{" in value:
                    for name in re.findall(r"\{([A-Z][A-Z0-9_]+)[:}]", value):
                        item.refs.add((name,))
                i += 1
                continue
            if what != "word":
                i += 1
                continue
            if value == "use" and not attribute and text[i - 1] in (";", "{", "}"):
                stop = self.end(tokens, i, end)
                self.use(tokens, i + 1, stop - 1, module, [])
                i = stop
                continue
            if value == "let" and text[i + 1].startswith("_") and text[i + 2] == "=":
                self.discard(tokens, i, end, item)
                stop = self.named_only(tokens, i + 3, end, item)
                if stop:
                    i = stop
                    continue
            if value == "cfg" and i + 1 < end and text[i + 1] == "!":
                stop = close[i + 2]
                for p in range(i + 3, stop):
                    if text[p] == "feature":
                        name = text[p + 2].strip('"')
                        if name not in self.features and not TEST_WORD.search(name):
                            self.find("feature-gated", item.file, item.name, tokens.line[i],
                                      f"answers no unless built with the `{name}` feature, which the "
                                      "shipped build leaves off")
                value, _ = cfg(text, i + 3, stop, self.features)
                never = value is False and text[i - 1] == "if" and text[stop + 1] == "{" \
                    or value is True and text[i - 2:i] == ["if", "!"] and text[stop + 1] == "{"
                i = close[stop + 1] + 1 if never else stop + 1  # that block never runs in the shipped program
                continue
            method = i and text[i - 1] == "."
            if method:
                if i + 1 < end and text[i + 1] in ("(", "::"):
                    item.methods.add(value)
                i += 1
                continue
            path = [value]
            while i + 2 < end and text[i + 1] == "::" and kind[i + 2] == "word":
                path.append(text[i + 2])
                i += 2
            if i + 2 < end and text[i + 1] == "::" and text[i + 2] == "<":  # a::<T>::b
                depth, p = 0, i + 2
                while p < end:
                    depth += (text[p] == "<") - (text[p] == ">" and text[p - 1] not in ("-", "="))
                    p += 1
                    if not depth:
                        break
                if p + 1 < end and text[p] == "::" and kind[p + 1] == "word":
                    item.refs.add(tuple(path) + (text[p + 1],))
            elif text[i - 2 * len(path) + 1] == "::" and len(path) == 1:  # <T as Trait>::name
                item.methods.add(value)
            if not (len(path) == 1 and value in KEYWORDS):
                item.refs.add(tuple(path))
            i += 1

    @staticmethod
    def statement(tokens, i, end):
        """One past the statement, field or arm at i that a cfg leaves out of the build."""
        text, close = tokens.text, tokens.close
        while i < end:
            value = text[i]
            if tokens.kind[i] == "punct":
                if value in (";", ","):
                    return i + 1
                if value in CLOSE:
                    return i
                if value in OPEN:
                    i = close.get(i, end - 1) + 1
                    if value == "{" and (i >= end or text[i] not in (".", "?", "else", ";", ",")):
                        return i
                    continue
            i += 1
        return end

    def named_only(self, tokens, i, end, item):
        """let _unused = Vault::lock;  names a function without calling it. The index after it, or None."""
        text, start = tokens.text, i
        while i < end and (tokens.kind[i] == "word" or text[i] == "::"):
            i += 1
        if i >= end or text[i] != ";" or "::" not in text[start:i] or not text[i - 1][:1].islower():
            return None
        self.find("fn-reference", item.file, text[i - 1], tokens.line[i],
                  "named in a `let _` that never calls it, so the compiler does not report it unused")
        return i

    def discard(self, tokens, i, end, item):
        """let _ = self.actor_did();  or  let _carried = (record.name, record.signature);"""
        text = tokens.text
        stop = next((p for p in range(i, end) if text[p] == ";"), end)
        value = text[i + 3:stop]
        if text[i + 1] != "_" and value[:1] != ["("]:
            return  # a named guard is held on purpose
        flat = " ".join(value)
        field = r"[a-z]\w* \. [a-z]\w*"
        if re.fullmatch(rf"\( {field}(?: , {field})* (?:, )?\)", flat) \
                or re.fullmatch(r"self \. [a-z]\w*(?: \( \))?", flat) and self.reads(value, item):
            self.find("discard", item.file, f"{item.owner + '::' if item.owner else ''}{item.name}",
                      tokens.line[i], f"reads `{''.join(value)[:60]}` only to throw it away")

    def reads(self, value, item):
        """self.name() where name is a plain getter: takes &self or self and returns a value."""
        name = value[2]
        if len(value) == 3:
            return True
        return name.endswith(("_did", "_id", "_key", "_principal", "_signature", "_proof"))


def cfg_in_test(text, i, end, features):
    """Whether the predicate could hold in a test build."""
    window = ["__on__" if word == "test" and (p + 1 >= end - i or text[i + p + 1] != "=") else word
              for p, word in enumerate(text[i:end])]
    window += [")"]
    value, _ = cfg(window, 0, len(window), features)
    return value is not False


# -- the graph ------------------------------------------------------------------------------------
class Graph:
    def __init__(self, source):
        self.source, self.known, self.globs = source, {}, {}
        self.crates = {path[0] for path in source.modules}
        self.types = {name for name, items in source.by_name.items()
                      if any(item.kind in ("struct", "enum", "union", "trait", "type") for item in items)}

    def spread(self, path):
        """The modules whose names `path` sees: itself, then every module it globs, and theirs."""
        if path not in self.globs:
            order, enums = [path], []
            for module in order:
                for target in self.source.modules[module].globs:
                    for kind, where in self.resolve(module, target, plain=True):
                        if kind == "item":
                            enums.append(where)
                        elif where in self.source.modules and where not in order:
                            order.append(where)
            self.globs[path] = order, enums
        return self.globs[path]

    def lookup(self, path, name, plain=False):
        """What `name` means inside module `path`: a list of ("module", path) and ("item", Item)."""
        if (path, name, plain) in self.known:
            return self.known[(path, name, plain)]
        self.known[(path, name, plain)] = []  # a `use` cycle ends here
        if path not in self.source.modules:
            return []
        modules, enums = ([path], []) if plain else self.spread(path)
        found = []
        for place in modules:
            module = self.source.modules[place]
            found += [("item", item) for item in module.items.get(name, ())]
            if name in module.children:
                found.append(("module", module.children[name]))
            for target in module.uses.get(name, []) if not found else []:
                if target != (name,):
                    found += self.resolve(place, target, plain)
                elif name in self.crates:
                    found.append(("module", (name,)))
            if found:
                break
        if not found and name[:1].isupper():
            found += [("item", item) for item in enums]
        self.known[(path, name, plain)] = found
        return found

    def resolve(self, path, segments, plain=False):
        segments = list(segments)
        crate = path[:1]
        first = segments[0] if segments else ""
        if first in ("crate", "$crate"):
            here, segments = [("module", crate)], segments[1:]
        elif first in ("self", "super"):
            at = path
            while segments and segments[0] in ("self", "super"):
                at = at[:-1] if segments[0] == "super" else at
                segments = segments[1:]
            here = [("module", at)]
        else:
            here = self.lookup(path, first, plain)
            if not here and first in self.crates:
                here = [("module", (first,))]
            segments = segments[1:]
        for segment in segments:
            after = []
            for kind, where in here:
                if kind == "module":
                    after += self.lookup(where, segment, plain)
                else:
                    after.append((kind, where))
                    names = {where.name}
                    if where.kind == "type":  # an alias has the methods of what it names
                        names |= {ref[-1] for ref in where.refs}
                    after += [("item", method) for method in self.source.methods.get(segment, ())
                              if method.owner in names or method.trait in names]
            here = after
        return here

    def reach(self, roots):
        """Every item reachable from the root items."""
        source, live, queue = self.source, set(), list(roots)
        live_types, live_methods, waiting = set(), set(), defaultdict(list)
        for items in source.methods.values():
            for item in items:
                waiting[item.owner].append(item)
        # `impl Trait for OutsideType<Ours>` belongs to the types of ours that it names.
        headers = defaultdict(list)
        for owner, items in source.impl_refs.items():
            for header in items if owner else ():
                names = [owner] if owner in self.types else \
                    [ref[-1] for ref in header.refs if ref[-1] in self.types] or [""]
                for name in names:
                    headers[name].append(header)
                    if owner not in self.types:
                        waiting[name] += [item for item in waiting[owner] if item.module == header.module]

        self.parent, current = {}, [None]

        def add(item):
            if item not in live:
                live.add(item)
                self.parent[item] = current[0]
                queue.append(item)

        def add_type(name):
            if name in live_types:
                return
            live_types.add(name)
            for header in headers.get(name, ()):
                add(header)
            for method in waiting.get(name, ()):
                if method.name in live_methods or method.trait:
                    add(method)

        def add_method(name):
            if name in live_methods:
                return
            live_methods.add(name)
            for method in source.methods.get(name, ()):
                if method.owner in live_types or method.owner == "?":
                    add(method)

        for item in source.impl_refs[""]:
            add(item)
        add_type("")
        for item in roots:
            live.add(item)
        while queue:
            item = current[0] = queue.pop()
            if item.kind in ("struct", "enum", "union", "trait", "type"):
                add_type(item.name)
            if item.owner:
                add_type(item.owner)
            for name in item.methods:
                add_method(name)
            for ref in item.refs:
                if ref[0] == "Self" and item.owner:
                    for method in source.methods.get(ref[-1], ()):
                        if method.owner == item.owner or method.trait == item.owner:
                            add(method)
                    continue
                for size in range(1, len(ref) + 1):
                    found = self.resolve(item.module, ref[:size])
                    for kind, where in found:
                        if kind == "item":
                            add(where)
                if not found and len(ref) > 1:
                    # An unresolved qualifier is an alias, a generic or an outside crate: by name.
                    owner = ref[-2]
                    for method in source.methods.get(ref[-1], ()):
                        if owner in (method.owner, method.trait) or (len(owner) <= 2 and method.trait):
                            add(method)
        return live


# -- Cargo ----------------------------------------------------------------------------------------
def manifest(path):
    """The few Cargo.toml facts this needs."""
    data = tomllib.loads(path.read_text(encoding="utf-8"))
    package = data["package"]["name"]
    deps, tables = {}, [data, *data.get("target", {}).values()]
    for name, dep in (pair for table in tables for pair in table.get("dependencies", {}).items()):
        if isinstance(dep, dict) and "path" in dep:
            deps[name] = {"path": (path.parent / dep["path"]).resolve(), "optional": dep.get("optional", False),
                          "default": dep.get("default-features", True), "features": dep.get("features", [])}
    bins = [{"path": entry.get("path") or ("src/main.rs" if entry["name"] == package else f"src/bin/{entry['name']}.rs"),
             "needs": set(entry.get("required-features", ()))} for entry in data.get("bin", ())]
    return {"name": package, "deps": deps, "features": data.get("features", {}), "lib": data.get("lib", {}).get("path"),
            "bins": bins or [{"path": "src/main.rs", "needs": set()}], "root": path.parent}


def enabled(features, wanted):
    """All features and optional dependencies that `wanted` switches on."""
    on, queue = set(), list(wanted)
    while queue:
        feature = queue.pop()
        if feature not in on:
            on.add(feature)
            queue += features.get(feature, [])
    return on


def closure(root, package):
    """The local crates a shipped package links, each with its enabled features."""
    crates, queue = {}, [((root / package).resolve(), ["default"])]
    while queue:
        directory, wanted = queue.pop()
        info = manifest(directory / "Cargo.toml")
        on = enabled(info["features"], wanted)
        known = crates.get(directory)
        if known and on <= known["on"]:
            continue
        info["on"] = on | (known["on"] if known else set())
        crates[directory] = info
        for name, dep in info["deps"].items():
            if dep["optional"] and f"dep:{name}" not in info["on"] and name not in info["on"]:
                continue
            passed = [f.split("/", 1)[1] for f in info["on"] if re.match(rf"{re.escape(name)}\??/", f)]
            queue.append((dep["path"], dep["features"] + passed + (["default"] if dep["default"] else [])))
    return crates


def used_by_modules(root, config, source, live, crate):
    """A crate for makers of connection modules, which Home loads and never links. It counts while the module named here
    uses it, and while the function of Home that answers such a module is reached."""
    for entry in config.get("for_modules", []):
        module, home = root / entry["used_by"], entry["answered_by"]
        name = Path(crate).name.replace("-", "_")
        if entry["crate"] == crate and module.is_file() and re.search(rf"\buse {name}::", module.read_text()):
            return any(item in live and (item.file, item.name) == (home["file"], home["fn"]) for item in source.items)
    return False


def analyse(root, config):
    """({finding key: finding}, [entry point rows])."""
    shipped = {}
    for package in config["shipped"]:
        for directory, info in closure(root, package).items():
            if directory in shipped:
                info["on"] |= shipped[directory]["on"]
            shipped[directory] = info
    for entry in config.get("loaded", []):
        for directory, info in closure(root, entry["crate"]).items():
            shipped.setdefault(directory, info)
    source = Source(root, set(config["v3_files"]))
    roots = []
    for directory, info in sorted(shipped.items()):
        crate = info["name"].replace("-", "_")
        library = directory / (info["lib"] or "src/lib.rs")
        if library.is_file():
            source.load(crate, library, info["on"])
    for package in config["shipped"]:
        info = shipped[(root / package).resolve()]
        # Cargo does not build a program whose required features are off, so its main() starts nothing.
        for path in [entry["path"] for entry in info["bins"] if entry["needs"] <= info["on"]]:
            crate = info["name"].replace("-", "_") + "#" + Path(path).stem
            source.load(crate, info["root"] / path, info["on"])
            roots += source.modules[(crate,)].items["main"]
    if not roots:
        raise SystemExit("check-production-callers: no main function found; the check cannot run")
    # A library that a shipped program brings and loads: the functions that are called in it begin a part of the graph.
    for entry in config.get("loaded", []):
        directory = (root / entry["crate"]).resolve()
        crate = shipped[directory]["name"].replace("-", "_")
        roots += [item for name in entry["exports"] for item in source.modules[(crate,)].items[name]]
    graph = Graph(source)
    live = graph.reach(roots)
    for entry in config.get("loaded", []):
        starter = entry["loaded_by"]
        if not any(item in live and (item.file, item.name) == (starter["file"], starter["fn"]) for item in source.items):
            source.find("dead-crate", entry["crate"], Path(entry["crate"]).name, 1,
                        f"{starter['fn']}, which loads it, is not reached from main")

    # A crate that no shipped program links.
    for folder in sorted((root / "elastos/crates").glob("*/Cargo.toml")):
        relative = folder.parent.relative_to(root).as_posix()
        if folder.parent.resolve() not in shipped and not used_by_modules(root, config, source, live, relative):
            source.find("dead-crate", relative, folder.parent.name, 1, "no shipped program links this crate")

    # A file none of whose functions is reached.
    by_file = defaultdict(list)
    for item in source.items:
        if item.kind == "fn":
            by_file[item.file].append(item)
    v3 = config["v3_files"]
    source.unreached = {}  # "file name": line
    for file, items in sorted(by_file.items()):
        reached = [item for item in items if item in live]
        if not reached:
            source.find("dead-module", file, Path(file).stem, 1,
                        f"none of its {len(items)} functions is reachable from the shipped program")
        elif file in v3:
            for item in items:
                if item not in live:
                    name = f"{item.owner}::{item.name}" if item.owner else item.name
                    source.find("unreachable-fn", file, name, item.line,
                                "no caller is reachable from the shipped program")
        else:
            lines = (root / file).read_text(encoding="utf-8").splitlines()
            for item in items:
                if item not in live and lines[item.line - 1].lstrip().startswith("pub "):
                    source.unreached[f"{file} {item.key}"] = item.line

    # The declared v3 entry points.
    index = defaultdict(list)
    for item in source.items:
        index[(item.file, f"{item.owner}::{item.name}" if item.owner else item.name)].append(item)
    text = {}
    rows = []
    components = json.loads((root / "components.json").read_text()) if (root / "components.json").is_file() else {}
    for entry in config["entry_points"]:
        why = None
        if "binary" in entry:
            name = entry["binary"]
            starter = entry.get("started_by") or {}
            if name not in components.get("external", {}):
                why = "not in components.json, so no Home installs it"
            elif not starter:
                why = "no function that starts it is named in the config (started_by)"
            elif not any(item in live for item in index.get((starter["file"], starter["fn"]), ())):
                why = f"{starter['fn']}, which starts it, is not reached from main"
            elif not any(f'"{name}"' in literal or f"/{name}" in literal
                         for item in index[(starter["file"], starter["fn"])] for literal in source.strings.get(item, ())):
                why = f"{starter['fn']} does not name this program, so it is not what starts it"
        else:
            name = entry["fn"]
            items = index.get((entry["file"], name))
            feature = entry.get("feature")
            if not items:
                if entry["file"] not in text:
                    path = root / entry["file"]
                    text[entry["file"]] = path.read_text() if path.is_file() else ""
                exists = re.search(rf"\bfn\s+{re.escape(name.split('::')[-1])}\b", text[entry["file"]])
                why = "left out of the shipped build by a cfg" if exists else "does not exist"
            elif not any(item in live for item in items):
                why = "exists, but nothing in the shipped program calls it"
            elif feature and not any(feature in info["on"] for info in shipped.values()):
                why = f"switched off: the shipped build leaves out the `{feature}` feature"
        rows.append({"check": entry["check"], "entry": name, "file": entry.get("file", "components.json"),
                     "state": "NOT CONNECTED" if why else "CONNECTED", "reason": why or "reached from main"})
        if why:
            source.find("entry-point", entry.get("file", "components.json"), name, 1, f"{entry['check']}: {why}")
    return source.findings, rows, (graph, live)


# -- the allow-list -------------------------------------------------------------------------------
def read_allow(text, where):
    entries = json.loads(text)["allowed"]
    problems = []
    for key, entry in entries.items():
        if not isinstance(entry, dict) or not str(entry.get("owner", "")).strip() \
                or len(str(entry.get("reason", "")).split()) < 3:
            problems.append(f"{where}: `{key}` needs an owner and a reason of three words or more")
    return entries, problems


def base_files(root, ref):
    """The list and the config at the merge base with ref, and that commit. None for a file it does not have yet."""
    def git(*args):
        return subprocess.run(["git", "-C", str(root), *args], capture_output=True, text=True)
    commit = git("rev-parse", "--verify", f"{ref}^{{commit}}")
    if commit.returncode:
        raise SystemExit(f"check-production-callers: cannot read the base commit {ref}; fetch it first")
    base = git("merge-base", commit.stdout.strip(), "HEAD").stdout.strip() or commit.stdout.strip()
    if git("cat-file", "-e", f"{base}:scripts").returncode:
        raise SystemExit(f"check-production-callers: cannot read the tree of {base}")
    shown = [git("show", f"{base}:{name}") for name in (ALLOW, CONFIG)]
    return [json.loads(file.stdout) if not file.returncode else None for file in shown] + [base]


def functions_at(root, commit, file):
    """The functions of one file at a commit, named as in the list. Read by the same parser, without its modules."""
    shown = subprocess.run(["git", "-C", str(root), "show", f"{commit}:{file}"], capture_output=True, text=True)
    if shown.returncode:
        return set()
    with tempfile.TemporaryDirectory() as folder:
        folder = Path(folder).resolve()
        (folder / "file.rs").write_text(shown.stdout, encoding="utf-8")
        source = Source(folder, set())
        source.load("base", folder / "file.rs", set())
    return {f"{item.owner}::{item.name}" if item.owner else item.name for item in source.items if item.kind == "fn"}


def narrowed(key, before, allowed, findings, existed):
    """Whether this new line only names what is left of a dead file that the base listed as a whole.

    `existed(file)` gives the functions of that file on the base."""
    finding = findings.get(key)
    if not finding or finding["rule"] != "unreachable-fn":
        return False
    file = finding["file"]
    whole = [old for old in before if old.startswith(f"dead-module {file} ")]
    return bool(whole) and not any(old in allowed for old in whole) and finding["name"] in existed(file)


def weaker(root, before, config):
    """Where the config checks less than it did. Adding checks is always fine."""
    def count(entries, check):
        return len({(entry.get("file"), entry.get("fn"), entry.get("binary"))
                    for entry in entries if entry["check"] == check})
    for check in sorted({entry["check"] for entry in before["entry_points"]}):
        if count(config["entry_points"], check) < count(before["entry_points"], check):
            yield f"{CONFIG}: {check} has fewer entry points than before; rename one, never drop one"
    for file in sorted(set(before["v3_files"]) - set(config["v3_files"])):
        if (root / file).is_file():
            yield f"{CONFIG}: {file} is no longer in v3_files, but the file is still there"
    components = json.loads((root / "components.json").read_text()).get("external", {})
    for package in sorted(set(config["shipped"]) - set(before["shipped"])):
        if Path(package).name not in components:
            yield f"{CONFIG}: {package} is new in shipped, but components.json does not ship it"


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--root", type=Path, default=ROOT)
    parser.add_argument("--base", help="refuse allow-list lines that this commit's list does not have")
    parser.add_argument("--json", action="store_true")
    parser.add_argument("--prune", action="store_true", help="remove the lines of the list that are fixed")
    parser.add_argument("--unreached", action="store_true")
    parser.add_argument("--entry-points", action="store_true")
    parser.add_argument("--why", metavar="FILE:FUNCTION", help="show how main reaches a function, or that it does not")
    options = parser.parse_args(argv)
    root = options.root.resolve()
    config = json.loads((root / CONFIG).read_text())
    findings, rows, (graph, live) = analyse(root, config)
    if options.why:
        file, name = options.why.rsplit(":", 1)
        for item in graph.source.items:
            if item.file.endswith(file) and item.name == name.split("::")[-1]:
                print(f"{item.file}:{item.line} {item.key}: {'reachable' if item in live else 'NOT REACHABLE'}")
                while item in graph.parent and graph.parent[item]:
                    item = graph.parent[item]
                    print(f"    from {item.file}:{item.line} {item.kind} {item.key}")
        return 0
    unreached = graph.source.unreached
    if options.unreached:
        print("\n".join(sorted(unreached)))
        return 0
    if options.json:
        print(json.dumps({"entry_points": rows, "findings": findings}, indent=1, sort_keys=True))
        return 0
    if options.entry_points:
        for row in rows:
            print(f"{row['check']:<10} {row['state']:<14} {row['entry']:<48} {row['reason']}")
        return 0
    if options.prune:
        lines = (root / ALLOW).read_text().splitlines()
        fixed = [f"  {json.dumps(key)}: " for key in set(json.loads("\n".join(lines))["allowed"]) - set(findings)]
        kept = [line for line in lines if not line.startswith(tuple(fixed) or ("\0",))]
        kept[-3] = kept[-3].rstrip(",") if kept[-3].startswith("  ") else kept[-3]
        (root / ALLOW).write_text("\n".join(kept) + "\n")
        print(f"removed {len(lines) - len(kept)} fixed lines from {ALLOW}")
        return 0
    allowed, problems = read_allow((root / ALLOW).read_text(), ALLOW)
    for key in sorted(set(findings) - set(allowed)):
        found = findings[key]
        problems.append(f"{found['file']}:{found['line']}: {found['rule']}: {found['name']}: {found['text']}")
    for key in sorted(set(allowed) - set(findings)):
        problems.append(f"{ALLOW}: `{key}` is fixed; remove its line (--prune does it; the list may only shrink)")
    if options.base:
        before, old_config, base = base_files(root, options.base)
        existed = functools.lru_cache(maxsize=None)(lambda file: functions_at(root, base, file))
        problems += weaker(root, old_config, config) if old_config else []
        for key in sorted(set(allowed) - set(before["allowed"] if before else allowed)):
            if narrowed(key, before["allowed"], allowed, findings, existed):
                continue
            problems.append(f"{ALLOW}: `{key}` is a new line; connect the code instead (the list may only shrink)")
    known = {line for line in ((root / UNREACHED).read_text().splitlines() if (root / UNREACHED).is_file() else ())
             if line and not line.startswith("#")}
    for name in sorted(set(unreached) - known):
        file, function = name.split(" ", 1)
        new = f"{file}:{unreached[name]}: new public function that the shipped program never reaches: {function}"
        if UNREACHED_BLOCKS:
            problems.append(new)
        else:
            print(f"report only: {new}")
    for problem in problems:
        print(problem)
    connected = sum(row["state"] == "CONNECTED" for row in rows)
    print(f"check-production-callers: {len(problems)} problems; {len(allowed)} known cases listed; "
          f"{connected} of {len(rows)} v3 entry points connected; report only: {len(set(unreached) - known)} new and "
          f"{len(set(unreached) & known)} known public functions that nobody reaches")
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
