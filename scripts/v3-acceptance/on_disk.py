"""Look for a secret on the disk, whatever the file is called and in whatever form it was written.

The forms: the bytes themselves, hex, base64 (both alphabets, also in the middle of something longer), a list of decimal
numbers as JSON writes bytes, and any of these inside another one. A compressed copy is not found, nor one that somebody
encrypted: this test cannot open those either.
"""
import base64
import hashlib
import os
import re
from pathlib import Path

from v3home import NoResult

HEX = re.compile(rb"[0-9a-fA-F]{16,}")
# One sign at a time: with `[\r\n]+` in here a letter before thirty empty lines, as in Home's program, took half an hour.
BASE64 = re.compile(rb"[A-Za-z0-9+/_\-](?:[A-Za-z0-9+/_\-]|\\?[\r\n]){14,}[A-Za-z0-9+/_\-]")
NUMBERS = re.compile(rb"\d{1,3}(?:\s*,\s*\d{1,3}){7,}")
# Bytes above 127, and what lies less than 32 bytes between two of them. 32 random bytes hold such a byte, but for one
# time in four thousand million, so plain text needs no look at each of its places.
NOT_TEXT = re.compile(rb"[\x80-\xff](?:[\x00-\x7f]{0,31}[\x80-\xff])*")


def forms(data, depth=2):
    """These bytes, and what every part of them means that is hex, base64 or a list of numbers."""
    yield data
    if not depth:
        return
    parts = []
    for run in HEX.findall(data):
        parts += [bytes.fromhex(text[:len(text) // 2 * 2].decode()) for text in (run, run[1:])]
    for run in BASE64.findall(data):
        run = re.sub(rb"[\\\r\n]", b"", run).replace(b"-", b"+").replace(b"_", b"/")
        for start in range(4):  # it may begin anywhere in a longer text
            text = run[start:]
            text = text[:-1] if len(text) % 4 == 1 else text
            parts.append(base64.b64decode(text + b"=" * (-len(text) % 4)))
    for run in NUMBERS.findall(data):
        numbers = [int(number) for number in run.split(b",")]
        if max(numbers) < 256:
            parts.append(bytes(numbers))
    for part in parts:
        yield from forms(part, depth - 1)


def below(top):
    """Every path below this folder, as `Path.rglob("*")` gives them. Home puts folders away while it runs: one that went
    between two looks is no error. One that cannot be read is no result."""
    for folder, folders, files in os.walk(top, onerror=searched):
        for name in folders + files:
            yield Path(folder, name)


def searched(error):
    if not isinstance(error, FileNotFoundError):
        raise NoResult(f"part of the disk could not be searched: {error}")


def holds(*secrets):
    """A question for Disk.find: whether one of these is in there."""
    return lambda data: any(secret in data for secret in secrets)


def windows(right):
    """The same for a key that nobody told this test: right(32 bytes) says whether these are it."""
    def ask(data):
        for run in NOT_TEXT.finditer(data):
            start, end = max(0, run.start() - 31), min(len(data), run.end() + 31)
            if any(right(data[at:at + 32]) for at in range(start, end - 31)):
                return True
        return False
    return ask


def made_of(fingerprints):
    """right() for windows(): the key with one of these SHA-256 fingerprints."""
    known = {bytes.fromhex(fingerprint) for fingerprint in fingerprints}
    return lambda window: hashlib.sha256(window).digest() in known


class Disk:
    """Everything below these folders, names included. Content that was looked at once for a question is not looked at
    again for it, whatever file it is in. A part that this test cannot read is no result."""

    def __init__(self, *folders):
        self.folders, self.clean, self.old = folders, {}, set()

    def files(self):
        """(name, content or None for a folder, a link or a socket) of everything that is there now."""
        for top in self.folders:
            for folder, folders, files in os.walk(top, onerror=searched):
                for name in folders + files:
                    path = os.path.join(folder, name)
                    try:
                        plain = name not in folders and os.path.isfile(path) and not os.path.islink(path)
                        content = Path(path).read_bytes() if plain else None
                    except FileNotFoundError:
                        continue  # it went away while we looked
                    yield os.path.relpath(path, self.folders[0]), content

    def older(self):
        """What is there now is older than the secrets to look for, so only what changes from here on can hold them."""
        self.old |= {hashlib.sha256(content).digest() for _, content in self.files() if content is not None}

    def find(self, name, ask):
        """The files whose name or content holds what ask() looks for. `name` says which question this is."""
        found, clean = [], self.clean.setdefault(name, set())
        for path, content in self.files():
            seen = hashlib.sha256(content).digest() if content is not None else None
            if any(map(ask, forms(os.path.basename(path).encode(errors="surrogateescape")))):
                found.append(path)
            elif content is not None and seen not in clean and seen not in self.old:
                if any(map(ask, forms(content))):
                    found.append(path)
                else:
                    clean.add(seen)
        return found
