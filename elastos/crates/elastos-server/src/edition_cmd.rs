//! `elastos capsule edition`: a maker gives a capsule numbered copies that
//! people own, and `elastos capsule editions` shows what became of them. Off
//! until `elastos config set owned_copies true`.
use anyhow::{ensure, Context};
use elastos_common::{capsule_manifest_file, durable_file, CapsuleManifest};
use elastos_server::owned_copies::{self, Allowed, Edition, ENABLED_CONFIG_KEY};
use elastos_server::publisher_key::{open_publisher_key, publisher_key_path};
use std::path::Path;

pub struct Terms {
    pub title: Option<String>,
    pub copies: u32,
    pub price: u64,
    pub may: Allowed,
}

fn switched_on(home: &Path) -> anyhow::Result<()> {
    ensure!(
        owned_copies::enabled(home),
        say!("cli.numbered_copies_are_switched_off_turn_them_on"),
        ENABLED_CONFIG_KEY = ENABLED_CONFIG_KEY
    );
    Ok(())
}

/// What became of the editions of this maker.
pub fn list(home: &Path) -> anyhow::Result<String> {
    switched_on(home)?;
    // Looking makes no key. Without one there is no edition.
    if !publisher_key_path(home).exists() {
        return Ok(say!("cli.you_have_made_no_edition_yet").into());
    }
    crate::security_cmd::ask_for_signing_keys_here();
    let key = open_publisher_key(home)?;
    let made = owned_copies::made_by(home, key.did())?;
    let mut lines: Vec<_> = made
        .editions
        .iter()
        .map(|(edition, owned)| {
            format!(
                say!("cli.edition_edition_of_title_owned_of_copies"),
                edition = edition.item,
                title = edition.title,
                owned = owned,
                copies = edition.copies
            )
        })
        .collect();
    lines.push(format!(
        say!("cli.you_earned_earned_test_coins_they_are_for"),
        earned = made.earned
    ));
    Ok(lines.join("\n"))
}

/// Enter the edition in the test register and name its item in the project's
/// `capsule.json`. The build and the signature after it cover that name.
pub fn run(home: &Path, project: &Path, terms: Terms) -> anyhow::Result<String> {
    switched_on(home)?;
    let path = project.join("capsule.json");
    let before = capsule_manifest_file::read(&path)
        .with_context(|| format!("cannot read {}", path.display()))?;
    let manifest = manifest_in(&before)?;
    ensure!(
        manifest.access.is_none(),
        say!("cli.this_capsule_names_an_item_already_take")
    );
    crate::security_cmd::ask_for_signing_keys_here();
    let key = open_publisher_key(home)?;
    let title = terms.title.unwrap_or(manifest.name);
    let item = owned_copies::made_by(home, key.did())?.next_item();
    let edition = Edition::new(
        key.did(),
        item,
        &title,
        terms.copies,
        terms.price,
        terms.may,
    )?;
    let after = with_access(&before, &edition)?;
    durable_file::replace(&path, &after, None)?;
    if let Err(error) = owned_copies::issue(home, key.signing_key(), &edition) {
        durable_file::replace(&path, &before, None)?;
        return Err(error);
    }
    Ok(told(&edition))
}

fn manifest_in(bytes: &[u8]) -> anyhow::Result<CapsuleManifest> {
    let manifest: CapsuleManifest = serde_json::from_slice(bytes).context("capsule.json")?;
    manifest.validate().map_err(anyhow::Error::msg)?;
    Ok(manifest)
}

/// The same file with the edition's item in front, and with the interface that
/// proves who holds a copy, which only an app with an item may name. Everything
/// else stays as the maker wrote it.
fn with_access(before: &[u8], edition: &Edition) -> anyhow::Result<Vec<u8>> {
    let text = std::str::from_utf8(before).context("capsule.json is not text")?;
    let start = text.find('{').context("capsule.json is no JSON object")? + 1;
    let policy = edition.policy();
    let access = serde_json::to_string(&policy)?;
    let mut rest = text[start..].to_string();
    if let Some(names) = rest.find("\"wit_interfaces\"") {
        let pin = elastos_common::ACCESS_WIT_PIN;
        let digest =
            elastos_common::wit_interface_sha256(pin).context("no interface for a pass")?;
        let first = names
            + rest[names..]
                .find('{')
                .context("capsule.json names no interface")?
            + 1;
        rest.insert_str(first, &format!("\n    \"{pin}\": \"{digest}\","));
    }
    let after = format!("{}\n  \"access\": {access},{rest}", &text[..start]);
    let named = manifest_in(after.as_bytes())?;
    ensure!(
        named.access == Some(policy)
            && named
                .wit_interfaces
                .contains_key(elastos_common::ACCESS_WIT_PIN),
        "capsule.json cannot name an edition"
    );
    Ok(after.into_bytes())
}

fn told(edition: &Edition) -> String {
    let may = edition.may;
    let mut allowed = vec!["open their copy for good".to_string()];
    if may.give {
        allowed.push("give it away".into());
    }
    if may.lend_days > 0 {
        allowed.push(format!("lend it for up to {} days", may.lend_days));
    }
    if may.sell {
        let share = may.maker_share;
        allowed.push(format!("sell it on, and {share} percent are yours"));
    }
    format!(
        say!("cli.edition_edition_of_title_copies_numbered"),
        edition = edition.item,
        title = edition.title,
        copies = edition.copies,
        price = edition.price,
        allowed = allowed.join("; ")
    )
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    const MANIFEST: &str = include_str!("../../../../examples/owned-copies/book/capsule.json");

    fn terms(copies: u32) -> Terms {
        Terms {
            title: Some("Four seasons".into()),
            copies,
            price: 5,
            may: Allowed {
                give: true,
                lend_days: 14,
                sell: true,
                maker_share: 5,
            },
        }
    }

    #[test]
    fn a_maker_gives_a_capsule_one_edition_and_its_file_keeps_its_form() {
        let home = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let file = project.path().join("capsule.json");
        std::fs::write(&file, MANIFEST).unwrap();
        let read = || std::fs::read_to_string(&file).unwrap();
        let make = |copies| run(home.path(), project.path(), terms(copies));

        for off in [make(3), list(home.path())] {
            let off = off.unwrap_err().to_string();
            assert!(off.contains("switched off"), "{off}");
        }
        assert!(!home.path().join("publisher").exists(), "off makes no key");
        std::fs::write(home.path().join("config.toml"), "owned_copies = true\n").unwrap();
        let nothing = list(home.path()).unwrap();
        assert!(nothing.contains("no edition yet"), "{nothing}");
        assert!(
            !home.path().join("publisher").exists(),
            "looking makes no key"
        );
        // Terms that nobody can sign leave the project as it was.
        assert!(make(0).is_err());
        assert_eq!(read(), MANIFEST);

        let said = make(3).unwrap();
        for words in [
            "Edition 1",
            "3 numbered copies for 5 test coins",
            "give it away",
            "14 days",
            "5 percent",
        ] {
            assert!(said.contains(words), "{said}");
        }
        let after = read();
        let added = |line: &&str| {
            line.starts_with("  \"access\": ") || line.starts_with("    \"elastos:access@0.1\": ")
        };
        assert_eq!(after.lines().filter(added).count(), 2, "{after}");
        let kept: Vec<_> = after.lines().filter(|line| !added(line)).collect();
        assert_eq!(kept, MANIFEST.lines().collect::<Vec<_>>());
        let key = open_publisher_key(home.path()).unwrap();
        let first = Edition::new(key.did(), 1, "Four seasons", 3, 5, terms(3).may).unwrap();
        assert_eq!(
            manifest_in(after.as_bytes()).unwrap().access,
            Some(first.policy())
        );
        let made = owned_copies::made_by(home.path(), key.did()).unwrap();
        assert_eq!((made.editions, made.earned), (vec![(first, 0)], 0));
        let listed = list(home.path()).unwrap();
        assert!(listed.starts_with("Edition 1 of \"Four seasons\": 0 of 3 copies"));

        // A second edition needs a project that names none.
        let again = make(3).unwrap_err().to_string();
        assert!(again.contains("names an item already"), "{again}");
        assert_eq!(read(), after);
    }

    #[test]
    fn a_register_that_cannot_be_used_leaves_the_project_as_it_was() {
        let home = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let file = project.path().join("capsule.json");
        std::fs::write(&file, MANIFEST).unwrap();
        let shared = "owned_copies = true\nowned_copies_register = \"/no/such/folder\"\n";
        std::fs::write(home.path().join("config.toml"), shared).unwrap();
        assert!(run(home.path(), project.path(), terms(3)).is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), MANIFEST);
    }
}
