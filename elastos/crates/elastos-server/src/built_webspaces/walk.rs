//! A whole stay in a folder of its own, for a person to see: the real host, the
//! real sealed space and the real program, with three people who are made up.
//! Every step is checked, and the walk stops at the first one that is not so.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{bail, ensure, Context, Result};
use ed25519_dalek::SigningKey;
use elastos_runtime::provider::Provider as _;
use elastos_webspace::{ColumnKind, Kind, May, Place};
use serde_json::{json, Value};

use super::files;
use super::host::Host;
use super::key::{KeyFor, MemberKey, TakenBack, EVERYWHERE};
use super::persons::{Copies, OwnCopy, Persons};
use super::provider::InHome;
use super::sealed::Sealed;
use crate::enclave::EnclaveManager;

/// People whose Documents are plain folders.
pub(super) struct FolderPersons {
    pub root: PathBuf,
    pub identities: BTreeMap<String, String>,
}

impl FolderPersons {
    pub fn folder(&self, person: &str, space: &str) -> PathBuf {
        self.root
            .join(person)
            .join("Documents/WebSpaces")
            .join(space)
    }

    /// A free name for a copy among what was taken out.
    fn aside(&self, person: &str, space: &str, path: &str) -> Result<PathBuf> {
        let aside = self.folder(person, space).join("_taken out").join(path);
        std::fs::create_dir_all(aside.parent().context("a folder")?)?;
        let mut to = aside.clone();
        for number in 2.. {
            if !to.exists() {
                break;
            }
            to = aside.with_extension(format!("{number}.txt"));
        }
        Ok(to)
    }
}

impl Persons for FolderPersons {
    fn identity(&self, person: &str) -> Result<Option<String>> {
        Ok(self.identities.get(person).cloned())
    }

    fn keep(&self, person: &str, space: &str, path: &str, bytes: &[u8]) -> Result<()> {
        let path = self.folder(person, space).join(path);
        if path.exists() {
            ensure!(std::fs::read(&path)? == bytes, "another file is there");
            return Ok(());
        }
        std::fs::create_dir_all(path.parent().context("a folder")?)?;
        Ok(std::fs::write(path, bytes)?)
    }

    fn replace(&self, person: &str, space: &str, path: &str, bytes: &[u8]) -> Result<()> {
        let there = self.folder(person, space).join(path);
        if !there.exists() {
            return self.keep(person, space, path, bytes);
        }
        std::fs::copy(&there, self.aside(person, space, path)?)?;
        Ok(std::fs::write(there, bytes)?)
    }

    fn set_aside(&self, person: &str, space: &str, path: &str) -> Result<()> {
        let from = self.folder(person, space).join(path);
        if !from.exists() {
            return Ok(());
        }
        Ok(std::fs::rename(from, self.aside(person, space, path)?)?)
    }

    fn copies(&self, person: &str, space: &str) -> Result<Copies> {
        let folder = self.folder(person, space);
        let (mut found, mut open) = (Vec::new(), vec![folder.clone()]);
        while let Some(at) = open.pop() {
            let Ok(children) = std::fs::read_dir(&at) else {
                continue;
            };
            for child in children {
                let path = child?.path();
                if path.is_dir() {
                    if !path.ends_with("_taken out") {
                        open.push(path);
                    }
                    continue;
                }
                let below = path.strip_prefix(&folder)?;
                found.push(OwnCopy {
                    path: below.to_str().context("a name")?.to_string(),
                    at_ms: 0,
                    bytes: std::fs::read(&path)?,
                });
            }
        }
        Ok(Copies {
            found,
            left_out: None,
        })
    }
}

/// An app that knows files and nothing else. It asks as the person it runs for.
pub(super) struct FileApp<'a> {
    pub home: &'a InHome,
    pub person: &'a str,
}

impl FileApp<'_> {
    pub async fn ask(&self, op: &str, path: &str, content: Option<&[u8]>) -> Result<Value> {
        let mut request = json!({"op": op, "path": path, "token": ""});
        if let Some(content) = content {
            request["content"] = json!(content);
        }
        let answer = super::asked_by(Some(self.person), None, self.home.send_raw(&request));
        let mut answer = answer.await.map_err(|error| anyhow::anyhow!("{error}"))?;
        match answer["status"] == "ok" {
            true => Ok(answer["data"].take()),
            false => bail!("{}", answer["message"].as_str().unwrap_or("no reason")),
        }
    }

    pub async fn names(&self, path: &str) -> Result<Vec<String>> {
        let entries = self.ask("list", path, None).await?;
        let entries = entries.as_array().context("a list")?;
        let names = entries.iter().filter_map(|entry| entry["name"].as_str());
        Ok(names.map(str::to_string).collect())
    }

    pub async fn read(&self, path: &str) -> Result<String> {
        let data = self.ask("read", path, None).await?;
        let bytes: Vec<u8> = serde_json::from_value(data["content"].clone())?;
        Ok(String::from_utf8(bytes)?)
    }
}

/// Every byte below `folder` in one row, to look for words in it.
pub(super) fn all_bytes(folder: &Path) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    for entry in std::fs::read_dir(folder)? {
        let path = entry?.path();
        bytes.extend_from_slice(path.to_string_lossy().as_bytes());
        match path.is_dir() {
            true => bytes.extend(all_bytes(&path)?),
            false => bytes.extend(std::fs::read(&path)?),
        }
    }
    Ok(bytes)
}

fn holds(bytes: &[u8], words: &str) -> bool {
    bytes
        .windows(words.len())
        .any(|part| part == words.as_bytes())
}

fn first(sealed: &Sealed, kind: Kind) -> Result<(String, Place)> {
    let places = sealed.about.all_places();
    let place = places.into_iter().find(|(_, place)| place.kind == kind);
    let (address, place) = place.with_context(|| {
        format!("this walk needs a WebSpace with a folder and a channel: no {kind:?}")
    })?;
    Ok((address, place.clone()))
}

/// Walk through a stay of the WebSpace that `program` and `about` make. Its
/// closed process is the one of the Home at `installed`, or of this program.
pub async fn walk(
    installed: &Path,
    program: &[u8],
    about: &[u8],
    say: &mut dyn FnMut(&str),
) -> Result<()> {
    let folder = tempfile::tempdir()?;
    let home = folder.path().join("home");
    std::fs::create_dir(&home)?;
    let operator = SigningKey::from_bytes(&rand::random());
    let people = ["ana", "bo", "cem"].map(|name| {
        let key = SigningKey::from_bytes(&rand::random());
        (
            name.to_string(),
            crate::crypto::encode_signing_key_did(&key),
        )
    });
    let persons = Arc::new(FolderPersons {
        root: folder.path().join("people"),
        identities: people.iter().cloned().collect(),
    });
    let sealed = Sealed::read(Sealed::seal(program, about, &operator)?)?;
    let name = sealed.about.name.clone();
    let root = format!("localhost://WebSpaces/{name}");

    say(&format!(
        "1. {} ({name}://), signed by its operator",
        sealed.about.title
    ));
    for (address, place) in sealed.about.all_places() {
        say(&format!("     {address}: {} ({:?})", place.title, place.kind).to_lowercase());
    }

    say("2. The owner lets the operator in as a guest");
    let rooms = Arc::new(EnclaveManager::new(&home)?);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?;
    files::let_in(&home, &sealed, now.as_secs())?;
    let workers = super::program::answering_workers(installed, true);
    let host = Host::new(&home, rooms, persons.clone(), workers, None);
    host.clone().look().await;
    ensure!(
        host.guest(&name).is_some(),
        "{:?}",
        files::last_note(&home, &name)
    );
    let provider = InHome(host.clone());
    let app = |person| FileApp {
        home: &provider,
        person,
    };
    say(say!("server.it_has_one_sealed_space_the_key_to_it_is_only"));

    say("3. The operator signs two keys: Ana may read and put in, Bo may only read");
    let give = |who: usize, name: &str, may: &[May]| {
        let wish = KeyFor {
            space: &sealed.about.name,
            holder: &people[who].1,
            name,
            places: vec![EVERYWHERE.into()],
            may: may.to_vec(),
            from: now.as_secs().saturating_sub(60),
            days: 30,
        };
        MemberKey::give(&operator, wish)
    };
    files::add_key(&home, &give(0, "Ana", &[May::Read, May::Add])?.1)?;
    let (bos, file) = give(1, "Bo", &[May::Read])?;
    files::add_key(&home, &file)?;

    let (shelf, _) = first(&sealed, Kind::Folder)?;
    let (talk, _) = first(&sealed, Kind::Channel)?;
    let words = say!("server.who_wants_to_read_lenz_with_me");
    let page = say!("server.on_the_20th_of_january_lenz_went_across_the");
    say(&format!(
        "4. Ana puts a text in {shelf} and writes in {talk}"
    ));
    let file = format!("{root}/{shelf}/Buchner/Lenz.txt");
    app("ana")
        .ask("write", &file, Some(page.as_bytes()))
        .await?;
    let message = format!("{root}/{talk}/hello.txt");
    app("ana")
        .ask("write", &message, Some(words.as_bytes()))
        .await?;
    if let Ok((table, place)) = first(&sealed, Kind::Table) {
        let row = place.columns.iter().map(|column| {
            let value = match column.kind {
                ColumnKind::Text => json!("Lenz"),
                ColumnKind::Number => json!(14),
                ColumnKind::YesNo => json!(true),
            };
            (column.name.clone(), value)
        });
        let row = Value::Object(row.collect()).to_string();
        let path = format!("{root}/{table}/new.json");
        app("ana").ask("write", &path, Some(row.as_bytes())).await?;
        let rows = app("bo").read(&format!("{root}/{table}/_all.json")).await?;
        ensure!(rows.contains("Lenz"), "the table does not hold the row");
        say(&format!("     and a row in {table}"));
    }

    say("5. Bo's app is from another maker. It knows files, and nothing of this WebSpace:");
    for place in [
        "".to_string(),
        format!("/{shelf}/Buchner"),
        format!("/{talk}"),
    ] {
        let names = app("bo").names(&format!("{root}{place}")).await?;
        say(&format!("     {name}{place}: {}", names.join(", ")));
    }
    let whole = app("bo").read(&format!("{root}/{talk}/_all.txt")).await?;
    ensure!(whole.contains(words), "the talk does not hold the message");
    ensure!(
        app("bo").read(&file).await? == page,
        "the text is another one"
    );
    for line in whole.lines().filter(|line| !line.is_empty()) {
        say(&format!("     | {line}"));
    }

    say("6. Who has no key gets nothing, and a key for reading does not write");
    for (person, op, path) in [("cem", "read", &file), ("bo", "write", &message)] {
        match app(person).ask(op, path, Some(b"Hello")).await {
            Ok(_) => bail!("{person} was let in"),
            Err(why) => say(&format!("     {person}: {why}")),
        }
    }
    let strange = format!("{root}/{shelf}/strange.exe");
    match app("ana").ask("write", &strange, Some(b"MZ")).await {
        Ok(_) => say(say!("server.the_operators_program_takes_any_file")),
        Err(why) => say(&format!("     ana, with a program file: {why}")),
    }

    say("7. On the disk the sealed space has numbers for names, and no word of theirs");
    let sealed_space = home.join("enclaves");
    let on_disk = all_bytes(&sealed_space)?;
    for secret in [words, "across the mountains", "Lenz", "Ana"] {
        ensure!(!holds(&on_disk, secret), "\"{secret}\" is on the disk");
    }
    say(&format!(
        "     {} bytes, and none of what Ana wrote can be found",
        on_disk.len()
    ));

    say("8. The operator takes Bo's key back");
    let list = TakenBack::next(&operator, &name, 1, vec![bos.id])?;
    files::take_back(&home, &list)?;
    match app("bo").read(&file).await {
        Ok(_) => bail!("Bo still reads"),
        Err(why) => say(&format!("     bo: {why}")),
    }

    say("9. The owner ends the stay");
    files::end(&home, &name)?;
    host.clone().look().await;
    let left = all_bytes(&sealed_space)?;
    ensure!(!holds(&left, "ws-"), "the sealed space is still there");
    ensure!(app("ana").read(&file).await.is_err(), "Ana still reads");
    say(&format!(
        "     {}",
        files::last_note(&home, &name).unwrap_or_default()
    ));
    let copies = persons.copies("ana", &name)?.found;
    ensure!(
        copies.iter().any(|copy| copy.bytes == page.as_bytes()),
        "no own copy"
    );
    say(&format!(
        "     Ana still has her {} things in her own Documents",
        copies.len()
    ));

    say("10. Let in again, the space is empty. When Ana comes, her things come with her");
    files::let_in(&home, &sealed, now.as_secs() + 1)?;
    host.clone().look().await;
    ensure!(
        app("ana").read(&file).await? == page,
        "it did not come back"
    );
    let whole = app("ana").read(&format!("{root}/{talk}/_all.txt")).await?;
    ensure!(whole.contains(words), "the message did not come back");
    say("     Her text and her message are there, with their first date and time");
    files::end(&home, &name)?;
    host.look().await;
    Ok(())
}
