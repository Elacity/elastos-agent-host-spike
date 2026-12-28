"""A market that exists only in this process, for path 22: the chain of path 5, with one paid item for sale.

It answers what Home asks before a person pays, takes the signed payment that Home sends, and shows the purchase in the
next block, when the test makes one. It speaks as Base does, because Home's Wallet signs for no chain that it does not
know, but only the test's Homes know these two servers, and the money on it is a number in this file. The signatures are
real: whoever signed a payment is who pays it.
"""
import threading
from types import SimpleNamespace

P = 2**256 - 2**32 - 977
N = 0xfffffffffffffffffffffffffffffffebaaedce6af48a03bbfd25e8cd0364141
G = (0x79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798,
     0x483ada7726a3c4655da4fbfc0e1108a8fd17b448a68554199c47d08ffb10d4b8)


def keccak256(data):
    """The hash of these chains. It is not the SHA-3 that Python has: its padding is another one."""
    word, state = 2**64 - 1, [0] * 25
    turn = lambda value, by: ((value << by) | (value >> (64 - by))) & word
    whole = bytearray(data) + bytearray(136 - len(data) % 136)
    whole[len(data)] ^= 1
    whole[-1] ^= 0x80
    for at in range(0, len(whole), 136):
        for lane in range(17):
            state[lane] ^= int.from_bytes(whole[at + 8 * lane:at + 8 * lane + 8], "little")
        seed = 1
        for _ in range(24):
            column = [state[x] ^ state[x + 5] ^ state[x + 10] ^ state[x + 15] ^ state[x + 20] for x in range(5)]
            state = [old ^ column[(lane + 4) % 5] ^ turn(column[(lane + 1) % 5], 1) for lane, old in enumerate(state)]
            x, y, moved = 1, 0, state[1]
            for step in range(1, 25):
                x, y = y, (2 * x + 3 * y) % 5
                moved, state[x + 5 * y] = state[x + 5 * y], turn(moved, step * (step + 1) // 2 % 64)
            for row in range(0, 25, 5):
                old = state[row:row + 5]
                for lane in range(5):
                    state[row + lane] = old[lane] ^ (~old[(lane + 1) % 5] & word & old[(lane + 2) % 5])
            for bit in range(7):
                if seed & 1:
                    state[0] ^= 1 << ((1 << bit) - 1)
                seed = (seed << 1 ^ 0x171) & 0xff if seed & 0x80 else seed << 1
    return b"".join(lane.to_bytes(8, "little") for lane in state[:4])


def rlp(value):
    """Bytes, a number or a list, written as a transaction is."""
    if isinstance(value, int):
        value = value.to_bytes((value.bit_length() + 7) // 8, "big")
    body, low = (b"".join(map(rlp, value)), 0xc0) if isinstance(value, list) else (value, 0x80)
    if low == 0x80 and len(body) == 1 and body[0] < 0x80:
        return body
    if len(body) < 56:
        return bytes([low + len(body)]) + body
    size = len(body).to_bytes((len(body).bit_length() + 7) // 8, "big")
    return bytes([low + 55 + len(size)]) + size + body


def fields(raw):
    """The nine fields of a signed payment. Anything that is not written in the one right way is refused."""
    found, at = [], 1 if raw[0] < 0xf8 else raw[0] - 0xf6
    while at < len(raw):
        first = raw[at]
        if first < 0x80:
            start, size = at, 1
        elif first < 0xb8:
            start, size = at + 1, first - 0x80
        else:
            start = at + first - 0xb6
            size = int.from_bytes(raw[at + 1:start], "big")
        found.append(raw[start:start + size])
        at = start + size
    assert len(found) == 9 and rlp(found) == raw, "not a signed payment"
    return found


def add(one, two):
    if not one or not two:
        return one or two
    if one[0] == two[0] and one[1] != two[1]:
        return None
    slope = (3 * one[0]**2 * pow(2 * one[1], -1, P) if one == two else (two[1] - one[1]) * pow(two[0] - one[0], -1, P)) % P
    x = (slope**2 - one[0] - two[0]) % P
    return x, (slope * (one[0] - x) - one[1]) % P


def times(point, number):
    total = None
    while number:
        if number & 1:
            total = add(total, point)
        point, number = add(point, point), number >> 1
    return total


def signer(raw):
    """(who signed this payment, for which chain), read from the signature itself."""
    parts = fields(raw)
    v, r, s = (int.from_bytes(part, "big") for part in parts[6:])
    chain, odd = divmod(v - 35, 2)
    digest = int.from_bytes(keccak256(rlp([*parts[:6], chain, 0, 0])), "big")
    y = pow(r**3 + 7, (P + 1) // 4, P)
    point = r, y if y % 2 == odd else P - y
    assert (point[1]**2 - r**3 - 7) % P == 0, "the signature is no signature"
    key = times(add(times(point, s), times(G, N - digest % N)), pow(r, -1, N))
    return "0x" + keccak256(b"".join(part.to_bytes(32, "big") for part in key))[12:].hex(), chain


word = lambda value: f"{int(value, 16) if isinstance(value, str) else value:064x}"
OPERATIVE, SELLER = "0x" + "0c" * 20, "0x" + "5e" * 20
GAS, GAS_PRICE = 100_000, 10**9
FEE = GAS * GAS_PRICE


def market(five, item, price, chain_id=8453):
    """The market's chain, made from the LocalChain of path 5."""
    gateway, ledger = five["GATEWAY"], five["CONTRACT"]

    class Market(five["LocalChain"]):
        def __init__(self):
            self.money, self.copies, self.waiting, self.mined = {}, 1000, [], {}
            self.busy = threading.RLock()
            super().__init__()

        def new_block(self):
            """The next block has every payment that waited. A payment that the contract refuses costs its fee only."""
            with self.busy:
                super().new_block()
                for paid in self.waiting:
                    good = paid.data == self.buy and paid.to == gateway and paid.value == price and self.copies > 0
                    self.money[paid.sender] -= FEE + (price if good else 0)
                    if good:
                        self.copies -= 1
                        self.money[SELLER] = self.money.get(SELLER, 0) + price
                        self.holders.add((paid.sender, item))
                    self.mined[paid.hash] = {
                        "transactionHash": paid.hash, "status": hex(good), "blockNumber": self.block["number"],
                        "blockHash": self.block["hash"], "from": paid.sender, "to": paid.to, "logs": []}
                self.waiting = []

        buy = "0xf7580ad9" + word(SELLER) + word(ledger) + word(item) + word(1) + word(price)

        def payments(self):
            """How many payments of this market's money were ever sent, in a block or not."""
            return len(self.waiting) + len(self.mined)

        def take(self, raw):
            raw = bytes.fromhex(raw[2:])
            (sender, chain), parts = signer(raw), fields(raw)
            nonce, gas_price, gas, _, value = (int.from_bytes(part, "big") for part in parts[:5])
            assert chain == chain_id and nonce == self.count(sender), "a payment for another chain, or sent before"
            assert (gas, gas_price) == (GAS, GAS_PRICE), "another fee than the one that Wallet showed"
            if self.money.get(sender, 0) < value + FEE:
                raise ValueError("insufficient funds for gas * price + value")
            paid = SimpleNamespace(sender=sender, to="0x" + parts[3].hex(), value=value, data="0x" + parts[5].hex(),
                                   hash="0x" + keccak256(raw).hex())
            self.waiting.append(paid)
            return paid.hash

        def count(self, sender):
            return sum(one.sender == sender for one in self.waiting) + sum(
                one["from"] == sender for one in self.mined.values())

        def read(self, to, data):
            """What the contracts say about the one item for sale. None: that is no question about it."""
            if data == "0x70611dd2" + word(ledger) + word(item) and to == gateway:
                return "0x" + word(OPERATIVE)
            if data == "0x997eab2d" + word(OPERATIVE) + word(1) and to == gateway:
                return "0x" + word(32) + word(1) + word(SELLER)
            if data == "0x6bd3a64b" + word(OPERATIVE) + word(1) + word(SELLER) and to == gateway:
                return "0x" + word(self.copies) + word(price) + word(0)
            # Wallet asks how many of its usual tokens an address has.
            return "0x" + word(0) if data.startswith("0x70a08231") else None

        def says(self, method, params):
            first = params[0] if params else None
            if method == "eth_chainId":
                return hex(chain_id)
            if method == "eth_blockNumber":
                return self.block["number"]
            if method == "eth_getBlockByNumber" and first in ("latest", "finalized", self.block["number"]):
                return self.block
            if method == "eth_call":
                return self.read(first["to"].lower(), first["data"].lower())
            if method == "eth_gasPrice":
                return hex(GAS_PRICE)
            if method == "eth_getBalance":
                return hex(self.money.get(first.lower(), 0))
            if method == "eth_getTransactionCount":
                return hex(self.count(first.lower()))
            if method == "eth_estimateGas":
                if self.money.get(first["from"].lower(), 0) < int(first["value"], 16):
                    raise ValueError("insufficient funds for transfer")
                return hex(GAS)
            if method == "eth_sendRawTransaction":
                return self.take(first)
            return None

        def answer(self, query, which=None):
            method, params = query["method"], query.get("params") or []
            result = {"jsonrpc": "2.0", "id": query["id"]}
            with self.busy:
                if method == "eth_getTransactionReceipt":
                    return {**result, "result": self.mined.get(params[0])}
                if method == "eth_getTransactionByHash":
                    sent = next((one for one in self.waiting if one.hash == params[0]), None)
                    known = {"hash": sent.hash, "from": sent.sender} if sent else None
                    return {**result, "result": known}
                try:
                    said = self.says(method, params)
                except ValueError as refused:
                    return {**result, "error": {"code": -32000, "message": str(refused)}}
                except AssertionError as wrong:
                    self.wrong.append(f"{method}: {wrong}")
                    return {**result, "error": {"code": -32000, "message": str(wrong)}}
                return {**result, "result": said} if said is not None else super().answer(query, which)

    return Market()


assert keccak256(b"").hex() == "c5d2460186f7233c927e7db2dcc703c0e500b653ca82273b7bfad8045d85a470", "the hash is wrong"
