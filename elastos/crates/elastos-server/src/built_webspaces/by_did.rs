//! `did://`: what people share with each other, by the address of the person.
//!
//! `did://key:z6Mk…/Rent.txt` is the file that the person with this identity
//! shares with whoever asks. It is a WebSpace like every other, so Library and
//! any app read it as `localhost://WebSpaces/did/key:z6Mk…/Rent.txt` and need no
//! new interface. Nothing can be written there: a person shares in Library.
//!
//! The address opens nothing. The capability is the share that "Share with one
//! person" makes: the other Home gives the file to this one contact until it is
//! stopped. Each file came as a message, which every Home sends the same way
//! since before there was this address. So a Home from before takes part too,
//! and what the messages brought is the list.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use std::time::Duration;

use elastos_runtime::provider::{
    dispatch::DispatchFence, Provider, ProviderError, ProviderRegistry, ResourceRequest,
    ResourceResponse,
};
use serde_json::{json, Value};
use tokio::sync::Semaphore;
use tokio::time::{timeout_at, Instant};

use super::provider::{
    below_webspaces, is_a_bounded_read, not_built, not_offered, ONLY_BUILT, ROOT,
};
use super::{asking, refused, AppCall};
use crate::collaboration_contact_store::{CollaborationAcceptedContact, CollaborationContactStore};
use crate::collaboration_direct_messages::MAX_DIRECT_MESSAGES;
use crate::collaboration_discovery_runtime::CollaborationDiscoveryService;
use crate::content::{self, SharedContentGet};
use crate::library;

/// What stands before `://`, and the name of the folder among the WebSpaces. No
/// WebSpace that somebody makes can have it.
pub(super) const NAME: &str = "did";
/// Inside the time that an app waits for a file.
const OTHER_HOME_ANSWERS: Duration = Duration::from_secs(20);
const MOST_COMING: usize = 2;

/// One thing that somebody shares with this person, or that they share.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Shared {
    name: String,
    cid: String,
    /// As its message says it, rounded, until the file is here.
    size: Option<u64>,
    at: u64,
}

/// The person in an address.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Who {
    /// By their public identity. This way always means the same person.
    Did(String),
    /// As a list of people shows them: their name and the end of the identity.
    Shown(String),
}

/// What an address names.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Address<'a> {
    Everybody,
    Person(Who),
    File(Who, &'a str),
}

/// Read what stands after `did://`, or below the folder `did`.
fn address(below: &str) -> Option<Address<'_>> {
    let below = below.trim_matches('/');
    if below.is_empty() {
        return Some(Address::Everybody);
    }
    let (person, file) = below.split_once('/').unwrap_or((below, ""));
    // Both ways of writing it name one person: `key:…`, and `did:key:…`.
    let did = format!("did:{}", person.strip_prefix("did:").unwrap_or(person));
    let who = match crate::crypto::decode_did_key(&did) {
        Ok(_) => Who::Did(did),
        // No name of a person that Home shows has a colon in it.
        Err(_) if person.contains(':') => return None,
        Err(_) => Who::Shown(person.to_string()),
    };
    match file {
        "" => Some(Address::Person(who)),
        file if file.contains('/') => None,
        file => Some(Address::File(who, file)),
    }
}

/// `Bob (Eta2do)`: a name for people to read, which no two of them share unless
/// also the ends of their identities are the same. Then neither is found by it.
fn shown(name: &str, did: &str) -> String {
    let end = did.get(did.len().saturating_sub(6)..).unwrap_or_default();
    format!("{} ({end})", in_a_path(name, 60).replace(':', "-"))
}

/// A text that somebody chose, as one name in a path.
fn in_a_path(text: &str, most: usize) -> String {
    let hidden = |c: char| matches!(c, '/' | '\\' | '?' | '#' | '%');
    let plain = elastos_webspace::clean_words(&text.replace(hidden, "-"), most);
    match plain.trim_start_matches('.').trim() {
        "" => "file".to_string(),
        name => name.to_string(),
    }
}

/// The part of a person's identity that stands in an address.
fn in_address(did: &str) -> &str {
    did.strip_prefix("did:").unwrap_or(did)
}

/// The file that a message brings: `<name> · <size> · elastos://<cid>`, as
/// `file_post` writes it in every version of Home.
fn in_message(text: &str) -> Option<(String, Option<u64>, String)> {
    let mut parts = text.rsplitn(3, " · ");
    let link = parts.next()?;
    let (_, name) = (parts.next()?, parts.next()?);
    let cid = crate::api::gateway::exact_shared_content_cid(link).ok()?;
    let size = crate::api::gateway::stated_post_size(text, link);
    let one_line = !name.is_empty() && !name.contains(char::is_control);
    one_line.then(|| (name.to_string(), size, cid))
}

/// The name of a file in a list, as it can stand in a path. A name that is
/// taken gets a number, and the older file keeps the plain one, so an address
/// goes on naming the same file.
fn with_names(mut files: Vec<Shared>) -> Vec<Shared> {
    files.sort_by(|a, b| (a.at, &a.cid).cmp(&(b.at, &b.cid)));
    let mut seen = BTreeSet::new();
    files.retain(|file| seen.insert((file.name.clone(), file.cid.clone())));
    let mut taken = BTreeSet::new();
    for file in &mut files {
        let plain = in_a_path(&file.name, 200);
        let (stem, ending) = match plain.rsplit_once('.') {
            Some((stem, ending)) if !stem.is_empty() => (stem, format!(".{ending}")),
            _ => (&*plain, String::new()),
        };
        let mut name = plain.clone();
        let mut number = 2;
        while !taken.insert(name.to_lowercase()) {
            name = format!("{stem} ({number}){ending}");
            number += 1;
        }
        file.name = name;
    }
    files
}

/// Why it did not happen, in words for a person.
type Refusal = (&'static str, String);

/// The people whom somebody on this Home knows, with their store.
struct Known {
    did: String,
    store: Arc<CollaborationContactStore>,
    profile: crate::collaboration_profile_authority::VerifiedCollaborationProfileDocument,
    contacts: Vec<CollaborationAcceptedContact>,
}

pub(crate) struct Shelf {
    home: PathBuf,
    registry: Weak<ProviderRegistry>,
    people: CollaborationDiscoveryService,
    /// So many files come from other Homes at one time. The next one waits.
    coming: Semaphore,
}

impl Shelf {
    pub fn new(
        home: &Path,
        registry: &Arc<ProviderRegistry>,
        people: CollaborationDiscoveryService,
    ) -> Arc<Self> {
        Arc::new(Self {
            home: home.to_path_buf(),
            registry: Arc::downgrade(registry),
            people,
            coming: Semaphore::new(MOST_COMING),
        })
    }

    /// It reads files, so it runs off the async threads.
    fn known(&self, person: &str) -> anyhow::Result<Option<Known>> {
        use crate::collaboration_profile_authority as profile;
        let home = &*self.home;
        let root = crate::auth::ResolvedPrincipalRoot::resolve(home, home, person)?;
        if root.kind() != Some(crate::auth::PrincipalKind::Human) {
            return Ok(None);
        }
        let (person, root) = (root.principal_id(), root.localhost_root());
        let Some(profile) = profile::load_profile_authority(home, person, root)? else {
            return Ok(None);
        };
        let device = profile::load_existing_device_did(home)?;
        let device = device.ok_or_else(|| anyhow::anyhow!("this Home has no identity yet"))?;
        let network = self.people.network_profile();
        let store = CollaborationContactStore::new(home, person, root, network, &profile, &device)?;
        let contacts = store.snapshot()?.contacts().to_vec();
        Ok(Some(Known {
            did: profile.document().profile_did.clone(),
            store: Arc::new(store),
            profile,
            contacts,
        }))
    }

    /// What this person shares with single people themselves.
    fn mine(&self, person: &str) -> anyhow::Result<Vec<Shared>> {
        let library = crate::object_store::LibraryContext::existing(&self.home, person)?;
        let shares = crate::library::person_share::all(&self.home, &library)?;
        let shared = shares.into_iter().map(|share| Shared {
            name: share.name,
            cid: share.cid,
            size: Some(share.size_bytes),
            at: share.shared_at,
        });
        Ok(with_names(shared.collect()))
    }

    /// What this contact shared, by the messages that brought it.
    fn shared_by(
        &self,
        known: &Known,
        contact: &CollaborationAcceptedContact,
    ) -> anyhow::Result<Vec<Shared>> {
        let messages = self
            .people
            .direct_message_service()
            .newest_message_summaries(
                &known.store,
                &known.profile,
                contact.conversation_id(),
                MAX_DIRECT_MESSAGES,
                crate::auth::now_ts(),
            );
        let messages = messages.map_err(|error| anyhow::anyhow!("{error:?}"))?;
        let theirs = messages.into_iter().filter(|it| it.direction == "incoming");
        let shared = theirs.filter_map(|message| {
            let (name, size, cid) = in_message(&message.text)?;
            let at = message.created_at;
            Some(Shared {
                name,
                cid,
                size,
                at,
            })
        });
        Ok(with_names(shared.collect()))
    }

    async fn answer(
        self: Arc<Self>,
        person: Option<String>,
        request: &Value,
        below: &str,
    ) -> Value {
        match self.answered(person, request, below).await {
            Ok(data) => json!({"status": "ok", "data": data}),
            Err((code, words)) => refused(code, words),
        }
    }

    async fn answered(
        self: Arc<Self>,
        person: Option<String>,
        request: &Value,
        below: &str,
    ) -> Result<Value, Refusal> {
        let op = request["op"].as_str().unwrap_or_default();
        if !matches!(op, "list" | "stat" | "resolve" | "exists" | "read") {
            let words = say!("server.nothing_is_put_in_here_share_a_file_in");
            return Err(("operation_not_allowed", words.into()));
        }
        let person = person.ok_or_else(|| {
            let words = say!("server.only_a_person_can_open_what_people_share");
            ("denied", words.into())
        })?;
        let not_known = || ("not_found", say!("server.this_is_no_address_of_one").into());
        let address = address(below).ok_or_else(not_known)?;
        let wanted = match &address {
            Address::Everybody => None,
            Address::Person(who) | Address::File(who, _) => Some(who.clone()),
        };
        let (shelf, reader) = (self.clone(), person.clone());
        let look = move || shelf.look(&person, wanted.as_ref());
        let looked = tokio::task::spawn_blocking(look).await;
        let looked = looked.unwrap_or_else(|error| Err(error.into()));
        // A look that failed is not an empty shelf.
        let looked = looked.map_err(|error| {
            tracing::warn!("what people share cannot be read: {error:#}");
            let words = say!("server.home_could_not_look_what_people_share_try");
            ("unavailable", words.into())
        })?;
        let looked = match looked {
            Looked::NoProfile => {
                let words = say!("server.choose_your_name_in_people_first_then_you_can");
                return Err(("denied", words.into()));
            }
            Looked::Stranger if op == "exists" => return Ok(json!(false)),
            Looked::Stranger => {
                let words = say!("server.this_person_is_not_one_of_your_contacts_any");
                return Err(("not_found", words.into()));
            }
            Looked::People(people) => {
                return match op {
                    "list" => Ok(json!(people)),
                    "exists" => Ok(json!(true)),
                    "read" => Err(("invalid", say!("server.this_is_a_place_not_a_file").into())),
                    _ => Ok(place(NAME, "", "")),
                }
            }
            Looked::Files(files) => files,
        };
        let did = looked.did.clone();
        let Address::File(_, name) = address else {
            return match op {
                "list" => {
                    let entries = looked.files.iter().map(|file| entry(&did, file));
                    Ok(json!(entries.collect::<Vec<_>>()))
                }
                "exists" => Ok(json!(true)),
                "read" => Err(("invalid", say!("server.this_is_a_place_not_a_file").into())),
                _ => Ok(place(in_address(&did), &looked.name, in_address(&did))),
            };
        };
        let file = looked.files.iter().find(|file| file.name == name);
        match (op, file) {
            ("exists", file) => Ok(json!(file.is_some())),
            (_, None) => {
                let words = say!("server.this_person_shares_nothing_with_you_under");
                Err(("not_found", words.into()))
            }
            ("list", Some(_)) => Err(("invalid", say!("server.this_is_a_file_not_a_place").into())),
            ("read", Some(file)) => {
                let (home, coming) = (&self.home, &self.coming);
                let device = looked.device.as_deref();
                let bytes = Self::bytes(home, &self.registry, coming, &reader, file, device);
                let bytes = bytes.await?;
                crate::enclave::bridge::read_window(&bytes, request).map_err(|refusal| {
                    let words = refusal["message"].as_str().unwrap_or_default();
                    ("invalid", words.to_string())
                })
            }
            (_, Some(file)) => Ok(entry(&did, file)),
        }
    }

    fn look(&self, person: &str, wanted: Option<&Who>) -> anyhow::Result<Looked> {
        let Some(known) = self.known(person)? else {
            return Ok(Looked::NoProfile);
        };
        let own_name = &known.profile.document().display_name;
        let Some(wanted) = wanted else {
            let one = |name: &str, did: &str| place(&shown(name, did), name, in_address(did));
            let mut people = vec![one(own_name, &known.did)];
            for contact in &known.contacts {
                let name = contact.remote_display_name();
                people.push(one(name, contact.remote_profile_did()));
            }
            return Ok(Looked::People(people));
        };
        let is = |name: &str, did: &str| match wanted {
            Who::Did(wanted) => wanted == did,
            Who::Shown(wanted) => *wanted == shown(name, did),
        };
        let mut found: Vec<_> = known.contacts.iter().collect();
        found.retain(|it| is(it.remote_display_name(), it.remote_profile_did()));
        match (found.as_slice(), is(own_name, &known.did)) {
            ([], true) => Ok(Looked::Files(Files {
                did: known.did.clone(),
                name: own_name.clone(),
                files: self.mine(person)?,
                device: None,
            })),
            ([contact], false) => Ok(Looked::Files(Files {
                did: contact.remote_profile_did().to_string(),
                name: contact.remote_display_name().to_string(),
                files: self.shared_by(&known, contact)?,
                device: Some(contact.remote_presence_device_did().to_string()),
            })),
            // Nobody, or a name that stands for more than one.
            _ => Ok(Looked::Stranger),
        }
    }

    /// The file itself: from this Home when it is here for this reader, and else
    /// from the Home of the person who shares it, which decides each time.
    async fn bytes(
        home: &Path,
        registry: &Weak<ProviderRegistry>,
        coming: &Semaphore,
        reader: &str,
        file: &Shared,
        device: Option<&str>,
    ) -> Result<Vec<u8>, Refusal> {
        let away = |words: &str| ("unavailable", words.to_string());
        let registry = registry.upgrade();
        let registry = registry.ok_or_else(|| away(say!("server.home_is_stopping")))?;
        let here = content::content_pinned_here(&registry, &file.cid).await
            && library::may_read_here(home, &file.cid, reader) == Some(true);
        if !here {
            let gone = || {
                let words = say!("server.this_file_is_no_longer_shared_with_you");
                Err(("not_found", words.to_string()))
            };
            let Some(device) = device else { return gone() };
            // Waiting for a slot, connecting and getting the file share one deadline.
            let end = Instant::now() + OTHER_HOME_ANSWERS;
            let Ok(Ok(_turn)) = timeout_at(end, coming.acquire()).await else {
                return Err(away(say!("server.the_file_did_not_come_try_again")));
            };
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(away(say!("server.the_file_did_not_come_try_again")));
            }
            let person = content::ComesFor {
                data_dir: home,
                principal_id: reader,
            };
            let got = content::get_shared_content_from_peer(
                &registry, person, device, &file.cid, &file.name, left,
            );
            let got = timeout_at(end, got)
                .await
                .unwrap_or(Ok(SharedContentGet::Timeout));
            let got = got.map_err(|error| {
                tracing::warn!("a shared file did not come: {error:#}");
                away(say!("server.the_file_did_not_come_try_again"))
            })?;
            match got {
                SharedContentGet::Local => {}
                SharedContentGet::NotShared => return gone(),
                SharedContentGet::SenderOffline | SharedContentGet::Timeout => {
                    return Err(away(say!("server.the_home_of_this_person_does_not_answer")))
                }
                SharedContentGet::TooLarge => {
                    let words = say!("server.this_file_is_too_large_to_open_here");
                    return Err(("invalid", words.into()));
                }
                SharedContentGet::Mismatch => {
                    return Err(away(say!("server.the_file_that_came_is_another_one")))
                }
            }
        }
        let most = content::HOME_SHARED_CONTENT_MAX_BYTES;
        let read =
            content::fetch_verified_local_bytes_via_provider(&registry, &file.cid, None, most);
        read.await.map_err(|error| {
            tracing::warn!("a shared file cannot be read here: {error:#}");
            away(say!("server.the_file_did_not_come_try_again"))
        })
    }
}

struct Files {
    /// The person, and their name.
    did: String,
    name: String,
    files: Vec<Shared>,
    /// Where their Home answers. `None` for what is one's own.
    device: Option<String>,
}

enum Looked {
    NoProfile,
    Stranger,
    People(Vec<Value>),
    Files(Files),
}

/// The fields that Library and apps know from every other WebSpace.
fn fields(name: &str, is_dir: bool, size: u64, kind: &str, below: &str) -> Value {
    json!({
        "name": name, "is_file": !is_dir, "is_dir": is_dir, "size": size, "kind": kind,
        "readonly": true, "resolver": "builtin", "resolver_state": "resolved",
        "cache_state": "remote", "access_policy": "shared-with-person",
        "path": format!("{ROOT}/{NAME}/{below}").trim_end_matches('/'),
        "address": format!("{NAME}://{below}"),
    })
}

fn place(name: &str, title: &str, below: &str) -> Value {
    let mut place = fields(name, true, 0, "space", below);
    let shown = if name == NAME {
        say!("server.shared_by_people")
    } else {
        title
    };
    place["title"] = shown.into();
    place
}

fn entry(did: &str, file: &Shared) -> Value {
    let below = format!("{}/{}", in_address(did), file.name);
    let size = file.size.unwrap_or(0);
    let mut entry = fields(&file.name, false, size, "space-file", &below);
    entry["by"] = did.into();
    entry["created"] = file.at.into();
    entry["modified"] = file.at.into();
    entry
}

/// Home's provider for `localhost://WebSpaces` with `did` before all others.
pub(super) struct WithDid {
    pub shelf: Arc<Shelf>,
    /// Who answers for all other names.
    pub others: Option<Arc<dyn Provider>>,
    /// Whether that is the place of the WebSpaces that people build.
    pub built: bool,
}

impl WithDid {
    fn below_did(request: &Value) -> Option<String> {
        let below = below_webspaces(request["path"].as_str()?)?;
        let (name, rest) = below.split_once('/').unwrap_or((&below, ""));
        name.eq_ignore_ascii_case(NAME).then(|| rest.to_string())
    }

    async fn ours(&self, request: &Value) -> Option<Value> {
        let below = Self::below_did(request)?;
        let person = asking().map(|asking| asking.person);
        Some(self.shelf.clone().answer(person, request, &below).await)
    }

    async fn others(
        &self,
        request: &Value,
        fence: Option<DispatchFence>,
    ) -> Result<Value, ProviderError> {
        match &self.others {
            Some(others) => others.send_raw_fenced(request, fence).await,
            None => Err(ProviderError::NoProvider("webspace".into())),
        }
    }
}

#[async_trait::async_trait]
impl Provider for WithDid {
    async fn handle(&self, request: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        // This way names no person, so nobody's shares are behind it.
        match &self.others {
            Some(others) => others.handle(request).await,
            None => Err(ProviderError::NoProvider("webspace".into())),
        }
    }

    fn schemes(&self) -> Vec<&'static str> {
        vec!["webspace"]
    }

    fn name(&self) -> &'static str {
        self.others
            .as_ref()
            .map_or("by-did", |others| others.name())
    }

    async fn shutdown(&self) -> Result<(), ProviderError> {
        match &self.others {
            Some(others) => others.shutdown().await,
            None => Ok(()),
        }
    }

    async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
        self.send_raw_fenced(request, DispatchFence::current())
            .await
    }

    async fn send_raw_fenced(
        &self,
        request: &Value,
        fence: Option<DispatchFence>,
    ) -> Result<Value, ProviderError> {
        if request["op"] == ONLY_BUILT {
            let call = serde_json::from_value::<AppCall>(request["call"].clone());
            if let Ok(call) = call {
                let mut asked = Value::Object(call.body);
                asked["op"] = call.op.into();
                asked["path"] = call.path.into();
                if let Some(answer) = self.ours(&asked).await {
                    return Ok(answer);
                }
            }
            return match self.built {
                true => self.others(request, fence).await,
                false => Ok(not_built()),
            };
        }
        if Self::below_did(request).is_some() {
            let _guard = match fence {
                Some(fence) => Some(fence.enter().await.map_err(ProviderError::Provider)?),
                None => None,
            };
            return Ok(self.ours(request).await.unwrap_or_else(not_built));
        }
        if !self.built && is_a_bounded_read(request) {
            return Ok(not_offered());
        }
        let mut answer = self.others(request, fence).await?;
        let path = request["path"].as_str().unwrap_or_default();
        let all = request["op"] == "list" && path.trim_end_matches('/') == ROOT;
        if all && answer["status"] == "ok" && asking().is_some() {
            if let Some(entries) = answer["data"].as_array_mut() {
                entries.push(place(NAME, "", ""));
            }
        }
        Ok(answer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ANA: &str = "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK";
    /// Somebody with an account on this Home.
    const ANN: &str = "person:local:ann";
    const CID: &str = "bafybeigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdi";
    const OTHER: &str = "bafkreigh2akiscaildcqabsyg3dfr6chu3fgpregiymsck7e7aqa4s52zy";

    #[test]
    fn an_address_names_a_person_and_a_file_and_nothing_else() {
        let ana = in_address(ANA);
        let person = Some(Address::Person(Who::Did(ANA.into())));
        for same in [ana.to_string(), ANA.into(), format!("{ana}/")] {
            assert_eq!(address(&same), person, "{same}");
        }
        assert_eq!(address(""), Some(Address::Everybody));
        let file = format!("{ana}/Rent contract.txt");
        let named = Address::File(Who::Did(ANA.into()), "Rent contract.txt");
        assert_eq!(address(&file), Some(named));
        for wrong in ["key:", "key:z6Mk", "web:example.com", "a/b/c"] {
            assert_eq!(address(wrong), None, "{wrong}");
        }
        assert_eq!(address(&format!("{ana}/a/b")), None);

        // The name in a list leads there too. It is made for people.
        let name = shown("Ana / B: C", ANA);
        assert_eq!(name, "Ana - B- C (ta2doK)");
        let in_list = Address::Person(Who::Shown(name.clone()));
        assert_eq!(address(&name), Some(in_list));

        let below = |path: &str| WithDid::below_did(&json!({ "path": path }));
        for path in [
            format!("did://{ana}/a.txt"),
            format!("DID://{ana}/a.txt"),
            format!("localhost://WebSpaces/did/{ana}/a.txt"),
        ] {
            assert_eq!(below(&path), Some(format!("{ana}/a.txt")), "{path}");
        }
        assert_eq!(below("localhost://WebSpaces/did"), Some(String::new()));
        for other in [
            "localhost://WebSpaces/didi/x",
            "elastos://did/x",
            "localhost://did/get_did",
        ] {
            assert_eq!(below(other), None, "{other}");
        }
    }

    #[test]
    fn the_messages_of_every_version_say_what_was_shared() {
        for (text, size) in [
            (format!("Rent.txt · 1.0 KB · elastos://{CID}"), Some(1000)),
            (format!("Rent.txt · 30 bytes · elastos://{CID}"), Some(30)),
            (format!("Rent.txt · big · elastos://{CID}"), None),
        ] {
            assert_eq!(
                in_message(&text),
                Some(("Rent.txt".into(), size, CID.into()))
            );
        }
        let dots = format!("a · b.txt · 1 B · elastos://{CID}");
        assert_eq!(in_message(&dots).unwrap().0, "a · b.txt");
        for no in [
            "Hello".to_string(),
            format!("look at elastos://{CID}"),
            format!("Rent.txt · 1 B · elastos://{CID}/x"),
            format!("Rent.txt · 1 B · https://example.com/{CID}"),
            format!("two\nlines · 1 B · elastos://{CID}"),
        ] {
            assert_eq!(in_message(&no), None, "{no}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_shared_file_has_one_wait_for_the_slot_and_the_other_home() {
        use elastos_runtime::provider::{
            ProviderCarrierInvoker, ProviderCarrierRoute, ProviderInvocation,
        };

        struct Peer(tokio::sync::mpsc::UnboundedSender<u64>);

        #[async_trait::async_trait]
        impl ProviderCarrierInvoker for Peer {
            async fn invoke_carrier_provider(
                &self,
                route: &ProviderCarrierRoute,
                invocation: &ProviderInvocation,
                _: Value,
            ) -> Result<Value, ProviderError> {
                assert_eq!(invocation.op, "fetch");
                self.0.send(route.reply_wait_ms().unwrap()).unwrap();
                // Even a provider that runs late must not hold the slot.
                tokio::time::sleep(Duration::from_secs(30)).await;
                Err(ProviderError::Unavailable("late reply".into()))
            }
        }

        let home = tempfile::tempdir().unwrap();
        let registry = Arc::new(ProviderRegistry::new());
        let (sent, mut waits) = tokio::sync::mpsc::unbounded_channel();
        registry.set_carrier_invoker(Arc::new(Peer(sent))).await;
        let weak = Arc::downgrade(&registry);
        let coming = Semaphore::new(MOST_COMING);
        let file = Shared {
            name: "Rent.txt".into(),
            cid: CID.into(),
            size: None,
            at: 1,
        };
        let read = || Shelf::bytes(home.path(), &weak, &coming, ANN, &file, Some(ANA));
        let hold = || coming.try_acquire_many(2).unwrap();

        let slots = hold();
        let began = Instant::now();
        let mut queued = std::pin::pin!(read());
        assert!(futures_util::poll!(&mut queued).is_pending());
        tokio::time::advance(Duration::from_secs(15)).await;
        assert!(waits.is_empty());
        drop(slots);
        assert_eq!(queued.await.unwrap_err().0, "unavailable");
        assert_eq!(waits.try_recv().unwrap(), 5_000);
        assert_eq!(began.elapsed(), Duration::from_secs(20));

        // Without a free slot the whole wait belongs to the queue.
        let slots = hold();
        let began = Instant::now();
        let result = tokio::time::timeout(Duration::from_secs(21), read()).await;
        assert_eq!(result.unwrap().unwrap_err().0, "unavailable");
        assert_eq!(began.elapsed(), Duration::from_secs(20));
        assert!(waits.is_empty());

        // A slot can be ready on the same poll that observes the expired timer.
        let mut expired = std::pin::pin!(read());
        assert!(futures_util::poll!(&mut expired).is_pending());
        tokio::time::advance(Duration::from_secs(21)).await;
        drop(slots);
        assert_eq!(expired.await.unwrap_err().0, "unavailable");
        assert!(waits.is_empty());

        // Nothing came, so no note keeps the address from anybody here.
        let others = library::may_read_here(home.path(), CID, "person:local:bo");
        assert_eq!(others, Some(true));
    }

    /// Ann has the file here. For somebody else on this Home it is not here, so
    /// only the Home of the person who shares it can give it to them.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_file_that_is_here_for_one_person_is_read_from_here_by_nobody_else() {
        use crate::carrier::tests::{raw_bytes_cid, register_shared_content_receiver};
        let home = tempfile::tempdir().unwrap();
        let registry = Arc::new(ProviderRegistry::new());
        let store = register_shared_content_receiver(&registry, home.path()).await;
        let bytes = b"the rent is due on Monday".to_vec();
        let cid = raw_bytes_cid(&bytes);
        let stored = async {
            store
                .added
                .lock()
                .unwrap()
                .insert(cid.clone(), bytes.clone());
            store.pinned.lock().unwrap().insert(cid.clone());
            Ok(SharedContentGet::Local)
        };
        let stored = library::store_for_person(home.path(), &cid, ANN, stored).await;
        assert_eq!(stored.unwrap(), SharedContentGet::Local);
        let (weak, coming) = (Arc::downgrade(&registry), Semaphore::new(MOST_COMING));
        let file = Shared {
            name: "Rent.txt".into(),
            cid,
            size: None,
            at: 1,
        };
        let read = |who| Shelf::bytes(home.path(), &weak, &coming, who, &file, None);
        assert_eq!(read(ANN).await.unwrap(), bytes);
        let refused = read("person:local:bo").await.unwrap_err();
        assert_eq!(refused.0, "not_found", "{}", refused.1);
    }

    #[test]
    fn a_name_goes_on_naming_the_same_file() {
        let file = |name: &str, cid: &str, at| Shared {
            name: name.into(),
            cid: cid.into(),
            size: None,
            at,
        };
        let names = |files: Vec<Shared>| {
            let named = with_names(files).into_iter();
            named.map(|it| (it.name, it.cid)).collect::<Vec<_>>()
        };
        let first = names(vec![file("Rent.txt", CID, 1)]);
        assert_eq!(first, [("Rent.txt".to_string(), CID.to_string())]);
        // A newer one, the first one sent again, and one that differs in case.
        let later = names(vec![
            file("rent.TXT", OTHER, 9),
            file("Rent.txt", OTHER, 5),
            file("Rent.txt", CID, 7),
            file("Rent.txt", CID, 1),
        ]);
        assert_eq!(later[0], first[0]);
        assert_eq!(later[1], ("Rent (2).txt".to_string(), OTHER.to_string()));
        assert_eq!(later[2].0, "rent (3).TXT");
        // No name leads out of its place, and none is hidden.
        let odd = names(vec![
            file("../../secret", CID, 1),
            file("..", CID, 2),
            file("a/b?c#d%2f", CID, 3),
            file("\u{202e}txt.exe", CID, 4),
        ]);
        let odd: Vec<_> = odd.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(odd, ["-..-secret", "file", "a-b-c-d-2f", "txt.exe"]);
    }
}
