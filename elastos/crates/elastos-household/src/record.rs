//! Who lives here, who is invited, and what may still be decided.
//!
//! This is all the door knows. It has no key and no passphrase in it, only a
//! public key for each person. The rules are here and nowhere else, so that
//! the page, the keepers and the tests meet the same ones.

use crate::card::{clean_name, Signed};
use crate::code::Code;
use crate::{need, say};
use anyhow::{ensure, Context as _, Result};
use serde::{Deserialize, Serialize};

const SCHEMA: &str = "elastos.household.record/v1";
const SETUP: &str = "setup";
const INVITATION: &str = "invitation";
const DAY: u64 = 24 * 60 * 60;
/// How long an invitation that nobody uses keeps a place.
pub const INVITATION_DAYS: u64 = 30;
/// How long a guest has after the first person ended the stay.
pub const NOTICE_DAYS: u64 = 30;
pub const MAX_PLACES: u8 = 16;
const MAX_NEWS: usize = 50;

/// Why somebody lives here. Both have the same rights over their own place.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stay {
    /// Part of the household.
    Resident,
    /// Hosted here. The first person can end the stay with notice.
    Guest,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
enum Setup {
    /// Whoever has the code may invite. None: no start has made a code yet.
    Open { code: Option<String> },
    /// The code and its power are gone.
    Finished { at: u64 },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Person {
    pub person_id: String,
    pub place: u8,
    pub name: String,
    pub stay: Stay,
    pub public_key: String,
    pub moved_in_at: u64,
    /// The day on which a guest's stay ends, once the first person ended it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ends_at: Option<u64>,
    /// The number of this person's last request. The next one is higher.
    #[serde(default)]
    last_request: u64,
}

/// A place that waits for one person.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Invitation {
    pub place: u8,
    pub name: String,
    pub stay: Stay,
    code: String,
    pub made_at: u64,
}

impl Invitation {
    fn holds(&self, now: u64) -> bool {
        now <= self.made_at.saturating_add(INVITATION_DAYS * DAY)
    }
}

/// Something that everybody who lives here may know. It names people by their
/// place, so nothing of a person stays behind when they leave.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case", tag = "what")]
pub enum News {
    SetupFinished,
    Invited { place: u8 },
    InvitationWithdrawn { place: u8 },
    MovedIn { place: u8 },
    StayEnded { place: u8 },
    StayGoesOn { place: u8 },
    Left { place: u8 },
}

impl News {
    fn place(&self) -> Option<u8> {
        match *self {
            Self::SetupFinished => None,
            Self::Invited { place }
            | Self::InvitationWithdrawn { place }
            | Self::MovedIn { place }
            | Self::StayEnded { place }
            | Self::StayGoesOn { place }
            | Self::Left { place } => Some(place),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub at: u64,
    pub news: News,
}

/// What a person asks for with the key in their card.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case", tag = "do")]
pub enum Want {
    Invite { name: String, stay: Stay },
    Withdraw { place: u8 },
    EndStay { place: u8 },
    KeepStay { place: u8 },
    Leave,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub schema: String,
    pub person_id: String,
    /// Higher than in every earlier request, so that nobody can send one twice.
    pub number: u64,
    pub want: Want,
}

impl Request {
    pub const SCHEMA: &'static str = "elastos.household.request/v1";
}

/// What came of a request.
pub enum Done {
    /// The new person's place, and the code that lets them in once.
    Invited(u8, Code),
    Settled,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    schema: String,
    places: u8,
    setup: Setup,
    /// In the order in which they moved in.
    people: Vec<Person>,
    invitations: Vec<Invitation>,
    news: Vec<Entry>,
}

impl Record {
    pub fn new(places: u8) -> Result<Self> {
        ensure!(
            (1..=MAX_PLACES).contains(&places),
            "a household has 1 to {MAX_PLACES} places"
        );
        Ok(Self {
            schema: SCHEMA.into(),
            places,
            setup: Setup::Open { code: None },
            people: Vec::new(),
            invitations: Vec::new(),
            news: Vec::new(),
        })
    }

    pub fn check(self) -> Result<Self> {
        ensure!(
            self.schema == SCHEMA,
            "this household is from another version"
        );
        Ok(self)
    }

    /// More places at a later start. There are never fewer than before.
    pub fn grow(&mut self, places: u8) -> Result<()> {
        let grown = Self::new(places)?.places;
        self.places = self.places.max(grown);
        Ok(())
    }

    pub fn places(&self) -> u8 {
        self.places
    }

    pub fn people(&self) -> &[Person] {
        &self.people
    }

    pub fn person_at(&self, place: u8) -> Option<&Person> {
        self.people.iter().find(|person| person.place == place)
    }

    pub fn invitations(&self, now: u64) -> impl Iterator<Item = &Invitation> {
        self.invitations.iter().filter(move |one| one.holds(now))
    }

    pub fn news(&self) -> &[Entry] {
        &self.news
    }

    pub fn setup_finished_at(&self) -> Option<u64> {
        match self.setup {
            Setup::Finished { at } => Some(at),
            Setup::Open { .. } => None,
        }
    }

    /// The last one left. Only the next start makes a setup code.
    pub fn waits_for_a_start(&self) -> bool {
        self.setup == Setup::Open { code: None }
    }

    /// The person who may ask for somebody new: who has lived here longest. A
    /// guest is that person only when no resident is left.
    pub fn first(&self) -> Option<&Person> {
        let resident = |person: &&Person| person.stay == Stay::Resident;
        self.people.iter().find(resident).or(self.people.first())
    }

    fn tell(&mut self, at: u64, news: News) {
        self.news.push(Entry { at, news });
        let old = self.news.len().saturating_sub(MAX_NEWS);
        self.news.drain(..old);
    }

    // -- the setup --------------------------------------------------------

    /// Each start asks this once. As long as nobody lives here, it answers
    /// with a new setup code. A setup that was left open ends here as soon as
    /// somebody has moved in.
    pub fn start(&mut self, now: u64) -> Option<Code> {
        if !self.people.is_empty() {
            if self.setup_finished_at().is_none() {
                self.finish(now);
            }
            return None;
        }
        let code = Code::random();
        self.setup = Setup::Open {
            code: Some(code.digest(SETUP)),
        };
        self.invitations.clear();
        self.news.clear();
        Some(code)
    }

    fn finish(&mut self, now: u64) {
        // The stored trace of the code goes with its power.
        self.setup = Setup::Finished { at: now };
        self.tell(now, News::SetupFinished);
    }

    fn need_setup(&self, code: &Code) -> Result<()> {
        match &self.setup {
            Setup::Finished { .. } => say(
                "The setup is finished. Its code has no power any more. The first person who lives here can ask for somebody new.",
            ),
            Setup::Open { code: None } => say(
                "Nobody lives here any more. Stop the household and start it again. It then shows a new setup code.",
            ),
            Setup::Open { code: Some(digest) } if code.is(SETUP, digest) => Ok(()),
            Setup::Open { .. } => say("This is not the setup code of this start."),
        }
    }

    /// Whether this is the setup code, and it still has its power.
    pub fn is_setup_code(&self, code: &Code) -> Result<()> {
        self.need_setup(code)
    }

    pub fn setup_invite(
        &mut self,
        code: &Code,
        name: &str,
        stay: Stay,
        now: u64,
    ) -> Result<(u8, Code)> {
        self.need_setup(code)?;
        self.invite(name, stay, now)
    }

    pub fn setup_withdraw(&mut self, code: &Code, place: u8, now: u64) -> Result<()> {
        self.need_setup(code)?;
        self.withdraw(place, now)
    }

    /// The setup throws its power away. Somebody has to live here first,
    /// because after this only a person who lives here can let others in.
    pub fn setup_finish(&mut self, code: &Code, now: u64) -> Result<()> {
        self.need_setup(code)?;
        need(
            !self.people.is_empty(),
            "One person has to move in first. After the setup, only somebody who lives here can ask for new people.",
        )?;
        self.finish(now);
        Ok(())
    }

    // -- moving in --------------------------------------------------------

    fn invite(&mut self, name: &str, stay: Stay, now: u64) -> Result<(u8, Code)> {
        let name = clean_name(name)?;
        self.invitations.retain(|one| one.holds(now));
        let taken = |place: u8| {
            self.people.iter().any(|person| person.place == place)
                || self.invitations.iter().any(|one| one.place == place)
        };
        let Some(place) = (1..=self.places).find(|place| !taken(*place)) else {
            return say(format!(
                "All {} places are taken or promised. A start with more --places adds some.",
                self.places
            ));
        };
        let code = Code::random();
        self.invitations.push(Invitation {
            place,
            name,
            stay,
            code: code.digest(INVITATION),
            made_at: now,
        });
        self.tell(now, News::Invited { place });
        Ok((place, code))
    }

    fn withdraw(&mut self, place: u8, now: u64) -> Result<()> {
        let before = self.invitations.len();
        self.invitations.retain(|one| one.place != place);
        need(
            self.invitations.len() < before,
            "Nobody is invited to that place.",
        )?;
        self.tell(now, News::InvitationWithdrawn { place });
        Ok(())
    }

    /// The invitation to this place that fits this code.
    pub fn invitation(&self, place: u8, code: &Code, now: u64) -> Result<&Invitation> {
        self.invitations(now)
            .find(|one| one.place == place && code.is(INVITATION, &one.code))
            .context(crate::Said(
                "This invitation is not for this place, was used already, or is too old.".into(),
            ))
    }

    /// Uses the invitation up. The same person may ask again after a stop.
    pub fn move_in(
        &mut self,
        place: u8,
        code: &Code,
        person_id: &str,
        name: &str,
        public_key: &str,
        now: u64,
    ) -> Result<()> {
        if self.lives_at(place, person_id) {
            return Ok(());
        }
        let stay = self.invitation(place, code, now)?.stay;
        let name = clean_name(name)?;
        ensure!(self.person_at(place).is_none(), "somebody lives there");
        ensure!(
            hex::decode(public_key)?.len() == 32 && person_id.len() <= 64,
            "this is not a person's card"
        );
        self.invitations.retain(|one| one.place != place);
        self.people.push(Person {
            person_id: person_id.to_owned(),
            place,
            name,
            stay,
            public_key: public_key.to_owned(),
            moved_in_at: now,
            ends_at: None,
            last_request: 0,
        });
        self.tell(now, News::MovedIn { place });
        Ok(())
    }

    pub fn lives_at(&self, place: u8, person_id: &str) -> bool {
        self.person_at(place)
            .is_some_and(|person| person.person_id == person_id)
    }

    // -- what people ask for ----------------------------------------------

    /// `place` is where the request comes from. A person can only ask from
    /// their own place, with their own key, and once for each number.
    pub fn ask(&mut self, place: u8, signed: &Signed, now: u64) -> Result<Done> {
        let request: Request = serde_json::from_str(&signed.text)?;
        ensure!(request.schema == Request::SCHEMA, "another version asks");
        let person = self
            .people
            .iter_mut()
            .find(|person| person.place == place && person.person_id == request.person_id)
            .context("nobody with this name lives at that place")?;
        signed.check(&person.public_key)?;
        ensure!(
            request.number > person.last_request,
            "this request was used already"
        );
        person.last_request = request.number;
        if request.want == Want::Leave {
            self.leave(place, now);
            return Ok(Done::Settled);
        }
        need(
            self.first().is_some_and(|first| first.place == place),
            "Only the first person of the household can ask for this.",
        )?;
        match request.want {
            Want::Invite { name, stay } => {
                let (place, code) = self.invite(&name, stay, now)?;
                Ok(Done::Invited(place, code))
            }
            Want::Withdraw { place } => self.withdraw(place, now).map(|()| Done::Settled),
            Want::EndStay { place } => {
                let ends_at = now.saturating_add(NOTICE_DAYS * DAY);
                let guest = self.guest_at(place)?;
                // Asking twice does not make the notice shorter or longer.
                if guest.ends_at.is_none() {
                    guest.ends_at = Some(ends_at);
                    self.tell(now, News::StayEnded { place });
                }
                Ok(Done::Settled)
            }
            Want::KeepStay { place } => {
                self.guest_at(place)?.ends_at = None;
                self.tell(now, News::StayGoesOn { place });
                Ok(Done::Settled)
            }
            Want::Leave => unreachable!("answered above"),
        }
    }

    pub fn next_request(&self, place: u8) -> u64 {
        self.person_at(place).map_or(1, |p| p.last_request + 1)
    }

    fn guest_at(&mut self, place: u8) -> Result<&mut Person> {
        let guest = |person: &&mut Person| person.place == place && person.stay == Stay::Guest;
        self.people
            .iter_mut()
            .find(guest)
            .context(crate::Said("Only the stay of a guest can be ended.".into()))
    }

    fn leave(&mut self, place: u8, now: u64) {
        self.people.retain(|person| person.place != place);
        // The next person at this place starts without a past.
        self.news.retain(|entry| entry.news.place() != Some(place));
        if self.people.is_empty() {
            // Nobody is left who could let anybody in, and nobody whose name
            // has to stay. The next start is a new setup.
            self.invitations.clear();
            self.news.clear();
            self.setup = Setup::Open { code: None };
        } else {
            self.tell(now, News::Left { place });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::card::Card;

    struct Resident {
        card: Card,
        passphrase: String,
        place: u8,
    }

    impl Resident {
        fn new(record: &mut Record, name: &str, place: u8, code: &Code) -> Self {
            let passphrase = format!("the passphrase of {name}");
            let (card, _) = Card::new(name, &passphrase, 1).unwrap();
            record
                .move_in(place, code, &card.person_id, name, &card.public_key, 10)
                .unwrap();
            Self {
                card,
                passphrase,
                place,
            }
        }

        fn signed(&self, number: u64, want: Want) -> Signed {
            let request = Request {
                schema: Request::SCHEMA.into(),
                person_id: self.card.person_id.clone(),
                number,
                want,
            };
            self.card
                .open(&self.passphrase)
                .unwrap()
                .sign(&request)
                .unwrap()
        }

        fn asks(&self, record: &mut Record, want: Want) -> Result<Done> {
            let signed = self.signed(record.next_request(self.place), want);
            record.ask(self.place, &signed, 20)
        }

        fn invites(&self, record: &mut Record, name: &str, stay: Stay) -> (u8, Code) {
            let want = Want::Invite {
                name: name.into(),
                stay,
            };
            match self.asks(record, want).unwrap() {
                Done::Invited(place, code) => (place, code),
                Done::Settled => panic!("no invitation"),
            }
        }
    }

    /// Anna set the computer up and lives here with Ben. Carl is a guest.
    fn household() -> (Record, Code, [Resident; 3]) {
        let mut record = Record::new(4).unwrap();
        let setup = record.start(1).unwrap();
        let mut people = Vec::new();
        for (name, stay) in [
            ("Anna", Stay::Resident),
            ("Ben", Stay::Resident),
            ("Carl", Stay::Guest),
        ] {
            let (place, code) = record.setup_invite(&setup, name, stay, 5).unwrap();
            people.push(Resident::new(&mut record, name, place, &code));
        }
        record.setup_finish(&setup, 15).unwrap();
        (record, setup, people.try_into().ok().unwrap())
    }

    fn refusal<T>(result: Result<T>) -> String {
        result.err().expect("this has to be refused").to_string()
    }

    #[test]
    fn a_finished_setup_has_no_power_and_leaves_no_trace() {
        let (mut record, setup, _) = household();
        let before = serde_json::to_string(&record).unwrap();
        assert!(!before.contains(&setup.digest(SETUP)));
        for refused in [
            refusal(record.setup_invite(&setup, "Dora", Stay::Resident, 20)),
            refusal(record.setup_withdraw(&setup, 1, 20)),
            refusal(record.setup_finish(&setup, 20)),
            refusal(record.is_setup_code(&setup)),
        ] {
            assert!(refused.contains("no power any more"), "{refused}");
        }
        assert_eq!(serde_json::to_string(&record).unwrap(), before);
        assert!(
            record.start(30).is_none(),
            "no later start makes a new code"
        );
    }

    #[test]
    fn a_setup_ends_only_when_somebody_could_let_others_in() {
        let mut record = Record::new(4).unwrap();
        let first = record.start(1).unwrap();
        let (place, code) = record
            .setup_invite(&first, "Anna", Stay::Resident, 2)
            .unwrap();
        assert!(refusal(record.setup_finish(&first, 3)).contains("move in first"));
        // Somebody who lost the code starts again. The old code is worth nothing.
        let second = record.start(4).unwrap();
        assert!(record.is_setup_code(&first).is_err());
        assert!(record.invitation(place, &code, 5).is_err());
        let (place, code) = record
            .setup_invite(&second, "Anna", Stay::Resident, 5)
            .unwrap();
        Resident::new(&mut record, "Anna", place, &code);
        // Nobody pressed "finish": the next start does it.
        assert!(record.setup_finished_at().is_none());
        assert!(record.start(6).is_none());
        assert_eq!(record.setup_finished_at(), Some(6));
        assert!(refusal(record.is_setup_code(&second)).contains("no power"));
    }

    #[test]
    fn an_invitation_works_once_at_one_place_and_not_for_ever() {
        let mut record = Record::new(4).unwrap();
        let setup = record.start(1).unwrap();
        let (one, code) = record
            .setup_invite(&setup, "Anna", Stay::Resident, 2)
            .unwrap();
        let (two, other) = record.setup_invite(&setup, "Ben", Stay::Guest, 2).unwrap();
        assert_ne!(one, two);
        assert!(record.invitation(two, &code, 3).is_err());
        assert!(record.invitation(one, &setup, 3).is_err());
        let anna = Resident::new(&mut record, "Anna", one, &code);
        assert!(record.invitation(one, &code, 3).is_err());
        // The same person after a stop: nothing happens twice.
        let card = &anna.card;
        record
            .move_in(one, &code, &card.person_id, "Anna", &card.public_key, 11)
            .unwrap();
        assert_eq!(record.people().len(), 1);
        let late = 2 + INVITATION_DAYS * DAY;
        record.invitation(two, &other, late).unwrap();
        assert!(record.invitation(two, &other, late + 1).is_err());
    }

    #[test]
    fn a_person_who_comes_later_is_invited_by_the_first_person_only() {
        let (mut record, _, [anna, ben, carl]) = household();
        for other in [&ben, &carl] {
            let want = Want::Invite {
                name: "Dora".into(),
                stay: Stay::Resident,
            };
            let refused = refusal(other.asks(&mut record, want));
            assert!(refused.contains("Only the first person"), "{refused}");
        }
        let (place, code) = anna.invites(&mut record, "Dora", Stay::Resident);
        assert_eq!(place, 4);
        Resident::new(&mut record, "Dora", place, &code);
        let want = Want::Invite {
            name: "Emil".into(),
            stay: Stay::Guest,
        };
        let full = refusal(anna.asks(&mut record, want));
        assert!(full.contains("All 4 places"), "{full}");
        record.grow(5).unwrap();
        assert_eq!(anna.invites(&mut record, "Emil", Stay::Guest).0, 5);
        record.grow(2).unwrap();
        assert_eq!(record.places(), 5);
    }

    #[test]
    fn nobody_can_ask_in_the_name_of_somebody_else_or_twice() {
        let (mut record, _, [anna, ben, _]) = household();
        // Ben's own signature at Anna's place, and at his own under her name.
        let invite = || Want::Invite {
            name: "Dora".into(),
            stay: Stay::Resident,
        };
        assert!(record
            .ask(anna.place, &ben.signed(1, invite()), 20)
            .is_err());
        let mut request: Request = serde_json::from_str(&ben.signed(1, invite()).text).unwrap();
        request.person_id = anna.card.person_id.clone();
        let forged = ben
            .card
            .open(&ben.passphrase)
            .unwrap()
            .sign(&request)
            .unwrap();
        assert!(record.ask(anna.place, &forged, 20).is_err());
        assert!(record.ask(ben.place, &forged, 20).is_err());
        assert_eq!(record.invitations(20).count(), 0);
        // A true request of Anna, seen by somebody and sent again.
        let once = anna.signed(record.next_request(anna.place), invite());
        record.ask(anna.place, &once, 20).unwrap();
        let again = refusal(record.ask(anna.place, &once, 21));
        assert!(again.contains("used already"), "{again}");
        assert_eq!(record.invitations(21).count(), 1);
    }

    #[test]
    fn a_stay_ends_with_notice_and_nobody_loses_a_place() {
        let (mut record, _, [anna, ben, carl]) = household();
        for place in [anna.place, ben.place, 4] {
            let refused = refusal(anna.asks(&mut record, Want::EndStay { place }));
            assert!(refused.contains("Only the stay of a guest"), "{refused}");
        }
        assert!(ben
            .asks(&mut record, Want::EndStay { place: carl.place })
            .is_err());
        anna.asks(&mut record, Want::EndStay { place: carl.place })
            .unwrap();
        let ends = Some(20 + NOTICE_DAYS * DAY);
        assert_eq!(record.person_at(carl.place).unwrap().ends_at, ends);
        let signed = anna.signed(9, Want::EndStay { place: carl.place });
        record.ask(anna.place, &signed, 500).unwrap();
        assert_eq!(record.person_at(carl.place).unwrap().ends_at, ends);
        // There is no request that takes a person out except their own.
        record.start(u64::MAX);
        assert!(record.lives_at(carl.place, &carl.card.person_id));
        anna.asks(&mut record, Want::KeepStay { place: carl.place })
            .unwrap();
        assert_eq!(record.person_at(carl.place).unwrap().ends_at, None);
    }

    #[test]
    fn the_first_person_leaves_and_the_next_one_can_go_on() {
        let (mut record, _, [anna, ben, carl]) = household();
        anna.asks(&mut record, Want::Leave).unwrap();
        assert_eq!(record.first().unwrap().place, ben.place);
        assert_eq!(
            ben.invites(&mut record, "Dora", Stay::Resident).0,
            anna.place
        );
        ben.asks(&mut record, Want::Leave).unwrap();
        assert_eq!(record.first().unwrap().place, carl.place, "a guest is left");
        assert!(record.start(40).is_none());
        let stored = serde_json::to_string(&record).unwrap();
        assert!(!stored.contains("Anna") && !stored.contains("Ben"));
        // What is told about a place is never about the person before.
        let told: Vec<_> = record
            .news()
            .iter()
            .map(|entry| entry.news.clone())
            .collect();
        assert!(told.contains(&News::Left { place: ben.place }), "{told:?}");
        assert!(
            !told.contains(&News::MovedIn { place: ben.place }),
            "{told:?}"
        );
    }

    #[test]
    fn when_the_last_one_leaves_the_computer_is_as_new() {
        let (mut record, setup, people) = household();
        people[0].invites(&mut record, "Dora", Stay::Resident);
        for person in &people {
            person.asks(&mut record, Want::Leave).unwrap();
        }
        let left = serde_json::to_string(&record).unwrap();
        assert_eq!(
            left,
            serde_json::to_string(&Record::new(4).unwrap()).unwrap()
        );
        assert!(record.waits_for_a_start());
        let refused = refusal(record.is_setup_code(&setup));
        assert!(refused.contains("start it again"), "{refused}");
        let new = record.start(50).unwrap();
        assert!(!record.waits_for_a_start());
        record
            .setup_invite(&new, "Greta", Stay::Resident, 51)
            .unwrap();
        assert!(
            record.is_setup_code(&setup).is_err(),
            "the old code stays dead"
        );
    }
}
