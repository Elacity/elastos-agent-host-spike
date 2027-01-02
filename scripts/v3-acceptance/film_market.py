"""A market for films that exists only in this process: the chain of path 5 and the signatures of local_market.py.

Several films can be on sale in one channel. A signed instruction of a maker puts a film up, and a signed payment of a
buyer gives that buyer the film. Each instruction goes into a block at once, and twelve more blocks follow it, so Home
sees it settled. Each block keeps what the contracts held then, and a question about an older block gets that answer.
"""
import copy
import threading
import time
from types import SimpleNamespace

from local_market import EMITTER, EXTRA_CHARGE, FEE, GAS, GAS_PRICE, MOST_EXTRA, argument, fields, keccak256, padded, signer, word

STORE = "0x" + "0d" * 20
RIGHTS = "0x54d42821"  # hasAccessByContentId(address, bytes16)
ACCESS_FILE = f"{1:064x}.json"
SETTLED = 12


def number(data, at):
    return int(data[10 + 64 * at:74 + 64 * at], 16)


def address(data, at):
    return "0x" + data[34 + 64 * at:74 + 64 * at]


def content(data, at):
    return data[10 + 64 * at:42 + 64 * at]


class Reverted(Exception):
    pass


def film_market(five, chain_id=8453):
    gateway, ledger = five["GATEWAY"], five["CONTRACT"]

    class Films(five["LocalChain"]):
        def __init__(self):
            self.money, self.makers, self.films = {}, set(), {}
            self.blocks, self.states, self.mined, self.sent = {}, {}, {}, {}
            self.rights = []  # (wallet, item, yes) for each question about rights
            self.busy = threading.RLock()
            super().__init__()

        def new_block(self, paid=()):
            with self.busy:
                super().new_block()
                self.blocks[self.height] = dict(self.block, transactions=[one.hash for one in paid])
                for one in paid:
                    self.settle(one)
                self.states[self.height] = (copy.deepcopy(self.films), frozenset(self.holders)) if paid or not self.states \
                    else self.states[self.height - 1]

        def settle(self, paid):
            logs, done = [], False
            self.money[paid.sender] -= FEE
            if paid.to == ledger and paid.data.startswith("0x47cbeeb4"):
                film = self.make(paid)
                logs, done = self.told(film), True
            elif paid.to == gateway and paid.data.startswith("0xf7580ad9"):
                film = self.films.get(number(paid.data, 2))
                wanted = film and "0xf7580ad9" + word(film.seller) + word(ledger) + word(film.item) + word(1) + word(film.price)
                if film and paid.data == wanted and paid.value == film.price and film.left > 0:
                    film.left -= 1
                    self.money[paid.sender] -= film.price
                    self.money[film.seller] = self.money.get(film.seller, 0) + film.price
                    self.holders.add((paid.sender, film.item))
                    done = True
            self.mined[paid.hash] = {
                "transactionHash": paid.hash, "status": hex(done), "blockNumber": self.block["number"],
                "blockHash": self.block["hash"], "from": paid.sender, "to": paid.to, "logs": logs,
                "gasUsed": hex(GAS), "effectiveGasPrice": hex(GAS_PRICE)}
            self.sent[paid.hash].update(blockNumber=self.block["number"], blockHash=self.block["hash"])
            if not done:
                self.wrong.append(f"an instruction that this market refuses: {paid.data[:10]}")

        def make(self, paid):
            data = bytes.fromhex(paid.data[10:])
            name, how, sale = argument(data, 0), argument(data, 2), argument(data, 3)
            kind = int.from_bytes(data[32:64], "big")
            copies, price, token = (int.from_bytes(sale[at:at + 32], "big") for at in (0, 32, 64))
            assert paid.sender in self.makers and not paid.value, "somebody who may not publish here"
            assert kind == 1 and len(sale) == 96 and token == 0 and copies and price, "not a film for sale in this chain's coin"
            kid, folder = how[:16].hex(), argument(how, 1).decode().rstrip("/")
            assert name.decode() == folder + "/metadata.json", "the film names another folder"
            assert all(film.kid != kid for film in self.films.values()), "this content is on sale already"
            item = len(self.films) + 1
            film = SimpleNamespace(item=item, kid=kid, seller=paid.sender, copies=copies, left=copies, price=price,
                                   name=name.decode(), folder=folder, operative=f"0x{0x0c00 + item:040x}")
            self.films[item] = film
            return film

        def told(self, film):
            named = "0x" + word(film.item) + word(96) + word(1) + padded(film.name.encode())
            terms = "0x" + word(film.copies) + word(film.price) + word(0)
            return [{"address": EMITTER, "data": named, "topics": [
                        "0xc0a995e4052be044599af577ab2f3382d67bd34df95a76226e7c464e9d4dba46",
                        *("0x" + word(one) for one in (film.seller, ledger, film.operative))]},
                    {"address": gateway, "data": terms, "topics": [
                        "0x90aecdd7f5269ac7f11bea516b4768d0391e0a54aabc19aea64c7758104f66d2",
                        *("0x" + word(one) for one in (film.seller, film.operative, film.item))]}]

        def payments(self, sender=None):
            """How many instructions were ever sent, by `sender` or by anybody."""
            with self.busy:
                return sum(sender in (None, one["from"]) for one in self.sent.values())

        def take(self, raw):
            raw = bytes.fromhex(raw[2:])
            hashed = "0x" + keccak256(raw).hex()
            if hashed in self.sent:
                return hashed
            (sender, chain), parts = signer(raw), fields(raw)
            nonce, gas_price, gas, _, value = (int.from_bytes(part, "big") for part in parts[:5])
            assert chain == chain_id and nonce == self.payments(sender), "a payment for another chain, or sent before"
            assert (gas, gas_price) == (GAS, GAS_PRICE), "another fee than the one that Wallet showed"
            if self.money.get(sender, 0) < value + FEE:
                raise ValueError("insufficient funds for gas * price + value")
            paid = SimpleNamespace(sender=sender, to="0x" + parts[3].hex(), value=value, data="0x" + parts[5].hex(), hash=hashed)
            self.sent[hashed] = {"hash": hashed, "from": sender, "to": paid.to, "nonce": hex(nonce), "value": hex(value),
                                 "input": paid.data, "gas": hex(gas), "gasPrice": hex(gas_price), "type": "0x0",
                                 "chainId": hex(chain_id), "v": hex(int.from_bytes(parts[6], "big"))}
            self.new_block([paid])
            for _ in range(SETTLED):
                self.new_block()
            return hashed

        def at(self, where):
            if isinstance(where, dict):
                height = int(where["blockHash"], 16) if "blockHash" in where else int(where["blockNumber"], 16)
            elif where in ("latest", "finalized", "safe", "pending"):
                height = self.height
            else:
                height = int(where, 16)
            if height not in self.states:
                raise ValueError("unknown block")
            return self.states[height]

        def read(self, to, data, where):
            films, holders = self.at(where)
            call = data[:10]
            by_operative = {film.operative: film for film in films.values()}
            by_kid = {film.kid: film for film in films.values()}
            if (to, call) == EXTRA_CHARGE:
                return "0x" + word(MOST_EXTRA)
            if call == "0x70a08231":
                return "0x" + word(0)
            if to == gateway:
                if call == "0xd36f509d":
                    return "0x" + word(STORE)
                if call == "0x70611dd2":
                    film = films.get(number(data, 1)) if address(data, 0) == ledger else None
                    return "0x" + word(film.operative if film else 0)
                if call == "0x997eab2d":
                    film = by_operative.get(address(data, 0))
                    return "0x" + word(32) + (word(1) + word(film.seller) if film and film.left else word(0))
                if call == "0x6bd3a64b":
                    film = by_operative.get(address(data, 0))
                    if film and address(data, 2) == film.seller:
                        return "0x" + word(film.left) + word(film.price) + word(0)
                    return "0x" + word(0) * 3
                if call == "0xcf56b4eb":
                    who, item = address(data, 0), number(data, 2)
                    yes = address(data, 1) == ledger and (who, item) in holders
                    self.rights.append((who, item, yes))
                    return "0x" + word(int(yes))
                if call == RIGHTS:
                    who, film = address(data, 0), by_kid.get(content(data, 1))
                    if not film:
                        raise Reverted("0xcad88223" + data[74:138])
                    yes = (who, film.item) in holders
                    self.rights.append((who, film.item, yes))
                    return "0x" + word(int(yes))
            if to == ledger and call == "0xbebe4a57":
                return "0x" + word(0)  # nobody subscribes to this channel
            if to == ledger and call == "0x91d14854":
                return "0x" + word(int(address(data, 1) in self.makers))
            if to == STORE and call == "0x93d9f5ab":
                film = by_kid.get(content(data, 0))
                return "0x" + (word(ledger) + word(film.item) if film else word(0) * 2)
            film = by_operative.get(to)
            if film:
                if call == "0xc87b56dd":
                    return "0x" + word(32) + padded(f"{film.folder}/{ACCESS_FILE}".encode())
                if call == "0xb2713759":
                    return "0x" + word(1)
                if call == "0x8da5cb5b":
                    return "0x" + word(film.seller)
                if call == "0x00fdd58e":
                    who, kind = address(data, 0), number(data, 1)
                    held = (film.left if who == film.seller else int((who, film.item) in holders)) if kind == 1 else \
                        (950 if who == film.seller and kind == 2 else 0)
                    return "0x" + word(held)
                if call in ("0x31d70a9a", "0xe985e9c5", "0xd9286e58"):
                    return "0x" + word(0)
            return None

        def says(self, method, params):
            first = params[0] if params else None
            if method == "eth_chainId":
                return hex(chain_id)
            if method == "eth_blockNumber":
                return self.block["number"]
            if method == "eth_getBlockByNumber":
                if first in ("latest", "finalized", "safe", "pending"):
                    return self.blocks[self.height]
                return self.blocks.get(int(first, 16))
            if method == "eth_call":
                return self.read(first["to"].lower(), (first.get("data") or first["input"]).lower(),
                                 params[1] if len(params) > 1 else "latest")
            if method == "eth_gasPrice":
                return hex(GAS_PRICE)
            if method == "eth_getBalance":
                return hex(self.money.get(first.lower(), 0))
            if method == "eth_getTransactionCount":
                return hex(self.payments(first.lower()))
            if method == "eth_estimateGas":
                sender = first["from"].lower()
                if self.money.get(sender, 0) < int(first.get("value") or "0x0", 16):
                    raise ValueError("insufficient funds for transfer")
                if first["to"].lower() == ledger and sender not in self.makers:
                    raise ValueError("execution reverted: this account may not publish here")
                return hex(GAS)
            if method == "eth_sendRawTransaction":
                return self.take(first)
            if method == "eth_syncing":
                return False
            if method == "eth_getCode":
                return "0x"
            return None

        def answer(self, query, which=None):
            method, params = query["method"], query.get("params") or []
            result = {"jsonrpc": "2.0", "id": query["id"]}
            with self.busy:
                if time.time() - int(self.block["timestamp"], 16) > 300:
                    self.new_block()  # Home takes no answer from an old block
                if method == "eth_getTransactionReceipt":
                    return {**result, "result": self.mined.get(params[0].lower())}
                if method == "eth_getTransactionByHash":
                    return {**result, "result": self.sent.get(params[0].lower())}
                try:
                    said = self.says(method, params)
                except Reverted as refused:
                    return {**result, "error": {"code": 3, "message": "execution reverted", "data": str(refused)}}
                except ValueError as refused:
                    return {**result, "error": {"code": -32000, "message": str(refused)}}
                except (AssertionError, KeyError, IndexError) as wrong:
                    self.wrong.append(f"{method}: {wrong!r} {params}")
                    return {**result, "error": {"code": -32000, "message": str(wrong)}}
                if said is None:
                    self.wrong.append(query)
                    return {**result, "error": {"code": -32601, "message": "not here"}}
                return {**result, "result": said}

    return Films()
