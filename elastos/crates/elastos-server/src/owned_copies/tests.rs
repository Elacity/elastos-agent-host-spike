use super::register::{Book, START_COINS};
use super::*;
use crate::access_gate::{InstalledGate, PaidLaunch};
use crate::collaboration_profile_authority::tests::write_test_profile;
use ed25519_dalek::SigningKey;
use elastos_common::owned_copy::OwnedCopyName;
use std::path::Path;

const ALL: Allowed = Allowed {
    give: true,
    lend_days: 30,
    sell: true,
    maker_share: 5,
};
const T: u64 = 1_700_000_000;
const DAY: u64 = 24 * 60 * 60;

fn key(seed: u8) -> SigningKey {
    SigningKey::from_bytes(&[seed; 32])
}

fn did(seed: u8) -> String {
    elastos_identity::encode_signing_key_did(&key(seed))
}

/// A register of its own, a maker, and an edition of three copies for 10 coins.
struct Shop {
    dir: tempfile::TempDir,
    edition: Edition,
}

impl Shop {
    fn new(may: Allowed) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let edition = Edition::new(&did(1), 1, "Four seasons", 3, 10, may).unwrap();
        let signed = edition.sign(&key(1)).unwrap();
        change(dir.path(), T, |_, _| Ok(Change::Issued { signed })).unwrap();
        Self { dir, edition }
    }

    fn copy(&self, number: u32) -> CopyId {
        CopyId {
            edition: self.edition.id(),
            number,
        }
    }

    fn book(&self) -> Book {
        read(self.dir.path()).unwrap()
    }

    fn enter(&self, now: u64, what: Change) -> Result<Book, Refusal> {
        change(self.dir.path(), now, |_, _| Ok(what))
    }

    fn buy(&self, by: &str) -> Result<Book, Refusal> {
        let number = self.book().editions[&self.edition.id()].free();
        self.enter(
            T,
            Change::Bought {
                copy: self.copy(number.unwrap_or(1)),
                by: by.into(),
                price: 10,
            },
        )
    }

    fn offer(&self, by: &str, to: Option<&str>, offer: Offer) -> Result<Book, Refusal> {
        self.offer_at(T, by, to, offer)
    }

    fn offer_at(
        &self,
        now: u64,
        by: &str,
        to: Option<&str>,
        offer: Offer,
    ) -> Result<Book, Refusal> {
        let (copy, by, to) = (self.copy(1), by.into(), to.map(Into::into));
        self.enter(
            now,
            Change::Offered {
                copy,
                by,
                to,
                offer,
            },
        )
    }

    fn take(&self, now: u64, by: &str) -> Result<Book, Refusal> {
        let (copy, by) = (self.copy(1), by.into());
        self.enter(now, Change::Taken { copy, by })
    }

    fn opens(&self, person: &str, now: u64) -> Option<OwnedCopyName> {
        self.book().opens(&self.edition.id(), person, now)
    }
}

#[test]
fn every_copy_has_its_own_number_and_one_owner() {
    let shop = Shop::new(ALL);
    let (ada, ben) = (did(2), did(3));
    shop.buy(&ada).unwrap();
    shop.buy(&ben).unwrap();
    shop.buy(&ben).unwrap();
    assert_eq!(shop.buy(&ada).err(), Some(Refusal::SoldOut));
    let copy = shop.opens(&ada, T).unwrap();
    assert_eq!((copy.number, copy.copies, copy.lent_until), (1, 3, None));
    assert_eq!(copy.item, shop.edition.policy().canonical_item_id());
    assert_eq!(shop.opens(&ben, T).unwrap().number, 2);
    assert_eq!(shop.opens(&did(4), T), None);
    // A number outside the edition is no copy of it.
    for number in [0, 4] {
        let (copy, by) = (shop.copy(number), ada.clone());
        let what = Change::Bought {
            copy,
            by,
            price: 10,
        };
        assert_eq!(shop.enter(T, what).err(), Some(Refusal::SoldOut));
    }
}

#[test]
fn a_gift_moves_only_when_the_other_person_takes_it() {
    let shop = Shop::new(ALL);
    let (ada, ben, cleo) = (did(2), did(3), did(4));
    shop.buy(&ada).unwrap();
    assert_eq!(shop.take(T, &ben).err(), Some(Refusal::NotOnOffer));
    shop.offer(&ada, Some(&ben), Offer::Gift {}).unwrap();
    // Nothing moved yet: a gift to the wrong person loses no copy.
    assert!(shop.opens(&ada, T).is_some() && shop.opens(&ben, T).is_none());
    assert_eq!(shop.take(T, &cleo).err(), Some(Refusal::NotForYou));
    assert_eq!(shop.take(T, &ada).err(), Some(Refusal::Own));
    let again = shop.offer(&ada, Some(&cleo), Offer::Gift {}).err();
    assert_eq!(again, Some(Refusal::OnOffer));
    let copy = shop.copy(1);
    let by = ada.clone();
    shop.enter(T, Change::Withdrawn { copy, by }).unwrap();
    assert_eq!(shop.take(T, &ben).err(), Some(Refusal::NotOnOffer));

    shop.offer(&ada, Some(&ben), Offer::Gift {}).unwrap();
    shop.take(T + 5, &ben).unwrap();
    assert!(shop.opens(&ada, T).is_none());
    assert_eq!(shop.opens(&ben, T).unwrap().number, 1);
    let book = shop.book();
    let owners = book.copy(&shop.copy(1)).unwrap().owners();
    assert_eq!(owners, [(ada.clone(), T), (ben.clone(), T + 5)]);
    assert_eq!((book.coins(&ada), book.coins(&ben)), (90, START_COINS));
    let late = shop.offer(&ada, Some(&cleo), Offer::Gift {}).err();
    assert_eq!(late, Some(Refusal::NotYours));
}

#[test]
fn a_loan_ends_by_itself_and_one_person_at_a_time_opens_the_copy() {
    let shop = Shop::new(ALL);
    let (ada, ben) = (did(2), did(3));
    shop.buy(&ada).unwrap();
    let day = Offer::Loan { minutes: 24 * 60 };
    shop.offer(&ada, Some(&ben), day.clone()).unwrap();
    assert!(shop.opens(&ada, T).is_some());
    shop.take(T, &ben).unwrap();
    let end = T + DAY;
    for now in [T, end - 1] {
        assert_eq!(shop.opens(&ada, now), None);
        assert_eq!(shop.opens(&ben, now).unwrap().lent_until, Some(end));
    }
    // While it is lent, neither of the two can pass it on.
    let gift = || Offer::Gift {};
    let lent = shop.offer(&ada, Some(&did(4)), gift()).err();
    assert_eq!(lent, Some(Refusal::Lent));
    let borrowed = shop.offer(&ben, Some(&did(4)), gift()).err();
    assert_eq!(borrowed, Some(Refusal::NotYours));
    // At its end it is the owner's again, with no step by anybody.
    let height = shop.book().height();
    assert_eq!(shop.opens(&ada, end).unwrap().lent_until, None);
    assert_eq!(shop.opens(&ben, end), None);
    assert_eq!(shop.book().height(), height);
    let copy = shop.copy(1);
    let by = ben.clone();
    let late = shop.enter(end, Change::Returned { copy, by }).err();
    assert_eq!(late, Some(Refusal::NotLent));

    // And a borrower can give it back early.
    shop.offer_at(end, &ada, Some(&ben), day).unwrap();
    shop.take(end, &ben).unwrap();
    let copy = shop.copy(1);
    let by = ben.clone();
    shop.enter(end + 9, Change::Returned { copy, by }).unwrap();
    assert!(shop.opens(&ada, end + 9).is_some() && shop.opens(&ben, end + 9).is_none());
}

/// The end of a loan does not move when the clock of the computer goes back.
#[test]
fn the_time_of_the_register_never_goes_back() {
    let shop = Shop::new(ALL);
    let (ada, ben) = (did(2), did(3));
    shop.buy(&ada).unwrap();
    let minutes = Offer::Loan { minutes: 10 };
    shop.offer(&ada, Some(&ben), minutes).unwrap();
    shop.take(T, &ben).unwrap();
    shop.enter(
        T + 600,
        Change::Bought {
            copy: shop.copy(2),
            by: did(5),
            price: 10,
        },
    )
    .unwrap();
    assert_eq!(shop.opens(&ben, T + 1), None);
    assert!(shop.opens(&ada, T + 1).is_some());
}

#[test]
fn a_sale_pays_the_owner_and_the_maker_and_makes_no_coin() {
    let shop = Shop::new(ALL);
    let (ada, ben, cleo) = (did(2), did(3), did(4));
    let maker = shop.edition.maker.clone();
    shop.buy(&ada).unwrap();
    let price = |price| Offer::Sale { price };
    shop.offer(&ada, None, price(101)).unwrap();
    let poor = Refusal::NotEnough {
        price: 101,
        have: 100,
    };
    assert_eq!(shop.take(T, &ben).err(), Some(poor));
    assert_eq!(shop.book().coins(&ben), 100);
    let (copy, by) = (shop.copy(1), ada.clone());
    shop.enter(T, Change::Withdrawn { copy, by }).unwrap();

    shop.offer(&ada, None, price(40)).unwrap();
    // What the person saw is what is bought, or nothing is.
    let seen = take(shop.dir.path(), &ben, shop.copy(1), &price(39)).err();
    assert_eq!(seen, Some(Refusal::Changed));
    take(shop.dir.path(), &ben, shop.copy(1), &price(40)).unwrap();
    let book = shop.book();
    let coins = [&ada, &ben].map(|person| book.coins(person));
    assert_eq!((coins, book.earned(&maker)), ([128, 60], 12));
    assert_eq!(coins.iter().sum::<u64>() + book.earned(&maker), 200);
    let made = made_by(shop.dir.path(), &maker).unwrap();
    assert_eq!((made.editions[0].1, made.earned), (1, 12));
    assert_eq!(made.next_item(), 2);
    let other = made_by(shop.dir.path(), &did(9)).unwrap();
    assert_eq!((other.earned, other.next_item()), (0, 1));
    assert_eq!(
        shop.take(T, &cleo).err(),
        Some(Refusal::NotOnOffer),
        "a sale happens once"
    );
}

#[test]
fn the_terms_of_the_maker_bind_every_owner_and_the_maker_too() {
    let (ada, ben) = (did(2), did(3));
    let (gift, loan, sale) = (
        Offer::Gift {},
        Offer::Loan { minutes: 60 },
        Offer::Sale { price: 1 },
    );
    let shop = Shop::new(Allowed::default());
    shop.buy(&ada).unwrap();
    for offer in [&gift, &loan, &sale] {
        let refused = shop.offer(&ada, Some(&ben), offer.clone()).err();
        assert!(
            matches!(refused, Some(Refusal::NotAllowed(_))),
            "{refused:?}"
        );
    }
    assert!(
        shop.opens(&ada, T).is_some(),
        "the owner can always open it"
    );

    let shop = Shop::new(ALL);
    shop.buy(&ada).unwrap();
    for minutes in [0, 30 * 24 * 60 + 1] {
        let refused = shop.offer(&ada, Some(&ben), Offer::Loan { minutes }).err();
        assert_eq!(refused, Some(Refusal::TooLong(30)));
    }
    for to in [None, Some("ben"), Some("did:key:zNobody")] {
        assert_eq!(
            shop.offer(&ada, to, gift.clone()).err(),
            Some(Refusal::NoPerson)
        );
    }
    let own = shop.offer(&ada, Some(&ada), gift.clone()).err();
    assert_eq!(own, Some(Refusal::Own));

    // The maker sold the copy. No entry of the maker touches it any more.
    let maker = shop.edition.maker.clone();
    let before = shop.book().copy(&shop.copy(1)).cloned();
    let (copy, by) = (|| shop.copy(1), || maker.clone());
    let tries = [
        Change::Offered {
            copy: copy(),
            by: by(),
            to: Some(ben.clone()),
            offer: gift,
        },
        Change::Withdrawn {
            copy: copy(),
            by: by(),
        },
        Change::Taken {
            copy: copy(),
            by: by(),
        },
        Change::Returned {
            copy: copy(),
            by: by(),
        },
        Change::Bought {
            copy: copy(),
            by: by(),
            price: 10,
        },
        Change::Issued {
            signed: Edition::new(&maker, 1, "Four seasons", 3, 10, Allowed::default())
                .unwrap()
                .sign(&key(1))
                .unwrap(),
        },
    ];
    for what in tries {
        assert!(shop.enter(T, what.clone()).is_err(), "{what:?}");
    }
    assert_eq!(shop.book().copy(&shop.copy(1)).cloned(), before);
}

#[test]
fn only_the_maker_can_sign_an_edition() {
    let make = |maker: &str, title: &str, copies, price, may| {
        Edition::new(maker, 1, title, copies, price, may)
    };
    let maker = did(1);
    let edition = make(&maker, " Four seasons ", 3, 10, ALL).unwrap();
    assert_eq!(edition.title, "Four seasons");
    assert!(edition.sign(&key(9)).is_err(), "another key signs nothing");
    let signed = edition.sign(&key(1)).unwrap();
    assert_eq!(Edition::open(&signed), Ok(edition.clone()));
    // The same terms under another signer, and changed terms.
    let mut envelope: serde_json::Value = serde_json::from_str(&signed).unwrap();
    envelope["signer_did"] = serde_json::json!(did(9));
    assert!(Edition::open(&envelope.to_string()).is_err());
    let more = make(&maker, "Four seasons", 4, 10, ALL).unwrap();
    use base64::engine::{general_purpose::URL_SAFE_NO_PAD, Engine as _};
    envelope["signer_did"] = serde_json::json!(maker);
    envelope["payload_b64"] =
        serde_json::json!(URL_SAFE_NO_PAD.encode(serde_json::to_vec(&more).unwrap()));
    assert!(Edition::open(&envelope.to_string()).is_err());

    // Another maker's edition of the same number is another item.
    let other = make(&did(9), "Four seasons", 3, 10, ALL).unwrap();
    assert_ne!(other.policy(), edition.policy());
    let limits = |lend_days, maker_share| Allowed {
        lend_days,
        maker_share,
        ..ALL
    };
    for bad in [
        make("did:key:zNobody", "a", 1, 1, ALL),
        make(&maker, " ", 1, 1, ALL),
        make(&maker, "a\nb", 1, 1, ALL),
        make(&maker, &"a".repeat(81), 1, 1, ALL),
        make(&maker, "a", 0, 1, ALL),
        make(&maker, "a", 10_001, 1, ALL),
        make(&maker, "a", 1, 1_000_001, ALL),
        make(&maker, "a", 1, 1, limits(366, 5)),
        make(&maker, "a", 1, 1, limits(30, 51)),
        Edition::new(&maker, 0, "a", 1, 1, ALL),
    ] {
        assert!(matches!(bad, Err(Refusal::BadTerms(_))), "{bad:?}");
    }
}

/// A register that was changed or cut is not used, and it is never replaced by
/// an empty one: what people own stands in it.
#[test]
fn a_damaged_register_is_refused_and_left_as_it_is() {
    let shop = Shop::new(ALL);
    let (ada, ben) = (did(2), did(3));
    shop.buy(&ada).unwrap();
    shop.offer(&ada, Some(&ben), Offer::Gift {}).unwrap();
    shop.take(T, &ben).unwrap();
    let file = shop.dir.path().join(FOLDER).join("register.json");
    let good = std::fs::read(&file).unwrap();
    let good: serde_json::Value = serde_json::from_slice(&good).unwrap();
    let change_one = |change: &dyn Fn(&mut serde_json::Value)| {
        let mut bad = good.clone();
        change(&mut bad);
        serde_json::to_vec(&bad).unwrap()
    };
    let cases = [
        (
            "the owner",
            change_one(&|it| it["entries"][1]["what"]["by"] = did(7).into()),
        ),
        (
            "the time",
            change_one(&|it| it["entries"][3]["at"] = (T + 1).into()),
        ),
        (
            "the last entry",
            change_one(&|it| drop(it["entries"].as_array_mut().unwrap().pop())),
        ),
        (
            "the order",
            change_one(&|it| it["entries"].as_array_mut().unwrap().swap(1, 2)),
        ),
        (
            "the schema",
            change_one(&|it| it["schema"] = "other".into()),
        ),
        (
            "the end of the file",
            serde_json::to_vec(&good).unwrap()[..200].to_vec(),
        ),
        ("everything", Vec::new()),
    ];
    for (what, bad) in cases {
        std::fs::write(&file, &bad).unwrap();
        assert_eq!(
            read(shop.dir.path()).err(),
            Some(Refusal::Unreadable),
            "{what}"
        );
        assert_eq!(
            shop.enter(T, buy_two(&shop)).err(),
            Some(Refusal::Unreadable)
        );
        assert_eq!(std::fs::read(&file).unwrap(), bad, "{what} was replaced");
    }
    std::fs::write(&file, serde_json::to_vec(&good).unwrap()).unwrap();
    assert!(shop.opens(&ben, T).is_some());
}

/// A full register takes no step more, and what people own still opens.
#[test]
fn a_full_register_keeps_every_copy() {
    let shop = Shop::new(ALL);
    let ada = did(2);
    let mut book = shop.buy(&ada).unwrap();
    let (copy, by) = (|| shop.copy(1), || ada.clone());
    let refused = loop {
        let offer = Change::Offered {
            copy: copy(),
            by: by(),
            to: None,
            offer: Offer::Sale { price: 1 },
        };
        let withdrawn = Change::Withdrawn {
            copy: copy(),
            by: by(),
        };
        let what = [offer, withdrawn][book.height() as usize % 2].clone();
        if let Err(why) = book.enter(what, T) {
            break why;
        }
    };
    assert_eq!((refused, book.height()), (Refusal::Full, 5_000));
    assert!(book.opens(&shop.edition.id(), &ada, T).is_some());
}

fn buy_two(shop: &Shop) -> Change {
    Change::Bought {
        copy: shop.copy(2),
        by: did(5),
        price: 10,
    }
}

#[test]
fn many_buyers_at_once_never_share_a_copy() {
    let shop = Shop::new(ALL);
    let (home, edition) = (shop.dir.path(), shop.edition.id());
    let start = std::sync::Barrier::new(8);
    let bought = std::thread::scope(|scope| {
        let buyers: Vec<_> = (10..18)
            .map(|seed| {
                let (start, edition) = (&start, &edition);
                scope.spawn(move || {
                    start.wait();
                    buy(home, &did(seed), edition, 10).map(drop)
                })
            })
            .collect();
        let ends = buyers.into_iter().map(|buyer| buyer.join().unwrap());
        ends.collect::<Vec<_>>()
    });
    let sold = bought.iter().filter(|end| end.is_ok()).count();
    assert_eq!(sold, 3);
    let refused = bought.iter().filter_map(|end| end.clone().err());
    assert!(refused.into_iter().all(|why| why == Refusal::SoldOut));
    let book = shop.book();
    let mut owners: Vec<_> = book.editions[&edition]
        .copies
        .values()
        .map(|copy| copy.owner().to_string())
        .collect();
    owners.sort();
    owners.dedup();
    assert_eq!((owners.len(), book.earned(&shop.edition.maker)), (3, 30));
}

#[test]
fn the_words_for_a_person_stay_plain() {
    let all = [
        Refusal::NoEdition,
        Refusal::SoldOut,
        Refusal::NotYours,
        Refusal::NotLent,
        Refusal::Lent,
        Refusal::OnOffer,
        Refusal::NotOnOffer,
        Refusal::NotForYou,
        Refusal::NoPerson,
        Refusal::Own,
        Refusal::NotAllowed("lend it"),
        Refusal::TooLong(3),
        Refusal::Changed,
        Refusal::NotEnough { price: 3, have: 2 },
        Refusal::Exists,
        Refusal::BadTerms("The title needs 1 to 80 letters on one line."),
        Refusal::Full,
        Refusal::Unreadable,
    ];
    let mut codes = std::collections::BTreeSet::new();
    for refusal in all {
        let text = refusal.to_string();
        assert!(text.ends_with('.'), "{text}");
        for word in ["Internet", "network", "Carrier", "DID", "NFT", "token"] {
            assert!(!text.contains(word), "{text}");
        }
        assert!(codes.insert(refusal.code()), "{}", refusal.code());
    }
}

// From here on through Home's own check, for persons with a signed profile.

const ADA: &str = "person:local:ada";
const BEN: &str = "person:local:ben";

fn switch(home: &Path, text: &str) {
    std::fs::write(home.join("config.toml"), text).unwrap();
}

/// A Home of two persons with the switch on. Ada has copy 1 of 3.
fn home() -> (Shop, String, String) {
    let shop = Shop::new(ALL);
    let home = shop.dir.path();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(home, std::fs::Permissions::from_mode(0o700)).unwrap();
    switch(home, "owned_copies = true\n");
    write_test_profile(home, ADA, "Ada");
    write_test_profile(home, BEN, "Ben");
    let (ada, ben) = (
        profile_of(home, ADA).unwrap(),
        profile_of(home, BEN).unwrap(),
    );
    assert_ne!(ada, ben);
    shop.buy(&ada).unwrap();
    (shop, ada, ben)
}

/// What a Home answers for everything that is no numbered copy.
struct Others;

#[async_trait::async_trait]
impl AccessGate for Others {
    async fn check_access(&self, query: &AccessQuery) -> Result<AccessGrant, AccessDenial> {
        Err(AccessDenial::UnsupportedChain(query.policy.chain.clone()))
    }
}

fn asks(shop: &Shop, person: &str) -> AccessQuery {
    AccessQuery {
        principal_id: person.into(),
        policy: shop.edition.policy(),
        session: None,
    }
}

#[tokio::test]
async fn home_starts_a_copy_for_whoever_holds_it_now() {
    let (shop, ada, ben) = home();
    let gate = gate(Arc::new(Others), shop.dir.path().into());
    let number = |answer: Result<AccessGrant, AccessDenial>| answer.map(|it| it.copy.unwrap());
    let (hers, his) = (asks(&shop, ADA), asks(&shop, BEN));
    let grant = gate.check_access(&hers).await.unwrap();
    assert_eq!((&grant.holder_did, grant.block), (&ada, 2));
    assert_eq!(grant.copy.unwrap().number, 1);
    let nothing = Err(AccessDenial::NoCopy);
    assert_eq!(number(gate.check_access(&his).await), nothing);

    // Half an hour of a loan that began an hour ago is over.
    let now = crate::auth::now_ts();
    let offer = Offer::Loan { minutes: 30 };
    shop.offer_at(now - 3600, &ada, Some(&ben), offer).unwrap();
    shop.take(now - 3600, &ben).unwrap();
    assert_eq!(number(gate.check_access(&his).await), nothing);
    assert!(gate.check_access(&hers).await.is_ok());

    // The maker's key was never on this Home, and nobody asks for it.
    assert!(!shop.dir.path().join("publisher").exists());
    shop.offer_at(now, &ada, Some(&ben), Offer::Gift {})
        .unwrap();
    shop.take(now, &ben).unwrap();
    assert_eq!(number(gate.check_access(&hers).await), nothing);
    assert_eq!(number(gate.check_access(&his).await).unwrap().number, 1);

    // A register that cannot be read says so and does not say "not yours".
    let file = shop.dir.path().join(FOLDER).join("register.json");
    std::fs::write(file, "{}").unwrap();
    let why = gate.check_access(&his).await.unwrap_err();
    assert!(matches!(why, AccessDenial::Unavailable(_)), "{why:?}");
}

#[tokio::test]
async fn switched_off_every_question_goes_where_it_went_before() {
    let (shop, ..) = home();
    let home = shop.dir.path();
    let gate = gate(Arc::new(Others), home.into());
    let mut query = asks(&shop, ADA);
    let elsewhere = |chain: &str| Err(AccessDenial::UnsupportedChain(chain.into()));
    assert!(gate.check_access(&query).await.is_ok());
    for off in [
        "",
        "owned_copies = false\n",
        "owned_copies = \"true\"\n",
        "[",
    ] {
        switch(home, off);
        assert!(!enabled(home));
        assert_eq!(
            gate.check_access(&query).await,
            elsewhere(OWNED_COPIES_CHAIN)
        );
    }
    // And on, no other chain is answered here.
    switch(home, "owned_copies = true\n");
    query.policy.chain = "base-mainnet".into();
    assert_eq!(gate.check_access(&query).await, elsewhere("base-mainnet"));
}

/// The second check: the running app asks again and gets the number of the copy
/// in the signed proof, never for longer than the loan.
#[tokio::test]
async fn the_proof_of_a_running_app_names_the_copy_and_ends_with_the_loan() {
    let (shop, ada, ben) = home();
    let home = shop.dir.path();
    let gate = InstalledGate::default();
    gate.set(super::gate(Arc::new(Others), home.into())).await;
    let open = |person| PaidLaunch::open(gate.clone(), asks(&shop, person));
    let prove = async |app: &PaidLaunch| {
        let answer = app.prove(home.into(), vec![7; 32]).await?;
        let item = answer["proof"]["item_id"].as_str().unwrap();
        let copy: OwnedCopyName = item.parse().unwrap();
        let ends = answer["proof"]["expires_at"].as_u64().unwrap();
        Ok::<_, AccessDenial>((copy, ends, answer["checked_at"].as_u64().unwrap()))
    };
    let hers = open(ADA).await.ok().unwrap().for_session("one");
    let (copy, ends, checked) = prove(&hers).await.unwrap();
    assert_eq!((copy.number, copy.copies, copy.lent_until), (1, 3, None));
    assert_eq!(ends, checked + 60);
    assert!(open(BEN).await.is_err());

    // A minute that began half a minute ago.
    let now = crate::auth::now_ts();
    let offer = Offer::Loan { minutes: 1 };
    shop.offer_at(now - 30, &ada, Some(&ben), offer).unwrap();
    shop.take(now - 30, &ben).unwrap();
    let his = open(BEN).await.ok().unwrap().for_session("two");
    let (copy, ends, _) = prove(&his).await.unwrap();
    assert_eq!((copy.lent_until, ends), (Some(now + 30), now + 30));
    // Hers is still open on the screen, and it gets no proof meanwhile.
    assert_eq!(prove(&hers).await.err(), Some(AccessDenial::NoCopy));
}

/// Two Homes of one computer that name one folder share its register.
#[tokio::test]
async fn a_copy_goes_to_a_person_of_another_home() {
    let (here, ada, _) = home();
    let (there, ..) = home();
    let shared = here.dir.path().join(FOLDER);
    switch(
        there.dir.path(),
        &format!("owned_copies = true\nowned_copies_register = {shared:?}\n"),
    );
    let friend = profile_of(there.dir.path(), BEN).unwrap();
    let gate = gate(Arc::new(Others), there.dir.path().into());
    let query = asks(&here, BEN);
    assert_eq!(gate.check_access(&query).await, Err(AccessDenial::NoCopy));
    here.offer(&ada, Some(&friend), Offer::Gift {}).unwrap();
    take(there.dir.path(), &friend, here.copy(1), &Offer::Gift {}).unwrap();
    assert_eq!(here.opens(&ada, T), None);
    let copy = gate.check_access(&query).await.unwrap().copy;
    assert_eq!(copy.unwrap().number, 1);

    // A folder that is not there never becomes an empty register.
    for wrong in ["\"/no/such/folder\"", "\"relative\"", "7"] {
        let text = format!("owned_copies = true\nowned_copies_register = {wrong}\n");
        switch(there.dir.path(), &text);
        assert_eq!(read(there.dir.path()).err(), Some(Refusal::Unreadable));
    }
}
