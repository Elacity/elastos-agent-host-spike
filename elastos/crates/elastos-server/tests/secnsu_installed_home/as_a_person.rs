//! The same installed Home, started with `elastos home --browser` as a person
//! does. Only this start has a key keeper: Home runs the code of the pages and
//! has no key, so what works in `elastos gateway` can still fail here.

use super::*;
use aes_gcm::{
    aead::{Aead, KeyInit, Payload},
    Aes256Gcm, Nonce,
};
use elastos_common::test_process::TestCommand as _;

/// A person's Home always listens here.
const PORT: u16 = 8090;
const PASSWORD: &str = "a password for the Kit";
const TERMS: Duration = Duration::from_secs(120);

/// One Home at a time has the port on a computer that several people test on. The
/// installed journeys lock the same file (`alone` in scripts/v3-acceptance/run.py).
fn alone() -> Result<fs::File> {
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    let home = std::env::var_os("HOME").context("a home folder")?;
    let folder = Path::new(&home).join(".cache/elastos-v3-acceptance");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&folder)?;
    let lock = fs::OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .open(folder.join("port-8090.lock"))?;
    lock.lock()?;
    let free = || {
        ["127.0.0.1", "::1"].iter().all(|ip| {
            let ip: std::net::IpAddr = ip.parse().unwrap();
            !matches!(
                std::net::TcpListener::bind((ip, PORT)),
                Err(error) if error.kind() == std::io::ErrorKind::AddrInUse
            )
        })
    };
    until("port 8090 of this computer is not free", TERMS, free)?;
    Ok(lock)
}

fn until(what: &str, terms: Duration, mut done: impl FnMut() -> bool) -> Result<()> {
    let start = Instant::now();
    while !done() {
        ensure!(start.elapsed() < terms, "{what}");
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(())
}

/// (process, parent, command) of everything that runs here.
fn processes() -> Vec<(i32, i32, String)> {
    let listed = Command::new("ps")
        .args(["-axww", "-o", "pid=,ppid=,command="])
        .test_output()
        .unwrap();
    String::from_utf8_lossy(&listed.stdout)
        .lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            let (pid, parent) = (words.next()?.parse().ok()?, words.next()?.parse().ok()?);
            Some((pid, parent, words.collect::<Vec<_>>().join(" ")))
        })
        .collect()
}

fn child_of(parent: i32, name: &str) -> Option<i32> {
    processes()
        .into_iter()
        .find(|(_, of, command)| *of == parent && command.contains(name))
        .map(|(pid, ..)| pid)
}

fn descendants(of: i32) -> Vec<(i32, i32, String)> {
    let all = processes();
    let mut found: Vec<(i32, i32, String)> = Vec::new();
    let mut parents = vec![of];
    while let Some(parent) = parents.pop() {
        for row in all.iter().filter(|row| row.1 == parent) {
            parents.push(row.0);
            found.push(row.clone());
        }
    }
    found
}

/// What a person's start runs: the update controller, and under it Home.
struct PersonsHome {
    child: Child,
    dir: PathBuf,
    log: Arc<Mutex<String>>,
    _alone: fs::File,
}

impl PersonsHome {
    fn start(home: &Path, dir: &Path) -> Result<Self> {
        let alone = alone()?;
        let mut child = Command::new(dir.join("bin/elastos"))
            .args(["home", "--browser", "--no-open"])
            .env("HOME", home)
            .env("XDG_DATA_HOME", home)
            .env("ELASTOS_CARRIER_NETWORK", "direct")
            .env("ELASTOS_CARRIER_MDNS", "0")
            .env("NO_PROXY", "*")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .spawn()?;
        let log = Arc::new(Mutex::new(String::new()));
        pump(child.stdout.take().unwrap(), log.clone());
        pump(child.stderr.take().unwrap(), log.clone());
        let mut started = Self {
            child,
            dir: dir.to_owned(),
            log,
            _alone: alone,
        };
        let start = Instant::now();
        while !started
            .log
            .lock()
            .unwrap()
            .contains("Home: http://localhost:8090/home/")
        {
            ensure!(
                started.child.try_wait()?.is_none() && start.elapsed() < 2 * TERMS,
                "Home did not start\n{}",
                started.log()
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        ensure!(
            started.keeper().is_some(),
            "this Home has no key keeper, so this test proves nothing"
        );
        Ok(started)
    }

    fn log(&self) -> String {
        let mut text = self.log.lock().unwrap().clone();
        for file in ["update-controller/runtime.log", "logs/runtime.log"] {
            if let Ok(written) = fs::read_to_string(self.dir.join(file)) {
                text.push_str(&format!("\n== {file}\n{written}"));
            }
        }
        text
    }

    fn page(&self) -> Result<Page> {
        Page::at(format!("http://localhost:{PORT}"))
    }

    fn home(&self) -> Option<i32> {
        child_of(self.child.id() as i32, " home --browser")
    }

    fn keeper(&self) -> Option<i32> {
        child_of(self.home()?, "__key-keeper")
    }

    /// Home starts each helper from a private copy, which has the same size.
    fn wallet(&self) -> Option<i32> {
        let size = |path: &Path| fs::metadata(path).ok().map(|file| file.len());
        let installed = size(&self.dir.join("bin/wallet-provider"));
        descendants(self.keeper()?)
            .into_iter()
            .find(|(.., command)| size(command.as_ref()) == installed)
            .map(|(pid, ..)| pid)
    }

    fn end_in_order(&mut self) -> Result<std::process::ExitStatus> {
        // SAFETY: our own running child.
        unsafe { libc::kill(self.child.id() as i32, libc::SIGTERM) };
        let start = Instant::now();
        loop {
            if let Some(status) = self.child.try_wait()? {
                return Ok(status);
            }
            ensure!(start.elapsed() < TERMS, "Home did not stop\n{}", self.log());
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn stop(mut self) -> Result<()> {
        let status = self.end_in_order()?;
        ensure!(
            status.success(),
            "Home stopped with {status}\n{}",
            self.log()
        );
        Ok(())
    }
}

impl Drop for PersonsHome {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(Some(_))) {
            return;
        }
        let family = descendants(self.child.id() as i32);
        let _ = self.end_in_order();
        let left = processes();
        for (pid, _, command) in family {
            if left.iter().any(|row| row.0 == pid && row.2 == command) {
                // SAFETY: a process that this test's Home started, still the same.
                unsafe { libc::kill(pid, libc::SIGKILL) };
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Start Home as a person does, run one visit, and stop it in order.
async fn visit_as_a_person<T>(
    home: &Path,
    dir: &Path,
    steps: impl AsyncFnOnce(&PersonsHome, Page) -> Result<T>,
) -> Result<T> {
    let started = PersonsHome::start(home, dir)?;
    match steps(&started, started.page()?).await {
        Ok(value) => {
            started.stop()?;
            Ok(value)
        }
        Err(error) => bail!("{error:#}\n{}", started.log()),
    }
}

/// The fresh passkey that Home asks for before it does this.
async fn step_up(page: &Page, owner: &Owner, operation: &str, request: Value) -> Result<String> {
    let (status, begin) = page
        .post(
            "/api/auth/passkey-step-up/begin",
            &owner.home,
            json!({
                "schema": "elastos.auth.passkey-step-up.begin.request/v1",
                "app_token": owner.home, "operation": operation, "request": request
            }),
        )
        .await?;
    ensure!(status == 200, "{operation} begin {status} {begin}");
    let (status, done) = page
        .post(
            "/api/auth/passkey-step-up/complete",
            &owner.home,
            json!({
                "schema": "elastos.auth.passkey-step-up.complete.request/v1",
                "ceremony_id": begin["ceremony_id"],
                "response": page.passkey_answer(&begin)?
            }),
        )
        .await?;
    ensure!(status == 200, "{operation} complete {status} {done}");
    Ok(done["step_up_token"]
        .as_str()
        .context("no approval")?
        .into())
}

/// "Save the kit" on Home's own page, and then "I have the file".
async fn save_kit(page: &Page, owner: &Owner, root: &str) -> Result<Value> {
    // A Kit from the same second as a Wallet key does not count for that key, and
    // no person is that fast.
    tokio::time::sleep(Duration::from_millis(1100)).await;
    let mut asked = json!({
        "principal_id": owner.person, "localhost_root": root, "label": "Owner",
        "download_password": PASSWORD
    });
    let operation = "auth.full-recovery-bundle.export";
    let approval = step_up(page, owner, operation, asked.clone()).await?;
    asked["schema"] = json!("elastos.full-recovery-bundle.export.request/v1");
    asked["step_up_token"] = json!(approval);
    let (status, package) = page
        .post("/api/auth/recovery/full-export", &owner.home, asked)
        .await?;
    ensure!(status == 200, "saving the Kit {status} {package}");
    let (status, saved) = page
        .post(
            "/api/auth/recovery/kit-saved",
            &owner.home,
            json!({
                "schema": "elastos.full-recovery-bundle.saved.request/v1",
                "bundle_id": package["bundle_id"]
            }),
        )
        .await?;
    ensure!(
        status == 200 && saved["saved"] == true,
        "I have the file of the Kit: {status} {saved}"
    );
    Ok(package)
}

/// The owner brings a Kit to this Home. What is in `with` says which.
async fn bring_kit(page: &Page, owner: &Owner, root: &str, with: Value) -> Result<(u16, Value)> {
    let mut asked = json!({
        "schema": "elastos.full-recovery-bundle.import.request/v1",
        "principal_id": owner.person, "localhost_root": root
    });
    for (name, value) in with.as_object().context("fields")? {
        asked[name] = value.clone();
    }
    let digest = hex::encode(Sha256::digest(serde_json::to_vec(&asked)?));
    let approval = step_up(
        page,
        owner,
        "auth.full-recovery-bundle.import",
        json!({
            "schema": "elastos.full-recovery-bundle.import.step-up-intent/v1",
            "request_sha256": format!("sha256:{digest}")
        }),
    )
    .await?;
    let response = page
        .client
        .post(format!("{}/api/auth/recovery/full-import", page.origin))
        .header("origin", &page.origin)
        .header("referer", format!("{}/home/", page.origin))
        .header("sec-fetch-site", "same-origin")
        .header("x-elastos-home-token", &owner.home)
        .header("x-elastos-step-up-token", approval)
        .json(&asked)
        .send()
        .await?;
    let status = response.status().as_u16();
    let text = response.text().await?;
    let body = serde_json::from_str(&text).unwrap_or(Value::String(text));
    println!("full-import {status}");
    Ok((status, body))
}

// -- a Kit as another program reads it, from its documented format -------------

fn unbase(value: &Value) -> Result<Vec<u8>> {
    Ok(URL_SAFE_NO_PAD.decode(value.as_str().context("text")?)?)
}

fn package_lock(package: &Value, salt: &[u8]) -> Result<(Aes256Gcm, String)> {
    let text = |name: &str| package[name].as_str().unwrap_or_default();
    let (person, root, id) = (
        text("principal_id"),
        text("localhost_root"),
        text("bundle_id"),
    );
    let mut key = [0u8; 32];
    let params = argon2::Params::new(19456, 2, 1, Some(32)).map_err(anyhow::Error::msg)?;
    argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params)
        .hash_password_into(
            format!("{person}:{root}:{id}:{PASSWORD}").as_bytes(),
            salt,
            &mut key,
        )
        .map_err(anyhow::Error::msg)?;
    let bound = format!("elastos.full-recovery-bundle.package.v1\n{person}\n{root}\n{id}");
    Ok((Aes256Gcm::new_from_slice(&key)?, bound))
}

fn open_kit(package: &Value) -> Result<Value> {
    let protection = &package["protection"];
    let (cipher, bound) = package_lock(package, &unbase(&protection["salt"])?)?;
    let nonce = unbase(&protection["nonce"])?;
    let opened = cipher
        .decrypt(
            Nonce::from_slice(&nonce),
            Payload {
                msg: &unbase(&protection["encrypted_full_recovery_bundle"])?,
                aad: bound.as_bytes(),
            },
        )
        .map_err(|_| anyhow::anyhow!("the saved Kit does not open with its password"))?;
    Ok(serde_json::from_slice(&opened)?)
}

/// The key of the person's files, as the Kit's phrase opens it.
fn key_of_files(kit: &Value) -> Result<[u8; 32]> {
    let kit = &kit["data_kit"];
    let text = |name: &str| kit[name].as_str().unwrap_or_default();
    let salt = unbase(&kit["salt"])?;
    let mut wrapping = [0u8; 32];
    let info = format!(
        "elastos:root-recovery:v1:{}:{}",
        text("principal_id"),
        text("localhost_root")
    );
    hkdf::Hkdf::<Sha256>::new(Some(&salt), text("recovery_phrase").as_bytes())
        .expand(info.as_bytes(), &mut wrapping)
        .map_err(|_| anyhow::anyhow!("hkdf"))?;
    let nonce = unbase(&kit["nonce"])?;
    let key = Aes256Gcm::new_from_slice(&wrapping)?
        .decrypt(
            Nonce::from_slice(&nonce),
            unbase(&kit["wrapped_data_key"])?.as_slice(),
        )
        .map_err(|_| anyhow::anyhow!("the phrase of the Kit opens nothing"))?;
    key.try_into()
        .map_err(|_| anyhow::anyhow!("another kind of key"))
}

/// A key of something this person published, wrapped for their Kit, as Creator
/// leaves one behind.
fn published_key(kit: &Value) -> Result<Value> {
    use elastos_protected_content_contracts::{CanonicalContract as _, Digest32};
    use elastos_protected_content_custody as custody;
    let text = |name: &str| kit[name].as_str().unwrap_or_default();
    let public = custody::derive_creator_recovery_public_key(
        &key_of_files(kit)?,
        text("principal_id"),
        text("localhost_root"),
    )
    .map_err(|_| anyhow::anyhow!("no public key"))?;
    let refused = |_| anyhow::anyhow!("nothing was sealed");
    let (mut sealer, prefix) = custody::PayloadSealerV1::open("text/plain", 1).map_err(refused)?;
    sealer.seal_chunk(0, b"x").map_err(refused)?;
    let sealed = sealer.finish_unprovisioned().map_err(refused)?;
    let commitment = Digest32::new(prefix[prefix.len() - 32..].try_into()?);
    let wrap =
        custody::wrap_creator_backup_cek_with_os_rng(sealed.content_key(), commitment, &public)
            .map_err(|_| anyhow::anyhow!("not wrapped"))?;
    Ok(json!({
        "mint_id": hex::encode([0x5a; 32]),
        "canonical_creator_recovery_wrap": URL_SAFE_NO_PAD.encode(
            wrap.canonical_bytes().map_err(|_| anyhow::anyhow!("no bytes"))?
        )
    }))
}

// -- the tests ------------------------------------------------------------------

/// A person saves their Kit, says that they have it, brings it back to the same
/// Home, and brings it to a new one. Everything that the Kit holds is there again.
#[tokio::test(flavor = "multi_thread")]
async fn a_kit_is_saved_confirmed_and_brought_to_another_home() -> Result<()> {
    let (_first, home, dir) = installed_home()?;
    let (package, account) = visit_as_a_person(&home, &dir, async |_, page| {
        let owner = page.register_owner().await?;
        change(&page, &owner, "wrap-keys").await?;
        change(&page, &owner, "unlock").await?;
        People::open(&page, &owner)
            .await?
            .save_name("Home owner")
            .await?;
        let (status, body) = managed_wallet(&page, &owner).await?;
        ensure!(status == 200, "wallet {status} {body}");
        let account = address(&body)?;
        let note = library(&page, &owner).await?;
        write_note(&page, &note).await?;
        let root = root_of(&note)?;
        let package = save_kit(&page, &owner, &root).await?;
        // The same Kit again changes nothing and says so.
        let (status, body) = bring_kit(
            &page,
            &owner,
            &root,
            json!({"package": package, "password": PASSWORD}),
        )
        .await?;
        ensure!(
            status == 200 && body["wallet_restore"]["status"] == "complete",
            "the Kit on its own Home {status} {body}"
        );
        ensure!(read_note(&page, &note).await?.as_deref() == Some(SECRET));
        Ok((package, account))
    })
    .await?;
    let kit = open_kit(&package)?;
    let coins = wallet_keys(&kit)?;
    ensure!(
        !coins.is_empty()
            && coins
                .iter()
                .all(|key| hex::decode(key).is_ok_and(|key| key.len() == 32)),
        "the Kit has no Wallet key"
    );
    // The phrase opens the key of the files without Home.
    key_of_files(&kit)?;

    let (_second, home, dir) = installed_home()?;
    visit_as_a_person(&home, &dir, async |_, mut page| {
        // The passkey of the first Home is lost with it.
        page.passkey = 8;
        let owner = page.register_owner().await?;
        change(&page, &owner, "wrap-keys").await?;
        change(&page, &owner, "unlock").await?;
        let new = root_of(&library(&page, &owner).await?)?;
        // The new account keeps a Kit of its own before another one takes its place.
        save_kit(&page, &owner, &new).await?;
        let root = kit["localhost_root"].as_str().context("root")?.to_owned();
        // A Kit of a later version is no wrong password and no fault of this Home.
        let later = |changed: &dyn Fn(&mut Value)| {
            let mut package = package.clone();
            changed(&mut package);
            json!({
                "package": package, "password": PASSWORD, "reassign_to_current_principal": true
            })
        };
        let next = "elastos.full-recovery-bundle.package/v2";
        for (what, with) in [
            (
                "the file",
                later(&|package| package["schema"] = json!(next)),
            ),
            (
                "a file that names nobody",
                later(&|package| {
                    package["schema"] = json!(next);
                    package.as_object_mut().unwrap().remove("principal_id");
                }),
            ),
            (
                "its lock",
                later(&|package| package["protection"]["kdf"] = json!("argon2id-later")),
            ),
        ] {
            let (status, body) = bring_kit(&page, &owner, &new, with).await?;
            ensure!(
                status == 422 && body.to_string().contains("later version"),
                "{what} is of a later version: {status} {body}"
            );
        }
        // The person published something on the first Home.
        let mut kit = kit.clone();
        let published = published_key(&kit)?;
        kit["creator_recovery_wraps"] = json!([published]);
        let (status, body) = bring_kit(
            &page,
            &owner,
            &new,
            json!({"bundle": kit, "reassign_to_current_principal": true}),
        )
        .await?;
        ensure!(
            status == 200
                && body["wallet_restore"]["status"] == "complete"
                && body["people_identity_restore"]["status"] == "restored",
            "the Kit on a new Home {status} {body}"
        );
        let owner = Owner {
            home: body["home_token"].as_str().context("home")?.into(),
            system: body["system_token"].as_str().context("system")?.into(),
            person: body["principal_id"].as_str().context("person")?.into(),
        };
        let (status, body) = managed_wallet(&page, &owner).await?;
        ensure!(
            status == 200 && address(&body)? == account,
            "another account {status} {body}"
        );
        assert_signs(&page, &owner, &account, "brought to a new Home").await?;
        let again = open_kit(&save_kit(&page, &owner, &root).await?)?;
        ensure!(
            again["creator_recovery_wraps"] == json!([published]),
            "the next Kit has not what the person published"
        );
        ensure!(
            wallet_keys(&again)? == coins,
            "the next Kit has other Wallet keys"
        );
        Ok(())
    })
    .await
}

fn wallet_keys(kit: &Value) -> Result<std::collections::BTreeSet<String>> {
    let keys = kit["wallet_recovery_keys"].as_array().context("no list")?;
    keys.iter()
        .map(|key| {
            Ok(key["private_key_hex"]
                .as_str()
                .context("no key")?
                .to_owned())
        })
        .collect()
}

fn root_of(note: &Notes) -> Result<String> {
    Ok(note
        .uri
        .split_once("/Documents/")
        .context("a note in Documents")?
        .0
        .to_owned())
}

/// The older version left its keys in readable files, and the owner has set no
/// passphrase.
fn leave_old_keys(dir: &Path) -> Result<()> {
    for path in [ARCHIVE_KEY, WALLET_KEY] {
        let mut folder = fs::DirBuilder::new();
        std::os::unix::fs::DirBuilderExt::mode(&mut folder, 0o700);
        folder
            .recursive(true)
            .create(dir.join(path).parent().context("key folder")?)?;
        write_plain(dir, path, &rand::random::<[u8; 32]>())?;
    }
    Ok(())
}

/// The power went while Home protected the files of an owner without a
/// passphrase. The next start finishes that and opens.
#[tokio::test(flavor = "multi_thread")]
async fn a_home_starts_after_its_protection_was_stopped() -> Result<()> {
    let (_folder, home, dir) = installed_home()?;
    leave_old_keys(&dir)?;
    let note = visit_as_a_person(&home, &dir, async |_, page| {
        let owner = page.register_owner().await?;
        People::open(&page, &owner)
            .await?
            .save_name("Home owner")
            .await?;
        let note = library(&page, &owner).await?;
        write_note(&page, &note).await?;
        ensure!(read_note(&page, &note).await?.as_deref() == Some(SECRET));
        Ok(note.uri)
    })
    .await?;
    let place = elastos_common::localhost::rooted_localhost_fs_path(&dir, &note).unwrap();
    ensure!(
        !fs::read_to_string(&place)?.contains(SECRET),
        "not protected"
    );
    let left = place.with_file_name("left.txt");
    fs::write(&left, SECRET)?;
    fs::set_permissions(&left, fs::Permissions::from_mode(0o600))?;
    let mark = dir.join("ElastOS/System/Auth/principal-root-protection-started");
    fs::write(&mark, b"")?;
    fs::set_permissions(&mark, fs::Permissions::from_mode(0o600))?;

    visit_as_a_person(&home, &dir, async |_, page| {
        let owner = page.sign_in().await?;
        let mut note = library(&page, &owner).await?;
        ensure!(read_note(&page, &note).await?.as_deref() == Some(SECRET));
        note.uri = note.uri.replace("private.txt", "left.txt");
        ensure!(read_note(&page, &note).await?.as_deref() == Some(SECRET));
        Ok(())
    })
    .await?;
    ensure!(!mark.exists(), "the note of the stopped run stays");
    ensure!(
        !fs::read_to_string(&left)?.contains(SECRET),
        "the last file stays readable"
    );
    Ok(())
}

async fn wallet_again(page: &Page, owner: &Owner, account: &str, when: &str) -> Result<()> {
    let start = Instant::now();
    loop {
        let (status, body) = managed_wallet(page, owner).await?;
        if status == 200 {
            ensure!(address(&body)? == account, "{when}: another account {body}");
            return assert_signs(page, owner, account, when).await;
        }
        ensure!(
            start.elapsed() < Duration::from_secs(30),
            "{when}: Wallet stays away {status} {body}"
        );
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

/// The owner types the passphrase. After a few tries Home lets everybody wait.
async fn unlock(page: &Page, owner: &Owner) -> Result<()> {
    let start = Instant::now();
    loop {
        let phrase = json!({"passphrase": PHRASE});
        let (status, body) = page
            .post("/api/auth/home/unlock", &owner.home, phrase)
            .await?;
        if status == 200 {
            return Ok(());
        }
        ensure!(
            status == 429 && start.elapsed() < TERMS,
            "unlock {status} {body}"
        );
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

/// The key keeper ends while Home runs, or only Wallet does. The next one takes its
/// place, and the owner has their Wallet again without a restart of Home.
#[tokio::test(flavor = "multi_thread")]
async fn wallet_comes_back_after_the_key_keeper_ended() -> Result<()> {
    let kill = |pid: Option<i32>| -> Result<i32> {
        let pid = pid.context("it does not run")?;
        // SAFETY: a helper of this test's own Home, found a moment ago.
        ensure!(unsafe { libc::kill(pid, libc::SIGKILL) } == 0);
        Ok(pid)
    };
    for passphrase in [true, false] {
        let (_folder, home, dir) = installed_home()?;
        if !passphrase {
            leave_old_keys(&dir)?;
        }
        visit_as_a_person(&home, &dir, async |runs, page| {
            let owner = page.register_owner().await?;
            if passphrase {
                change(&page, &owner, "wrap-keys").await?;
                change(&page, &owner, "unlock").await?;
            }
            People::open(&page, &owner)
                .await?
                .save_name("Home owner")
                .await?;
            let (status, body) = managed_wallet(&page, &owner).await?;
            ensure!(status == 200, "wallet {status} {body}");
            let account = address(&body)?;
            let note = library(&page, &owner).await?;
            write_note(&page, &note).await?;
            assert_signs(&page, &owner, &account, "before").await?;

            for round in ["once", "twice"] {
                let first = kill(runs.keeper())?;
                until("the key keeper has no successor", TERMS, || {
                    runs.keeper().is_some_and(|now| now != first)
                })?;
                if passphrase {
                    let start = Instant::now();
                    loop {
                        let state = page.lock_status().await?;
                        if state["locked"] == true && state["lock_unfinished"].is_null() {
                            break;
                        }
                        ensure!(start.elapsed() < TERMS, "Home is not locked: {state}");
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                    unlock(&page, &owner).await?;
                }
                let when = format!("the keeper ended {round}, passphrase: {passphrase}");
                wallet_again(&page, &owner, &account, &when).await?;
                ensure!(read_note(&page, &note).await?.as_deref() == Some(SECRET));
            }

            let first = kill(runs.wallet())?;
            let when = format!("Wallet ended, passphrase: {passphrase}");
            wallet_again(&page, &owner, &account, &when).await?;
            ensure!(runs.wallet().is_some_and(|now| now != first));
            if passphrase {
                // It is the owner's lock that decides, also for the new one.
                kill(runs.wallet())?;
                change(&page, &owner, "lock").await?;
                let (status, body) = managed_wallet(&page, &owner).await?;
                ensure!(status == 423, "a locked Home opened Wallet {status} {body}");
                unlock(&page, &owner).await?;
                wallet_again(&page, &owner, &account, "after the lock").await?;
            }
            Ok(())
        })
        .await?;
    }
    Ok(())
}

/// What an older version left readable beside the files: a key for online AI and the
/// keys that sign a person's apps and links.
const LEFT_READABLE: [&str; 3] = [
    "providers/model-provider/secrets/model_hosted-0123456789abcdef0123456789abcdef",
    "publisher/signing.key",
    "shares/signing.key",
];

/// `elastos keys publisher`, as a maker types it, with nobody to ask for a passphrase.
fn maker_asks(home: &Path, dir: &Path) -> Result<(bool, String)> {
    let asked = Command::new(dir.join("bin/elastos"))
        .args(["keys", "publisher"])
        .env("HOME", home)
        .env("XDG_DATA_HOME", home)
        .env("NO_PROXY", "*")
        .stdin(Stdio::null())
        .test_output()?;
    let said = [asked.stdout, asked.stderr].map(|text| String::from_utf8_lossy(&text).into_owned());
    Ok((asked.status.success(), said.concat()))
}

/// Home is as `locked` says. After a keeper that ended it takes a moment.
async fn until_locked_is(page: &Page, locked: bool, when: &str) -> Result<Value> {
    let start = Instant::now();
    loop {
        let state = page.lock_status().await?;
        if state["locked"] == locked && state["lock_unfinished"].is_null() {
            return Ok(state);
        }
        ensure!(start.elapsed() < TERMS, "{when}: {state}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// A server of an older version: the lock covers what it had left readable, and its
/// owner lets it open by itself. So it does after each start, and after its key keeper
/// ended. Lock Screen locks it all the same, and turned off it waits again.
#[tokio::test(flavor = "multi_thread")]
async fn a_server_opens_by_itself_and_its_lock_covers_every_key() -> Result<()> {
    let (_folder, home, dir) = installed_home()?;
    leave_old_keys(&dir)?;
    let maker = ed25519_dalek::SigningKey::from_bytes(&[0x3c; 32]);
    let maker_did = elastos_server::crypto::encode_signing_key_did(&maker);
    let secrets = ["sk-or-v1-the-key-of-a-person".to_owned()]
        .into_iter()
        .chain([[0x3c; 32], [0x4d; 32]].map(hex::encode))
        .collect::<Vec<_>>();
    for (path, secret) in LEFT_READABLE.iter().zip(&secrets) {
        let file = dir.join(path);
        let mut folder = fs::DirBuilder::new();
        std::os::unix::fs::DirBuilderExt::mode(&mut folder, 0o700);
        folder.recursive(true).create(file.parent().unwrap())?;
        fs::write(&file, secret)?;
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600))?;
    }
    let readable = || -> Result<Vec<&str>> {
        let mut found = Vec::new();
        for (path, secret) in LEFT_READABLE.iter().zip(&secrets) {
            if String::from_utf8_lossy(&fs::read(dir.join(path))?).contains(secret) {
                found.push(*path);
            }
        }
        Ok(found)
    };

    let (note, account) = visit_as_a_person(&home, &dir, async |_, page| {
        let owner = page.register_owner().await?;
        People::open(&page, &owner)
            .await?
            .save_name("Home owner")
            .await?;
        let account = address(&body_of_wallet(&page, &owner).await?)?;
        let note = library(&page, &owner).await?;
        write_note(&page, &note).await?;
        // Home takes no passphrase from somebody who has no Kit.
        save_kit(&page, &owner, &root_of(&note)?).await?;
        ensure!(readable()?.len() == 3, "without a passphrase nothing moves");
        let yes = json!({"passphrase": PHRASE, "recovery_kit_saved": true});
        let set = "/api/auth/home/wrap-keys";
        let (status, body) = page.post(set, &owner.home, yes).await?;
        ensure!(status == 200, "setting the passphrase {status} {body}");
        change(&page, &owner, "unlock").await?;
        ensure!(readable()?.is_empty(), "still readable: {:?}", readable()?);
        let state = page.lock_status().await?;
        ensure!(state["not_covered"].is_null(), "a gap {state}");
        // A command gets the maker's key from the open Home.
        let (done, said) = maker_asks(&home, &dir)?;
        ensure!(done && said.contains(&maker_did), "an open Home: {said}");

        let on = "/api/auth/home/open-by-itself";
        let yes = step_up(&page, &owner, "home.opens-by-itself.on", json!({})).await?;
        let wrong = json!({"passphrase": "another passphrase", "step_up_token": yes});
        let (status, body) = page.post(on, &owner.home, wrong).await?;
        ensure!(status == 401, "a wrong passphrase {status} {body}");
        // The same yes counts for the right one.
        let right = json!({"passphrase": PHRASE, "step_up_token": yes});
        let (status, body) = page.post(on, &owner.home, right).await?;
        ensure!(
            status == 200 && body["opens_by_itself"] == true,
            "turning it on {status} {body}"
        );
        Ok((note.uri, account))
    })
    .await?;

    visit_as_a_person(&home, &dir, async |runs, page| {
        until_locked_is(&page, false, "after a restart").await?;
        let owner = page.sign_in().await?;
        let notes = library(&page, &owner).await?;
        ensure!(notes.uri == note);
        ensure!(read_note(&page, &notes).await?.as_deref() == Some(SECRET));
        wallet_again(&page, &owner, &account, "after a restart").await?;

        // The program with the keys ends, and nobody is there to type anything.
        let first = runs.keeper().context("no keeper")?;
        // SAFETY: the keeper of this test's own Home, found a moment ago.
        ensure!(unsafe { libc::kill(first, libc::SIGKILL) } == 0);
        until("the key keeper has no successor", TERMS, || {
            runs.keeper().is_some_and(|now| now != first)
        })?;
        let start = Instant::now();
        while read_note(&page, &notes).await.ok().flatten().as_deref() != Some(SECRET) {
            ensure!(start.elapsed() < TERMS, "Home did not open again");
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        wallet_again(&page, &owner, &account, "after its keeper ended").await?;

        // An owner at Lock Screen locks it, and then no key is there for anybody.
        let (status, body) = page
            .post(
                "/api/auth/sessions/sign-out",
                &owner.home,
                json!({"lock": true}),
            )
            .await?;
        ensure!(status == 200, "Lock Screen {status} {body}");
        until_locked_is(&page, true, "Lock Screen").await?;
        let (done, said) = maker_asks(&home, &dir)?;
        ensure!(!done && !said.contains(&maker_did), "a locked Home: {said}");
        ensure!(readable()?.is_empty(), "the command left {:?}", readable()?);

        // The same while Wallet does not answer, and the program with the keys ends in
        // the middle of it. The owner has locked it, so nothing opens it again.
        let owner = page.sign_in().await?;
        unlock(&page, &owner).await?;
        wallet_again(&page, &owner, &account, "after Lock Screen").await?;
        let first = runs.keeper().context("no keeper")?;
        let wallet = runs.wallet().context("no Wallet")?;
        let send = |pid, signal| -> Result<()> {
            // SAFETY: the helpers of this test's own Home, found a moment ago.
            ensure!(unsafe { libc::kill(pid, signal) } == 0, "it does not run");
            Ok(())
        };
        send(wallet, libc::SIGSTOP)?;
        let ends = async {
            tokio::time::sleep(Duration::from_millis(500)).await;
            let killed = send(first, libc::SIGKILL);
            // Wallet goes on, whatever became of the keeper.
            send(wallet, libc::SIGCONT)?;
            killed
        };
        let lock = page.post(
            "/api/auth/sessions/sign-out",
            &owner.home,
            json!({"lock": true}),
        );
        let (answer, ended) = tokio::join!(lock, ends);
        ended?;
        let (status, body) = answer?;
        ensure!(status == 200, "Lock Screen {status} {body}");
        until("the key keeper has no successor", TERMS, || {
            runs.keeper().is_some_and(|now| now != first)
        })?;
        until_locked_is(&page, true, "Lock Screen while the keeper ends").await?;
        // Home looks every second whether it has to open again.
        tokio::time::sleep(Duration::from_secs(5)).await;
        let state = page.lock_status().await?;
        ensure!(state["locked"] == true, "undone: {state}, {body}");
        Ok(())
    })
    .await?;

    visit_as_a_person(&home, &dir, async |_, page| {
        until_locked_is(&page, false, "the next start").await?;
        let owner = page.sign_in().await?;
        let off = "/api/auth/home/stay-locked";
        let (status, body) = page.post(off, &owner.home, json!({})).await?;
        ensure!(status == 200, "turning it off {status} {body}");
        Ok(())
    })
    .await?;
    visit_as_a_person(&home, &dir, async |_, page| {
        let state = page.lock_status().await?;
        ensure!(
            state["locked"] == true && state["opens_by_itself"].is_null(),
            "turned off, it waits: {state}"
        );
        let owner = page.sign_in().await?;
        unlock(&page, &owner).await?;
        let notes = library(&page, &owner).await?;
        ensure!(read_note(&page, &notes).await?.as_deref() == Some(SECRET));
        Ok(())
    })
    .await
}

async fn body_of_wallet(page: &Page, owner: &Owner) -> Result<Value> {
    let (status, body) = managed_wallet(page, owner).await?;
    ensure!(status == 200, "wallet {status} {body}");
    Ok(body)
}
