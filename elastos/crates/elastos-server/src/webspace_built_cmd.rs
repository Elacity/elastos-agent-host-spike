//! `elastos webspace built`: make, seal and let in WebSpaces that people build.
//! A first version. Without the switch only `show`, `end` and `try` do anything.

use std::io::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{bail, ensure, Context, Result};
use elastos_server::built_webspaces::{
    files, is_on,
    key::{KeyFor, MemberKey, TakenBack, EVERYWHERE},
    kit, offer,
    sealed::Sealed,
    walk, SWITCH,
};
use elastos_server::publisher_key::{open_publisher_key, publisher_key_data_dir, PublisherKey};
use elastos_server::sources::default_data_dir;
use elastos_webspace::May;

#[derive(clap::Subcommand)]
pub(crate) enum BuiltCommand {
    #[command(about = say!("cli.start_a_project_for_a_new_webspace_in_a"))]
    New {
        #[arg(help = say!("cli.what_stands_before_for_example_readers_club"))]
        name: String,
        #[arg(help = say!("cli.folder_in_which_the_projects_folder_is_made"))]
        #[arg(long)]
        dir: Option<PathBuf>,
    },
    #[command(about = say!("cli.put_the_description_into_the_program_that"))]
    Seal {
        #[arg(help = say!("cli.the_program_a_wasm_file"))]
        program: PathBuf,
        #[arg(help = say!("cli.the_description_about_json"))]
        #[arg(long)]
        about: PathBuf,
        #[arg(help = say!("cli.where_the_sealed_webspace_goes"))]
        #[arg(long)]
        out: PathBuf,
    },
    #[command(about = say!("cli.offer_a_webspace_to_other_people_in"))]
    Publish {
        #[arg(help = say!("cli.the_sealed_webspace"))]
        space: PathBuf,
        #[arg(help = say!("cli.its_version_higher_than_the_one_before"))]
        #[arg(long, default_value = "1.0.0")]
        version: String,
    },
    #[command(about = say!("cli.sign_a_key_for_one_member"))]
    GiveKey {
        #[arg(help = say!("cli.the_sealed_webspace"))]
        space: PathBuf,
        #[arg(help = say!("cli.the_members_public_identity_did_key"))]
        #[arg(long)]
        to: String,
        #[arg(help = say!("cli.the_members_name_as_the_others_see_it"))]
        #[arg(long)]
        name: String,
        #[arg(help = say!("cli.a_place_the_key_is_for_every_place_when_none"))]
        #[arg(long = "place")]
        places: Vec<String>,
        #[arg(help = say!("cli.what_the_member_may_do_read_add_remove"))]
        #[arg(long, value_delimiter = ',', default_value = "read")]
        may: Vec<String>,
        #[arg(help = say!("cli.how_long_the_key_is_good"))]
        #[arg(long, default_value_t = 90)]
        days: u64,
        #[arg(help = say!("cli.where_the_key_goes"))]
        #[arg(long)]
        out: PathBuf,
    },
    #[command(about = say!("cli.sign_the_list_of_all_keys_that_are_no_longer"))]
    TakeBack {
        #[arg(help = say!("cli.the_sealed_webspace"))]
        space: PathBuf,
        #[arg(help = say!("cli.higher_than_the_number_of_your_last_list"))]
        #[arg(long)]
        number: u64,
        #[arg(help = say!("cli.the_number_of_each_key_from_give_key"))]
        #[arg(long = "key")]
        keys: Vec<String>,
        #[arg(help = say!("cli.where_the_list_goes"))]
        #[arg(long)]
        out: PathBuf,
    },
    #[command(about = say!("cli.let_a_webspace_in_on_this_home"))]
    LetIn {
        #[arg(help = say!("cli.the_sealed_webspace"))]
        file: PathBuf,
        #[arg(help = say!("cli.do_not_ask"))]
        #[arg(long)]
        yes: bool,
    },
    #[command(about = say!("cli.take_a_members_key_or_an_operators_list_of"))]
    AddKey {
        #[arg(help = say!("cli.the_file_from_the_operator"))]
        file: PathBuf,
    },
    #[command(about = say!("cli.show_the_webspaces_that_people_built_and_that"))]
    Show,
    #[command(about = say!("cli.end_the_stay_of_a_webspace_and_destroy_its"))]
    End {
        #[arg(help = say!("cli.its_name"))]
        name: String,
    },
    #[command(about = say!("cli.walk_through_a_whole_stay_in_a_folder_of_its"))]
    Try {
        #[arg(help = say!("cli.the_program_a_wasm_file_that_is_not_sealed"))]
        program: PathBuf,
        #[arg(help = say!("cli.the_description_about_json"))]
        #[arg(long)]
        about: PathBuf,
    },
}

fn read(path: &Path) -> Result<Vec<u8>> {
    let size = std::fs::metadata(path).with_context(|| path.display().to_string())?;
    ensure!(size.len() <= 1024 * 1024, "{} is too large", path.display());
    Ok(std::fs::read(path)?)
}

/// A file that is not there yet.
fn write_new(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = std::fs::File::create_new(path)
        .with_context(|| format!("{} cannot be made", path.display()))?;
    Ok(file.write_all(bytes)?)
}

fn own_key() -> Result<PublisherKey> {
    crate::security_cmd::ask_for_signing_keys_here();
    open_publisher_key(&publisher_key_data_dir()?)
}

fn now() -> Result<u64> {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?;
    Ok(now.as_secs())
}

/// The WebSpace in `path`, if this person is its operator.
fn own_space(path: &Path, key: &PublisherKey) -> Result<Sealed> {
    let sealed = Sealed::read(read(path)?)?;
    ensure!(
        sealed.operator == key.did(),
        "{} was sealed with another key, so you are not its operator",
        path.display()
    );
    Ok(sealed)
}

fn describe(sealed: &Sealed) {
    let about = &sealed.about;
    println!("{} ({}://)", about.title, about.name);
    if !about.about.is_empty() {
        println!("  {}", about.about);
    }
    for (address, place) in about.all_places() {
        println!("  {address}: {}. {}", place.title, place.rules);
    }
    tell!("cli.operator_operator", operator = sealed.operator);
}

pub(crate) async fn run(command: BuiltCommand) -> Result<()> {
    let home = default_data_dir();
    let without_switch = matches!(
        command,
        BuiltCommand::Show | BuiltCommand::End { .. } | BuiltCommand::Try { .. }
    );
    if !without_switch && !is_on(&home) {
        bail!(
            say!("cli.webspaces_that_people_build_are_switched_off"),
            SWITCH = SWITCH
        );
    }
    match command {
        BuiltCommand::New { name, dir } => {
            let folder = kit::new_project(dir.as_deref().unwrap_or(Path::new(".")), &name)?;
            tell!(
                "cli.made_folder_its_readme_md_says_what_comes",
                folder = folder.display()
            );
        }
        BuiltCommand::Seal {
            program,
            about,
            out,
        } => {
            let key = own_key()?;
            let sealed = Sealed::seal(&read(&program)?, &read(&about)?, key.signing_key())?;
            write_new(&out, &sealed)?;
            describe(&Sealed::read(sealed)?);
            tell!("cli.sealed_out", out = out.display());
        }
        BuiltCommand::Publish { space, version } => {
            let sealed = own_space(&space, &own_key()?)?;
            let work = tempfile::tempdir()?;
            let folder = work.path().join("webspace");
            offer::folder_for(&sealed, &version, &folder)?;
            describe(&sealed);
            crate::capsule_publish_cmd::signed(folder, None)?;
        }
        BuiltCommand::GiveKey {
            space,
            to,
            name,
            places,
            may,
            days,
            out,
        } => {
            let key = own_key()?;
            let sealed = own_space(&space, &key)?;
            for place in &places {
                let known = sealed.about.place(place).is_some();
                ensure!(known, "{} has no place {place}", sealed.about.name);
            }
            let may: Result<Vec<May>> = may.iter().map(|may| may_named(may)).collect();
            let wish = KeyFor {
                space: &sealed.about.name,
                holder: &to,
                name: &name,
                places: match places.is_empty() {
                    true => vec![EVERYWHERE.into()],
                    false => places,
                },
                may: may?,
                from: now()?,
                days,
            };
            let (made, file) = MemberKey::give(key.signing_key(), wish)?;
            write_new(&out, &file)?;
            tell!(
                "cli.key_id_for_name_out",
                id = made.id,
                name = name,
                out = out.display()
            );
            tell!("cli.keep_its_number_you_need_it_to_take_the_key");
        }
        BuiltCommand::TakeBack {
            space,
            number,
            keys,
            out,
        } => {
            let key = own_key()?;
            let sealed = own_space(&space, &key)?;
            let list = TakenBack::next(key.signing_key(), &sealed.about.name, number, keys)?;
            write_new(&out, &list)?;
            tell!(
                "cli.list_number_out_give_it_to_every_home_that",
                number = number,
                out = out.display()
            );
        }
        BuiltCommand::LetIn { file, yes } => {
            let sealed = Sealed::read(read(&file)?)?;
            describe(&sealed);
            println!();
            tell!("cli.it_is_a_guest_here_it_gets_one_sealed_space");
            tell!("cli.end_its_stay_or_home_stops_members_keep_their");
            tell!("cli.the_signature_says_who_made_it_not_that_it_is");
            if !yes {
                let name = &sealed.about.name;
                print!("{}", said!("cli.write_name_to_let_it_in", name = name));
                std::io::stdout().flush()?;
                let mut answer = String::new();
                std::io::stdin().read_line(&mut answer)?;
                ensure!(answer.trim() == name, "not let in");
            }
            files::let_in(&home, &sealed, now()?)?;
            tell!("cli.let_in_home_opens_it_in_a_moment_or_when_it");
        }
        BuiltCommand::AddKey { file } => {
            let bytes = read(&file)?;
            if TakenBack::is_meant(&bytes) {
                let list = files::take_back(&home, &bytes)?;
                tell!(
                    "cli.space_ids_keys_are_no_longer_good",
                    space = list.space,
                    ids = list.ids.len()
                );
                return Ok(());
            }
            let key = files::add_key(&home, &bytes)?;
            tell!(
                "cli.name_has_a_key_to_space_now",
                name = key.name,
                space = key.space
            );
        }
        BuiltCommand::Show => show(&home)?,
        BuiltCommand::End { name } => {
            match files::end(&home, &name)? {
                true => tell!(
                    "cli.the_stay_of_name_is_over_home_destroys_its",
                    name = name
                ),
                false => tell!("cli.name_is_not_a_guest_here_now", name = name),
            }
            tell!("cli.what_members_put_in_is_still_in_their_own", name = name);
        }
        BuiltCommand::Try { program, about } => {
            let (program, about) = (read(&program)?, read(&about)?);
            walk::walk(&home, &program, &about, &mut |line| println!("{line}")).await?;
            tell!("cli.every_step_was_as_said");
        }
    }
    Ok(())
}

/// A guest answers before Home's own WebSpaces, so a mount with its name would
/// not be seen.
pub(crate) fn check_name_is_free(name: &str) -> Result<()> {
    let home = default_data_dir();
    ensure!(
        !is_on(&home) || !files::is_let_in(&home, name)?,
        say!("cli.a_webspace_that_people_built_is_here_with_the"),
        name = name
    );
    Ok(())
}

fn may_named(name: &str) -> Result<May> {
    Ok(match name {
        "read" => May::Read,
        "add" => May::Add,
        "remove" => May::Remove,
        _ => bail!(
            say!("cli.a_member_may_read_add_or_remove_and_not_name"),
            name = name
        ),
    })
}

fn show(home: &Path) -> Result<()> {
    if !is_on(home) {
        tell!(
            "cli.webspaces_that_people_build_are_switched_off_2",
            SWITCH = SWITCH
        );
    }
    let known = files::known(home)?;
    if known.is_empty() {
        tell!("cli.none_is_known_on_this_home");
    }
    for name in known {
        println!();
        match files::let_in_as(home, &name)? {
            Some(let_in) => {
                match files::space(home, &let_in) {
                    Ok(sealed) => describe(&sealed),
                    Err(error) => println!("{name}: {error}"),
                }
                for key in files::keys(home, &let_in, now()?)? {
                    tell!(
                        "cli.key_id_name_places",
                        id = key.id,
                        name = key.name,
                        places = key.places.join(", ")
                    );
                }
            }
            None => tell!("cli.name_is_not_a_guest_now", name = name),
        }
        if let Some(note) = files::last_note(home, &name) {
            println!("  {note}");
        }
    }
    Ok(())
}
