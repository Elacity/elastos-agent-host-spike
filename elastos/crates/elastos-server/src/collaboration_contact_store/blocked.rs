//! The people this Profile has blocked.
//!
//! A block is this Home's own and tells nobody. It signs nothing and deletes
//! nothing: while it stands, the person is no contact here, new requests of
//! theirs are taken and not kept, one that waits is not shown, and one of this
//! Profile's own to them is not sent. When it ends, a contact is one again.
//!
//! The list is a file of its own beside the two contact files. A version
//! without blocking leaves it alone and reads the contacts as before.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use anyhow::Context;
use elastos_common::localhost::rooted_localhost_fs_path;
use serde::{Deserialize, Serialize};

use super::{
    validate_canonical_did, write_protected_principal_root_object, CollaborationAcceptedContact,
    CollaborationContactReadSnapshot, CollaborationContactStore, CollaborationRemovedContact,
    ContactStoreWrite,
};

const BLOCKED_SCHEMA: &str = "elastos.people.blocked/v1";
const BLOCKED_OBJECT_PATH: &str = ".AppData/ElastOS/People/blocked-people.json";
/// With the longest name and handle one entry has less than 1,000 bytes, so all of
/// them stay under the 2 MiB of every contact file.
pub(crate) const MAX_BLOCKED_PEOPLE: usize = 2_000;
const MAX_NAME_BYTES: usize = 256;

/// Somebody this Profile has blocked, by the name they had then.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct BlockedPerson {
    pub(crate) profile_did: String,
    /// Empty when this Home never held a name for them.
    pub(crate) display_name: String,
    pub(crate) handle: Option<String>,
    pub(crate) blocked_at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct BlockedBinding {
    local_profile_did: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct BlockedPeopleState {
    schema: String,
    binding: BlockedBinding,
    /// In the order of their public IDs, each one once.
    people: Vec<BlockedPerson>,
}

pub(super) type Blocked = BTreeMap<String, BlockedPerson>;

/// Why somebody could not be blocked, in words for the person who asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BlockRefusal {
    OwnProfile,
    NotAnId,
    TooMany,
}

impl std::fmt::Display for BlockRefusal {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::OwnProfile => formatter.write_str(say!("server.you_cannot_block_yourself")),
            Self::NotAnId => formatter.write_str(say!("server.this_is_not_somebodys_id")),
            Self::TooMany => write!(
                formatter,
                say!("server.you_have_blocked_max_blocked_people_people"),
                MAX_BLOCKED_PEOPLE = MAX_BLOCKED_PEOPLE
            ),
        }
    }
}

impl std::error::Error for BlockRefusal {}

fn uri(localhost_root: &str) -> String {
    format!("{localhost_root}/{BLOCKED_OBJECT_PATH}")
}

impl BlockedPeopleState {
    fn new(local_profile_did: &str, blocked: &Blocked) -> Self {
        Self {
            schema: BLOCKED_SCHEMA.to_string(),
            binding: BlockedBinding {
                local_profile_did: local_profile_did.to_string(),
            },
            people: blocked.values().cloned().collect(),
        }
    }

    fn check(self, local_profile_did: &str) -> anyhow::Result<Blocked> {
        if self.schema != BLOCKED_SCHEMA {
            anyhow::bail!("the list of blocked people has another schema");
        }
        if self.binding.local_profile_did != local_profile_did {
            anyhow::bail!("the list of blocked people belongs to another Profile");
        }
        if self.people.len() > MAX_BLOCKED_PEOPLE {
            anyhow::bail!("the list of blocked people is over its limit");
        }
        let mut blocked = Blocked::new();
        for person in self.people {
            validate_canonical_did(&person.profile_did, "blocked Profile")?;
            if person.profile_did == local_profile_did
                || person.display_name.len() > MAX_NAME_BYTES
                || person
                    .handle
                    .as_ref()
                    .is_some_and(|it| it.len() > MAX_NAME_BYTES)
            {
                anyhow::bail!("the list of blocked people has an invalid entry");
            }
            let did = person.profile_did.clone();
            if blocked
                .last_key_value()
                .is_some_and(|(last, _)| *last >= did)
            {
                anyhow::bail!("the list of blocked people is not in its order");
            }
            blocked.insert(did, person);
        }
        Ok(blocked)
    }
}

/// The start of a name that fits, cut between two characters.
fn short(name: &str) -> String {
    let mut end = name.len().min(MAX_NAME_BYTES);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    name[..end].to_string()
}

impl CollaborationContactStore {
    pub(super) fn blocked(&self) -> anyhow::Result<Blocked> {
        match self.read_state_object(&uri(&self.localhost_root))? {
            None => Ok(Blocked::new()),
            Some(bytes) => serde_json::from_slice::<BlockedPeopleState>(&bytes)
                .context("the list of blocked people cannot be read")?
                .check(&self.local_profile_did),
        }
    }

    pub(super) fn is_blocked(&self, profile_did: &str) -> anyhow::Result<bool> {
        Ok(self.blocked()?.contains_key(profile_did))
    }

    fn write_blocked(&self, blocked: &Blocked) -> anyhow::Result<()> {
        let uri = uri(&self.localhost_root);
        let path = self.state_path_for_uri(&uri)?;
        let state = BlockedPeopleState::new(&self.local_profile_did, blocked);
        write_protected_principal_root_object(
            &self.data_root,
            &self.principal_id,
            &self.localhost_root,
            &uri,
            &path,
            &serde_json::to_vec(&state)?,
        )
    }

    /// Blocks somebody under the name the person knows them by. The second
    /// block of the same person changes nothing.
    pub(crate) fn block_person(
        &self,
        profile_did: &str,
        display_name: &str,
        handle: Option<&str>,
        now: u64,
    ) -> anyhow::Result<ContactStoreWrite> {
        if profile_did == self.local_profile_did || profile_did == self.local_device_did {
            return Err(BlockRefusal::OwnProfile.into());
        }
        validate_canonical_did(profile_did, "blocked Profile")
            .map_err(|_| BlockRefusal::NotAnId)?;
        let _locks = self.lock_store()?;
        let mut blocked = self.blocked()?;
        if blocked.contains_key(profile_did) {
            return Ok(ContactStoreWrite::Replayed);
        }
        if blocked.len() >= MAX_BLOCKED_PEOPLE {
            return Err(BlockRefusal::TooMany.into());
        }
        let person = BlockedPerson {
            profile_did: profile_did.to_string(),
            display_name: short(display_name),
            handle: handle.map(short),
            blocked_at: now,
        };
        blocked.insert(profile_did.to_string(), person);
        self.write_blocked(&blocked)?;
        Ok(ContactStoreWrite::Recorded)
    }

    /// Ends a block. `Replayed` when there was none.
    pub(crate) fn unblock_person(&self, profile_did: &str) -> anyhow::Result<ContactStoreWrite> {
        let _locks = self.lock_store()?;
        let mut blocked = self.blocked()?;
        if blocked.remove(profile_did).is_none() {
            return Ok(ContactStoreWrite::Replayed);
        }
        self.write_blocked(&blocked)?;
        Ok(ContactStoreWrite::Recorded)
    }
}

impl CollaborationContactReadSnapshot<'_> {
    pub(crate) fn blocked_people(&self) -> impl Iterator<Item = &BlockedPerson> {
        self.blocked.values()
    }

    pub(crate) fn is_blocked(&self, profile_did: &str) -> bool {
        self.blocked.contains_key(profile_did)
    }

    /// Everybody whom this person does not see as online: whoever is removed, and
    /// whoever is blocked, also somebody who was never a contact.
    pub(crate) fn never_online(&self) -> anyhow::Result<BTreeSet<String>> {
        let snapshot = self.snapshot()?;
        let removed = snapshot.removed().iter();
        let removed = removed.map(|contact| contact.remote_profile_did().to_string());
        Ok(removed.chain(self.blocked.keys().cloned()).collect())
    }

    /// A blocked contact stands where a removed one does: every path that asks
    /// for contacts goes without them, and what was written stays readable. The
    /// second list has those contacts as they are.
    pub(super) fn withhold_blocked(
        &self,
        contacts: Vec<CollaborationAcceptedContact>,
        removed: &mut Vec<CollaborationRemovedContact>,
    ) -> (
        Vec<CollaborationAcceptedContact>,
        Vec<CollaborationAcceptedContact>,
    ) {
        if self.blocked.is_empty() {
            return (contacts, Vec::new());
        }
        let mut withheld = Vec::new();
        let mut stay = Vec::with_capacity(contacts.len());
        for contact in contacts {
            let Some(person) = self.blocked.get(contact.remote_profile_did()) else {
                stay.push(contact);
                continue;
            };
            withheld.push(contact.clone());
            removed.push(CollaborationRemovedContact {
                remote_profile_did: contact.remote_profile_did,
                remote_presence_device_did: contact.remote_presence_device_did,
                display_name: contact.remote_display_name,
                handle: contact.remote_handle,
                conversation_id: contact.conversation_id,
                removed_at: person.blocked_at,
                removed_by_local: true,
            });
        }
        removed.sort_by(|left, right| left.remote_profile_did.cmp(&right.remote_profile_did));
        (stay, withheld)
    }
}

/// The list for the Recovery Kit, beside the contacts. `None` when nobody was
/// ever blocked.
pub(crate) fn export_blocked_people_for_recovery(
    data_dir: &Path,
    principal_id: &str,
    localhost_root: &str,
) -> anyhow::Result<Option<serde_json::Value>> {
    let uri = uri(localhost_root);
    let Some(path) = rooted_localhost_fs_path(data_dir, &uri) else {
        anyhow::bail!("invalid place of the list of blocked people");
    };
    if !path.exists() {
        return Ok(None);
    }
    let bytes = crate::auth::read_principal_root_object(
        data_dir,
        principal_id,
        localhost_root,
        &uri,
        &path,
    )?;
    let state: BlockedPeopleState =
        serde_json::from_slice(&bytes).context("the list of blocked people cannot be read")?;
    let local_profile_did = state.binding.local_profile_did.clone();
    state.check(&local_profile_did)?;
    Ok(Some(serde_json::from_slice(&bytes)?))
}

/// Writes the list of a Recovery Kit back for the recovered Profile.
pub(crate) fn restore_blocked_people_for_recovery(
    data_dir: &Path,
    principal_id: &str,
    localhost_root: &str,
    state_value: &serde_json::Value,
    expected_profile_did: &str,
) -> anyhow::Result<()> {
    let bytes = recovered_blocked_people_bytes(state_value, expected_profile_did)?;
    let uri = uri(localhost_root);
    let Some(path) = rooted_localhost_fs_path(data_dir, &uri) else {
        anyhow::bail!("invalid place of the list of blocked people");
    };
    crate::auth::write_protected_principal_root_object(
        data_dir,
        principal_id,
        localhost_root,
        &uri,
        &path,
        &bytes,
    )
}

/// The list of a Recovery Kit as this Home writes it, if it can be used.
pub(crate) fn recovered_blocked_people_bytes(
    state_value: &serde_json::Value,
    expected_profile_did: &str,
) -> anyhow::Result<Vec<u8>> {
    let state: BlockedPeopleState = serde_json::from_value(state_value.clone())
        .context("the list of blocked people in the Recovery Kit cannot be read")?;
    let blocked = state.check(expected_profile_did)?;
    let state = BlockedPeopleState::new(expected_profile_did, &blocked);
    Ok(serde_json::to_vec(&state)?)
}
