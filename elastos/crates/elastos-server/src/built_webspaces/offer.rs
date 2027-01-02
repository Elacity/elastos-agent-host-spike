//! A WebSpace on its way from its maker to other people. It travels like an
//! app: a folder that the maker signed, with a notice in Marketplace that says
//! what it is before anybody fetches it. For every other start of Home the
//! folder is plain data, so nothing else can run what is in it.

use std::fs;
use std::path::Path;

use anyhow::{ensure, Context, Result};
use elastos_bundle_identity::CheckedBundle;
use elastos_common::{
    AffordanceApprovalMode, AffordanceAuditMode, AffordanceRisk, CapsuleAffordanceDescriptor,
    CapsuleInterfaceDescriptor, CapsuleType,
};
use elastos_runtime::provider::ProviderRegistry;
use elastos_webspace::{About, ColumnKind, Kind, May};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::files::{self, Came};
use super::host::MOST_OPEN;
use super::provider::is_a_name_of;
use super::sealed::Sealed;
use crate::bundle_admission::{AdmittedBundle, BundleKind, BundleRefusal};

/// The sealed WebSpace in the folder. No other data has a program of this name.
const PROGRAM: &str = "space.wasm";

/// What a notice says of a WebSpace: the description that it carries itself.
/// Home compares the two when the folder is here.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Offer {
    pub about: About,
}

/// Why a WebSpace does not come to this Home, in words for its owner.
#[derive(Debug)]
pub(crate) struct NotTaken(pub String);

impl std::fmt::Display for NotTaken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for NotTaken {}

fn refused(why: impl std::fmt::Display) -> BundleRefusal {
    BundleRefusal::ServiceRefused(why.to_string())
}

/// The WebSpace in a folder that `signer` signed, or `None` when it holds
/// something else.
pub(crate) fn sealed_in(
    bundle: &CheckedBundle,
    admitted: &AdmittedBundle,
    signer: &str,
) -> Result<Option<Sealed>, BundleRefusal> {
    let manifest = &admitted.manifest;
    let is_one = admitted.kind == BundleKind::Content
        && manifest.capsule_type == CapsuleType::Data
        && manifest.entrypoint == PROGRAM;
    if !is_one {
        return Ok(None);
    }
    let program = bundle.entry(PROGRAM).unwrap_or_default().to_vec();
    let sealed = Sealed::read(program).map_err(|error| refused(format!("{error:#}")))?;
    // Who made the WebSpace is its operator. Nobody else brings it to people.
    if sealed.operator != signer {
        return Err(refused(say!(
            "server.this_webspace_was_sealed_by_another_publisher"
        )));
    }
    if manifest.name != sealed.about.name || !admitted.pins.is_empty() {
        return Err(refused(say!(
            "server.this_folder_is_not_about_the_webspace_in_it"
        )));
    }
    if semver::Version::parse(&manifest.version).is_err() {
        return Err(refused(say!(
            "server.the_version_of_this_webspace_is_not_of_the"
        )));
    }
    Ok(Some(sealed))
}

impl Offer {
    pub fn of(sealed: &Sealed) -> Self {
        let about = sealed.about.clone();
        Self { about }
    }

    /// Whether a notice can stand for a WebSpace of this name. It is shown before
    /// anything is fetched, so its words are held to the same limits.
    pub fn is_plausible(&self, name: &str, version: &str) -> bool {
        let read = serde_json::to_vec(&self.about).map(|about| About::read(&about));
        self.about.name == name
            && semver::Version::parse(version).is_ok()
            && matches!(read, Ok(Ok(about)) if about == self.about)
    }

    /// What it is, who may come and what its maker learns, in plain words.
    pub fn words(&self) -> Vec<String> {
        let about = &self.about;
        let mut told = Vec::new();
        for (address, place) in about.all_places() {
            told.push(match place.rules.is_empty() {
                true => format!("{} ({address})", place.title),
                false => format!("{} ({address}): {}", place.title, place.rules),
            });
        }
        told.push(everybody(&about.everybody).into());
        told.push(say!("server.it_is_a_guest_on_this_home_with_one_locked_space").into());
        told.push(say!("server.its_program_runs_in_a_closed_box_and_is_told").into());
        told.push(say!("server.each_member_keeps_a_copy_of_what_they_put_in").into());
        told
    }
}

/// What a WebSpace can do, in the form that programs and agents read of every
/// service (`signed_form`). It is made from the description that its operator
/// signed: each place with what can be done there, and the columns of a table as
/// the shape of a row. Every method is the reading or writing of a file, so a
/// program needs no other call than the ones it has.
pub(crate) fn interface(about: &About, version: &str) -> CapsuleInterfaceDescriptor {
    let root = format!("localhost://WebSpaces/{}", about.name);
    let object = |fields: Value, needed: &[&str]| json!({"type": "object", "properties": fields, "required": needed});
    let text = |about: &str| json!({"type": "string", "description": about});
    let mut methods = Vec::new();
    let mut add =
        |place: &str, name: &str, operation: &str, says: String, shapes: (Value, Value)| {
            let writes = operation == "write";
            methods.push(CapsuleAffordanceDescriptor {
                id: format!("{}.{name}", place.replace('/', ".")),
                description: Some(says),
                risk: match writes {
                    true => AffordanceRisk::Write,
                    false => AffordanceRisk::Read,
                },
                approval: AffordanceApprovalMode::User,
                audit: AffordanceAuditMode::Event,
                resource: Some(format!("{root}/{place}/*")),
                operation: Some(operation.into()),
                input_schema: Some(shapes.0),
                output_schema: Some(shapes.1),
            });
        };
    for (address, place) in about.all_places() {
        let title = &place.title;
        let path = |name: &str| object(json!({"path": text(name)}), &["path"]);
        let content = |what: &str| object(json!({"content": text(what)}), &["content"]);
        match place.kind {
            Kind::Group => {}
            Kind::Folder => {
                let list = object(json!({}), &[]);
                add(
                    &address,
                    "list",
                    "list",
                    format!(say!("server.space_the_files_in_title"), title = title),
                    (list.clone(), list),
                );
                let file = path(say!("server.space_the_name_of_a_file_in_it"));
                let read = (file.clone(), content(say!("server.space_the_file")));
                add(
                    &address,
                    "read",
                    "read",
                    format!(say!("server.space_one_file_of_title"), title = title),
                    read,
                );
                let done = (
                    file,
                    object(json!({"name": text(say!("server.space_its_name"))}), &[]),
                );
                add(
                    &address,
                    "put",
                    "write",
                    format!(say!("server.space_put_a_file_into_title"), title = title),
                    done,
                );
            }
            Kind::Channel => {
                let all = (
                    path(say!("server.space_always_all_txt")),
                    content(say!("server.space_one_line_for_each_message")),
                );
                add(
                    &address,
                    "read",
                    "read",
                    format!(say!("server.space_all_messages_of_title"), title = title),
                    all,
                );
                let said = (
                    content(say!("server.space_the_message")),
                    object(json!({"name": text(say!("server.space_its_name"))}), &[]),
                );
                add(
                    &address,
                    "say",
                    "write",
                    format!(say!("server.space_write_a_message_in_title"), title = title),
                    said,
                );
            }
            Kind::Table => {
                let mut fields = serde_json::Map::new();
                for column in &place.columns {
                    let kind = match column.kind {
                        ColumnKind::Text => "string",
                        ColumnKind::Number => "number",
                        ColumnKind::YesNo => "boolean",
                    };
                    fields.insert(column.name.clone(), json!({"type": kind}));
                }
                let needed = place.columns.iter().filter(|column| !column.optional);
                let needed: Vec<_> = needed.map(|column| column.name.as_str()).collect();
                let row = object(Value::Object(fields), &needed);
                let one = object(
                    json!({"at": text("When."), "by": text("Who."), "row": row}),
                    &["row"],
                );
                let rows = json!({"type": "array", "items": one});
                let rows = object(json!({"rows": rows}), &["rows"]);
                let all = (path("_all.json, or column=value/_all.json."), rows);
                add(
                    &address,
                    "rows",
                    "read",
                    format!(say!("server.space_the_rows_of_title"), title = title),
                    all,
                );
                let done = object(json!({"name": text(say!("server.space_its_name"))}), &[]);
                add(
                    &address,
                    "add",
                    "write",
                    format!(say!("server.space_put_a_row_into_title"), title = title),
                    (row, done),
                );
            }
        }
    }
    CapsuleInterfaceDescriptor {
        id: about.name.clone(),
        version: version.into(),
        description: Some(about.title.clone()),
        methods,
    }
}

/// Who may do something there without a key of their own.
pub(super) fn everybody(may: &[May]) -> &'static str {
    match (may.contains(&May::Read), may.contains(&May::Add)) {
        (true, true) => say!("server.everybody_on_this_home_may_read_and_put_in"),
        (true, false) => say!("server.everybody_on_this_home_may_read_putting_in"),
        _ => say!("server.only_people_with_a_key_from_its_publisher"),
    }
}

/// Whether this Home could take it, by what it knows before anything is fetched.
pub(crate) fn may_come(home: &Path, maker: &str, name: &str, version: &str) -> Result<()> {
    ensure!(
        super::is_on(home),
        NotTaken(say!("server.webspaces_of_other_people_are_switched_off").into())
    );
    let Some(here) = files::let_in_as(home, name)? else {
        // Known before anything is fetched, and not only when it cannot open.
        let mut count = 0;
        for other in files::known(home)? {
            // One that cannot be read may be here, so it has its place.
            count += usize::from(!matches!(files::let_in_as(home, &other), Ok(None)));
        }
        ensure!(
            count < MOST_OPEN,
            NotTaken(format!(
                say!("server.this_home_has_most_webspaces_of_other"),
                most = MOST_OPEN
            ))
        );
        return Ok(());
    };
    ensure!(
        here.operator == maker,
        NotTaken(format!(
            say!("server.name_is_here_from_another_operator_end_that"),
            name = name
        ))
    );
    let known = here.came.map(|came| semver::Version::parse(&came.version));
    if let Some(known) = known.transpose()? {
        ensure!(
            semver::Version::parse(version)? >= known,
            NotTaken(say!("server.you_have_a_newer_version_of_this_webspace").into())
        );
    }
    Ok(())
}

/// Home's own WebSpaces keep their names. A guest with one of them would never
/// open, so the owner hears of it before they let it in.
pub(crate) async fn name_is_free(registry: &ProviderRegistry, name: &str) -> Result<()> {
    let taken = is_a_name_of(registry.get("webspace").await.as_ref(), name).await;
    ensure!(
        !taken,
        NotTaken(say!("server.there_is_another_webspace_with_this_name_on").into())
    );
    Ok(())
}

/// The owner said yes to this folder, whose signature and notice were checked.
pub(crate) fn let_in(home: &Path, folder: &Path, maker: &str, came: Came) -> Result<String> {
    let bundle = crate::stage_cmd::staged_bundle(folder)?;
    ensure!(
        bundle.cid().to_string() == came.bundle_cid,
        "announcement_manifest_mismatch"
    );
    let admitted = crate::bundle_admission::admit_bundle_manifest(&bundle)?;
    let sealed = sealed_in(&bundle, &admitted, maker)?.context("announcement_manifest_mismatch")?;
    may_come(home, maker, &sealed.about.name, &came.version)?;
    let name = sealed.about.name.clone();
    files::let_in_from(home, &sealed, crate::auth::now_ts(), Some(came))?;
    Ok(name)
}

/// One WebSpace that is let in here, as its owner sees it.
#[derive(Clone, Debug, Serialize)]
pub(crate) struct Shown {
    pub name: String,
    title: String,
    about: String,
    words: Vec<String>,
    /// The same for a program or an agent. A damaged one has none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interface: Option<CapsuleInterfaceDescriptor>,
    pub publisher_did: String,
    publisher_key: String,
    version: String,
    /// What Home last did with it.
    state: String,
    /// Which file it is, so that an old screen ends no other one.
    sha256: String,
}

/// Everything that is let in here. One whose file is damaged is shown too, so
/// that its owner can end it.
pub(crate) fn shown(home: &Path) -> Result<Vec<Shown>> {
    let mut all = Vec::new();
    for name in files::known(home)? {
        let let_in = match files::let_in_as(home, &name) {
            Ok(Some(let_in)) => let_in,
            Ok(None) => continue,
            Err(error) => {
                tracing::warn!(%name, "the owner's yes cannot be read: {error}");
                continue;
            }
        };
        let (offer, damaged) = match files::space(home, &let_in) {
            Ok(sealed) => (Some(Offer::of(&sealed)), None),
            Err(error) => (None, Some(format!("{error:#}"))),
        };
        let key = crate::crypto::decode_did_key(&let_in.operator)?;
        let version = let_in.came.map(|it| it.version).unwrap_or_default();
        let note = files::last_note(home, &name);
        all.push(Shown {
            title: (offer.as_ref()).map_or_else(|| name.clone(), |it| it.about.title.clone()),
            about: (offer.as_ref()).map_or_else(String::new, |it| it.about.about.clone()),
            interface: (offer.as_ref()).map(|it| interface(&it.about, &version)),
            words: offer.map_or_else(Vec::new, |it| it.words()),
            name,
            publisher_did: let_in.operator,
            publisher_key: crate::publisher_key::fingerprint(&key),
            version,
            state: damaged.or(note).unwrap_or_default(),
            sha256: let_in.sha256,
        });
    }
    Ok(all)
}

/// The owner ends the stay of the one they saw. `false` when it is another one
/// now, or none.
pub(crate) fn end(home: &Path, name: &str, sha256: &str) -> Result<bool> {
    let known = files::known(home)?.iter().any(|known| known == name);
    let here = match known {
        true => files::let_in_as(home, name)?,
        false => None,
    };
    if here.is_none_or(|here| here.sha256 != sha256) {
        return Ok(false);
    }
    files::end(home, name)
}

/// The maker's step before `elastos publish`: a new folder with the sealed
/// WebSpace and what `capsule.json` says of it.
pub fn folder_for(sealed: &Sealed, version: &str, out: &Path) -> Result<()> {
    semver::Version::parse(version)
        .ok()
        .context(say!("server.the_version_of_this_webspace_is_not_of_the"))?;
    let about = &sealed.about;
    let description = match about.about.is_empty() {
        true => &about.title,
        false => &about.about,
    };
    let manifest = json!({
        "schema": elastos_common::SCHEMA_V1,
        "name": about.name,
        "version": version,
        "description": description,
        "role": "content",
        "type": "data",
        "projections": ["content"],
        "entrypoint": PROGRAM,
    });
    fs::create_dir(out).with_context(|| format!("{} cannot be made", out.display()))?;
    fs::write(
        out.join("capsule.json"),
        serde_json::to_vec_pretty(&manifest)?,
    )?;
    fs::write(out.join(PROGRAM), &sealed.wasm)?;
    Ok(())
}
