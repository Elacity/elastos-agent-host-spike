use super::super::tests::{
    owner_only_tempdir, read_bundle_bytes, store_passkey_principal, write_device_key,
};
use super::*;
use crate::identity_renewal::{chain_relation, ChainRelation};

const PERSON: &str = "person:local:alice";
const NOW: u64 = 1_787_000_000;

struct Home {
    dir: tempfile::TempDir,
    root: String,
    passkey: String,
    device_did: String,
}

impl Home {
    fn path(&self) -> &Path {
        self.dir.path()
    }

    fn profile(&self) -> VerifiedCollaborationProfileDocument {
        load_profile_authority(self.path(), PERSON, &self.root)
            .unwrap()
            .unwrap()
    }

    fn state(&self) -> IdentityKeyState {
        identity_key_state(self.path(), PERSON, &self.root)
            .unwrap()
            .unwrap()
    }

    fn file(&self, purpose: RenewalFileFor) -> Vec<u8> {
        new_renewal_file(self.path(), PERSON, &self.root, &self.passkey, purpose)
            .unwrap()
            .to_bytes()
            .unwrap()
            .to_vec()
    }

    fn keep(&self, file: &[u8]) -> anyhow::Result<()> {
        keep_renewal_file(self.path(), PERSON, &self.root, &self.passkey, file, || {
            Ok(())
        })
    }

    fn renew(
        &self,
        file: Option<&[u8]>,
        next: &[u8],
    ) -> anyhow::Result<VerifiedCollaborationProfileDocument> {
        renew_identity_key(
            self.path(),
            PERSON,
            &self.root,
            &self.passkey,
            RenewalFiles {
                this_time: file,
                next_time: next,
            },
            NOW + 10,
            || Ok(()),
        )
    }

    fn rename(&self, name: &str) -> VerifiedCollaborationProfileDocument {
        update_profile_authority(
            self.path(),
            PERSON,
            &self.root,
            &self.passkey,
            name,
            None,
            NOW + 20,
        )
        .unwrap()
    }

    fn kit(&self) -> serde_json::Value {
        export_profile_authority_bundle_for_recovery(self.path(), PERSON, &self.root)
            .unwrap()
            .unwrap()
    }

    fn restore(&self, kit: &serde_json::Value) -> (VerifiedCollaborationProfileDocument, bool) {
        restore_profile_authority_bundle_for_recovery(self.path(), PERSON, &self.root, kit).unwrap()
    }

    fn bundle(&self) -> Vec<u8> {
        read_bundle_bytes(self.path(), PERSON, &self.root)
    }
}

/// A computer with a device key of its own and a signed-in person, who has no
/// Profile yet.
fn computer(device_seed: u8) -> Home {
    let dir = owner_only_tempdir();
    let device_did = write_device_key(dir.path(), device_seed);
    let passkey = store_passkey_principal(dir.path(), PERSON, "credential-alice", None);
    crate::auth::store_test_principal_root_protection(dir.path(), PERSON);
    Home {
        root: crate::auth::principal_localhost_root(PERSON),
        dir,
        passkey,
        device_did,
    }
}

fn alice() -> Home {
    let home = computer(0x5a);
    home.rename("Alice");
    home
}

fn schema(bundle: &[u8]) -> String {
    let value: serde_json::Value = serde_json::from_slice(bundle).unwrap();
    value["schema"].as_str().unwrap().to_string()
}

#[test]
fn a_person_exchanges_the_key_and_stays_the_same_person() {
    let home = alice();
    let before = home.profile();
    assert!(!home.state().renewal_file_kept);
    let file = home.file(RenewalFileFor::NextRenewal);
    // A file that was only made and never given back does not count.
    assert!(!home.state().renewal_file_kept);
    home.keep(&file).unwrap();
    assert!(home.state().renewal_file_kept);
    assert_eq!(home.state().digits, None);
    // Until the exchange, nothing of the Profile has changed.
    assert_eq!(home.profile(), before);

    let next = home.file(RenewalFileFor::AfterRenewal);
    let renewed = home.renew(Some(&file), &next).unwrap();
    assert_eq!(home.profile(), renewed);
    assert_eq!(
        renewed.document().profile_did,
        before.document().profile_did
    );
    assert_eq!(renewed.document().display_name, "Alice");
    assert_eq!(renewed.document().revision, before.document().revision + 1);
    assert_ne!(
        renewed.signed_envelope().signer_did,
        before.signed_envelope().signer_did
    );
    assert_eq!(renewed.identity_step(), 1);
    assert!(renewed.authorizes_endpoint(&home.device_did));
    let state = home.state();
    assert_eq!(state.step, 1);
    assert!(state.renewal_file_kept);
    assert!(state.digits.is_some());

    // The person goes on as before, and can exchange the key again.
    let renamed = home.rename("Alice B");
    assert_eq!(renamed.identity_step(), 1);
    assert_eq!(
        renamed.signed_envelope().signer_did,
        renewed.signed_envelope().signer_did
    );
    let after = home.file(RenewalFileFor::AfterRenewal);
    let twice = home.renew(Some(&next), &after).unwrap();
    assert_eq!(twice.identity_step(), 2);
    assert_eq!(twice.document().profile_did, before.document().profile_did);
    assert_ne!(state.digits, home.state().digits);
}

#[test]
fn a_refused_exchange_changes_nothing() {
    let home = alice();
    let file = home.file(RenewalFileFor::NextRenewal);
    let never_kept = home.file(RenewalFileFor::NextRenewal);
    home.keep(&file).unwrap();
    let next = home.file(RenewalFileFor::AfterRenewal);
    let before = home.bundle();
    for (what, renewal_file, next_file, words) in [
        ("no renewal file", None, &next, "Choose your renewal file"),
        (
            "another renewal file",
            Some(&never_kept),
            &next,
            "not the renewal file that your contacts know",
        ),
        (
            "the next file in place of this one",
            Some(&next),
            &next,
            "for a later renewal",
        ),
        (
            "this file as the next one",
            Some(&file),
            &file,
            "used already",
        ),
    ] {
        let refused = home
            .renew(renewal_file.map(Vec::as_slice), next_file)
            .unwrap_err()
            .to_string();
        assert!(refused.contains(words), "{what}: {refused}");
        assert_eq!(home.bundle(), before, "{what}");
    }
    // The same file works afterwards: a refusal did not use it up.
    home.renew(Some(&file), &next).unwrap();
    // It is used now, and a second press takes no second step.
    let renewed = home.bundle();
    assert!(home.renew(Some(&file), &next).is_err());
    assert_eq!(home.bundle(), renewed);
}

#[test]
fn a_second_renewal_file_is_refused_because_contacts_know_the_first() {
    let home = alice();
    let file = home.file(RenewalFileFor::NextRenewal);
    let other = home.file(RenewalFileFor::NextRenewal);
    home.keep(&file).unwrap();
    home.keep(&file).unwrap();
    assert!(home.keep(&other).is_err());
    assert!(new_renewal_file(
        home.path(),
        PERSON,
        &home.root,
        &home.passkey,
        RenewalFileFor::NextRenewal
    )
    .is_err());
    let notice = renewal_key_notice_to_announce(home.path(), PERSON, &home.root)
        .unwrap()
        .unwrap();
    let kept = RenewalFile::read(&file, &home.profile().document().profile_did, 1).unwrap();
    assert_eq!(notice.renewal_key_did, kept.key_did().unwrap());
}

/// A notice that cannot be read must not look like none: the exchange without
/// the file would then be refused by every contact.
#[test]
fn an_unreadable_notice_is_not_taken_for_none() {
    let home = alice();
    home.keep(&home.file(RenewalFileFor::NextRenewal)).unwrap();
    let next = home.file(RenewalFileFor::AfterRenewal);
    let path = rooted_localhost_fs_path(home.path(), &renewal_key_notice_uri(&home.root)).unwrap();
    std::fs::write(&path, b"{}").unwrap();
    let before = home.bundle();
    assert!(home.renew(None, &next).is_err());
    assert_eq!(home.bundle(), before);
    assert!(identity_key_state(home.path(), PERSON, &home.root).is_err());
}

#[test]
fn only_a_passkey_of_this_person_can_exchange_the_key() {
    let home = alice();
    let stranger = store_passkey_principal(home.path(), "person:local:bob", "credential-bob", None);
    let next = home.file(RenewalFileFor::AfterRenewal);
    let before = home.bundle();
    for proof in [
        "proof:signin-wallet:alice",
        "",
        "proof:passkey:unknown",
        &stranger,
    ] {
        for refused in [
            new_renewal_file(
                home.path(),
                PERSON,
                &home.root,
                proof,
                RenewalFileFor::NextRenewal,
            )
            .map(|_| ()),
            keep_renewal_file(home.path(), PERSON, &home.root, proof, &next, || Ok(())),
            renew_identity_key(
                home.path(),
                PERSON,
                &home.root,
                proof,
                RenewalFiles {
                    this_time: None,
                    next_time: &next,
                },
                NOW,
                || Ok(()),
            )
            .map(|_| ()),
        ] {
            assert!(refused.is_err(), "{proof}");
        }
    }
    assert_eq!(home.bundle(), before);
}

/// The yes is asked only when nothing else stands in the way, and a no leaves
/// everything as it was.
#[test]
fn the_yes_comes_last_and_a_no_changes_nothing() {
    let home = alice();
    let file = home.file(RenewalFileFor::NextRenewal);
    let next = home.file(RenewalFileFor::AfterRenewal);
    let asked = std::cell::Cell::new(0);
    let no = || {
        asked.set(asked.get() + 1);
        anyhow::bail!("the person said no")
    };
    let keep =
        |file: &[u8]| keep_renewal_file(home.path(), PERSON, &home.root, &home.passkey, file, no);
    let renew = |this_time: Option<&[u8]>, next_time: &[u8]| {
        renew_identity_key(
            home.path(),
            PERSON,
            &home.root,
            &home.passkey,
            RenewalFiles {
                this_time,
                next_time,
            },
            NOW,
            no,
        )
        .map(|_| ())
    };
    let before = files_below(home.path());
    let bundle = home.bundle();
    assert!(keep(&next).is_err());
    assert!(renew(Some(&next), &next).is_err());
    assert!(renew(None, &file).is_err());
    assert_eq!(asked.get(), 0);
    assert!(keep(&file).is_err());
    assert!(renew(None, &next).is_err());
    assert_eq!(asked.get(), 2);
    assert_eq!(home.bundle(), bundle);
    assert_eq!(files_below(home.path()), before);
}

/// Without a file made in time the exchange works too; contacts confirm it.
#[test]
fn a_person_who_never_made_a_renewal_file_can_exchange_the_key() {
    let home = alice();
    let next = home.file(RenewalFileFor::AfterRenewal);
    let renewed = home.renew(None, &next).unwrap();
    assert_eq!(renewed.identity_step(), 1);
    assert!(home.state().renewal_file_kept);
    // From the first exchange on there always is a file.
    let after = home.file(RenewalFileFor::AfterRenewal);
    assert!(home.renew(None, &after).is_err());
}

/// The older form of Home reads only what it knows: before an exchange nothing
/// on the disk is new to it, after one it refuses the file.
#[test]
fn an_older_home_reads_a_profile_until_its_key_was_exchanged() {
    let home = alice();
    let untouched = home.bundle();
    assert_eq!(
        schema(&untouched),
        COLLABORATION_PROFILE_AUTHORITY_BUNDLE_SCHEMA_V1
    );
    assert!(!String::from_utf8(untouched.clone())
        .unwrap()
        .contains("renewal"));
    home.keep(&home.file(RenewalFileFor::NextRenewal)).unwrap();
    assert_eq!(home.bundle(), untouched);

    let home = alice();
    home.renew(None, &home.file(RenewalFileFor::AfterRenewal))
        .unwrap();
    let renewed = home.bundle();
    assert_eq!(
        schema(&renewed),
        COLLABORATION_PROFILE_AUTHORITY_BUNDLE_SCHEMA_V2
    );
    // Neither form passes for the other.
    for (bundle, wrong) in [
        (&untouched, COLLABORATION_PROFILE_AUTHORITY_BUNDLE_SCHEMA_V2),
        (&renewed, COLLABORATION_PROFILE_AUTHORITY_BUNDLE_SCHEMA_V1),
    ] {
        let mut value: serde_json::Value = serde_json::from_slice(bundle).unwrap();
        value["schema"] = wrong.into();
        assert!(decode_profile_authority_bundle(&serde_json::to_vec(&value).unwrap()).is_err());
    }
}

#[test]
fn the_old_key_cannot_speak_for_a_renewed_profile() {
    let home = alice();
    let kit = home.kit();
    let stolen = profile_signer(kit["profile_signing_seed_hex"].as_str().unwrap()).unwrap();
    let stolen = stolen.key_here().unwrap().clone();
    let renewed = home
        .renew(None, &home.file(RenewalFileFor::AfterRenewal))
        .unwrap();
    // The thief signs the renewed document with the old key.
    assert!(sign_profile_document(&stolen, renewed.document().clone()).is_err());
    // A document whose steps were taken out no longer fits its signer.
    let mut stripped = renewed.signed_envelope().clone();
    stripped.payload.identity_renewals.clear();
    assert!(verify_signed_profile_document(&stripped).is_err());
}

#[test]
fn an_old_kit_does_not_bring_the_stolen_key_back() {
    let home = alice();
    // The thief's copy, with many more revisions than the person has.
    let thief = computer(0x33);
    thief.restore(&home.kit());
    for number in 0..12 {
        thief.rename(&format!("Alice {number}"));
    }
    let renewed = home
        .renew(None, &home.file(RenewalFileFor::AfterRenewal))
        .unwrap();
    let old_kit = thief.kit();
    assert!(thief.profile().document().revision > renewed.document().revision);
    let (here, stayed) = home.restore(&old_kit);
    assert!(stayed);
    assert_eq!(here, renewed);
    assert_eq!(home.profile(), renewed);
    // The other way round, the Kit with the new key replaces the old one.
    let (here, stayed) = thief.restore(&home.kit());
    assert!(!stayed);
    assert_eq!(here, renewed);
}

#[test]
fn a_new_kit_brings_the_renewed_identity_to_a_new_computer() {
    let home = alice();
    let file = home.file(RenewalFileFor::NextRenewal);
    home.keep(&file).unwrap();
    let notice = export_renewal_key_notice_for_recovery(home.path(), PERSON, &home.root)
        .unwrap()
        .unwrap();
    let old_kit = home.kit();

    // The device is stolen before the exchange: Kit and renewal file are enough.
    let new_computer = computer(0x77);
    new_computer.restore(&old_kit);
    restore_renewal_key_notice_for_recovery(
        new_computer.path(),
        PERSON,
        &new_computer.root,
        &notice,
    )
    .unwrap();
    assert!(new_computer.state().renewal_file_kept);
    let next = new_computer.file(RenewalFileFor::AfterRenewal);
    let renewed = new_computer.renew(Some(&file), &next).unwrap();
    assert!(renewed.authorizes_endpoint(&new_computer.device_did));
    assert!(!renewed.authorizes_endpoint(&home.device_did));

    // The Kit saved afterwards has the new key.
    let third = computer(0x78);
    let (restored, _) = third.restore(&new_computer.kit());
    assert_eq!(restored, renewed);
    // Also in Community: nobody speaks there for this person with the old key.
    assert!(!crate::known_identity_keys::admit(third.path(), &home.profile()).unwrap());
    let rebound = third.rename("Alice");
    assert_eq!(rebound.identity_step(), 1);
    assert!(rebound.authorizes_endpoint(&third.device_did));
}

#[test]
fn a_notice_of_another_identity_or_of_the_kit_replaces_nothing() {
    let home = alice();
    let file = home.file(RenewalFileFor::NextRenewal);
    home.keep(&file).unwrap();
    let kept = renewal_key_notice_to_announce(home.path(), PERSON, &home.root).unwrap();
    // The thief has the identity key and names a renewal key of their own.
    let thief = computer(0x33);
    thief.restore(&home.kit());
    thief
        .keep(&thief.file(RenewalFileFor::NextRenewal))
        .unwrap();
    let planted = export_renewal_key_notice_for_recovery(thief.path(), PERSON, &thief.root)
        .unwrap()
        .unwrap();
    restore_renewal_key_notice_for_recovery(home.path(), PERSON, &home.root, &planted).unwrap();
    assert_eq!(
        renewal_key_notice_to_announce(home.path(), PERSON, &home.root).unwrap(),
        kept
    );
    let stranger = alice();
    assert!(restore_renewal_key_notice_for_recovery(
        stranger.path(),
        PERSON,
        &stranger.root,
        &planted
    )
    .is_err());
}

/// The thief of the Kit, or of the whole Home folder, finds no renewal secret.
#[test]
fn the_renewal_secret_is_in_no_kit_and_nowhere_on_the_disk() {
    let home = alice();
    let file = home.file(RenewalFileFor::NextRenewal);
    home.keep(&file).unwrap();
    let next = home.file(RenewalFileFor::AfterRenewal);
    let secret = |file: &[u8]| {
        let value: serde_json::Value = serde_json::from_slice(file).unwrap();
        value["renewal_secret_hex"].as_str().unwrap().to_string()
    };
    let secrets = [secret(&file), secret(&next)];
    let look = |home: &Home| {
        let mut opened = vec![
            home.kit().to_string(),
            String::from_utf8(home.bundle()).unwrap(),
        ];
        opened.push(
            export_renewal_key_notice_for_recovery(home.path(), PERSON, &home.root)
                .unwrap()
                .unwrap()
                .to_string(),
        );
        for secret in &secrets {
            assert!(opened.iter().all(|text| !text.contains(secret)));
        }
    };
    look(&home);
    let files_before = files_below(home.path());
    home.renew(Some(&file), &next).unwrap();
    look(&home);
    // The exchange leaves only one new file, with nothing secret in it.
    let new_files: Vec<_> = files_below(home.path())
        .into_iter()
        .filter(|file| !files_before.contains(file))
        .collect();
    assert!(!new_files.is_empty());
    for file in new_files {
        let name = file.file_name().unwrap().to_string_lossy().into_owned();
        assert!(name.starts_with("known-identity-keys."), "{name}");
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(secrets.iter().all(|secret| !text.contains(secret)));
    }
}

fn files_below(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files.extend(files_below(&path));
        } else {
            files.push(path);
        }
    }
    files.sort();
    files
}

/// A scope outside the defaults follows a rename to another device. After an
/// exchange it must not: that device may be the stolen one.
#[test]
fn a_stolen_device_signs_nothing_for_the_renewed_identity() {
    const SCOPE: (&str, &[&str]) = ("custody", &["elastos.custody.offer/v1"]);
    let old = alice();
    grant_profile_signing_scope(old.path(), PERSON, &old.root, &old.passkey, SCOPE, NOW + 1)
        .unwrap();
    let new_computer = computer(0x77);
    new_computer.restore(&old.kit());
    let rebound = new_computer.rename("Alice");
    assert!(rebound.authorizes_signer(&old.device_did, SCOPE.0, SCOPE.1[0]));
    let renewed = new_computer
        .renew(None, &new_computer.file(RenewalFileFor::AfterRenewal))
        .unwrap();
    assert!(!renewed.authorizes_signer(&old.device_did, SCOPE.0, SCOPE.1[0]));
    let generation = |profile: &VerifiedCollaborationProfileDocument| {
        profile
            .document()
            .collaboration_signers
            .iter()
            .find(|authority| authority.service == SCOPE.0)
            .unwrap()
            .generation
    };
    assert_eq!(generation(&renewed), generation(&rebound) + 1);
}

/// What Home announces begins with the exchange, and never mixes two keys.
#[test]
fn the_revisions_for_contacts_begin_anew_with_the_new_key() {
    let home = alice();
    home.rename("Alice B");
    let segment = || {
        profile_chain_segment(home.path(), PERSON, &home.root)
            .unwrap()
            .unwrap()
    };
    assert_eq!(segment().len(), 2);
    let before = home.profile();
    let renewed = home
        .renew(None, &home.file(RenewalFileFor::AfterRenewal))
        .unwrap();
    assert_eq!(segment(), vec![renewed.signed_envelope().clone()]);
    assert_eq!(
        chain_relation(
            &before.document().identity_renewals,
            &renewed.document().identity_renewals
        ),
        ChainRelation::Later
    );
    assert!(validate_profile_authority_transition(before.document(), renewed.document()).is_err());
    let renamed = home.rename("Alice C");
    assert_eq!(segment().len(), 2);
    validate_profile_authority_transition(renewed.document(), renamed.document()).unwrap();
}
