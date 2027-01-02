//! What a disk holds of the secrets beside files and wallet, in a Home with and
//! without a passphrase, after an update, after a stop and on another computer.
use super::*;
use crate::api::{
    model_provider_bridge_config, seal_hosted_keys, seed_model_provider_operator_offers_for_test,
};
use crate::auth::archive_custody::stop;
use crate::publisher_key::{open_publisher_key, publisher_key_path};
use crate::shares::load_or_create_share_key_at;
use serde_json::json;
use std::os::unix::fs::PermissionsExt;

const PHRASE: &str = "test Home passphrase";
const NEXT: &str = "another Home passphrase";
const ID: &str = "model:hosted-0123456789abcdef0123456789abcdef";
const AI: &str = "sk-or-v1-the-key-of-a-person";
const JOB: &str = "bearer-of-an-operator";

#[test]
fn a_secret_that_a_later_version_sealed_opens_after_an_undo() {
    let sealed = Sealed {
        schema: SCHEMA.into(),
        purpose: "a purpose".into(),
        name: "a name".into(),
        nonce: [1; 12],
        sealed: "sealed".into(),
        with_passphrase: Some(ByPassphrase {
            kdf: "kdf".into(),
            salt: [2; 16],
            nonce: [3; 12],
            sealed: "sealed again".into(),
        }),
    };
    let later = of_a_later_version(&sealed, &["", "/with_passphrase"]).to_string();
    let read = Sealed::read(later.as_bytes(), "a purpose", "a name").unwrap();
    assert_eq!(read.with_passphrase.unwrap().salt, [2; 16]);
    // Whose file it is still counts.
    assert!(Sealed::read(later.as_bytes(), "a purpose", "another name").is_err());
}

fn phrase(text: &str) -> HomePassphrase {
    HomePassphrase::from_exact(text).unwrap()
}

pub(crate) fn home() -> (tempfile::TempDir, PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().canonicalize().unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    elastos_identity::load_or_create_did(&dir).unwrap();
    (temp, dir)
}

/// The passphrase is set, or typed again after a lock, and Home covers what it
/// finds, as its page's unlock does.
pub(crate) fn unlock(dir: &Path, text: &str) {
    HomeKeyVault::unlock_with_kek(dir, phrase(text)).unwrap();
    seal_what_is_readable(dir);
}

fn files(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(files(&path));
        } else {
            found.push(path);
        }
    }
    found
}

/// The files in which these bytes stand, also as hex or as base64.
pub(crate) fn readable(dir: &Path, secret: &[u8]) -> Vec<PathBuf> {
    use base64::Engine as _;
    let hex = hex::encode(secret);
    let whole = secret.len() / 3 * 3;
    let coded = base64::engine::general_purpose::STANDARD_NO_PAD.encode(&secret[..whole]);
    let coded_url = b64_url(&secret[..whole]);
    let forms = [
        secret,
        hex.as_bytes(),
        coded.as_bytes(),
        coded_url.as_bytes(),
    ];
    let mut found = files(dir);
    found.retain(|path| {
        let bytes = std::fs::read(path).unwrap();
        forms
            .iter()
            .any(|form| bytes.windows(form.len()).any(|part| part == *form))
    });
    found
}

/// The same files in another folder: a disk after a power cut, or a backup.
pub(crate) fn copied(dir: &Path) -> (tempfile::TempDir, PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    let to = temp.path().canonicalize().unwrap();
    std::fs::set_permissions(&to, std::fs::Permissions::from_mode(0o700)).unwrap();
    for file in files(dir) {
        let target = to.join(file.strip_prefix(dir).unwrap());
        for folder in target.ancestors().skip(1).take_while(|part| *part != to) {
            std::fs::create_dir_all(folder).unwrap();
            std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        std::fs::copy(file, target).unwrap();
    }
    (temp, to)
}

fn offers() -> Vec<serde_json::Value> {
    vec![
        json!({"id": ID, "enabled": true, "operation": "text.generate",
            "adapter": {"kind": "open_ai_compatible_text", "model": "fixture/model",
                "api_url": "https://openrouter.ai/api/v1/chat/completions", "api_key": AI}}),
        json!({"id": "model:own-jobs", "enabled": true, "operation": "image.generate",
            "adapter": {"kind": "external_job", "create_url": "https://jobs.example/create",
                "status_url": "https://jobs.example/status",
                "cancel_url": "https://jobs.example/cancel", "bearer_token": JOB}}),
    ]
}

fn config(dir: &Path) -> PathBuf {
    dir.join("providers/model-provider/config.json")
}

fn key_file(dir: &Path) -> PathBuf {
    dir.join("providers/model-provider/secrets")
        .join(ID.replace(':', "_"))
}

/// As 2.0.2 and 3.0 left it: each secret as it is, in a file of its owner alone.
pub(crate) fn earlier_home(dir: &Path) -> ([u8; 32], [u8; 32]) {
    seed_model_provider_operator_offers_for_test(dir, offers()).unwrap();
    assert_eq!(std::fs::read_to_string(key_file(dir)).unwrap(), AI);
    let app = open_publisher_key(dir).unwrap().signing_key().to_bytes();
    let link = load_or_create_share_key_at(&dir.join("shares/signing.key")).unwrap();
    (app, link.to_bytes())
}

pub(crate) fn nothing_readable(dir: &Path, keys: &([u8; 32], [u8; 32]), when: &str) {
    for secret in [AI.as_bytes(), JOB.as_bytes(), &keys.0, &keys.1] {
        assert_eq!(readable(dir, secret), [] as [PathBuf; 0], "{when}");
    }
}

fn job_offer(dir: &Path) -> serde_json::Value {
    crate::api::load_model_provider_operator_offers(dir)
        .unwrap()
        .remove(1)
}

pub(crate) fn hosted_key(dir: &Path) -> Result<Option<String>> {
    crate::api::read_hosted_secret_for_test(dir, ID)
}

pub(crate) fn job_key(dir: &Path) -> Result<Option<String>> {
    crate::api::job_bearer_for_test(dir, &job_offer(dir))
}

pub(crate) fn everything_works(dir: &Path, keys: &([u8; 32], [u8; 32]), when: &str) {
    assert_eq!(hosted_key(dir).unwrap().as_deref(), Some(AI), "{when}");
    assert_eq!(job_key(dir).unwrap().as_deref(), Some(JOB), "{when}");
    let app = open_publisher_key(dir).unwrap();
    assert_eq!(app.signing_key().to_bytes(), keys.0, "{when}");
    let link = load_or_create_share_key_at(&dir.join("shares/signing.key")).unwrap();
    assert_eq!(link.to_bytes(), keys.1, "{when}");
}

#[test]
fn a_locked_home_keeps_no_readable_secret_and_an_open_one_uses_them_all() {
    let (_temp, dir) = home();
    let keys = earlier_home(&dir);
    // Without a passphrase nothing changes.
    seal_what_is_readable(&dir);
    everything_works(&dir, &keys, "without a passphrase");
    assert_eq!(readable(&dir, AI.as_bytes()), [key_file(&dir)]);
    assert_eq!(readable(&dir, &keys.0), [publisher_key_path(&dir)]);
    let names: Vec<_> = files(&dir);

    unlock(&dir, PHRASE);
    assert_eq!(not_covered(&dir), None);
    nothing_readable(&dir, &keys, "open");
    everything_works(&dir, &keys, "open");
    HomeKeyVault::lock(&dir);
    nothing_readable(&dir, &keys, "locked");
    // The files kept their names, and their modes.
    for name in names.iter().filter(|name| !name.ends_with(".lock")) {
        assert!(
            name.exists() || name.ends_with("recovery-archive.key"),
            "{name:?}"
        );
    }
    for file in [key_file(&dir), publisher_key_path(&dir), config(&dir)] {
        let mode = std::fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600, "{file:?}");
    }
    // Closed is not "no key": nobody is told that there is none, and no command
    // makes a second one.
    assert!(hosted_key(&dir)
        .unwrap_err()
        .is::<crate::home_key_custody::HomeLockedError>());
    assert!(job_key(&dir).is_err());
    let before = std::fs::read(publisher_key_path(&dir)).unwrap();
    assert!(open_publisher_key(&dir).is_err());
    assert!(load_or_create_share_key_at(&dir.join("shares/signing.key")).is_err());
    assert_eq!(std::fs::read(publisher_key_path(&dir)).unwrap(), before);
    unlock(&dir, PHRASE);
    everything_works(&dir, &keys, "again");
    HomeKeyVault::lock(&dir);
}

/// A new key of a Home with a passphrase never touches the disk readable.
#[test]
fn a_new_key_is_under_the_lock_from_its_first_byte() {
    let (_temp, dir) = home();
    unlock(&dir, PHRASE);
    let keys = earlier_home_sealed(&dir);
    nothing_readable(&dir, &keys, "new keys");
    everything_works(&dir, &keys, "new keys");
    HomeKeyVault::lock(&dir);
    // A locked Home makes none, and leaves no file behind that says there is one.
    let (_other, closed) = home();
    unlock(&closed, PHRASE);
    HomeKeyVault::lock(&closed);
    assert!(open_publisher_key(&closed).is_err());
    assert!(!publisher_key_path(&closed).exists());
    assert!(seed_model_provider_operator_offers_for_test(&closed, offers()).is_err());
    assert_eq!(readable(&closed, AI.as_bytes()), [] as [PathBuf; 0]);
}

fn earlier_home_sealed(dir: &Path) -> ([u8; 32], [u8; 32]) {
    seed_model_provider_operator_offers_for_test(dir, offers()).unwrap();
    let app = open_publisher_key(dir).unwrap().signing_key().to_bytes();
    let link = load_or_create_share_key_at(&dir.join("shares/signing.key")).unwrap();
    (app, link.to_bytes())
}

/// A power cut at each file that is exchanged. What the disk holds then opens,
/// and the next unlock ends what was left.
#[test]
fn a_stop_in_the_middle_loses_nothing() {
    for left in 0..4 {
        let (_temp, dir) = home();
        let keys = earlier_home(&dir);
        HomeKeyVault::unlock_with_kek(&dir, phrase(PHRASE)).unwrap();
        // The first `left` files are done, and the next one stops half way.
        let steps: [fn(&Path) -> Result<()>; 4] = [
            seal_hosted_keys,
            |dir| {
                seal_hosted_keys(dir)?;
                crate::publisher_key::seal_key_file(dir)
            },
            |dir| {
                crate::publisher_key::seal_key_file(dir)?;
                crate::shares::seal_key_file(dir)
            },
            crate::shares::seal_key_file,
        ];
        let (from, step) = (dir.clone(), steps[left]);
        let ended = std::thread::spawn(move || {
            stop::at("sealed in place");
            step(&from)
        })
        .join();
        assert!(ended.is_err(), "{left}: the test stops in the middle");
        let (_disk, after) = copied(&dir);
        unlock(&after, PHRASE);
        assert_eq!(not_covered(&after), None, "{left}");
        everything_works(&after, &keys, "after a stop");
        nothing_readable(&after, &keys, "after a stop");
        HomeKeyVault::lock(&after);
        HomeKeyVault::lock(&dir);
    }
}

/// A write that was cut off before its rename left a second file with the key.
#[test]
fn an_unfinished_copy_of_a_key_goes_at_the_unlock() {
    let (_temp, dir) = home();
    let keys = earlier_home(&dir);
    let copies = [
        key_file(&dir).with_file_name(".model_hosted-x.0123.tmp"),
        dir.join("publisher/.signing.key.tmp"),
        dir.join("shares/.tmpAbCdEf"),
    ];
    for (copy, secret) in
        copies
            .iter()
            .zip([AI.to_owned(), hex::encode(keys.0), hex::encode(keys.1)])
    {
        std::fs::write(copy, secret).unwrap();
        std::fs::set_permissions(copy, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    unlock(&dir, PHRASE);
    nothing_readable(&dir, &keys, "after the unlock");
    everything_works(&dir, &keys, "after the unlock");
    // Such a copy goes too when the key itself is under the lock already.
    std::fs::write(&copies[1], hex::encode(keys.0)).unwrap();
    unlock(&dir, PHRASE);
    nothing_readable(&dir, &keys, "after the next unlock");
    HomeKeyVault::lock(&dir);
}

/// Home starts locked. A key in an old configuration waits there, the model
/// program starts all the same, and the unlock moves the key.
#[test]
fn a_locked_start_beside_an_old_configuration_neither_fails_nor_writes_a_key() {
    let (_temp, dir) = home();
    unlock(&dir, PHRASE);
    let folder = config(&dir).parent().unwrap().to_owned();
    for folder in [dir.join("providers"), folder] {
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    HomeKeyVault::lock(&dir);
    let old = serde_json::to_vec(&json!({ "offers": offers() })).unwrap();
    std::fs::write(config(&dir), &old).unwrap();
    std::fs::set_permissions(config(&dir), std::fs::Permissions::from_mode(0o600)).unwrap();
    let given = model_provider_bridge_config(&dir).unwrap();
    assert!(!given.extra.to_string().contains(AI) && !given.extra.to_string().contains(JOB));
    assert_eq!(std::fs::read(config(&dir)).unwrap(), old);
    assert!(!key_file(&dir).exists());
    unlock(&dir, PHRASE);
    assert_eq!(hosted_key(&dir).unwrap().as_deref(), Some(AI));
    assert_eq!(job_key(&dir).unwrap().as_deref(), Some(JOB));
    for secret in [AI, JOB] {
        assert_eq!(readable(&dir, secret.as_bytes()), [] as [PathBuf; 0]);
    }
    HomeKeyVault::lock(&dir);
}

/// After an undone update the older version wrote a key of its own. That one is
/// newer, because it was written later, whatever the clock says.
#[test]
fn what_an_older_version_wrote_later_counts_and_goes_under_the_lock() {
    let (_temp, dir) = home();
    let keys = earlier_home(&dir);
    unlock(&dir, PHRASE);
    HomeKeyVault::lock(&dir);
    std::fs::write(key_file(&dir), "sk-or-v1-typed-again").unwrap();
    unlock(&dir, PHRASE);
    assert_eq!(
        hosted_key(&dir).unwrap().as_deref(),
        Some("sk-or-v1-typed-again")
    );
    assert_eq!(readable(&dir, b"sk-or-v1-typed-again"), [] as [PathBuf; 0]);
    nothing_readable(&dir, &keys, "typed again");
    HomeKeyVault::lock(&dir);
}

/// No file takes the place of another, and a changed one opens nothing.
#[test]
fn a_sealed_file_is_good_for_its_own_name_and_home_only() {
    let (_temp, dir) = home();
    unlock(&dir, PHRASE);
    let sealed = protect(&dir, AI_KEY, "one", AI.as_bytes()).unwrap();
    assert!(is_sealed(&sealed) && sealed.len() <= sealed_limit(AI.len()));
    let open = |dir: &Path, purpose, name, bytes: &[u8]| reveal(dir, purpose, name, bytes.to_vec());
    assert_eq!(*open(&dir, AI_KEY, "one", &sealed).unwrap(), AI.as_bytes());
    assert!(open(&dir, AI_KEY, "two", &sealed).is_err());
    assert!(open(&dir, BROWSER_DISK, "one", &sealed).is_err());
    let mut file: serde_json::Value = serde_json::from_slice(&sealed).unwrap();
    file["name"] = json!("two");
    let renamed = String::from_utf8(sealed.clone())
        .unwrap()
        .replace("\"one\"", "\"two\"");
    assert!(open(&dir, AI_KEY, "two", renamed.as_bytes()).is_err());
    let cut = &sealed[..sealed.len() - 4];
    assert!(
        open(&dir, AI_KEY, "one", cut).is_err(),
        "a damaged file is no key"
    );
    let (_other, other) = home();
    unlock(&other, PHRASE);
    let error = open(&other, AI_KEY, "one", &sealed).unwrap_err();
    assert_eq!(error.to_string(), OTHER_HOME);
    HomeKeyVault::lock(&other);
    HomeKeyVault::lock(&dir);
}

fn change(dir: &Path, old: &str, new: &str) {
    let text = |text: &str| Zeroizing::new(text.to_owned());
    HomeKeyVault::set_new_passphrase(dir, Some(text(old)), text(new), &|| Ok(())).unwrap();
}

/// The person's own copy of the folder is all they have on a new computer: no
/// Recovery Kit has this key.
#[test]
fn a_copy_of_the_publisher_folder_opens_with_the_passphrase_of_its_day() {
    let (_temp, dir) = home();
    let keys = earlier_home(&dir);
    unlock(&dir, PHRASE);
    let copy = std::fs::read(publisher_key_path(&dir)).unwrap();
    let open = |bytes: &[u8], text| open_copy(APP_SIGNING_KEY, "signing.key", bytes, phrase(text));
    assert_eq!(
        *open(&copy, PHRASE).unwrap(),
        hex::encode(keys.0).as_bytes()
    );
    assert!(open(&copy, NEXT)
        .unwrap_err()
        .is::<HomePassphraseMismatch>());
    // Another passphrase: this Home's file opens with the new one only, also
    // when Home stopped before it got there.
    change(&dir, PHRASE, NEXT);
    let stopped = std::fs::read(publisher_key_path(&dir)).unwrap();
    assert_eq!(stopped, copy, "the test looks between the two steps");
    everything_works(&dir, &keys, "between the two steps");
    seal_what_is_readable(&dir);
    for file in [publisher_key_path(&dir), dir.join("shares/signing.key")] {
        let purpose = match file.ends_with("shares/signing.key") {
            true => LINK_SIGNING_KEY,
            false => APP_SIGNING_KEY,
        };
        let now = std::fs::read(&file).unwrap();
        assert!(
            open_copy(purpose, "signing.key", &now, phrase(PHRASE)).is_err(),
            "{file:?}"
        );
        assert!(
            open_copy(purpose, "signing.key", &now, phrase(NEXT)).is_ok(),
            "{file:?}"
        );
        // And a file that is as it should be is left alone.
        seal_what_is_readable(&dir);
        assert_eq!(std::fs::read(&file).unwrap(), now, "{file:?}");
    }
    everything_works(&dir, &keys, "after the change");
    HomeKeyVault::lock(&dir);
}

/// A copy from another Home stays as it is until its owner types the other
/// passphrase. Home itself makes no new key in its place.
#[test]
fn a_copy_from_another_home_is_neither_lost_nor_replaced() {
    let (_temp, dir) = home();
    let keys = earlier_home(&dir);
    unlock(&dir, PHRASE);
    let copy = std::fs::read(publisher_key_path(&dir)).unwrap();
    HomeKeyVault::lock(&dir);
    let (_new, new) = home();
    unlock(&new, NEXT);
    open_publisher_key(&new).unwrap();
    std::fs::write(publisher_key_path(&new), &copy).unwrap();
    seal_what_is_readable(&new);
    assert_eq!(std::fs::read(publisher_key_path(&new)).unwrap(), copy);
    let refused = open_publisher_key(&new).unwrap_err().to_string();
    assert!(refused.contains("elastos keys publisher"), "{refused}");
    assert_eq!(std::fs::read(publisher_key_path(&new)).unwrap(), copy);
    assert_eq!(readable(&new, &keys.0), [] as [PathBuf; 0]);
    HomeKeyVault::lock(&new);
}

/// The disk is full, or the folder cannot be written: Home opens all the same,
/// says what is still readable, and the next unlock ends it.
#[test]
fn a_failure_keeps_nobody_out_and_is_not_called_done() {
    let (_temp, dir) = home();
    let keys = earlier_home(&dir);
    let folder = dir.join("shares");
    let rights =
        |mode| std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(mode)).unwrap();
    rights(0o500);
    unlock(&dir, PHRASE);
    let told = not_covered(&dir).unwrap();
    assert!(
        told.contains("the key that signs your shared links"),
        "{told}"
    );
    assert!(
        !told.contains("online AI") && !told.contains("your apps"),
        "{told}"
    );
    everything_works(&dir, &keys, "with one readable key");
    rights(0o700);
    HomeKeyVault::lock(&dir);
    unlock(&dir, PHRASE);
    assert_eq!(not_covered(&dir), None);
    nothing_readable(&dir, &keys, "at the next unlock");
    HomeKeyVault::lock(&dir);
}

/// A command asks the open Home. A locked one gives nothing, and no Home gives
/// anything but these two keys.
#[test]
fn home_answers_a_command_while_it_is_open() {
    let (_temp, dir) = home();
    let keys = earlier_home(&dir);
    let ask = |body: serde_json::Value| {
        let request: Request = serde_json::from_value(body).unwrap();
        answer_command(&dir, &request).map(|answer| serde_json::to_value(answer).unwrap())
    };
    unlock(&dir, PHRASE);
    let file = b64_url(&std::fs::read(publisher_key_path(&dir)).unwrap());
    let open = json!({"purpose": APP_SIGNING_KEY, "name": "signing.key", "open": file});
    let opened = ask(open.clone()).unwrap();
    let text = b64_url_decode(opened["content"].as_str().unwrap()).unwrap();
    assert_eq!(text, hex::encode(keys.0).as_bytes());
    let seal = json!({"purpose": APP_SIGNING_KEY, "name": "signing.key", "seal": b64_url(b"new")});
    let sealed = b64_url_decode(ask(seal).unwrap()["content"].as_str().unwrap()).unwrap();
    assert_eq!(
        *open_copy(APP_SIGNING_KEY, "signing.key", &sealed, phrase(PHRASE)).unwrap(),
        b"new"
    );
    let key = b64_url(&std::fs::read(key_file(&dir)).unwrap());
    let other = json!({"purpose": AI_KEY, "name": ID.replace(':', "_"), "open": key});
    assert!(ask(other).is_err());
    HomeKeyVault::lock(&dir);
    assert!(ask(json!({}))
        .unwrap_err()
        .is::<crate::home_key_custody::HomeLockedError>());
    assert!(ask(open).is_err());
}
