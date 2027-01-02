//! The people who have their account on this Home, in the room of this Home.
//!
//! Members of the room are people, by their Profile. The computer has an
//! identity of its own, which is no member. So what this Home may do in the
//! room comes from its people.

use super::*;

/// Somebody who is signed in here comes into the room. A room that belongs to
/// a person of this Home takes in everybody of this Home. The room of another
/// Home needs an invitation, and whoever was removed stays out.
pub(super) fn admit(data_dir: &Path, state: &mut RoomState, profile_did: &str) {
    let known = |member: &RoomMemberRecord| member.member_did == profile_did;
    if state.members.iter().any(known) {
        return;
    }
    if let Some(owner) = owner_here(data_dir, state).map(str::to_string) {
        ensure_active_member(state, profile_did, RoomRole::Member, &owner, now_ts());
    }
}

/// The owner of the room, when that is a person of this Home.
pub(super) fn owner_here<'a>(data_dir: &Path, state: &'a RoomState) -> Option<&'a str> {
    let owner = state.control.owner_did.as_deref()?;
    (active_member_record(state, owner).is_some() && profiles_here(data_dir).contains(owner))
        .then_some(owner)
}

/// The Profiles of everybody with an account on this Home. They are looked up
/// each time and not noted in the room, so that a removed account counts for
/// nothing at once.
pub(crate) fn profiles_here(data_dir: &Path) -> BTreeSet<String> {
    let people = crate::auth::active_passkey_principals(data_dir).unwrap_or_else(|error| {
        tracing::warn!("who has an account here cannot be read: {error:#}");
        Vec::new()
    });
    // A person can have several passkeys.
    let people: BTreeSet<_> = people.into_iter().map(|one| one.principal_id).collect();
    let profile = |person: &String| {
        crate::principal_did::of_person(data_dir, person).unwrap_or_else(|error| {
            tracing::warn!(principal_id = %person, "their Profile cannot be read: {error:#}");
            None
        })
    };
    people.iter().filter_map(profile).collect()
}

/// Whether a guest of `host` may be in the room now. This is the one place that
/// decides it: `host` opened the door that stands open, is a member with the
/// right to have guests, and their account is on this Home. When the host goes,
/// nobody else takes over the guests. An error means that nobody can tell now.
pub(super) fn guest_may_be_here(
    data_dir: &Path,
    state: &RoomState,
    host: &str,
) -> anyhow::Result<bool> {
    // A room that belongs to nobody yet has no door, and only who is signed in
    // to this Home gets to it.
    if !room_requires_active_membership(state) {
        return Ok(lifecycle::member_status_in_state(state, host).is_none());
    }
    let Some(door) = web_door(data_dir)?.filter(|door| door.host.as_deref() == Some(host)) else {
        return Ok(false);
    };
    let people = crate::auth::active_passkey_principals(data_dir)?;
    let mut accounts = people.into_iter().map(|one| Some(one.principal_id));
    Ok(
        local_runtime_access_from_state(state, Some(host)).browser_access_allowed
            && accounts.any(|account| account == door.account),
    )
}

/// What this Home may do in the room. In the room of its own person it stands
/// for the owner.
pub(super) fn access_of_this_home(
    data_dir: &Path,
    state: &RoomState,
    runtime_did: Option<&str>,
) -> LocalRuntimeAccess {
    LocalRuntimeAccess {
        runtime_did: runtime_did.map(str::to_string),
        ..local_runtime_access_from_state(state, owner_here(data_dir, state).or(runtime_did))
    }
}

/// See [`admit`].
pub(crate) fn admit_person_of_this_home(data_dir: &Path, profile_did: &str) -> anyhow::Result<()> {
    let profile_did = normalize_member_did(profile_did)?;
    with_locked_state(data_dir, |_, state| {
        admit(data_dir, state, &profile_did);
        Ok(())
    })
}

/// What a person who is signed in here may do in the room.
pub(crate) fn access_of_person_here(
    data_dir: &Path,
    profile_did: &str,
) -> anyhow::Result<LocalRuntimeAccess> {
    let profile_did = normalize_member_did(profile_did)?;
    with_expired_read_state(data_dir, |state| {
        let mut state = state.clone();
        admit(data_dir, &mut state, &profile_did);
        Ok(local_runtime_access_from_state(&state, Some(&profile_did)))
    })
}
