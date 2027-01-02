//! Messages that this Home took over from an app, until it is known what became
//! of them.
//!
//! An app hears an ID once its message is on this disk. From then on it is
//! Home's: it goes out when the other Home can be reached, also after this one
//! was started again, and each word about it has a proof, see [`Became`].
//!
//! One message to a person follows the other, so none overtakes an earlier
//! one. A Home that was asked twice knows the message by its ID.

use super::kept::{confirm_file, read_file, remove_file, write_file, Folder, NotStored};
use super::*;
use crate::collaboration_contact_store::CollaborationContactStore;
use std::time::Instant;

const FILE: &str = "app-sent.json";
const SCHEMA: &str = "elastos.app-sent/v1";
/// Messages of one person's apps that are not delivered yet. The recipient has
/// as many places.
const MOST_WAITING: usize = MAX_QUEUED;
/// Messages of each app whose end is known. The app can ask for these.
const MOST_ENDED: usize = 512;
/// Apps that may not send any more, until what waits of them has ended.
const WITHDRAWN_FILE: &str = "app-withdrawn.json";
const WITHDRAWN_SCHEMA: &str = "elastos.app-withdrawn/v1";
const FIRST_PAUSE: Duration = Duration::from_secs(15);
const LONGEST_PAUSE: Duration = Duration::from_secs(5 * 60);
const KEPT_FOR: u64 = 7 * 24 * 60 * 60;
/// A clock can be wrong. Nothing ends by it before Home has tried this often
/// since it was started.
const TRIES_BEFORE_THE_END: u32 = 3;
/// How often Home says that a message was shown, when nobody answers.
const SHOWN_TRIES: u32 = 3;

pub(super) const NO_CONTACT_ANY_MORE: &str = "this person is not one of your contacts any more";
pub(super) const TAKEN_BACK: &str = "you took back that this app may send messages";
const TOO_MANY_WAIT: Refusal = (
    "busy",
    "too many messages of your apps wait to be delivered",
);
const NO_ROOM_HERE: Refusal = ("busy", "the disk of this Home is full");
const NOT_KEPT_HERE: Refusal = ("busy", "this Home could not store the message");
pub(super) const NOT_KNOWN: Refusal = (
    "rejected",
    "this Home knows no such message of this app, or not any more",
);

/// What is known about a message, and by what.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Became {
    /// Not delivered. This Home goes on trying.
    Waiting,
    /// The recipient's Home said that its disk has it.
    Delivered,
    /// An app of the recipient says that they were shown it, and they let it.
    Shown,
    /// This Home stopped trying.
    Failed(String),
    /// The same, because the time is over.
    Expired,
}

impl Became {
    /// A proof that it arrived counts more than that this Home gave up, and
    /// nothing undoes a proof.
    fn rank(&self) -> u8 {
        match self {
            Self::Waiting => 0,
            Self::Failed(_) | Self::Expired => 1,
            Self::Delivered => 2,
            Self::Shown => 3,
        }
    }

    pub(super) fn say(&self) -> Value {
        match self {
            Self::Waiting => json!({"state": "waiting"}),
            Self::Delivered => json!({"state": "delivered"}),
            Self::Shown => json!({"state": "shown"}),
            Self::Failed(why) => json!({"state": "failed", "why": why}),
            Self::Expired => json!({"state": "expired"}),
        }
    }
}

/// A later version may add a field, and an Undo of it has to read this file.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct Sent {
    pub(super) message_id: String,
    /// See [`conversations::app_key`].
    app: String,
    /// The opening of the app, for the connection that the person chose for it.
    opened_as: String,
    to: String,
    /// Where it went, noted before it goes. A notice from another device is not
    /// believed, and none while this is empty.
    #[serde(default)]
    devices: Vec<String>,
    /// Gone once it is known what became of the message.
    body: String,
    attachments: Vec<String>,
    accepted_at: u64,
    became: Became,
    /// The app has heard of this.
    told: bool,
}

#[derive(Default, Serialize, Deserialize)]
struct SentFile {
    schema: String,
    /// In the order in which this Home took them over.
    sent: Vec<Sent>,
}

#[derive(Default, Serialize, Deserialize)]
struct WithdrawnFile {
    schema: String,
    /// As a launch names them, see [`Sent::opened_as`].
    apps: BTreeSet<String>,
}

/// The door writes this file, and the outbox takes it away. What the disk did
/// not take stands here, for each folder of a person, until that has ended or
/// Home does.
static WITHDRAWN: Mutex<BTreeMap<(PathBuf, String), BTreeSet<String>>> =
    Mutex::new(BTreeMap::new());

/// The door and the outbox can write the same folder in two ways.
fn folder_key(person: Folder<'_>) -> (PathBuf, String) {
    let root = std::fs::canonicalize(person.data_root);
    let root = root.unwrap_or_else(|_| person.data_root.to_path_buf());
    (root, person.localhost_root.to_string())
}

fn withdrawn<'a>(person: impl Into<Folder<'a>>) -> anyhow::Result<Option<WithdrawnFile>> {
    let noted = read_file::<WithdrawnFile>(person, WITHDRAWN_FILE)?;
    anyhow::ensure!(
        noted
            .as_ref()
            .is_none_or(|noted| noted.schema == WITHDRAWN_SCHEMA),
        "this version does not know which apps may not send any more"
    );
    Ok(noted)
}

/// The person takes back that `app` may send. After `Ok` nothing that waits of
/// it goes out, also when Home ends before anybody could look at it; after an
/// error, as long as this Home runs. It needs neither the messages nor the
/// contacts, so it works when these do not.
#[cfg(unix)]
pub(crate) fn note_withdrawal(person: Folder<'_>, app: &str) -> anyhow::Result<()> {
    let mut not_stored = WITHDRAWN.lock().unwrap_or_else(|error| error.into_inner());
    let store = || {
        let mut noted = withdrawn(person)?.unwrap_or_default();
        noted.schema = WITHDRAWN_SCHEMA.into();
        noted.apps.insert(app.to_string());
        write_file(person, WITHDRAWN_FILE, &noted)?;
        confirm_file(person, WITHDRAWN_FILE)
    };
    store().inspect_err(|_| {
        let apps = not_stored.entry(folder_key(person)).or_default();
        apps.insert(app.to_string());
    })
}

#[derive(Default)]
struct Turn {
    running: bool,
    tries: u32,
    next: Option<Instant>,
}

/// The messages of one person's apps on their way out.
#[derive(Default)]
pub(super) struct Outbox {
    read: bool,
    sent: Vec<Sent>,
    /// The disk does not have what stands here. The next change brings it.
    behind: bool,
    /// A withdrawal still stands. It would end what is taken over now, too.
    withdrawing: bool,
    turns: BTreeMap<String, Turn>,
}

fn pause_after(tries: u32) -> Duration {
    FIRST_PAUSE
        .saturating_mul(2u32.saturating_pow(tries.saturating_sub(1)))
        .min(LONGEST_PAUSE)
}

impl Outbox {
    /// Comes before every look. An error says that nobody knows what waits.
    pub(super) fn open(&mut self, person: &CollaborationContactStore) -> anyhow::Result<()> {
        self.read_all(person)?;
        self.end_withdrawn(person)
    }

    /// Ends what waits of the apps in [`WITHDRAWN_FILE`] and [`WITHDRAWN`]. Both
    /// forget them when that is on the disk, and until then no message is taken
    /// over. So this never ends what an app sends with a new right.
    fn end_withdrawn(&mut self, person: &CollaborationContactStore) -> anyhow::Result<()> {
        let mut not_stored = WITHDRAWN.lock().unwrap_or_else(|error| error.into_inner());
        let folder = folder_key(person.into());
        let noted = withdrawn(person)?;
        let mut apps = not_stored.get(&folder).cloned().unwrap_or_default();
        self.withdrawing = noted.is_some() || !apps.is_empty();
        if !self.withdrawing {
            return Ok(());
        }
        let is_file = noted.is_some();
        apps.extend(noted.unwrap_or_default().apps);
        for app in &apps {
            let key = conversations::app_key(person, app)?;
            self.withdraw(person, &key, TAKEN_BACK);
            // An app that is not installed any more has no key.
            self.withdraw(person, app, TAKEN_BACK);
        }
        if self.behind {
            self.save(person);
        }
        if self.behind {
            // It has ended here, and does so again after a start.
            return Ok(());
        }
        if is_file {
            remove_file(person, WITHDRAWN_FILE)?;
        }
        not_stored.remove(&folder);
        self.withdrawing = false;
        Ok(())
    }

    fn read_all(&mut self, person: &CollaborationContactStore) -> anyhow::Result<()> {
        if self.read {
            return Ok(());
        }
        let kept = read_file::<SentFile>(person, FILE)?.unwrap_or_default();
        anyhow::ensure!(
            kept.sent.is_empty() || kept.schema == SCHEMA,
            "this version does not know the messages that wait here"
        );
        // The Home before this one may have ended just then.
        confirm_file(person, FILE)?;
        self.sent = kept.sent;
        self.read = true;
        Ok(())
    }

    fn write(&mut self, person: &CollaborationContactStore) -> anyhow::Result<()> {
        let ended = |sent: &&Sent| sent.became != Became::Waiting;
        let mut of_app = BTreeMap::<_, usize>::new();
        for sent in self.sent.iter().filter(ended) {
            *of_app.entry(sent.app.clone()).or_default() += 1;
        }
        self.sent.retain(|sent| {
            let left = of_app.get_mut(&sent.app).filter(|_| ended(&sent));
            let goes = left.filter(|left| **left > MOST_ENDED);
            goes.map(|left| *left -= 1).is_none()
        });
        let kept = SentFile {
            schema: SCHEMA.into(),
            sent: self.sent.clone(),
        };
        self.behind = true;
        write_file(person, FILE, &kept)?;
        confirm_file(person, FILE)?;
        self.behind = false;
        Ok(())
    }

    /// Takes a message over. Only after `Ok` may its app hear that Home has it.
    fn accept(&mut self, person: &CollaborationContactStore, sent: Sent) -> Result<(), Refusal> {
        if self.withdrawing {
            return Err(NOT_KEPT_HERE);
        }
        let waits = |it: &&Sent| it.became == Became::Waiting;
        if self.sent.iter().filter(waits).count() >= MOST_WAITING {
            return Err(TOO_MANY_WAIT);
        }
        let id = sent.message_id.clone();
        self.sent.push(sent);
        let Err(error) = self.write(person) else {
            return Ok(());
        };
        tracing::warn!(error = %format!("{error:#}"), "a message of an app was not stored");
        // The fault can come after the new file has its name.
        let there = read_file::<SentFile>(person, FILE);
        let there = there.map(|kept| {
            let sent = kept.unwrap_or_default().sent;
            sent.iter().any(|sent| sent.message_id == id)
        });
        if there.is_ok_and(|there| !there) {
            self.sent.retain(|sent| sent.message_id != id);
            return Err(match NotStored::because_of(&error) {
                NotStored::NoRoom => NO_ROOM_HERE,
                _ => NOT_KEPT_HERE,
            });
        }
        // It may be there after a start. So it stays here and goes out, and
        // the app hears that nobody can tell yet.
        Err(NO_ANSWER)
    }

    /// What is known now about this message, if it is news. What the disk
    /// cannot take stays here: after a start it is asked for again.
    fn note(&mut self, person: &CollaborationContactStore, message_id: &str, became: Became) {
        let known = |sent: &&mut Sent| sent.message_id == message_id;
        let Some(sent) = self.sent.iter_mut().find(known) else {
            return;
        };
        if became.rank() <= sent.became.rank() {
            return;
        }
        // The words are kept as long as they may still have to go out.
        sent.body.clear();
        sent.attachments.clear();
        sent.became = became;
        sent.told = false;
        self.save(person);
        NEWS.notify_waiters();
    }

    /// Whether what was taken back has ended, also on the disk.
    pub(super) fn has_withdrawn(&self) -> bool {
        !self.behind && !self.withdrawing
    }

    fn save(&mut self, person: &CollaborationContactStore) {
        if let Err(error) = self.write(person) {
            let error = format!("{error:#}");
            tracing::warn!(error, "what became of a message was not stored");
        }
    }

    /// The next thing that `app` has not heard, but for what it has just now.
    pub(super) fn news_for(&self, app: &str, held: impl Fn(&Value) -> bool) -> Option<Value> {
        let mut news = self
            .sent
            .iter()
            .filter(|sent| sent.app == app && !sent.told);
        news.find_map(|sent| {
            let mut event = sent.became.say();
            event["kind"] = json!("changed");
            event["message_id"] = json!(sent.message_id);
            (sent.became != Became::Waiting && !held(&event)).then_some(event)
        })
    }

    /// The app is finished with that.
    pub(super) fn told(&mut self, person: &CollaborationContactStore, event: &Value) {
        let known = self.sent.iter_mut().find(|sent| {
            // Something newer may have come while the app had this.
            let same = sent.became.say()["state"] == event["state"];
            event["message_id"] == sent.message_id && same
        });
        if let Some(sent) = known {
            sent.told = true;
            self.save(person);
        }
    }

    pub(super) fn look_up(&self, app: &str, message_id: &str) -> Result<Value, Refusal> {
        let mut all = self.sent.iter();
        let sent = all.find(|sent| sent.app == app && sent.message_id == message_id);
        sent.map(|sent| sent.became.say()).ok_or(NOT_KNOWN)
    }

    /// Everything of this app that still waits ends, because of `why`.
    fn withdraw(&mut self, person: &CollaborationContactStore, app: &str, why: &str) {
        let of_app = |sent: &&Sent| {
            (sent.app == app || sent.opened_as == app) && sent.became == Became::Waiting
        };
        let ids: Vec<_> = self.sent.iter().filter(of_app).collect();
        let ids: Vec<_> = ids.iter().map(|sent| sent.message_id.clone()).collect();
        for id in ids {
            self.note(person, &id, Became::Failed(why.into()));
        }
    }

    /// Whether a look can find something to do. It reads no file.
    fn has_work(&self) -> bool {
        let now = Instant::now();
        let free = |turn: &Turn| !turn.running && turn.next.is_none_or(|next| next <= now);
        let mut waiting = self.sent.iter().filter(|it| it.became == Became::Waiting);
        !self.read || self.behind || waiting.any(|it| self.turns.get(&it.to).is_none_or(free))
    }

    /// The people for whom something waits and whose turn it is. Each is
    /// marked as being tried.
    fn due(&mut self) -> Vec<String> {
        let waiting = self.sent.iter().filter(|it| it.became == Became::Waiting);
        let people: BTreeSet<_> = waiting.map(|sent| sent.to.clone()).collect();
        self.turns
            .retain(|to, turn| turn.running || people.contains(to));
        people.into_iter().filter(|to| self.is_due(to)).collect()
    }

    fn is_due(&mut self, to: &str) -> bool {
        if self.next_for(to).is_none() {
            return false;
        }
        let turn = self.turns.entry(to.to_string()).or_default();
        let due = !turn.running && turn.next.is_none_or(|next| next <= Instant::now());
        turn.running |= due;
        due
    }

    fn waits(&self, message_id: &str) -> bool {
        let mut waiting = self.sent.iter();
        waiting.any(|sent| sent.message_id == message_id && sent.became == Became::Waiting)
    }

    fn next_for(&self, to: &str) -> Option<&Sent> {
        let mut waiting = self.sent.iter();
        waiting.find(|sent| sent.to == to && sent.became == Became::Waiting)
    }
}

impl CollaborationDirectMessageService {
    /// Runs `act` on what this person's apps have sent. An error says that
    /// nobody knows what that is.
    pub(super) fn with_outbox<T>(
        &self,
        context: &DirectContext,
        act: impl FnOnce(&mut Outbox, &CollaborationContactStore) -> T,
    ) -> Result<T, Refusal> {
        let mut inboxes = self.app_inboxes();
        let person = context.profile.document().profile_did.clone();
        let outbox = &mut inboxes.entry(person).or_default().outbox;
        outbox.open(&context.contact_store).map_err(|error| {
            tracing::warn!(error = %format!("{error:#}"), "messages of apps are unreadable");
            UNAVAILABLE
        })?;
        if outbox.behind {
            outbox.save(&context.contact_store);
        }
        Ok(act(outbox, &context.contact_store))
    }

    /// Takes a message of an app over and tries at once. The answer comes when
    /// this disk has it, and does not wait for the other Home.
    pub(super) fn take_over(
        &self,
        context: &DirectContext,
        app: &str,
        conversation: &str,
        message: AppMessage,
    ) -> Result<String, Value> {
        check_content(&message.body, &message.attachments).map_err(refused)?;
        let id = message.message_id;
        validate_id(&id, "app message id")
            .map_err(|_| refused(("rejected", "the message is not complete")))?;
        let store = &context.contact_store;
        let meant = conversations::app_key(store, app).and_then(|key| {
            let meant = conversations::meant_by(store, &key, conversation)?;
            Ok((key, meant))
        });
        let (key, meant) = meant.map_err(|error| {
            tracing::warn!(error = %format!("{error:#}"), "contacts are unreadable");
            refused(UNAVAILABLE)
        })?;
        let (to, _) = meant.ok_or_else(|| refused(NO_CONVERSATION))?;
        verified_device(context, &to).map_err(refused)?;
        let sent = Sent {
            message_id: id.clone(),
            app: key,
            opened_as: app.to_string(),
            to: to.clone(),
            devices: Vec::new(),
            body: message.body,
            attachments: message.attachments,
            accepted_at: now_ts(),
            became: Became::Waiting,
            told: false,
        };
        let accepted = self.with_outbox(context, |outbox, person| {
            if outbox.sent.iter().any(|sent| sent.message_id == id) {
                return Err(("rejected", "this message was sent before"));
            }
            outbox.accept(person, sent)
        });
        let accepted = accepted.and_then(|accepted| accepted);
        let answer = match accepted {
            Ok(()) => Ok(id),
            Err(NO_ANSWER) => Err(may_have_arrived(&id)),
            Err(refusal) => return Err(refused(refusal)),
        };
        self.their_home_is_on(context, &to);
        answer
    }

    /// Somebody's Home spoke to this one, or something new waits for it. What
    /// waits is tried now and not at the end of a pause.
    pub(super) fn their_home_is_on(&self, context: &DirectContext, person: &str) {
        let begun = self.with_outbox(context, |outbox, _| {
            if let Some(turn) = outbox.turns.get_mut(person) {
                turn.next = None;
            }
            outbox.is_due(person)
        });
        if begun == Ok(true) {
            let (service, context) = (self.clone(), context.clone());
            let person = person.to_string();
            tokio::spawn(async move { service.deliver_to(&context, &person).await });
        }
    }

    /// One look for everybody here, from Home's own clock.
    pub(crate) fn deliver_app_messages(&self, now: u64) {
        let people: Vec<String> = match self.inner.contexts.lock() {
            Ok(contexts) => contexts.keys().cloned().collect(),
            Err(_) => return,
        };
        for person in people {
            let idle = {
                let inboxes = self.app_inboxes();
                let outbox = inboxes.get(&person).map(|inbox| &inbox.outbox);
                outbox.is_some_and(|outbox| !outbox.has_work())
            };
            if idle {
                continue;
            }
            let Ok(context) = self.context(&person, now) else {
                continue;
            };
            let due = self.with_outbox(&context, |outbox, _| outbox.due());
            for to in due.unwrap_or_default() {
                let (service, context) = (self.clone(), context.clone());
                tokio::spawn(async move { service.deliver_to(&context, &to).await });
            }
        }
    }

    /// Everything that waits for this person, one after the other, until one
    /// does not go.
    async fn deliver_to(&self, context: &DirectContext, to: &str) {
        loop {
            // Whoever adds one after this look finds that nobody is on the way.
            let next = self.with_outbox(context, |outbox, _| {
                let next = outbox.next_for(to).cloned();
                if next.is_none() {
                    outbox.turns.remove(to);
                }
                next
            });
            let sent = match next {
                Ok(Some(sent)) => sent,
                Ok(None) => return,
                Err(_) => return self.tries_later(context, to),
            };
            let id = sent.message_id.clone();
            let outcome = self.bring_one(context, sent).await;
            let goes_on = self.with_outbox(context, |outbox, person| {
                // It was taken back meanwhile, and says nothing about the way.
                if outcome.is_err() && !outbox.waits(&id) {
                    return true;
                }
                let turn = outbox.turns.entry(to.to_string()).or_default();
                turn.tries = match outcome {
                    Ok(()) => 0,
                    Err(_) => turn.tries.saturating_add(1),
                };
                let tries = turn.tries;
                turn.next = (tries > 0).then(|| Instant::now() + pause_after(tries));
                let became = match outcome {
                    Ok(()) => Became::Delivered,
                    Err(NOT_VERIFIED) => Became::Failed(NO_CONTACT_ANY_MORE.into()),
                    Err(_) => {
                        let sent = outbox.sent.iter().find(|sent| sent.message_id == id);
                        let since = sent.map_or(u64::MAX, |sent| sent.accepted_at);
                        let old = now_ts().saturating_sub(since) >= KEPT_FOR;
                        if !(old && tries >= TRIES_BEFORE_THE_END) {
                            turn.running = false;
                            return false;
                        }
                        Became::Expired
                    }
                };
                outbox.note(person, &id, became);
                true
            });
            match goes_on {
                Ok(true) => {}
                Ok(false) => return,
                Err(_) => return self.tries_later(context, to),
            }
        }
    }

    /// Nobody knows now what may go out. Home looks again after a pause.
    fn tries_later(&self, context: &DirectContext, to: &str) {
        let mut inboxes = self.app_inboxes();
        let inbox = inboxes.get_mut(&context.profile.document().profile_did);
        if let Some(turn) = inbox.and_then(|inbox| inbox.outbox.turns.get_mut(to)) {
            turn.running = false;
            turn.next = Some(Instant::now() + FIRST_PAUSE);
        }
    }

    /// One try. [`NOT_VERIFIED`] only when this person is no contact any more.
    async fn bring_one(&self, context: &DirectContext, sent: Sent) -> Result<(), Refusal> {
        let to = sent.to;
        let device = match verified_device(context, &to) {
            Ok(device) => device,
            Err(refusal) => {
                let contacts = context.contact_store.snapshot().map_err(|_| UNAVAILABLE)?;
                let known =
                    |it: &crate::collaboration_contact_store::CollaborationAcceptedContact| {
                        it.remote_profile_did() == to
                    };
                let mut known_contacts = contacts.contacts().iter().chain(contacts.on_hold());
                return Err(match known_contacts.any(known) {
                    // Their Profile is on its way.
                    true => UNREACHABLE,
                    false => refusal,
                });
            }
        };
        let id = sent.message_id;
        self.with_outbox(context, |outbox, person| {
            let known = outbox.sent.iter_mut().find(|sent| sent.message_id == id);
            if let Some(sent) = known.filter(|sent| !sent.devices.contains(&device)) {
                sent.devices.push(device.clone());
                outbox.save(person);
            }
        })?;
        let sender = context.profile.document().profile_did.clone();
        let about = Sending {
            app: sent.opened_as,
            from: sender.clone(),
            to: to.clone(),
            message_id: id.clone(),
        };
        // Home looks before each time that it leaves: the right to send may have
        // been taken back since the last one. What is on its way stays so.
        let ring = async |profile: Option<Value>| {
            if !self.with_outbox(context, |outbox, _| outbox.waits(&id))? {
                return Err(NOT_ACCEPTED);
            }
            // A hold can also start between the two attempts.
            if verified_device(context, &to).as_ref() != Ok(&device) {
                return Err(UNREACHABLE);
            }
            let delivery = AppDelivery {
                op: APP_DELIVER_OP.to_string(),
                to: to.clone(),
                from: sender.clone(),
                message_id: id.clone(),
                body: sent.body.clone(),
                attachments: sent.attachments.clone(),
                profile,
            };
            let ring = self.ring(vec![device.clone()], delivery, None, about.clone());
            outcome_of_delivery(&ring.await)
        };
        let mut outcome = ring(None).await;
        if let (Err(NOT_ACCEPTED), Some(shown)) = (outcome, numbers::profile_to_show(context)) {
            outcome = ring(Some(shown)).await;
        }
        match outcome {
            // The other Home says no to a message of a stranger, and also while
            // it is locked. Which of the two it is, it does not tell.
            Err(NOT_VERIFIED) => Err(NOT_ACCEPTED),
            outcome => outcome,
        }
    }

    /// The recipient's Home told something about a message that went to it. Only
    /// the device that a contact's signed Profile names is believed, or one that
    /// the message went to.
    pub(super) fn heard_of_message(
        &self,
        context: &DirectContext,
        notice: &AppRead,
        device: &str,
        became: Became,
    ) -> bool {
        let Ok(known) = verified_device(context, &notice.from) else {
            return false;
        };
        let heard = self.with_outbox(context, |outbox, person| {
            let mut sent = outbox.sent.iter();
            let theirs = sent.any(|sent| {
                sent.message_id == notice.message_id
                    && sent.to == notice.from
                    // Nobody can have what never went out.
                    && !sent.devices.is_empty()
                    && (known == device || sent.devices.iter().any(|it| it == device))
            });
            if theirs {
                outbox.note(person, &notice.message_id, became);
            }
            theirs
        });
        heard == Ok(true)
    }

    /// Tells the sender's Home that this person was shown a message. The app
    /// does not wait for it. When nobody answers it is lost after a few tries,
    /// and the message stays delivered.
    pub(super) fn say_shown(&self, context: &DirectContext, told: (String, String)) {
        let notice = AppRead {
            op: APP_SHOWN_OP.to_string(),
            to: told.0.clone(),
            from: context.profile.document().profile_did.clone(),
            message_id: told.1.clone(),
        };
        let (service, context) = (self.clone(), context.clone());
        tokio::spawn(async move {
            for tries in 1..=SHOWN_TRIES {
                let Ok(device) = verified_device(&context, &notice.to) else {
                    break;
                };
                let call = service.call_home(&notice.to, device, APP_SHOWN_OP, &notice);
                match call.await {
                    Ok(_) => return,
                    Err(_) if tries == SHOWN_TRIES => {}
                    Err(_) => tokio::time::sleep(pause_after(tries)).await,
                }
            }
            // The app can say it again.
            let mut inboxes = service.app_inboxes();
            if let Some(inbox) = inboxes.get_mut(&notice.from) {
                inbox.told_shown.retain(|known| *known != told);
            }
        });
    }
}

#[cfg(all(test, unix))]
#[path = "sent_tests.rs"]
mod tests;
