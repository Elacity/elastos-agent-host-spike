"""The sentences that a Rust source file can say to a person, read from the file itself.

The page of refusals has to name every one of them, and a sentence that somebody adds later may not be missing from
it. So this reads the source as the compiler would: comments, tests, attributes and log lines say nothing to a person;
every other text of three words or more does, and so does a code such as `bundle_unsigned`.
Standard library only; macOS ships Python 3.9.
"""
import re

OPEN, CLOSE = "([{", ")]}"
# What these print goes to a log, to the compiler, or to a person who asked for it and is told that it worked.
QUIET = {"warn!", "info!", "debug!", "trace!", "error!", "println!", "print!", "eprintln!", "eprint!", "writeln!",
         "expect", "expect_err", "unreachable!", "panic!", "assert!", "assert_eq!", "assert_ne!", "debug_assert!", "include_str!",
         "include_bytes!", "include!", "concat!", "env!", "json!", "todo!", "span!", "instrument!"}
CODE = re.compile(r"[a-z][a-z0-9]*(?:_[a-z0-9]+)+")
ESCAPES = {"n": "\n", "t": "\t", "r": "\r", "0": "\0", '"': '"', "'": "'", "\\": "\\"}


class Token:
    __slots__ = ("kind", "text", "at")

    def __init__(self, kind, text, at):
        self.kind, self.text, self.at = kind, text, at


def unescape(text):
    def one(found):
        word = found.group(1)
        if word[0] == "\n":
            return ""  # a line that goes on: the compiler drops the break and the spaces after it
        if word[0] == "u":
            return chr(int(word[2:-1].replace("_", ""), 16))
        if word[0] == "x":
            return chr(int(word[1:], 16))
        return ESCAPES[word]
    return re.sub(r"\\(\n\s*|u\{[0-9a-fA-F_]+\}|x[0-9a-fA-F]{2}|.)", one, text, flags=re.S)


def tokens(source):
    """The file as names, texts and signs. Comments and spaces are left out."""
    at, end, found = 0, len(source), []
    raw = re.compile(r'(?:b|c)?r(#*)"')
    name = re.compile(r"[A-Za-z_][A-Za-z0-9_]*!?(?!=)")
    while at < end:
        sign = source[at]
        if sign.isspace():
            at += 1
        elif source.startswith("//", at):
            line = source.find("\n", at)
            at = end if line < 0 else line
        elif source.startswith("/*", at):
            depth, at = 1, at + 2
            while depth:
                step = re.compile(r"/\*|\*/").search(source, at)
                if not step:
                    raise ValueError("a comment without an end")
                depth, at = depth + (1 if step.group() == "/*" else -1), step.end()
        elif (start := raw.match(source, at)):
            stop = source.index('"' + start.group(1), start.end())
            found.append(Token("text", source[start.end():stop], at))
            at = stop + 1 + len(start.group(1))
        elif sign == '"' or (sign in "bc" and source.startswith('"', at + 1)):
            first = stop = source.index('"', at) + 1
            while source[stop] != '"':
                stop += 2 if source[stop] == "\\" else 1
            value = unescape(source[first:stop])
            kind = "text"
            if sign == "b":
                # A Rust byte string can hold binary data such as an image header.
                try:
                    value = value.encode("latin1").decode("utf-8")
                except UnicodeDecodeError:
                    kind = "binary"
            found.append(Token(kind, value, at))
            at = stop + 1
        elif sign == "'":
            letter = re.compile(r"'(?:\\(?:u\{[^}]*\}|x..|.)|[^\\'])'", re.S).match(source, at)
            found.append(Token("sign", "'", at))  # a letter, or the name of a lifetime; neither says anything
            at = letter.end() if letter else at + 1
        elif (word := name.match(source, at)):
            found.append(Token("name", word.group(), at))
            at = word.end()
        elif sign.isdigit():
            at = re.compile(r"[0-9][0-9A-Za-z_]*").match(source, at).end()
            found.append(Token("sign", "0", at))
        else:
            found.append(Token("sign", sign, at))
            at += 1
    return found


def closing(row, at):
    """The place of the sign that closes the one at `at`."""
    depth = 0
    for place in range(at, len(row)):
        if row[place].kind == "sign":
            depth += (row[place].text in OPEN) - (row[place].text in CLOSE)
            if depth == 0:
                return place
    raise ValueError("a bracket without an end")


def shipped(row):
    """The same file without its attributes, and without every item that only the tests have."""
    kept, at = [], 0
    while at < len(row):
        if row[at].kind == "sign" and row[at].text == "#" and at + 1 < len(row):
            start = at + 1 + (row[at + 1].text == "!")
            if start < len(row) and row[start].text == "[":
                stop = closing(row, start)
                words = [token.text for token in row[start:stop] if token.kind == "name"]
                at = stop + 1
                only_tests = words[:1] == ["test"] or (words[:1] == ["cfg"] and "test" in words and "not" not in words
                                                       and "any" not in words)
                if only_tests and start == at - (stop - start) - 1:
                    at = after_item(row, at)
                continue
        kept.append(row[at])
        at += 1
    return kept


def after_item(row, at):
    """Behind the item that starts here: its body in braces, or its semicolon, or the comma of a field."""
    while row[at].text == "#":
        at = closing(row, at + 1) + 1
    while at < len(row):
        sign = row[at].text if row[at].kind == "sign" else ""
        if sign == "{":
            return closing(row, at) + 1
        if sign in "([":
            at = closing(row, at) if sign else at
        elif sign in (";", ","):
            return at + 1
        elif sign in CLOSE and sign:
            return at
        at += 1
    return at


def sentences(source):
    """[(the text, the line it stands on)] of everything in this file that a person can be told."""
    row, inside, found = shipped(tokens(source)), [], []
    for at, token in enumerate(row):
        if token.kind == "sign" and token.text in OPEN:
            before = row[at - 1] if at else None
            inside.append(before.text if before and before.kind == "name" else "")
        elif token.kind == "sign" and token.text in CLOSE:
            if inside:
                inside.pop()
        elif token.kind == "text" and not QUIET.intersection(inside):
            text = " ".join(token.text.split())
            if len(text.split()) >= 3 or CODE.fullmatch(text):
                found.append((text, source.count("\n", 0, token.at) + 1))
    return found
