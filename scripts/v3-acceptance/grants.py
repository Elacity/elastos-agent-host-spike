"""A permission as Home keeps it, read and signed by this test itself, so that exactly one thing about it can be wrong."""
import base64
import dataclasses
import hashlib
import os
import struct

from v3home import NoResult

# Ed25519 as RFC 8032 writes it down. Slow and open to anybody who measures it: for test keys only.
P = 2 ** 255 - 19
L = 2 ** 252 + 27742317777372353535851937790883648493
D = -121665 * pow(121666, P - 2, P) % P
Y = 4 * pow(5, P - 2, P) % P


def x_of(y):
    square = (y * y - 1) * pow(D * y * y + 1, P - 2, P) % P
    x = pow(square, (P + 3) // 8, P)
    if (x * x - square) % P:
        x = x * pow(2, (P - 1) // 4, P) % P
    return x if x % 2 == 0 else P - x


BASE = (x_of(Y), Y, 1, x_of(Y) * Y % P)


def add(one, two):
    a, b = (one[1] - one[0]) * (two[1] - two[0]) % P, (one[1] + one[0]) * (two[1] + two[0]) % P
    c, d = 2 * one[3] * two[3] * D % P, 2 * one[2] * two[2] % P
    e, f, g, h = b - a, d - c, d + c, b + a
    return e * f % P, g * h % P, f * g % P, e * h % P


def times(number, point=BASE):
    result = (0, 1, 1, 0)
    while number:
        if number & 1:
            result = add(result, point)
        point, number = add(point, point), number >> 1
    return result


def packed(point):
    back = pow(point[2], P - 2, P)
    return ((point[1] * back % P) | (point[0] * back % P & 1) << 255).to_bytes(32, "little")


def secret(seed):
    long = hashlib.sha512(seed).digest()
    return int.from_bytes(long[:32], "little") & (1 << 254) - 8 | 1 << 254, long[32:]


def public(seed):
    return packed(times(secret(seed)[0]))


def sign(seed, message):
    number, prefix = secret(seed)

    def digest(*parts):
        return int.from_bytes(hashlib.sha512(b"".join(parts)).digest(), "little") % L
    once = digest(prefix, message)
    first = packed(times(once))
    return first + ((once + digest(first, public(seed), message) * number) % L).to_bytes(32, "little")


@dataclasses.dataclass
class Grant:
    """`CapabilityToken` of the Runtime, version 2, in the order in which it is stored."""
    id: bytes
    program: str
    issuer: bytes
    resource: str
    action: int
    epoch: int
    delegatable: bool
    classification: object
    uses: object
    issued: tuple
    expiry: object
    signature: bytes
    principal: object

    @classmethod
    def read(cls, stored):
        try:
            data, at, version = base64.b64decode(stored, validate=True), 0, "unknown"
        except ValueError as error:
            raise NoResult(f"this test cannot read a kept permission: {error}") from error

        def take(form):
            nonlocal at
            values = struct.unpack_from("<" + form, data, at)
            at += struct.calcsize("<" + form)
            return values[0] if len(values) == 1 else values

        def text():
            return take(f"{take('Q')}s").decode()

        def maybe(read):
            return read() if take("B") else None
        try:
            version = take("B")
            grant = version == 2 and cls(
                take("16s"), text(), take("32s"), text(), take("I"), take("Q"), bool(take("B")),
                maybe(lambda: take("B")), maybe(lambda: take("I")), take("QQ"), maybe(lambda: take("QQ")),
                base64.b64decode(text()), maybe(text))
        except (struct.error, ValueError, TypeError) as error:
            raise NoResult(f"this test cannot read a kept permission of version {version}: {error}") from error
        if not grant or at != len(data) or grant.stored() != stored:
            raise NoResult(f"this test does not read a kept permission of version {version} as Home does")
        return grant

    def stored(self):
        def text(value):
            raw = value.encode()
            return struct.pack("<Q", len(raw)) + raw

        def maybe(value, write):
            return b"\0" if value is None else b"\1" + write(value)
        return base64.b64encode(b"".join((
            b"\2", self.id, text(self.program), self.issuer, text(self.resource),
            struct.pack("<IQB", self.action, self.epoch, self.delegatable),
            maybe(self.classification, lambda value: struct.pack("<B", value)),
            maybe(self.uses, lambda value: struct.pack("<I", value)), struct.pack("<QQ", *self.issued),
            maybe(self.expiry, lambda value: struct.pack("<QQ", *value)),
            text(base64.b64encode(self.signature).decode()), maybe(self.principal, text)))).decode()

    def signed(self, seed):
        """The same permission with the signature of this key. Who it says has issued it stays as it is."""
        def text(value):
            raw = value.encode()
            return struct.pack("<Q", len(raw)) + raw

        def maybe(value, write):
            return b"\0" if value is None else b"\1" + write(value)
        message = hashlib.sha256(b"".join((
            b"\2", self.id, text(self.program), maybe(self.principal, text), self.issuer, text(self.resource),
            struct.pack("<BQB", self.action, self.epoch, self.delegatable),
            maybe(self.classification, lambda value: struct.pack("<B", value)),
            maybe(self.uses, lambda value: struct.pack("<I", value)), struct.pack("<QQ", *self.issued),
            maybe(self.expiry, lambda value: struct.pack("<QQ", *value))))).digest()
        return dataclasses.replace(self, signature=sign(seed, message))


def with_one_fault(stored, seed):
    """{what is wrong: the permission}. `seed` is the key that Home signs with. Each one has a single fault."""
    grant, other = Grant.read(stored), os.urandom(32)
    assert grant.issuer == public(seed), "Home's kept permission does not name Home's own key"
    if grant.signed(seed).stored() != stored:
        raise NoResult("this test does not sign a permission as Home does, so its faults would prove nothing")
    return {"signed with another key, although it names Home's own": grant.signed(other).stored(),
            "signed with Home's own key, but naming another": dataclasses.replace(grant, issuer=public(other)).signed(seed).stored()}
