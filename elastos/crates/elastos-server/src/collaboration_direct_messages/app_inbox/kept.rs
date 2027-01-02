//! The messages that wait for a person's apps, on the disk. A message is stored
//! here before its sender hears `delivered`. It leaves once an app is finished
//! with it, and not when Home starts again.
//!
//! One file holds all of them, so each change is there whole or not at all. A
//! Home that is too old to know the file leaves it as it is.

use super::*;
use crate::collaboration_contact_store::CollaborationContactStore;

const KEPT_MESSAGES_OBJECT: &str = "app-messages.json";
const KEPT_MESSAGES_SCHEMA: &str = "elastos.app-messages/v1";

#[derive(PartialEq, Serialize, Deserialize)]
struct KeptMessages {
    schema: String,
    /// Oldest first, also those that an app holds.
    messages: Vec<Value>,
    /// See [`AppInbox::taken_in`].
    taken_in: VecDeque<(String, String)>,
    /// See [`AppInbox::handed`].
    #[serde(default, skip_serializing_if = "VecDeque::is_empty")]
    handed: VecDeque<(String, String, String)>,
}

/// What Home knows about the file of one person.
#[derive(Default, PartialEq)]
pub(super) enum OnDisk {
    #[default]
    Unread,
    /// It holds what [`AppInbox`] holds, and that lasts.
    Same,
    /// A change failed when the new file may already have had its name.
    Unsure,
}

/// Why a change is not certain to be on the disk.
#[derive(Debug, PartialEq)]
pub(super) enum NotStored {
    /// The disk holds what it held before, because it is full.
    NoRoom,
    /// The disk holds what it held before.
    Failed,
    /// Nobody knows which of the two it holds.
    Unsure,
}

impl NotStored {
    pub(super) fn because_of(error: &anyhow::Error) -> Self {
        match crate::library::is_full_disk(error) {
            true => Self::NoRoom,
            false => Self::Failed,
        }
    }
}

/// The folder of one person in this Home.
#[derive(Clone, Copy)]
pub(crate) struct Folder<'a> {
    pub(crate) data_root: &'a Path,
    pub(crate) principal_id: &'a str,
    pub(crate) localhost_root: &'a str,
}

impl<'a> From<&'a CollaborationContactStore> for Folder<'a> {
    fn from(person: &'a CollaborationContactStore) -> Self {
        Self {
            data_root: person.data_root(),
            principal_id: person.principal_id(),
            localhost_root: person.localhost_root(),
        }
    }
}

/// A file beside the messages of a person's apps, protected with their key.
fn place(person: Folder<'_>, file: &str) -> anyhow::Result<(String, PathBuf)> {
    let folder = ".AppData/ElastOS/Messages";
    let uri = format!("{}/{folder}/{file}", person.localhost_root);
    let path = elastos_common::localhost::rooted_localhost_fs_path(person.data_root, &uri)
        .ok_or_else(|| anyhow::anyhow!("invalid place for messages to apps"))?;
    Ok((uri, path))
}

/// `None` only for a file that is not there.
pub(super) fn read_file<'a, T: serde::de::DeserializeOwned>(
    person: impl Into<Folder<'a>>,
    file: &str,
) -> anyhow::Result<Option<T>> {
    let person = person.into();
    let (uri, path) = place(person, file)?;
    if !path.try_exists()? {
        return Ok(None);
    }
    let (root, id) = (person.data_root, person.principal_id);
    let bytes = read_principal_root_object(root, id, person.localhost_root, &uri, &path)?;
    let read = serde_json::from_slice(&bytes).context("invalid store of messages to apps")?;
    Ok(Some(read))
}

pub(super) fn write_file<'a>(
    person: impl Into<Folder<'a>>,
    file: &str,
    kept: &impl Serialize,
) -> anyhow::Result<()> {
    let person = person.into();
    let (uri, path) = place(person, file)?;
    write_protected_principal_root_object(
        person.data_root,
        person.principal_id,
        person.localhost_root,
        &uri,
        &path,
        &serde_json::to_vec(kept)?,
    )
}

/// Comes before anybody relies on a file that was found, or made just now with
/// its folders.
pub(super) fn confirm_file<'a>(person: impl Into<Folder<'a>>, file: &str) -> anyhow::Result<()> {
    let person = person.into();
    let (_, path) = place(person, file)?;
    if path.try_exists()? {
        elastos_common::durable_file::confirm(person.data_root, &path)?;
    }
    Ok(())
}

/// The file has done its work. A stop just now can bring it back.
pub(super) fn remove_file(person: &CollaborationContactStore, file: &str) -> anyhow::Result<()> {
    let (_, path) = place(person.into(), file)?;
    std::fs::remove_file(&path)?;
    elastos_common::durable_file::sync_parent(&path)?;
    Ok(())
}

/// Only a file that is not there means that nothing waits.
fn read(person: &CollaborationContactStore) -> anyhow::Result<KeptMessages> {
    let Some(kept) = read_file::<KeptMessages>(person, KEPT_MESSAGES_OBJECT)? else {
        return Ok(KeptMessages::default());
    };
    if kept.schema != KEPT_MESSAGES_SCHEMA {
        anyhow::bail!("this version does not know the store of messages to apps");
    }
    Ok(kept)
}

fn write(person: &CollaborationContactStore, kept: &KeptMessages) -> anyhow::Result<()> {
    write_file(person, KEPT_MESSAGES_OBJECT, kept)
}

fn confirm(person: &CollaborationContactStore) -> anyhow::Result<()> {
    confirm_file(person, KEPT_MESSAGES_OBJECT)
}

impl Default for KeptMessages {
    fn default() -> Self {
        Self {
            schema: KEPT_MESSAGES_SCHEMA.to_string(),
            messages: Vec::new(),
            taken_in: VecDeque::new(),
            handed: VecDeque::new(),
        }
    }
}

impl AppInbox {
    /// Comes before every look at the messages. An error says that nobody
    /// knows what waits, which is not the same as nothing.
    ///
    /// Gives the messages that an app was finished with when nobody could say
    /// whether that is stored. Now it is, and their senders have to hear `read`.
    pub(super) fn open(
        &mut self,
        person: &CollaborationContactStore,
    ) -> anyhow::Result<Vec<Value>> {
        if self.on_disk == OnDisk::Same {
            return Ok(Vec::new());
        }
        let kept = read(person)?;
        if self.on_disk == OnDisk::Unsure {
            // The file is whole, but perhaps not certain to stay.
            write(person, &kept)?;
        }
        // The Home before this one may have ended just then, too.
        confirm(person)?;
        let mut finished = Vec::new();
        self.lent.retain(|_, loan| {
            let stays = loan.event["kind"] != "received" || kept.messages.contains(&loan.event);
            if !stays {
                finished.push(loan.event.clone());
            }
            stays
        });
        for message in &kept.messages {
            let lent = self.lent.values().any(|loan| loan.event == *message);
            if !lent && !self.messages.contains(message) {
                self.messages.push_back(message.clone());
            }
        }
        self.kept = kept.messages;
        self.taken_in = kept.taken_in;
        self.handed = kept.handed;
        self.on_disk = OnDisk::Same;
        Ok(finished)
    }

    /// Stores a message that arrived. Only then may anybody hear of it.
    pub(super) fn store_received(
        &mut self,
        person: &CollaborationContactStore,
        message: &Value,
    ) -> Result<(), NotStored> {
        let mut next = self.as_kept();
        next.messages.push(message.clone());
        note_taken_in(&mut next.taken_in, message);
        self.store(person, next)
    }

    fn as_kept(&self) -> KeptMessages {
        KeptMessages {
            messages: self.kept.clone(),
            taken_in: self.taken_in.clone(),
            handed: self.handed.clone(),
            ..KeptMessages::default()
        }
    }

    /// Stores that `launch` is finished with the message it names, and for an
    /// app of the agreed form which app that is. Only then may it get another
    /// one, and may the sender hear `read`.
    pub(super) fn store_finished(
        &mut self,
        person: &CollaborationContactStore,
        (key, launch): (Option<&str>, &str),
        finished: Option<u64>,
        readers: &[String],
    ) -> Result<(), NotStored> {
        let done = self.finishing(launch, finished, readers);
        let Some(message) = done
            .map(|holder| &self.lent[&holder].event)
            .filter(|event| event["kind"] == "received")
        else {
            return Ok(());
        };
        let mut next = self.as_kept();
        next.messages.retain(|kept| kept != message);
        note_taken_in(&mut next.taken_in, message);
        let word = |field: &str| message[field].as_str().map(str::to_string);
        if let (Some(key), Some(from), Some(id)) = (key, word("from"), word("message_id")) {
            push_bounded(&mut next.handed, (key.to_string(), from, id));
        }
        self.store(person, next)
    }

    fn store(
        &mut self,
        person: &CollaborationContactStore,
        next: KeptMessages,
    ) -> Result<(), NotStored> {
        let stored = write(person, &next).and_then(|()| {
            // The first message made the file, and perhaps its folders.
            match self.taken_in.is_empty() {
                true => confirm(person),
                false => Ok(()),
            }
        });
        let Err(error) = stored else {
            self.kept = next.messages;
            self.taken_in = next.taken_in;
            self.handed = next.handed;
            return Ok(());
        };
        tracing::debug!(error = %format!("{error:#}"), "messages to apps could not be stored");
        // The fault can come after the new file has its name.
        if !read(person).is_ok_and(|now| now != next) {
            self.on_disk = OnDisk::Unsure;
            return Err(NotStored::Unsure);
        }
        Err(NotStored::because_of(&error))
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::super::tests::{closes, fill_with_others, may_read};
    use super::super::*;
    use super::{read, NotStored};
    use crate::did_route_resolver::tests::contacts::{crossed_pair, Home};
    use elastos_common::durable_file::stop_after;
    use elastos_runtime::provider::ProviderCarrierInvoker;
    use futures_util::FutureExt;
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    /// Bob's Home from one start to the next. Nothing but his folder is there
    /// before and after.
    struct Running<'a> {
        home: &'a Home,
        registry: Arc<ProviderRegistry>,
        direct: CollaborationDirectMessageService,
        said: Arc<Said>,
    }

    /// What Bob's Home says to other Homes: the call and the message.
    #[derive(Default)]
    struct Said {
        calls: Mutex<Vec<String>>,
        offline: std::sync::atomic::AtomicBool,
    }

    #[async_trait::async_trait]
    impl ProviderCarrierInvoker for Said {
        async fn invoke_carrier_provider(
            &self,
            _route: &ProviderCarrierRoute,
            _invocation: &ProviderInvocation,
            request: Value,
        ) -> Result<Value, ProviderError> {
            let word = |field: &str| request[field].as_str().unwrap().to_string();
            let call = format!("{} {}", word("op"), word("message_id"));
            self.calls.lock().unwrap().push(call);
            if self.offline.load(std::sync::atomic::Ordering::Relaxed) {
                return Err(ProviderError::Unavailable("sender offline".into()));
            }
            Ok(ok())
        }
    }

    async fn started(home: &Home) -> Running<'_> {
        let before = home.service.direct_message_service();
        let registry = Arc::new(ProviderRegistry::new());
        let said = Arc::new(Said::default());
        registry.set_carrier_invoker(said.clone()).await;
        let direct = CollaborationDirectMessageService::new(
            home.identity.device_key.clone(),
            before.inner.network.clone(),
            registry.clone(),
        )
        .await
        .unwrap();
        direct
            .register_verified_context_for_test(home.store.clone(), home.identity.profile.clone())
            .unwrap();
        Running {
            home,
            registry,
            direct,
            said,
        }
    }

    impl Running<'_> {
        fn gets(&self, from: &Home, id: &str) -> Value {
            let message = json!({
                "op": APP_DELIVER_OP, "to": self.home.store.local_profile_did(),
                "from": from.store.local_profile_did(), "message_id": id,
                "body": format!("the words of {id}"),
                "attachments": ["localhost://WebSpaces/Photos/1.png"],
            });
            self.direct
                .receive_app_message(message, from.store.local_device_did())
        }

        /// What one launch of Bob's app gets when it asks.
        async fn asks(&self, launch: &str, finished: Option<u64>) -> Value {
            may_read(launch);
            let request = json!({
                "op": APP_NEXT_EVENT_OP, "principal_id": self.home.store.principal_id(),
                "app": "chat", "launch": launch, "body": NextEvent { finished, handles: false },
            });
            local_call(&self.registry, APP_NEXT_EVENT_OP, request)
                .await
                .unwrap()
        }

        /// Other people's messages take all places that are left.
        fn others_fill(&self) {
            let person = self.home.store.local_profile_did();
            let mut inboxes = self.direct.app_inboxes();
            let inbox = inboxes.entry(person.into()).or_default();
            fill_with_others(inbox, &self.home.store);
        }

        /// An app takes everything that is there, and ends.
        async fn empties(&self, launch: &str) -> Vec<String> {
            let (mut ids, mut finished) = (Vec::new(), None);
            loop {
                let event = self.asks(launch, finished).await;
                if event["status"] == "empty" {
                    closes(launch);
                    return ids;
                }
                let event = &event["data"];
                let id = event["message_id"].as_str().unwrap().to_string();
                assert_eq!(event["body"], format!("the words of {id}"));
                assert_eq!(
                    event["attachments"][0],
                    "localhost://WebSpaces/Photos/1.png"
                );
                finished = Some(event["loan"].as_u64().unwrap());
                ids.push(id);
            }
        }
    }

    fn ok() -> Value {
        json!({"status": "ok"})
    }

    fn file_of(home: &Home) -> PathBuf {
        let uri = format!(
            "{}/.AppData/ElastOS/Messages/app-messages.json",
            home.store.localhost_root()
        );
        elastos_common::localhost::rooted_localhost_fs_path(home.store.data_root(), &uri).unwrap()
    }

    fn closed_folder(folder: &Path, closed: bool) {
        let mode = if closed { 0o500 } else { 0o700 };
        std::fs::set_permissions(folder, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    /// The next file of this thread finds its folder closed.
    fn the_next_write_fails(home: &Home) {
        let folder = file_of(home).parent().unwrap().to_path_buf();
        crate::auth::before_the_next_object_commit(move |_| closed_folder(&folder, true));
    }

    /// "Delivered" holds over every start of Bob's Home: the message is there
    /// until an app is finished with it, and then it is gone for good, also
    /// when it arrives again.
    #[tokio::test]
    async fn a_delivered_message_is_there_after_every_start_until_an_app_had_it() {
        let (_root, a, b) = crossed_pair().await;
        let bob = started(&b).await;
        for id in ["m-1", "m-2", "m-3"] {
            assert_eq!(bob.gets(&a, id), ok());
        }

        // Bob's Home starts again before any app took one. One arrives again.
        let bob = started(&b).await;
        assert_eq!(bob.gets(&a, "m-1"), ok());
        let first = bob.asks("starts-1", None).await;
        assert_eq!(first["data"]["message_id"], "m-1");
        assert_eq!(first["data"]["body"], "the words of m-1");
        assert_eq!(first["data"]["from"], a.store.local_profile_did());
        let second = bob.asks("starts-1", first["data"]["loan"].as_u64()).await;
        assert_eq!(second["data"]["message_id"], "m-2");

        // It starts again while the app holds the second one. The first one
        // does not come back.
        closes("starts-1");
        let bob = started(&b).await;
        for id in ["m-1", "m-2"] {
            assert_eq!(bob.gets(&a, id), ok());
        }
        assert_eq!(bob.empties("starts-2").await, ["m-2", "m-3"]);

        // Nothing is left, and what arrives again is known.
        let bob = started(&b).await;
        for id in ["m-1", "m-2", "m-3"] {
            assert_eq!(bob.gets(&a, id), ok());
        }
        assert!(bob.empties("starts-3").await.is_empty());
    }

    /// Bob's Home stops at each step of taking a message in. If it said yes,
    /// the message is there at the next start. If it said no, it is not. In
    /// both cases nothing that was there before is lost or comes twice.
    #[tokio::test]
    async fn a_stop_at_any_step_leaves_a_message_as_the_sender_heard() {
        let (_root, a, b) = crossed_pair().await;
        for starts_again in [true, false] {
            for steps in 0.. {
                let mut bob = started(&b).await;
                let [before, now] =
                    ["before", "now"].map(|what| format!("{what}-{steps}-{starts_again}"));
                assert_eq!(bob.gets(&a, &before), ok());
                let mut answer = Value::Null;
                let whole = stop_after(steps, || answer = bob.gets(&a, &now)).is_some();
                if starts_again {
                    bob = started(&b).await;
                } else {
                    // It goes on after a fault, and the message comes by
                    // another way. What it now confirms is on the disk.
                    assert_eq!(bob.gets(&a, &now), ok(), "step {steps}");
                    bob = started(&b).await;
                }
                let there = bob.empties(&format!("stops-{steps}-{starts_again}")).await;
                let both = [before.clone(), now];
                match answer["code"].as_str() {
                    _ if !starts_again => assert_eq!(there, both, "step {steps}"),
                    None => assert_eq!(there, both, "step {steps}"),
                    Some("busy") => assert_eq!(there, [before], "step {steps}"),
                    // Nobody knows, and the sender hears just that.
                    Some("timeout") => assert!(there == both || there == [before]),
                    Some(other) => panic!("step {steps} answered {other}"),
                }
                if whole {
                    assert_eq!(answer, ok());
                    assert!(steps >= 4, "a yes after {steps} steps on the disk");
                    break;
                }
            }
        }
    }

    /// The same for an app that is finished with a message: once Home gives it
    /// the next one, the first one never comes back. Until then it does.
    #[tokio::test]
    async fn a_stop_at_any_step_of_finishing_never_brings_a_finished_message_back() {
        let (_root, a, b) = crossed_pair().await;
        for starts_again in [true, false] {
            for steps in 0.. {
                let bob = started(&b).await;
                let [first, second] =
                    ["first", "second"].map(|what| format!("{what}-{steps}-{starts_again}"));
                for id in [&first, &second] {
                    assert_eq!(bob.gets(&a, id), ok());
                }
                let launch = format!("finishes-{steps}-{starts_again}");
                let had = bob.asks(&launch, None).await["data"]["loan"].as_u64();
                let mut next = Value::Null;
                let whole = stop_after(steps, || {
                    next = bob.asks(&launch, had).now_or_never().unwrap();
                })
                .is_some();
                if !starts_again && !whole {
                    // It asks once more, as an app does, and goes on.
                    assert_eq!(next["status"], "empty", "step {steps}");
                    next = bob.asks(&launch, had).await;
                    assert_eq!(next["data"]["message_id"], second, "step {steps}");
                }
                closes(&launch);
                let bob = started(&b).await;
                let there = bob.empties(&format!("{launch}-later")).await;
                if next["status"] == "ok" {
                    assert_eq!(next["data"]["message_id"], second);
                    assert_eq!(there, [second], "step {steps}");
                } else {
                    let both = [first, second.clone()];
                    assert!(
                        there == both || there == [second],
                        "step {steps}: {there:?}"
                    );
                }
                if whole {
                    assert!(steps >= 4, "finished after {steps} steps on the disk");
                    break;
                }
            }
        }
    }

    /// An app that never takes its messages fills the inbox for good. The
    /// sender hears so also after a start, and there is room again as soon as
    /// one was taken.
    #[tokio::test]
    async fn an_inbox_that_nobody_empties_stays_full_after_a_start() {
        let (_root, a, b) = crossed_pair().await;
        let bob = started(&b).await;
        for id in 0..MAX_FROM_ONE {
            assert_eq!(bob.gets(&a, &format!("n-{id}")), ok());
        }
        bob.others_fill();
        assert_eq!(read(&b.store).unwrap().messages.len(), MAX_QUEUED);
        let bob = started(&b).await;
        assert_eq!(bob.gets(&a, "one-more"), refused(INBOX_FULL));
        assert_eq!(bob.gets(&a, "n-0"), ok(), "it is there already");
        let first = bob.asks("full-1", None).await;
        assert_eq!(bob.gets(&a, "one-more"), refused(INBOX_FULL));
        let second = bob.asks("full-1", first["data"]["loan"].as_u64()).await;
        assert_eq!(second["data"]["message_id"], "n-1");
        assert_eq!(bob.gets(&a, "one-more"), ok());
        closes("full-1");
    }

    /// One contact, however many messages they send, leaves places for the
    /// others, also after a start. What an app holds counts, and there is room
    /// for them again as soon as an app is finished with one.
    #[tokio::test]
    async fn one_contact_fills_only_their_own_places() {
        let (_root, a, b) = crossed_pair().await;
        let bob = started(&b).await;
        for id in 0..MAX_FROM_ONE {
            assert_eq!(bob.gets(&a, &format!("n-{id}")), ok());
        }
        assert_eq!(bob.gets(&a, "one-more"), refused(SHARE_FULL));
        let bob = started(&b).await;
        assert_eq!(bob.gets(&a, "one-more"), refused(SHARE_FULL));
        assert_eq!(bob.gets(&a, "n-0"), ok(), "it is there already");
        let first = bob.asks("share-1", None).await;
        assert_eq!(first["data"]["message_id"], "n-0");
        assert_eq!(bob.gets(&a, "one-more"), refused(SHARE_FULL));
        let second = bob.asks("share-1", first["data"]["loan"].as_u64()).await;
        assert_eq!(second["data"]["message_id"], "n-1");
        assert_eq!(bob.gets(&a, "one-more"), ok());
        assert_eq!(bob.gets(&a, "and-more"), refused(SHARE_FULL));
        // All other places are there for others.
        bob.others_fill();
        assert_eq!(read(&b.store).unwrap().messages.len(), MAX_QUEUED);
        closes("share-1");
    }

    /// What Bob's Home cannot store it does not confirm, and it goes on with
    /// what it has. An app's word that it is finished counts once it is stored.
    #[tokio::test]
    async fn a_message_that_cannot_be_stored_is_not_called_delivered() {
        let (_root, a, b) = crossed_pair().await;
        let bob = started(&b).await;
        let folder = file_of(&b).parent().unwrap().to_path_buf();
        for id in ["m-1", "m-2"] {
            assert_eq!(bob.gets(&a, id), ok());
        }
        the_next_write_fails(&b);
        let answer = bob.gets(&a, "m-3");
        assert_eq!(
            answer,
            json!({
                "status": "error", "code": "busy",
                "message": "the recipient's Home could not store this message",
            })
        );
        closed_folder(&folder, false);
        // The sender hears when the reason is a full disk.
        let full = std::io::Error::from_raw_os_error(libc::ENOSPC);
        let full = anyhow::Error::from(full).context("messages to apps");
        assert_eq!(NotStored::because_of(&full), NotStored::NoRoom);

        let first = bob.asks("fails-1", None).await;
        assert_eq!(first["data"]["message_id"], "m-1");
        let had = first["data"]["loan"].as_u64();
        the_next_write_fails(&b);
        let not_yet = bob.asks("fails-1", had).await;
        assert_eq!(not_yet["status"], "empty");
        closed_folder(&folder, false);
        let next = bob.asks("fails-1", had).await;
        assert_eq!(next["data"]["message_id"], "m-2");
        assert_eq!(bob.gets(&a, "m-3"), ok());
        closes("fails-1");
        let bob = started(&b).await;
        assert_eq!(bob.empties("fails-2").await, ["m-2", "m-3"]);
    }

    /// A new file whose name may not last is written once more before anybody
    /// hears of what is in it, also when the same message comes again.
    #[tokio::test]
    async fn what_may_not_last_on_the_disk_is_stored_again_before_a_yes() {
        let (_root, a, b) = crossed_pair().await;
        let bob = started(&b).await;
        assert_eq!(bob.gets(&a, "m-1"), ok());
        let mut answer = Value::Null;
        // The file has its new name, and the folder is not on the disk yet.
        assert!(stop_after(3, || answer = bob.gets(&a, "m-2")).is_none());
        assert_eq!(answer["code"], "timeout");
        assert!(read(&b.store).unwrap().messages.len() == 2);
        the_next_write_fails(&b);
        assert_eq!(bob.gets(&a, "m-2")["code"], "timeout");
        closed_folder(file_of(&b).parent().unwrap(), false);
        assert_eq!(bob.gets(&a, "m-2"), ok());
        assert_eq!(bob.empties("lasts-1").await, ["m-1", "m-2"]);
    }

    /// The same when Bob's Home starts again in between: the file looks whole,
    /// and nobody remembers that its name may not last.
    #[tokio::test]
    async fn what_may_not_last_is_not_confirmed_after_a_start_either() {
        let (_root, a, b) = crossed_pair().await;
        let bob = started(&b).await;
        assert_eq!(bob.gets(&a, "m-1"), ok());
        let mut answer = Value::Null;
        assert!(stop_after(3, || answer = bob.gets(&a, "m-2")).is_none());
        assert_eq!(answer["code"], "timeout");
        assert!(read(&b.store).unwrap().messages.len() == 2);

        let bob = started(&b).await;
        // Its folder cannot be brought to the disk now either.
        let mut answer = Value::Null;
        let _ = stop_after(0, || answer = bob.gets(&a, "m-2"));
        assert_eq!(answer["code"], "timeout");
        let mut next = Value::Null;
        let asked = || next = bob.asks("again-1", None).now_or_never().unwrap();
        let _ = stop_after(0, asked);
        assert_eq!(next["message"], NOT_READ);
        assert_eq!(bob.gets(&a, "m-2"), ok());
        closes("again-1");
        assert_eq!(bob.empties("again-2").await, ["m-1", "m-2"]);
    }

    /// The very first message makes the file and its folders. Its sender hears
    /// "delivered" once their names are on the disk too.
    #[tokio::test]
    async fn the_first_message_waits_for_the_names_of_its_folders() {
        let (_root, a, b) = crossed_pair().await;
        let bob = started(&b).await;
        let mut answer = Value::Null;
        // The four steps of the file itself are done.
        assert!(stop_after(4, || answer = bob.gets(&a, "m-1")).is_none());
        assert_eq!(answer["code"], "timeout");
        assert_eq!(bob.gets(&a, "m-1"), ok());
        assert_eq!(bob.empties("folders-1").await, ["m-1"]);
    }

    #[tokio::test]
    async fn read_reaches_a_sender_that_comes_back_online() {
        use std::sync::atomic::Ordering::Relaxed;
        let (_root, a, b) = crossed_pair().await;
        let bob = started(&b).await;
        bob.said.offline.store(true, Relaxed);
        assert_eq!(bob.gets(&a, "m-1"), ok());
        assert_eq!(bob.empties("read-offline").await, ["m-1"]);
        tokio::task::yield_now().await;
        assert_eq!(*bob.said.calls.lock().unwrap(), ["app_read m-1"]);

        bob.said.offline.store(false, Relaxed);
        let now = now_ts();
        bob.direct.deliver_waiting(now + 60);
        tokio::task::yield_now().await;
        assert_eq!(
            *bob.said.calls.lock().unwrap(),
            ["app_read m-1", "app_read m-1"]
        );
        bob.direct.deliver_waiting(now + 120);
        tokio::task::yield_now().await;
        assert_eq!(bob.said.calls.lock().unwrap().len(), 2);
        assert!(bob.empties("read-again").await.is_empty());
    }

    /// Home stored that an app is finished with a message, and could not tell
    /// at once whether that lasts. Whoever asks next brings the certainty, and
    /// then the sender hears "read", once.
    #[tokio::test]
    async fn a_sender_hears_read_also_when_it_was_not_certain_at_once() {
        let (_root, a, b) = crossed_pair().await;
        for next_is in ["the-app", "another-app", "a-sender"] {
            let bob = started(&b).await;
            let [first, second, third] = ["1", "2", "3"].map(|id| format!("{next_is}-{id}"));
            for id in [&first, &second] {
                assert_eq!(bob.gets(&a, id), ok());
            }
            let launch = format!("certain-{next_is}");
            let had = bob.asks(&launch, None).await["data"]["loan"].as_u64();
            let mut answer = Value::Null;
            // The file has its new name, and the folder is not on the disk yet.
            let asked = || answer = bob.asks(&launch, had).now_or_never().unwrap();
            assert!(stop_after(3, asked).is_none());
            assert_eq!(answer["status"], "empty");
            tokio::task::yield_now().await;
            assert!(
                bob.said.calls.lock().unwrap().is_empty(),
                "read is not certain"
            );

            let other = format!("{launch}-other");
            let next = match next_is {
                "the-app" => bob.asks(&launch, had).await,
                "another-app" => {
                    closes(&launch);
                    bob.asks(&other, None).await
                }
                _ => {
                    assert_eq!(bob.gets(&a, &third), ok());
                    bob.asks(&launch, had).await
                }
            };
            assert_eq!(next["data"]["message_id"], second, "{next_is}");
            for _ in 0..200 {
                tokio::task::yield_now().await;
            }
            let said = bob.said.calls.lock().unwrap().clone();
            assert_eq!(said, [format!("{APP_READ_OP} {first}")], "{next_is}");
            closes(&launch);
            closes(&other);
            let left = bob.empties(&format!("{launch}-later")).await;
            assert_eq!(left[0], second);
            assert!(!left.contains(&first));
        }
    }

    /// A file that cannot be read is not an empty inbox. Nobody hears
    /// "delivered", no app hears that there is nothing, and it stays as it is.
    #[tokio::test]
    async fn a_file_that_cannot_be_read_is_not_an_empty_inbox() {
        let (_root, a, b) = crossed_pair().await;
        assert_eq!(started(&b).await.gets(&a, "m-1"), ok());
        let file = file_of(&b);
        let good = std::fs::read(&file).unwrap();
        std::fs::write(&file, b"damaged").unwrap();
        let bob = started(&b).await;
        assert_eq!(bob.gets(&a, "m-2")["code"], "timeout");
        assert_eq!(bob.asks("damaged-1", None).await["message"], NOT_READ);
        assert_eq!(std::fs::read(&file).unwrap(), b"damaged");
        // As soon as it can be read again, everything goes on.
        std::fs::write(&file, good).unwrap();
        let folder = file.parent().unwrap();
        std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o000)).unwrap();
        let unseen = bob.asks("damaged-1", None).await;
        assert_eq!(bob.gets(&a, "m-2")["code"], "timeout");
        closed_folder(folder, false);
        assert_eq!(unseen["message"], NOT_READ);
        assert_eq!(bob.gets(&a, "m-2"), ok());
        assert_eq!(bob.empties("damaged-2").await, ["m-1", "m-2"]);
        closes("damaged-1");
    }
}
