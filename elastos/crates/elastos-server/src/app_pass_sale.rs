//! The passes of apps that somebody put up for sale from this Home.
//!
//! One record for each app name, written before Wallet is asked. It says which
//! request that is, so a second press, a second window and a new start of Home
//! all go on with the same one. When the chain has the pass, the record names
//! the item, and `elastos capsule pass` puts that into the app.
//!
//! A newer Home may write more into a record. After going back, an older one
//! still reads what it knows, so a pass on sale is never "unreadable" for that.

use crate::protected_content_runtime::RuntimeCustodyPurchaseStageRecord;
use anyhow::{ensure, Context, Result};
use elastos_common::AccessPolicy;
use serde::{Deserialize, Serialize};
use sha2::Digest;
use std::path::{Path, PathBuf};

const SCHEMA: &str = "elastos.marketplace.app-pass-sale/v1";
const FOLDER: &str = "app-pass-sales";
const MAX_BYTES: u64 = 256 * 1024;

/// What the maker asked for, as the chain counts it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Terms {
    /// For one pass, in the smallest unit of `pay_token`.
    pub(crate) price: String,
    pub(crate) pay_token: String,
    pub(crate) copies: u64,
    /// Where on the chain the pass is made.
    pub(crate) channel: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Progress {
    /// Wallet has the request, or will get it.
    Asked,
    /// The chain took the transaction. What it made is not known yet.
    Sent { transaction: String },
    OnSale {
        transaction: String,
        item: AccessPolicy,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct PassSale {
    schema: String,
    pub(crate) app_name: String,
    pub(crate) publisher_did: String,
    /// Who sells, and from which account. The record keeps no key.
    pub(crate) principal_id: String,
    pub(crate) account_id: String,
    pub(crate) address: String,
    /// This attempt, by a random number of its own: never by the clock.
    pub(crate) attempt_id: String,
    /// The number that the chain binds to the item once. A request that is sent
    /// twice can so never make a second pass.
    pub(crate) content_access_id: String,
    pub(crate) terms: Terms,
    pub(crate) request: RuntimeCustodyPurchaseStageRecord,
    pub(crate) progress: Progress,
    /// Once published, only the live listing takes a place. Withdrawal frees it.
    #[serde(default)]
    pub(crate) published: bool,
}

pub(crate) struct NewSale {
    pub(crate) app_name: String,
    pub(crate) publisher_did: String,
    pub(crate) principal_id: String,
    pub(crate) account_id: String,
    pub(crate) address: String,
    pub(crate) attempt_id: String,
    pub(crate) content_access_id: String,
    pub(crate) terms: Terms,
}

impl NewSale {
    pub(crate) fn asking(self, request: RuntimeCustodyPurchaseStageRecord) -> PassSale {
        PassSale {
            schema: SCHEMA.into(),
            app_name: self.app_name,
            publisher_did: self.publisher_did,
            principal_id: self.principal_id,
            account_id: self.account_id,
            address: self.address,
            attempt_id: self.attempt_id,
            content_access_id: self.content_access_id,
            terms: self.terms,
            request,
            progress: Progress::Asked,
            published: false,
        }
    }
}

fn folder(home: &Path) -> PathBuf {
    home.join(FOLDER)
}

/// The name is typed by a person, so it is no part of the path.
fn path(home: &Path, app_name: &str) -> PathBuf {
    let name = hex::encode(sha2::Sha256::digest(app_name.as_bytes()));
    folder(home).join(format!("{name}.json"))
}

fn locked<T>(home: &Path, work: impl FnOnce() -> Result<T>) -> Result<T> {
    let folder = folder(home);
    crate::auth_state_files::ensure_regular_auth_parent(home, &folder)?;
    let file =
        crate::auth_state_files::open_regular_lock_file(&folder.join("sales.lock"), "pass sales")?;
    let _lock = crate::host_lock::FileLock::exclusive(file)?;
    work()
}

fn read(path: &Path) -> Result<Option<PassSale>> {
    use std::io::Read;
    let file = match std::fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
        Ok(meta) => {
            ensure!(meta.is_file(), "the record of a pass is no file");
            std::fs::File::open(path)?
        }
    };
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= MAX_BYTES,
        "the record of a pass is too long"
    );
    let sale: PassSale = serde_json::from_slice(&bytes)?;
    ensure!(
        sale.schema == SCHEMA,
        "the record of a pass is of another kind"
    );
    Ok(Some(sale))
}

fn write(home: &Path, sale: &PassSale) -> Result<()> {
    crate::auth_state_files::write_secret_json_atomic(&path(home, &sale.app_name), sale)
}

pub(crate) fn load(home: &Path, app_name: &str) -> Result<Option<PassSale>> {
    let sale = read(&path(home, app_name)).context("the record of this pass cannot be read")?;
    if let Some(sale) = &sale {
        ensure!(sale.app_name == app_name, "the record names another app");
    }
    Ok(sale)
}

/// Record a new attempt. The one that is there already wins and comes back.
pub(crate) fn create(home: &Path, sale: &PassSale) -> Result<Option<PassSale>> {
    locked(home, || match load(home, &sale.app_name)? {
        Some(first) => Ok(Some(first)),
        None => write(home, sale).map(|()| None),
    })
}

/// Go on with an attempt. False: another one stands there now, untouched.
pub(crate) fn update(home: &Path, sale: &PassSale) -> Result<bool> {
    locked(home, || {
        let same = load(home, &sale.app_name)?.is_some_and(|it| it.attempt_id == sale.attempt_id);
        if same {
            write(home, sale)?;
        }
        Ok(same)
    })
}

/// The app can name witnesses after the sale has fixed the item.
pub(crate) fn same_item(item: &AccessPolicy, access: &AccessPolicy) -> bool {
    item.chain == access.chain && item.contract == access.contract && item.item_id == access.item_id
}

/// The listing now holds the place. Keep the sale for buyers and future versions.
pub(crate) fn mark_published(home: &Path, name: &str, access: &AccessPolicy) -> Result<()> {
    let Some(mut sale) = load(home, name)? else {
        return Ok(());
    };
    if !sale.published
        && matches!(&sale.progress, Progress::OnSale { item, .. } if same_item(item, access))
    {
        sale.published = true;
        update(home, &sale)?;
    }
    Ok(())
}

/// End an attempt that can make no pass any more.
pub(crate) fn retire(home: &Path, sale: &PassSale) -> Result<()> {
    locked(home, || {
        let same = load(home, &sale.app_name)?.is_some_and(|it| it.attempt_id == sale.attempt_id);
        if same {
            std::fs::remove_file(path(home, &sale.app_name))?;
        }
        Ok(())
    })
}

/// Every sale of this Home, by app name, and how many records cannot be read.
pub(crate) fn all(home: &Path) -> Result<(Vec<PassSale>, usize)> {
    let entries = match std::fs::read_dir(folder(home)) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok((Vec::new(), 0)),
        entries => entries?,
    };
    let (mut sales, mut unread) = (Vec::new(), 0);
    for entry in entries {
        let path = entry?.path();
        if path.extension().is_none_or(|kind| kind != "json") {
            continue;
        }
        match read(&path) {
            Ok(Some(sale)) => sales.push(sale),
            Ok(None) => {}
            Err(error) => {
                tracing::warn!(path = %path.display(), %error, "the record of a pass is unreadable");
                unread += 1;
            }
        }
    }
    sales.sort_by(|one, two| one.app_name.cmp(&two.app_name));
    Ok((sales, unread))
}

/// `elastos capsule pass`: put the item of this app's pass into its project.
/// Says what the item is.
pub fn write_item_into_project(home: &Path, project: &Path) -> Result<String> {
    let file = project.join("capsule.json");
    let bytes = elastos_common::capsule_manifest_file::read(&file)
        .with_context(|| format!("{} cannot be read", file.display()))?;
    let mut manifest: serde_json::Value = serde_json::from_slice(&bytes).context("capsule.json")?;
    let name = manifest["name"]
        .as_str()
        .context("capsule.json has no name")?
        .to_string();
    let sale = load(home, &name)?.with_context(|| {
        format!(
            say!("server.this_home_sells_no_pass_for_an_app_named_name"),
            name = name
        )
    })?;
    let Progress::OnSale { item, .. } = &sale.progress else {
        anyhow::bail!(
            say!("server.the_pass_of_name_is_not_on_sale_yet_open_paid"),
            name = name
        );
    };
    let named = manifest.get("access").filter(|access| !access.is_null());
    if let Some(other) = named {
        ensure!(
            *other == serde_json::json!(item),
            "capsule.json already names another item, and people may hold its pass. Nothing was \
             changed. If nobody does, take access out of capsule.json and run this again."
        );
    }
    let said = format!("{} on {}, item {}", item.contract, item.chain, item.item_id);
    if named.is_none() {
        manifest["access"] = serde_json::json!(item);
        let text = serde_json::to_string_pretty(&manifest)? + "\n";
        let mut new = tempfile::NamedTempFile::new_in(project)?;
        std::io::Write::write_all(&mut new, text.as_bytes())?;
        let mode = std::fs::metadata(&file)?.permissions();
        std::fs::set_permissions(new.path(), mode)?;
        new.persist(&file)?;
    }
    Ok(said)
}

#[cfg(all(test, unix))]
pub(crate) mod tests {
    use super::*;
    use serde_json::json;

    pub(crate) fn sale(app_name: &str, attempt_id: &str) -> PassSale {
        let request = RuntimeCustodyPurchaseStageRecord {
            stage: "sale".into(),
            effect_id: "e".into(),
            approval_request_id: "a".into(),
            request_sha256: "s".into(),
            chain_namespace: "eip155:8453".into(),
            network: "base-mainnet".into(),
            to: "0x1".into(),
            value: "0x0".into(),
            data: "0x".into(),
        };
        let terms = Terms {
            price: "0x5".into(),
            pay_token: "0x0".into(),
            copies: 3,
            channel: "0x1".into(),
        };
        let new = NewSale {
            app_name: app_name.into(),
            publisher_did: "did:key:p".into(),
            principal_id: "person:a".into(),
            account_id: "account".into(),
            address: "0x2".into(),
            attempt_id: attempt_id.into(),
            content_access_id: "0x3".into(),
            terms,
        };
        new.asking(request)
    }

    fn item(id: &str) -> AccessPolicy {
        AccessPolicy {
            chain: "base-mainnet".into(),
            contract: format!("0x{}", "ab".repeat(20)),
            item_id: id.into(),
            witnesses: Vec::new(),
        }
    }

    #[test]
    fn of_two_attempts_the_first_recorded_one_is_the_sale() {
        let dir = tempfile::tempdir().unwrap();
        let home = &dir.path().canonicalize().unwrap();
        assert_eq!(load(home, "notes").unwrap(), None);
        let (first, second) = (sale("notes", "1"), sale("notes", "2"));
        assert_eq!(create(home, &first).unwrap(), None);
        assert_eq!(create(home, &second).unwrap(), Some(first.clone()));
        // What the second one still does changes nothing of the first.
        assert!(!update(home, &second).unwrap());
        retire(home, &second).unwrap();
        assert_eq!(load(home, "notes").unwrap(), Some(first.clone()));
        retire(home, &first).unwrap();
        assert_eq!(load(home, "notes").unwrap(), None);
        // A name is no path.
        assert_eq!(create(home, &sale("../notes", "3")).unwrap(), None);
        assert!(!dir.path().join("notes.json").exists());
    }

    /// A record that cannot be read may be a pass that people hold already.
    #[test]
    fn a_damaged_record_is_not_a_free_name() {
        let dir = tempfile::tempdir().unwrap();
        let home = &dir.path().canonicalize().unwrap();
        create(home, &sale("notes", "1")).unwrap();
        create(home, &sale("other", "1")).unwrap();
        std::fs::write(path(home, "notes"), "{").unwrap();
        assert!(load(home, "notes").is_err());
        assert!(create(home, &sale("notes", "2")).is_err());
        assert_eq!(std::fs::read(path(home, "notes")).unwrap(), b"{");
        let (sales, unread) = all(home).unwrap();
        assert_eq!((sales.len(), unread), (1, 1));
    }

    /// The owner goes back from a newer Home, which had written more.
    #[test]
    fn a_record_with_more_in_it_is_still_the_sale() {
        let dir = tempfile::tempdir().unwrap();
        let home = &dir.path().canonicalize().unwrap();
        let mut sold = sale("notes", "1");
        sold.progress = Progress::OnSale {
            transaction: "0xt".into(),
            item: item("7"),
        };
        create(home, &sold).unwrap();
        let mut newer = json!(sold);
        newer["later"] = json!(1);
        newer["terms"]["later"] = json!({"a": 1});
        newer["progress"]["on_sale"]["later"] = json!("x");
        std::fs::write(path(home, "notes"), newer.to_string()).unwrap();
        assert_eq!(load(home, "notes").unwrap(), Some(sold.clone()));
        assert_eq!(all(home).unwrap(), (vec![sold], 0));
    }

    #[test]
    fn the_item_goes_into_the_project_once_the_pass_is_on_sale() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let (home, work) = (root.join("home"), root.join("work"));
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&work).unwrap();
        crate::init::init_paid_capsule_in(&work, "notes").unwrap();
        let project = work.join("notes");
        let file = project.join("capsule.json");
        let before = std::fs::read(&file).unwrap();
        let refused = |why: &str| {
            let said = write_item_into_project(&home, &project)
                .unwrap_err()
                .to_string();
            assert!(said.contains(why), "{said}");
            for word in ["Internet", "network", "Carrier", "DID"] {
                assert!(!said.contains(word), "{word}: {said}");
            }
        };
        refused("Paid apps");
        let mut sold = sale("notes", "1");
        create(&home, &sold).unwrap();
        refused("not on sale yet");
        assert_eq!(std::fs::read(&file).unwrap(), before);

        let on_sale = |id: &str| Progress::OnSale {
            transaction: "0xt".into(),
            item: item(id),
        };
        sold.progress = on_sale("7");
        assert!(update(&home, &sold).unwrap());
        write_item_into_project(&home, &project).unwrap();
        let written: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(written["access"], json!(item("7")));
        let manifest: elastos_common::CapsuleManifest = serde_json::from_value(written).unwrap();
        assert_eq!(manifest.validate(), Ok(()));
        // Again is no change, and another item is refused.
        let after = std::fs::read(&file).unwrap();
        write_item_into_project(&home, &project).unwrap();
        sold.progress = on_sale("8");
        assert!(update(&home, &sold).unwrap());
        refused("already names another item");
        assert_eq!(std::fs::read(&file).unwrap(), after);
    }
}
