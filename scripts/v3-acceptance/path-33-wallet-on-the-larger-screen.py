"""Path 33: Wallet on the larger screen of an app (WALLET-1).

An installed Home with Wallet from the release package. An owner and a guest make addresses, look at them, receive,
share one with a site, sign a message, pay on a chain that exists only in this process (local_market.py), and keep, delete and
bring back a recovery key, with the requests that Home's own page sends. Home's question goes to Home's page alone; the app
hears only what became of it.
"""
import json
import re
import urllib.parse

import release_apps
import v3home
from app_workers import lasting
from large_screen import Person, answer, in_a_browser, question
from local_market import market
from path_parts import of_path
from v3home import Case, NoResult, confined, one_line

WALLET, PHONE = "wallet", "wallet-walletconnect"
SITE = "https://shop.example"
TO, PURSE = "0x" + "7a" * 20, 10**17
SIGNED = re.compile(r'"signature":\s*"0x[0-9a-fA-F]{130}"')
APPS = (*v3home.PAGES, "home-desk", "library", "browser", WALLET, PHONE)
v3home.PAGES = ()


# -- an installed Home -------------------------------------------------------------------------------
def prepares(home):
    release_apps.install(home, APPS)


def hears_news(page):
    """What Home's page says to the app when Home has something new about the wallet."""
    reply = page.ask("say", [{"changed": {"service": WALLET}}])
    assert reply.status == 200, f"the app cannot hear that something changed: {reply}"
    return page


def chooses(page, key, item, *words):
    """One item of the menu of an address, which stands in the list in front of the person."""
    assert key in [row["key"] for row in page.rows("addresses")], f"{key} is not in the list"
    return page.does({"row_pressed": ["addresses", key, item]}, *words)


def opened(person):
    """Wallet in front of this person. Until somebody looks, it asks no chain."""
    page = person.open(WALLET)
    page.say({"window_shown": "wide"})
    return page.see("Addresses")  # the heading comes with the first answer of Home


# -- what each part proves ---------------------------------------------------------------------------
def starts_empty(guest):
    page = opened(guest).see("You have no wallet yet.", "Create address", "Connect a wallet")
    assert page.body("send") == (None, None), "Send stands in an empty wallet"


def starts(owner):
    """The first owner of a Home has one address from the start."""
    before = set(lasting(owner.home))
    page = opened(owner).see("ELA Wallet", "Send", "Receive")
    new = set(lasting(owner.home)) - before
    assert len(new) == 1 and confined(new.pop()) is True, "Wallet does not run in a confined process of its own"
    assert len(page.rows("addresses")) == 1
    return page


def named(page, name):
    """The row of the address with this name."""
    found = [row for row in page.rows("addresses") if page.line(row).startswith(name + " |")]
    assert len(found) == 1, f"{name} stands {len(found)} times in {[page.line(row) for row in page.rows('addresses')]}"
    return found[0]


def makes_addresses(page):
    page.does({"pressed": "create"}, "Your passkey protects both.")
    page.does({"pressed": "create.evm"}, "Create an EVM address")
    # Enter in the field sends the form, as its button does.
    page.does({"form_sent": ["sheet.form", [{"id": "name", "value": {"text": "Main"}}]]},
              "A Recovery Kit you saved before does not hold this address.")
    page.does({"left": "told"})
    page.does({"pressed": "create.here"}, "Your passkey protects both.")
    page.does({"pressed": "create.bitcoin"}, "Create a Bitcoin address", "Home can receive and show Bitcoin. It cannot send it yet.")
    page.does({"form_sent": ["sheet.form", [{"id": "name", "value": {"text": ""}}]]},
              "A Recovery Kit you saved before does not hold this address.")
    page.does({"left": "told"})
    lines = [page.line(row) for row in page.rows("addresses")]
    assert len(lines) == 3 and lines[1].startswith("Main | 0x") and lines[2].startswith("Savings | bc1"), f"the addresses: {lines}"
    # No address outside this computer is allowed yet, so nothing is known, and nothing is called zero.
    page.see("Balances could not be checked.")
    assert all(line.endswith("| —") for line in lines), f"an unknown balance is shown as an amount: {lines}"
    return named(page, "Main")["key"]


def uses_by_default(page, key):
    """A site gets the address that the person uses by default. One on several chains asks which."""
    chooses(page, key, "default")
    if page.home.until(lambda: page.look() and (page.body("record.0")[0] or "is now the default" in page.text())) \
            and page.body("record.0")[0]:
        page.does({"pressed": "record.0"})
    page.see("Main is now the default for transactions.")


def receives(page, key):
    chooses(page, key, "receive-here", "Always choose the right chain in the wallet that sends.")
    kept = page.home.until(lambda: page.look() and page.body("receive.code")[0] == "image")
    assert kept, f"there is no code to scan: {one_line(page.text())}"
    address = page.body("receive.address")[1]["spans"][0]["text"]
    assert re.fullmatch(r"0x[0-9a-fA-F]{40}", address), f"the address is not whole: {address}"
    page.does({"left": "sheet"})
    return address


def keeps_the_view(owner, page):
    page.does({"pressed": "hide"}, "Show balances")
    page.does({"page_shown": ["pages", "page.settings"]})
    page.does({"chosen": ["currency", ["ela"]]})
    page.say("window_closed")
    page = opened(owner).see("Show balances")
    assert page.body("currency")[1]["chosen"] == ["ela"], "Wallet forgot which money the person reads"
    return page.does({"pressed": "hide"}, "Hide balances")


def field(page, id):
    """All the text of one field of a request, with the pieces that follow it."""
    bodies = (page.body(one) for one in page.windows[0]["order"] if one == id or one.startswith(id + "."))
    return "".join(span["text"] for kind, body in bodies if kind == "text" for span in body["spans"])


def opens(page, key, title, id, words):
    """The person opens a request that waits and reads its title and these words in this field of it. Its row says the
    title already, and Home takes the press before Wallet does it: so this waits for the request itself and reads only
    what stands there."""
    page.does({"row_opened": ["waiting", key]})
    if not page.home.until(lambda: page.look() and page.body("asked.title")[0]):
        raise NoResult(f"wallet never opened the request: {page.last_words()}")
    for name, expected in (("asked.title", title), (id, words)):
        shown = field(page, name)
        assert shown == expected, f"wallet does not show {expected!r}: {name} says {one_line(shown, 2000)!r}; the screen ends: {page.last_words()}"


def shares_and_signs(owner, page, address):
    """A site in Browser asks for the address and then for a signature. Wallet shows both, whole."""
    browser = owner.home.open_app("browser")
    here = {"page_url": SITE + "/pay", "origin": SITE, "chain_namespace": "eip155:20"}

    def site(path, body):
        """What Browser's page asks for a site: the id of the request."""
        asked = owner.home.app(f"/api/apps/browser/wallet/{path}", dict(here, **body), token=browser)
        assert asked.status in (200, 202), f"the site cannot ask: {asked}"
        assert not SIGNED.search(asked.text), f"signed without a yes: {asked}"
        return asked.json["approval_request"]["request_id"], asked.text.lower()

    def outcome(request):
        """What the site hears when Browser's page looks for the answer."""
        query = urllib.parse.urlencode({"page_url": here["page_url"], "origin": SITE})
        reply = owner.home.app(f"/api/apps/browser/wallet/approvals/{urllib.parse.quote(request, safe='')}?{query}", token=browser)
        assert reply.status == 200, f"the site cannot look for its answer: {reply}"
        return reply.text
    first, told = site("request-accounts", {})
    assert address.lower() not in told, "the site got the address without a yes"
    hears_news(page).see("Waiting for you")
    waiting = page.rows("waiting")
    assert len(waiting) == 1 and "shop.example in Browser" in page.line(waiting[0]), f"who asks: {page.line(waiting[0])}"
    opens(page, waiting[0]["key"], "Share your wallet address with this site", "review.1.1", f"Address: {address}")
    # A no in Home's question shares nothing, and the request waits on.
    page.does({"pressed": "approve"})
    answer(page, "shop.example", address, yes=False)
    page.see("You said no.")
    assert address.lower() not in outcome(first).lower(), "a no shared the address"
    page.does({"pressed": "approve"})
    answer(page, "shop.example", address)
    page.see("Address shared.")
    given = outcome(first)
    assert address.lower() in given.lower(), f"the site did not get the address after the yes: {given[:600]}"
    account = re.search(r'"account_id":\s*"([^"]+)"', given)[1]
    words = "I buy one book\u202e for 5"
    second, _ = site("request-signature", {"method": "personal_sign", "params": [words, address], "account_id": account, "address": address})
    hears_news(page).see("Waiting for you")
    row = page.rows("waiting")[0]
    # What a person cannot see is written out, in Wallet and in Home's question alike.
    shown = "I buy one book⟦U+202E⟧ for 5"
    opens(page, row["key"], "Sign a message", "review.1", shown)
    assert not SIGNED.search(outcome(second)), "signed before the yes"
    page.does({"pressed": "approve"})
    answer(page, "shop.example", shown, address)
    page.see("Request signed.")
    assert SIGNED.search(outcome(second)), f"the site did not get its signature: {outcome(second)[:600]}"
    # Data for a contract can take money, and nobody can say what it does: that is the headline, and the no stands first.
    permit = {"types": {"EIP712Domain": [{"name": "name", "type": "string"}, {"name": "chainId", "type": "uint256"}],
                        "Permit": [{"name": "spender", "type": "address"}, {"name": "value", "type": "uint256"}]},
              "primaryType": "Permit", "domain": {"name": "Shop", "chainId": 20}, "message": {"spender": TO, "value": "5"}}
    third, _ = site("request-signature", {"method": "eth_signTypedData_v4", "params": [address, json.dumps(permit)],
                                          "account_id": account, "address": address})
    hears_news(page).see("Waiting for you")
    page.does({"row_opened": ["waiting", page.rows("waiting")[0]["key"]]}, "This could take your money.", TO, "Don’t sign")
    page.does({"pressed": "reject.here"}, "Request rejected.")
    assert "rejected" in outcome(third) and not SIGNED.search(outcome(third)), f"the no did not come to the site: {outcome(third)[:600]}"
    page.does({"page_shown": ["pages", "page.activity"]})
    story = [page.line(line) for line in page.rows("activity.rows")]
    assert len(story) == 3 and "Rejected" in story[0] and all("Approved" in line for line in story[1:]), f"Activity: {story}"
    assert all("shop.example in Browser" in line for line in story), f"Activity does not name the site: {story}"
    page.does({"page_shown": ["pages", "page.wallet"]})


def keeps_the_key(page, key, address):
    """A recovery key goes from Home to Home's page and back. The app never has it."""
    chooses(page, key, "key")
    recovery = answer(page, address, "Whoever has this key", shows=True)
    secret = recovery["private_key_hex"]
    assert re.fullmatch(r"(0x)?[0-9a-f]{64}", secret) and recovery["address"].lower() == address.lower()
    assert secret not in json.dumps(page.ask("view", after=0, now="true").json), "the app shows the key"
    chooses(page, key, "delete", "Without its recovery key nobody can use this address")
    page.does({"confirmed": "sheet"})
    answer(page, address, "Without its recovery key")
    page.see("Main deleted.")
    assert len(page.rows("addresses")) == 2
    page.does({"pressed": "import"})
    answer(page, "Paste one Wallet recovery key.", filled={"recovery_key": recovery, "label": "Back"})
    page.see("A Recovery Kit you saved before may not hold this address.")
    page.does({"left": "told"})
    lines = [page.line(row) for row in page.rows("addresses")]
    assert any(line.startswith("Back | " + address[:6]) for line in lines), f"the address did not come back: {lines}"
    return secret


def a_payment_needs_the_chain(page):
    """Nothing leaves this computer without an owner's yes, and Wallet says what it misses."""
    page.does({"pressed": "send"}, "Choose the address that pays.")
    can = page.rows("send.from")
    assert len(can) == 2 and all("Balance unknown" in page.line(row) for row in can), f"who can pay: {[page.line(row) for row in can]}"
    page.does({"row_opened": ["send.from", can[1]["key"]]}, "Home could not check what this address holds.", "Main")
    page.does({"left": "sheet"})
    asks = page.body("access.text")[1]
    assert asks and "Wallet needs your permission to check balances" in json.dumps(asks), f"no word of what Wallet needs: {asks}"


def pays(page, chain, address, allow_chain):
    """Money goes only after Home's own question, once, and Wallet says what became of it until the person closes it."""
    chain.money[address.lower()] = PURSE
    known, chain.extra = chain.extra, None  # at first the chain cannot tell what Base takes beside the gas
    # Wallet asks for the real chain and the prices as well. This test reaches nothing outside of this computer, so the
    # owner says no there, and allows the test's own chain in System.
    page.does({"pressed": "allow"})
    answer(page, "127.0.0.1", "to check balances", yes=False)
    page.see("You said no.")
    allow_chain(page.home)
    hears_news(page)
    if not page.home.until(lambda: "0.1 ETH" in page.line(named(page, "Main"))):
        raise NoResult(f"the balance never came: {[page.line(row) for row in page.rows('addresses')]}")
    page.does({"rows_chosen": ["addresses", [named(page, "Main")["key"]]]})
    page.does({"pressed": "send"}, "From", "Main")
    if page.body("asset.0")[0]:  # the other chain did not answer, so the coin is a choice
        page.does({"pressed": "asset.0"})
    page.see("Send ETH", "This address has 0.1 ETH.")

    def form(amount, *words):
        page.does({"form_sent": ["sheet.form", [{"id": "send.amount", "value": {"text": amount}},
                                                {"id": "send.to", "value": {"text": TO}}]]}, *words)
    form("1,234", "Enter this amount as 1234 or as 1.234.")
    # More than there is: Home prepares nothing, says why, and the form still has what was typed.
    form("5", "The fee can be up to", "and Base's extra charge, which Home could not look up")
    assert page.body("send.to")[1]["value"] == TO, "the address that was typed is gone"
    form("0,025", "Money you send cannot be called back.", "0.025 ETH", TO, "Send 0.025 ETH")
    page.see("Home could not look it up, so this payment can cost more than the fee above.")
    assert "with Base's extra charge" not in page.text(), "a sum without the extra charge stands there as the whole"
    # Now the chain tells it. The person goes back, the form still has the payment, and the review has the whole sum.
    chain.extra = known
    page.does({"pressed": "back"}, "Send ETH")
    assert page.body("send.to")[1]["value"] == TO, "the address that was typed is gone after a step back"
    form("0,025", "Money you send cannot be called back.", "Highest fee, with Base's extra charge", "0.000102 ETH",
         "twice of what Base asks now", "Send 0.025 ETH")
    assert "could not look it up" not in page.text(), "the review says of a known charge that nobody knows it"
    page.does({"pressed": "pay"}, "do not send it again")
    answer(page, "0.025 ETH", TO, yes=False)
    page.see("Nothing was sent. You said no.")
    assert chain.payments() == 0, "a no sent money"
    page.does({"pressed": "pay"}, "do not send it again")
    answer(page, "0.025 ETH", TO)
    page.see("Transaction sent", "0.025 ETH went from Main", TO)
    assert chain.payments() == 1, f"{chain.payments()} payments were sent and not one"
    sent = chain.waiting[0]
    assert (sent.sender, sent.to, sent.value) == (address.lower(), TO, 25 * 10**15), f"another payment was sent: {sent}"
    # It stays, whatever happens in Home.
    hears_news(page).see("0.025 ETH went from Main", sent.hash)
    chain.new_block()
    page.does({"pressed": "activity"})
    line = [page.line(row) for row in page.rows("activity.rows")][0]
    assert "Sent transaction" in line and f"0.025 ETH on Base to {TO}" in line and sent.hash in line, f"Activity: {line}"
    page.does({"row_opened": ["activity.rows", page.rows("activity.rows")[0]["key"]]}, f"0.025 ETH on Base to {TO}", sent.hash)
    page.does({"left": "sheet"})
    page.does({"page_shown": ["pages", "page.wallet"]})
    assert not chain.wrong, f"Home asked the chain something else: {[str(one) for one in chain.wrong[:2]]}"


def somebody_else(owner, guest, address):
    page = opened(guest).see("You have no wallet yet.")
    assert address not in page.text() and "Main" not in page.text(), "a guest sees the owner's address"
    owners = opened(owner)
    owners.row("addresses", "Back")
    owners.does({"pressed": "import"})
    _, number, _ = question(owners)
    other = guest.home.post("/api/apps/home/wallet-question", {"number": number})
    assert other.status == 404, f"a guest reads the owner's question: {other}"
    answer(owners, yes=False)


def the_right_ends(owner):
    page = opened(owner)
    page.row("addresses", "Back")
    owner.home.ok("/api/auth/sessions/sign-out", {})
    left = page.ask("view", after=0, now="true")
    assert left.status in (401, 403, 410), f"a signed-out window still gets Wallet's screen: {left.status}"
    owner.sign_in_again()
    opened(owner).row("addresses", "Back")


with Case("WALLET-1") as case:
    with case.check("WALLET-1") as proven:
        home = case.home().install(prepares)
        release_apps.record(home)
        five = of_path(5)
        chain = market(five, 7)
        of_path(22)["with_chain"](home, chain, five["GATEWAY"], five["CONTRACT"])
        home.start()
        owner = Person(home, "Owner")
        owner.home.allow_guests()
        guest = Person(home, "Guest")
        starts_empty(guest)
        page = starts(owner)
        main = makes_addresses(page)
        address = receives(page, main)
        uses_by_default(page, main)
        page = keeps_the_view(owner, page)
        shares_and_signs(owner, page, address)
        a_payment_needs_the_chain(page)
        pays(page, chain, address, five["allow_chain"])
        keeps_the_key(page, main, address)
        somebody_else(owner, guest, address)
        the_right_ends(owner)
        in_a_browser(home, owner, "wallet-large-screen-browser.mjs", passes=2)
        assert chain.payments() == 2, f"at the desk {chain.payments() - 1} payments were sent and not one"
        proven("an empty wallet, two kinds of address, the code to scan, balances that are unknown and not called zero, a view "
               "that is kept, and a payment on this test's own chain: more than there was gave the form back, a no sent nothing, and a "
               "yes sent it once, with all of it in Activity; a site got the address and a signature only after Home's own question, which said every word, the "
               "unseen ones too, and a no gave it nothing; a recovery key went to Home's page alone, and brought a deleted address "
               "back; a guest saw nothing of it, and the right ended at sign-out; and a person used it in Home's page, at "
               "desktop and phone size, with a wallet of the browser, new names, a payment and Enter in each form, a phone's wallet that one press began to connect, up to the recovery key with their passkey. No live chain is asked and nothing of value moves")
