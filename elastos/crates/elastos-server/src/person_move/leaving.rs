//! The Home that a person leaves.
//!
//! First it writes the list of what there is and gives a move code. The person
//! goes on using this Home while the new one fetches. The last step closes this
//! Home for the person, lists what changed, and adds the keys. Everything stays
//! here until the person clears it, and that needs the receipt of the new Home.

use elastos_person_parcel::{
    changed_since, piece_of, AppNote, Head, List, MoveCode, Packer, Place, Receipt, Stays,
    PIECE_BYTES,
};

use super::*;

const SIDE: &str = "leaving";
const SCHEMA: &str = "elastos.person-move.leaving/v1";
const KEYS: &str = "keys.json";
const MADE: &str = "made";
/// How long a code can be used.
const CODE_SECS: u64 = 30 * 24 * 60 * 60;
/// How exactly Home remembers when the new Home asked last.
const ASKED_STEP_SECS: u64 = 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Stage {
    /// The new Home can fetch, and the person goes on here.
    Ready,
    /// The person is closed here. The new Home gets the rest and the keys.
    Finished,
    /// The new Home signed that it has everything.
    Arrived,
    /// Clearing began. It can only go on.
    Clearing,
    /// The person's passkeys go now. What is left goes without them.
    Unattended,
    /// Nothing of the person is here any more. The new Home is told once.
    Cleared,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Leaving {
    schema: String,
    pub(crate) parcel: ParcelId,
    pub(crate) stage: Stage,
    made_at: u64,
    secret: Sealed,
    /// These four name the person, and go when everything is cleared.
    who: Option<(String, String)>,
    profile: Option<String>,
    head: Option<Signed<Head>>,
    receipt: Option<Signed<Receipt>>,
    /// The one Home that showed it has the code.
    asked_by: Option<String>,
    asked_at: Option<u64>,
    keys_given: bool,
    pub(crate) cleared: Option<Signed<Cleared>>,
}

impl Leaving {
    pub(crate) fn is_closed(&self) -> bool {
        matches!(
            self.stage,
            Stage::Finished | Stage::Arrived | Stage::Clearing | Stage::Unattended
        )
    }

    fn can_clear(&self) -> bool {
        matches!(
            self.stage,
            Stage::Arrived | Stage::Clearing | Stage::Unattended
        )
    }

    pub(crate) fn person(&self) -> Result<Person> {
        let (id, root) = self.who.clone().context("this move is over")?;
        Ok(Person { id, root })
    }

    fn head(&self) -> Result<&Head> {
        Ok(&self.head.as_ref().context("this move is over")?.says)
    }

    fn folder(&self, data_dir: &Path) -> PathBuf {
        folder(data_dir, SIDE, &self.parcel)
    }

    fn save(&self, data_dir: &Path) -> Result<()> {
        save(
            data_dir,
            &self.folder(data_dir),
            RECORD,
            &serde_json::to_vec_pretty(self)?,
        )
    }

    pub(super) fn keys(&self, data_dir: &Path) -> Result<elastos_person_parcel::ParcelKeys> {
        let secret = open_secret(data_dir, &self.parcel, &self.secret)?;
        Ok(elastos_person_parcel::ParcelKeys::new(
            &self.parcel,
            &secret,
        ))
    }

    pub(super) fn ran_out(&self, now: u64) -> bool {
        self.stage == Stage::Ready && now > self.made_at.saturating_add(CODE_SECS)
    }
}

/// The move of this person away from here, if there is one.
pub(crate) fn of(data_dir: &Path, person: &str) -> Result<Option<Leaving>> {
    Ok(records::<Leaving>(data_dir, SIDE)?
        .into_iter()
        .find(|leaving| leaving.who.as_ref().is_some_and(|(id, _)| id == person)))
}

pub(super) fn by_parcel(data_dir: &Path, parcel: &ParcelId) -> Result<Option<Leaving>> {
    read(&folder(data_dir, SIDE, parcel).join(RECORD))
}

/// Changes the record of one move, and gives the new one.
fn update(
    data_dir: &Path,
    parcel: &ParcelId,
    change_it: impl FnOnce(&mut Leaving) -> Result<()>,
) -> Result<Leaving> {
    let _one = change();
    let mut leaving = by_parcel(data_dir, parcel)?.context("this move is over")?;
    change_it(&mut leaving)?;
    leaving.save(data_dir)?;
    Ok(leaving)
}

/// Where the things of one move lie on this Home.
fn at(
    data_dir: &Path,
    person: &Person,
    parcel: &ParcelId,
    place: Place,
    path: &str,
) -> Result<PathBuf> {
    Ok(match place {
        Place::Person => person.folder(data_dir)?.join(path),
        Place::Documents => crate::documents::records_folder(data_dir)?.join(path),
        Place::Record => folder(data_dir, SIDE, parcel).join(MADE).join(path),
        Place::App => {
            let (cid, inside) = path.split_once('/').unwrap_or((path, ""));
            let dir = crate::runtime::shared_home_bundle_and_trust_dir(data_dir);
            let slot = crate::bundle_admission::bundle_slot(&dir, &cid.parse()?);
            let program = if slot.is_dir() {
                slot
            } else {
                // It came with the person and was never installed here.
                arriving::brought_apps(data_dir, &person.id)?
                    .into_iter()
                    .find_map(|(note, program)| (note.cid == cid).then_some(program))
                    .unwrap_or(slot)
            };
            program.join(inside)
        }
    })
}

/// The apps of other publishers in which this person saved something: the ones
/// that are installed, and the ones they brought from an earlier Home.
fn apps(data_dir: &Path, person: &Person) -> Result<Vec<AppNote>> {
    let own = person.folder(data_dir)?.join(".AppData");
    let mut notes = Vec::new();
    for app in crate::app_install::list_installed_apps(data_dir)? {
        let data = crate::app_data::AppData::new(&app.publisher_did, &app.app_name);
        if !own.join(data.folder()).is_dir() {
            continue;
        }
        let allowed = app.approved_asks.iter().map(|ask| {
            let actions = serde_json::to_value(&ask.actions).unwrap_or_default();
            let actions: Vec<_> = actions
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(serde_json::Value::as_str)
                .collect();
            format!("{} {}", actions.join(", "), ask.resource)
        });
        notes.push(AppNote {
            allowed: allowed.collect(),
            name: app.app_name,
            version: app.active_version,
            publisher: app.publisher_did,
            cid: app.active_cid,
        });
    }
    for (brought, _) in arriving::brought_apps(data_dir, &person.id)? {
        let same =
            |note: &AppNote| (&note.publisher, &note.name) == (&brought.publisher, &brought.name);
        if !notes.iter().any(same) {
            notes.push(brought);
        }
    }
    Ok(notes)
}

/// What does not travel, in words for the person.
fn stays(data_dir: &Path, person: &Person, apps: &[AppNote]) -> Vec<Stays> {
    let mut all = vec![Stays {
        what: "Your passkey".into(),
        why: say!("server.a_passkey_works_for_one_home_you_sign_in_with").into(),
    }];
    let mut add = |what: String, why: &str| {
        all.push(Stays {
            what,
            why: why.into(),
        });
    };
    match agents(data_dir, &person.id) {
        Some(0) => {}
        Some(count) => add(
            format!("{count} of your agents"),
            say!("server.an_agent_belongs_to_the_home_that_made_it_and"),
        ),
        None => add(
            "Your agents".into(),
            say!("server.this_home_could_not_read_whether_you_have"),
        ),
    }
    if !apps.is_empty() {
        let names: Vec<_> = apps.iter().map(|app| app.name.as_str()).collect();
        add(
            format!("The apps you used ({})", names.join(", ")),
            say!("server.the_owner_of_your_new_home_installs_them"),
        );
    }
    add(
        "Sign-in by wallet and connections to other wallets".into(),
        say!("server.add_them_again_on_your_new_home_the_addresses"),
    );
    add(
        "Messages that have not arrived yet".into(),
        say!("server.they_are_in_the_conversation_on_your_new_home"),
    );
    add(
        "Copies that you published".into(),
        say!("server.your_own_files_travel_publish_again_from_your"),
    );
    add(
        "What models answered in this Home's own records".into(),
        say!("server.your_conversations_with_assistant_travel_the"),
    );
    if data_dir.join("publisher/signing.key").exists() {
        add(
            "The key that signs this Home's own apps".into(),
            say!("server.it_belongs_to_this_home_if_the_apps_are_yours"),
        );
    }
    all
}

/// How many agents this person has here. `None` when that cannot be read.
pub(crate) fn agents(data_dir: &Path, person: &str) -> Option<usize> {
    if !data_dir
        .join("ElastOS/System/Auth/agent-records.json")
        .exists()
    {
        return Some(0);
    }
    crate::agents::ids_owned_by(data_dir, person).map(|agents| agents.len())
}

/// The rows of this Home's signed record that are about the person. They keep
/// them as their history; here the record stays as it is.
fn write_record(data_dir: &Path, person: &Person, parcel: &ParcelId) -> Result<()> {
    let state = auth::load_auth_state(data_dir)?;
    let rows: Vec<_> = state
        .audit
        .iter()
        .filter(|row| row.principal_id.as_deref() == Some(person.id.as_str()))
        .collect();
    let record = serde_json::json!({
        "schema": "elastos.person-move.home-record/v1",
        "home": this_home(data_dir)?,
        "rows": rows,
    });
    save(
        data_dir,
        &folder(data_dir, SIDE, parcel).join(MADE),
        "home-record.json",
        &serde_json::to_vec_pretty(&record)?,
    )
}

fn pack(
    data_dir: &Path,
    person: &Person,
    parcel: &ParcelId,
    round: u32,
    last: bool,
) -> Result<List> {
    write_record(data_dir, person, parcel)?;
    let nothing: &dyn Fn(&str) -> bool = &|_| false;
    let mut packer = Packer::new(parcel.clone(), round, last);
    packer.add(Place::Person, "", &person.folder(data_dir)?, nothing)?;
    for (did, folder) in crate::documents::records_of(data_dir, &person.id)? {
        packer.add(Place::Documents, &did, &folder, nothing)?;
    }
    packer.add(
        Place::Record,
        "",
        &at(data_dir, person, parcel, Place::Record, "")?,
        nothing,
    )?;
    let apps = apps(data_dir, person)?;
    for app in &apps {
        packer.add(
            Place::App,
            &app.cid,
            &at(data_dir, person, parcel, Place::App, &app.cid)?,
            nothing,
        )?;
    }
    let mut stay = stays(data_dir, person, &apps);
    let list = packer.list_mut();
    list.apps = apps;
    stay.append(&mut list.stays);
    list.stays = stay;
    Ok(packer.finish())
}

/// Saves the list first and the record that names it last.
fn sign_round(
    data_dir: &Path,
    person: &Person,
    list: &List,
    keys: Option<&[u8]>,
) -> Result<Signed<Head>> {
    let head = Head::of(
        list,
        keys,
        &this_home(data_dir)?,
        &person.id,
        &person.root,
        auth::now_ts(),
    )?;
    let dir = folder(data_dir, SIDE, &list.parcel);
    save(data_dir, &dir, &list_name(list.round), &list.to_bytes()?)?;
    Signed::sign(data_dir, HEAD_DOMAIN, head)
}

/// Step 1: the list of what there is, and a code for it. An earlier code that
/// nobody finished stops working.
pub(crate) fn get_ready(data_dir: &Path, person: &Person) -> Result<Leaving> {
    if let Some(earlier) = of(data_dir, &person.id)? {
        ensure!(
            earlier.stage == Stage::Ready,
            told(say!("server.you_finished_your_move_from_this_home_already"))
        );
    }
    let parcel = ParcelId::fresh();
    let made = (|| {
        let list = pack(data_dir, person, &parcel, 1, false)?;
        let head = sign_round(data_dir, person, &list, None)?;
        let profile = crate::collaboration_profile_authority::load_profile_authority(
            data_dir,
            &person.id,
            &person.root,
        )?;
        let leaving = Leaving {
            schema: SCHEMA.into(),
            stage: Stage::Ready,
            made_at: auth::now_ts(),
            secret: seal_secret(data_dir, &parcel, &Secret::fresh())?,
            who: Some((person.id.clone(), person.root.clone())),
            profile: profile.map(|profile| profile.document().profile_did.clone()),
            head: Some(head),
            receipt: None,
            asked_by: None,
            asked_at: None,
            keys_given: false,
            cleared: None,
            parcel: parcel.clone(),
        };
        let _one = change();
        if let Some(earlier) = of(data_dir, &person.id)? {
            ensure!(
                earlier.stage == Stage::Ready,
                told(say!("server.you_finished_your_move_from_this_home_already"))
            );
            remove_folder(data_dir, SIDE, &earlier.parcel)?;
        }
        leaving.save(data_dir)?;
        Ok(leaving)
    })();
    if made.is_err() {
        let _ = remove_folder(data_dir, SIDE, &parcel);
    }
    made
}

/// The code of a move that is ready.
pub(crate) fn code(data_dir: &Path, leaving: &Leaving) -> Result<Zeroizing<String>> {
    MoveCode {
        home: this_home(data_dir)?,
        parcel: leaving.parcel.clone(),
        secret: open_secret(data_dir, &leaving.parcel, &leaving.secret)?,
    }
    .to_text()
}

/// Step 3 begins: from here on this Home is closed for the person. When what
/// is given back is let go before [`finish`] is through, it is open again.
pub(crate) fn begin_finish(data_dir: &Path, person: &Person) -> Result<LastStep> {
    let closing = Closing::begin(data_dir, &person.id)?;
    let leaving = of(data_dir, &person.id)?.context(Told(
        say!("server.choose_get_ready_first_and_bring_the_code_to").into(),
    ))?;
    ensure!(
        leaving.stage == Stage::Ready,
        told(say!("server.you_finished_your_move_from_this_home_already"))
    );
    ensure!(
        !leaving.ran_out(auth::now_ts()),
        told(say!("server.the_move_code_ran_out_choose_get_ready_again"))
    );
    ensure!(
        leaving.asked_by.is_some(),
        told(say!("server.your_new_home_has_not_asked_for_your_things"))
    );
    Ok(LastStep {
        parcel: leaving.parcel,
        _closing: closing,
    })
}

pub(crate) struct LastStep {
    parcel: ParcelId,
    _closing: Closing,
}

/// Step 3 ends: the last list, and the keys that open the person's files and
/// their Wallet on the new Home.
pub(crate) fn finish(data_dir: &Path, step: LastStep, keys: &Keys) -> Result<Leaving> {
    let leaving = by_parcel(data_dir, &step.parcel)?.context("this move is over")?;
    last_round(data_dir, &leaving, &keys.0, Stage::Ready)
}

fn last_round(data_dir: &Path, leaving: &Leaving, keys: &[u8], from: Stage) -> Result<Leaving> {
    let person = leaving.person()?;
    let round = leaving.head()?.round + 1;
    let list = pack(data_dir, &person, &leaving.parcel, round, true)?;
    let head = sign_round(data_dir, &person, &list, Some(keys))?;
    let sealed = Sealed::seal(data_dir, &keys_about(&leaving.parcel), keys)?;
    let dir = leaving.folder(data_dir);
    save(data_dir, &dir, KEYS, &serde_json::to_vec(&sealed)?)?;
    let leaving = update(data_dir, &leaving.parcel, |leaving| {
        ensure!(
            leaving.stage == from,
            told(say!("server.this_move_was_changed_in_another_window_look"))
        );
        leaving.head = Some(head);
        leaving.stage = Stage::Finished;
        Ok(())
    })?;
    elastos_common::owned_removal::remove_owned(&dir, Path::new(&list_name(round - 1)), None)?;
    Ok(leaving)
}

fn keys_about(parcel: &ParcelId) -> String {
    format!("elastos.person-move.keys/{}", parcel.as_str())
}

/// A file is another one than in the last list, although this Home is closed
/// for the person. The list is made again, with the same keys.
pub(super) fn list_again(data_dir: &Path, parcel: &ParcelId) -> Result<()> {
    let leaving = by_parcel(data_dir, parcel)?.context("this move is over")?;
    if leaving.stage != Stage::Finished {
        return Ok(());
    }
    let _closing = Closing::begin(data_dir, &leaving.person()?.id)?;
    let keys = open_keys(data_dir, &leaving)?;
    last_round(data_dir, &leaving, &keys, Stage::Finished)?;
    Ok(())
}

fn open_keys(data_dir: &Path, leaving: &Leaving) -> Result<Zeroizing<Vec<u8>>> {
    let sealed: Sealed =
        read(&leaving.folder(data_dir).join(KEYS))?.context("the keys of a move are gone")?;
    sealed.open(data_dir, &keys_about(&leaving.parcel))
}

/// The person changed their mind. `anyway` says that they know: the new Home
/// may have opened already, and then they are in two places.
pub(crate) fn stay(data_dir: &Path, person: &str, anyway: bool) -> Result<()> {
    ensure!(
        !Closing::holds(data_dir, person),
        told(say!("server.this_home_is_finishing_your_move_wait_a"))
    );
    let _one = change();
    let Some(leaving) = of(data_dir, person)? else {
        return Ok(());
    };
    match leaving.stage {
        Stage::Ready => {}
        Stage::Finished if !leaving.keys_given || anyway => {}
        Stage::Finished => return Err(told(KEYS_ARE_THERE)),
        _ => {
            return Err(told(say!(
                "server.you_are_at_your_new_home_already_to_come_back"
            )))
        }
    }
    remove_folder(data_dir, SIDE, &leaving.parcel)
}

pub(crate) const KEYS_ARE_THERE: &str = say!("server.your_new_home_has_your_keys_already_look");

/// The person came back here from another Home. What this Home noted about
/// their leaving is over.
pub(super) fn is_back(data_dir: &Path, person: &str) -> Result<()> {
    let _one = change();
    match of(data_dir, person)? {
        Some(leaving) => remove_folder(data_dir, SIDE, &leaving.parcel),
        None => Ok(()),
    }
}

/// The new Home shows that it has the code. The first one to do so is the only
/// one that this move answers.
pub(super) fn admit(data_dir: &Path, leaving: &Leaving, asker: &str) -> Result<bool> {
    if leaving
        .asked_by
        .as_deref()
        .is_some_and(|home| home != asker)
    {
        return Ok(false);
    }
    let now = auth::now_ts();
    let recent = leaving
        .asked_at
        .is_some_and(|at| now.saturating_sub(at) < ASKED_STEP_SECS);
    if leaving.asked_by.is_some() && recent {
        return Ok(true);
    }
    let after = update(data_dir, &leaving.parcel, |leaving| {
        leaving.asked_by.get_or_insert_with(|| asker.to_string());
        leaving.asked_at = Some(now);
        Ok(())
    })?;
    Ok(after.asked_by.as_deref() == Some(asker))
}

/// What the new Home can ask for a piece of.
pub(super) enum Given {
    Piece(Zeroizing<Vec<u8>>),
    /// The file is another one by now.
    Changed,
}

pub(super) fn signed_head(leaving: &Leaving) -> Option<&Signed<Head>> {
    leaving.head.as_ref()
}

/// One piece of the list, of a file in it, or of the keys.
pub(super) fn give(
    data_dir: &Path,
    leaving: &Leaving,
    of: &str,
    wanted: &str,
    index: u64,
) -> Result<Given> {
    let head = leaving.head()?;
    let from = usize::try_from(index)?
        .checked_mul(PIECE_BYTES)
        .context("there is no such piece")?;
    match of {
        "list" if wanted == head.list => {
            use std::io::{Read as _, Seek as _, SeekFrom};
            let path = leaving.folder(data_dir).join(list_name(head.round));
            let mut list = std::fs::File::open(path)?;
            list.seek(SeekFrom::Start(from as u64))?;
            let mut piece = Zeroizing::new(Vec::new());
            list.take(PIECE_BYTES as u64).read_to_end(&mut piece)?;
            ensure!(!piece.is_empty(), "there is no such piece");
            Ok(Given::Piece(piece))
        }
        "keys" if head.keys.as_ref().is_some_and(|(keys, _)| keys == wanted) => {
            let keys = open_keys(data_dir, leaving)?;
            if !leaving.keys_given {
                // Noted before they go, so that Stay here never says less than is true.
                update(data_dir, &leaving.parcel, |leaving| {
                    leaving.keys_given = true;
                    Ok(())
                })?;
            }
            let piece = keys
                .get(from..keys.len().min(from + PIECE_BYTES))
                .filter(|piece| !piece.is_empty())
                .context("there is no such piece")?;
            Ok(Given::Piece(Zeroizing::new(piece.to_vec())))
        }
        "file" => {
            let list = known_list(&leaving.folder(data_dir), head)?;
            let file = list
                .by_digest
                .get(wanted)
                .and_then(|file| list.list.files.get(*file))
                .context("there is no such file")?;
            let person = leaving.person()?;
            let piece = piece_of(file, index, &|place, path| {
                at(data_dir, &person, &leaving.parcel, place, path)
            })?;
            Ok(piece.map_or(Given::Changed, |piece| Given::Piece(Zeroizing::new(piece))))
        }
        _ => anyhow::bail!("there is no such thing in this move"),
    }
}

/// The new Home says that everything is there. Its word counts only when it
/// signed exactly what this Home gave last.
pub(super) fn arrived(
    data_dir: &Path,
    parcel: &ParcelId,
    asker: &str,
    receipt: Signed<Receipt>,
) -> Result<bool> {
    let leaving = by_parcel(data_dir, parcel)?.context("this move is over")?;
    let good = |leaving: &Leaving| -> Result<bool> {
        Ok(leaving.head()?.last
            && receipt
                .check(RECEIPT_DOMAIN, asker)?
                .is_for(leaving.head()?, asker))
    };
    match leaving.stage {
        Stage::Arrived | Stage::Clearing | Stage::Unattended | Stage::Cleared => return Ok(true),
        Stage::Finished if good(&leaving)? => {}
        _ => return Ok(false),
    }
    update(data_dir, parcel, |leaving| {
        ensure!(good(leaving)?, "another list was made since");
        leaving.receipt = Some(receipt.clone());
        leaving.stage = Stage::Arrived;
        Ok(())
    })?;
    Ok(true)
}

/// What Home itself writes when the person looks at its pages. It is no work of
/// theirs, and the new Home has its own.
fn of_home(place: Place, path: &str) -> bool {
    place == Place::Person && path.starts_with(".AppData/ElastOS/Home/")
}

/// Files that are other ones here than what the new Home got: this Home would
/// be the only place that has them.
pub(crate) fn changed(data_dir: &Path, leaving: &Leaving) -> Result<Vec<String>> {
    let person = leaving.person()?;
    let list = known_list(&leaving.folder(data_dir), leaving.head()?)?;
    let mut folders = vec![(Place::Person, String::new(), person.folder(data_dir)?)];
    for (did, folder) in crate::documents::records_of(data_dir, &person.id)? {
        folders.push((Place::Documents, did, folder));
    }
    let changed = changed_since(&list.list, &folders, &of_home)?;
    Ok(changed
        .into_iter()
        .filter(|(place, path)| !of_home(*place, path))
        .map(|(_, path)| path)
        .collect())
}

/// Step 5 begins. It is asked first, before anything is removed.
pub(crate) fn may_clear(data_dir: &Path, person: &str) -> Result<Leaving> {
    let leaving =
        of(data_dir, person)?.context(Told(say!("server.there_is_no_move_to_clear").into()))?;
    ensure!(
        leaving.can_clear() && leaving.receipt.is_some(),
        told(say!("server.your_new_home_has_not_said_yet_that"))
    );
    match agents(data_dir, person) {
        Some(0) => {}
        Some(count) => {
            return Err(told(format!(
                say!("server.you_have_count_agents_on_this_home_and_they"),
                count = count
            )))
        }
        None => {
            return Err(told(say!(
                "server.this_home_cannot_read_whether_you_have_agents"
            )))
        }
    }
    Ok(leaving)
}

/// `stage` is [`Stage::Clearing`] or [`Stage::Unattended`]. There is no way back
/// from either.
pub(crate) fn clear_on(data_dir: &Path, leaving: &Leaving, stage: Stage) -> Result<()> {
    update(data_dir, &leaving.parcel, |leaving| {
        ensure!(
            leaving.can_clear(),
            told(say!("server.this_move_was_changed_in_another_window_look"))
        );
        leaving.stage = stage;
        Ok(())
    })?;
    Ok(())
}

/// Removes the person's folder, the records of their documents, and what Home
/// told them.
pub(crate) fn remove_things(data_dir: &Path, leaving: &Leaving) -> Result<()> {
    let person = leaving.person()?;
    let name = Path::new("Users").join(person.folder_name()?);
    let _nobody_writes = auth::PrincipalRootObjectMutation::acquire(data_dir)?;
    for (_, folder) in crate::documents::records_of(data_dir, &person.id)? {
        let relative = folder.strip_prefix(data_dir)?;
        elastos_common::owned_removal::remove_owned(data_dir, relative, None)?;
    }
    if let Some(profile) = &leaving.profile {
        crate::notifications::forget_person(data_dir, profile)?;
    }
    arriving::forget_person(data_dir, &person.id)?;
    elastos_common::owned_removal::remove_owned(data_dir, &name, None)?;
    Ok(())
}

/// Step 5 ends. Nobody can sign in for this person any more, so whoever comes
/// first does it: the step itself, or after a stop the next question of the new
/// Home. The account goes, Home looks for what still names the person, says so
/// in a signed note, and forgets who it was.
pub(crate) fn end_clear(data_dir: &Path, parcel: &ParcelId) -> Result<Cleared> {
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
    let leaving = by_parcel(data_dir, parcel)?.context("this move is over")?;
    if let Some(note) = &leaving.cleared {
        return Ok(note.says.clone());
    }
    ensure!(
        leaving.stage == Stage::Unattended,
        "the clearing is not that far"
    );
    let person = leaving.person()?;
    auth::setup_lifecycle::person_left::clear(data_dir, &person.id, auth::now_ts())?;
    let mut names = vec![person.id.clone(), person.folder_name()?.to_string()];
    names.extend(leaving.profile.clone());
    // The record of this move names them too, until the last lines below.
    let this_move = format!("{FOLDER}/{SIDE}/{}", leaving.parcel.as_str());
    let cleared = Cleared {
        parcel: leaving.parcel.clone(),
        from: this_home(data_dir)?,
        cleared_at: auth::now_ts(),
        files: leaving.head()?.files,
        left: traces::of(data_dir, &names, &this_move)?,
    };
    let note = Signed::sign(data_dir, CLEARED_DOMAIN, cleared.clone())?;
    let round = leaving.head()?.round;
    update(data_dir, &leaving.parcel, |leaving| {
        leaving.stage = Stage::Cleared;
        leaving.who = None;
        leaving.profile = None;
        leaving.head = None;
        leaving.receipt = None;
        leaving.cleared = Some(note);
        Ok(())
    })?;
    let dir = leaving.folder(data_dir);
    for name in [list_name(round).as_str(), KEYS, MADE] {
        elastos_common::owned_removal::remove_owned(&dir, Path::new(name), None)?;
    }
    Ok(cleared)
}

/// For the page of the person who leaves.
pub(crate) fn view(data_dir: &Path, person: &str) -> Result<serde_json::Value> {
    // A record and the list that it names, also while the next round begins.
    let (leaving, list) = {
        let _one = change();
        let Some(leaving) = of(data_dir, person)? else {
            return Ok(serde_json::Value::Null);
        };
        let list = known_list(&leaving.folder(data_dir), leaving.head()?)?;
        (leaving, list)
    };
    let head = leaving.head()?;
    let code = match leaving.stage {
        Stage::Ready if !leaving.ran_out(auth::now_ts()) => Some(code(data_dir, &leaving)?),
        _ => None,
    };
    Ok(serde_json::json!({
        "parcel": leaving.parcel,
        "stage": leaving.stage,
        "code": code.as_deref(),
        "made_at": leaving.made_at,
        "files": head.files,
        "bytes": head.bytes,
        "apps": list.list.apps,
        "stays": list.list.stays,
        "asked_at": leaving.asked_at,
        "keys_given": leaving.keys_given,
        "arrived_at": leaving.receipt.as_ref().map(|receipt| receipt.says.arrived_at),
    }))
}
