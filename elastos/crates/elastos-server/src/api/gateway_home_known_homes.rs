//! Which other Homes belong to the contacts of the people here.

use super::*;

/// Whether the observed sending Runtime belongs to an accepted contact whom
/// `audience` names: any contact of a person who shares with all of them, or
/// the one contact a file was shared with. A store that cannot be read counts
/// as no contact.
pub(crate) fn carrier_sender_may_read(
    data_dir: &std::path::Path,
    network: &crate::collaboration_network::VerifiedCollaborationNetworkProfile,
    audience: &crate::library::PublishedAudience,
    sender_runtime_did: &str,
) -> bool {
    carrier_sender_is_contact_whom(data_dir, network, sender_runtime_did, |person, contact| {
        audience.comes_from(person)
            && contact.is_none_or(|contact| audience.admits(person, contact.remote_profile_did()))
    })
}

/// Whether the observed sending Runtime belongs to an accepted contact of a
/// person of this Home. `admits` is asked about the person alone first, and
/// then about the person and that contact.
fn carrier_sender_is_contact_whom(
    data_dir: &std::path::Path,
    network: &crate::collaboration_network::VerifiedCollaborationNetworkProfile,
    sender_runtime_did: &str,
    admits: impl Fn(
        &str,
        Option<&crate::collaboration_contact_store::CollaborationAcceptedContact>,
    ) -> bool,
) -> bool {
    let Ok(Some(local_did)) =
        crate::collaboration_profile_authority::load_existing_device_did(data_dir)
    else {
        return false;
    };
    let Ok(records) = crate::auth::active_passkey_principals(data_dir) else {
        return false;
    };
    passkey_principals_once(records)
        .into_iter()
        .filter(|(principal, _)| admits(&principal.principal_id, None))
        .any(|(principal, _)| {
            let Some(context) = ctx_or_warn(data_dir, &principal, "carrier_sender_may_read") else {
                return false;
            };
            accepted_contact_for_carrier_match(data_dir, network, &context, &local_did, |contact| {
                contact.remote_presence_device_did() == sender_runtime_did
                    && admits(&principal.principal_id, Some(contact))
            })
            .is_ok_and(|contact| contact.is_some())
        })
}

/// The same for any person of this Home.
pub(crate) fn carrier_sender_did_is_contact(
    data_dir: &std::path::Path,
    network: &crate::collaboration_network::VerifiedCollaborationNetworkProfile,
    sender_runtime_did: &str,
) -> bool {
    carrier_sender_is_contact_whom(data_dir, network, sender_runtime_did, |_, _| true)
}

/// The Homes of all contacts of the people here, and whether these are all:
/// somebody's contacts may not be readable now.
pub(crate) fn carrier_contacts(
    data_dir: &std::path::Path,
    network: &crate::collaboration_network::VerifiedCollaborationNetworkProfile,
) -> (std::collections::BTreeSet<String>, bool) {
    let contacts = std::cell::RefCell::default();
    let Ok(local_did) = crate::collaboration_profile_authority::load_existing_device_did(data_dir)
    else {
        return (contacts.into_inner(), false);
    };
    let Some(local_did) = local_did else {
        return (contacts.into_inner(), true);
    };
    let Ok(people) = crate::auth::active_passkey_principals(data_dir) else {
        return (contacts.into_inner(), false);
    };
    let mut all = true;
    for (person, _) in passkey_principals_once(people) {
        // It takes none, so it is shown all of them.
        let take = |contact: &crate::collaboration_contact_store::CollaborationAcceptedContact| {
            let home = contact.remote_presence_device_did().to_owned();
            contacts.borrow_mut().insert(home);
            false
        };
        let read = ctx_or_warn(data_dir, &person, "carrier_contacts").is_some_and(|context| {
            accepted_contact_for_carrier_match(data_dir, network, &context, &local_did, take)
                .is_ok()
        });
        all &= read;
    }
    (contacts.into_inner(), all)
}
