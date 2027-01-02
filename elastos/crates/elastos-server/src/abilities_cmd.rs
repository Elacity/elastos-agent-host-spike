//! `elastos abilities`: what the owner does with parts that describe
//! themselves, and the door for an AI's helper.

use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::sync::Arc;

use elastos_abilities::sheet::{to_json, Value};
use elastos_abilities::{sentence, Abilities, Tools, Who};
use elastos_server::abilities::{add, open, this_home, RunningHome};
use elastos_server::abilities_page::ShownPage;
use elastos_server::runtime_control::until_home_locks_or_ends;
use elastos_server::sources::default_data_dir;

#[derive(clap::Subcommand)]
pub enum AbilitiesCommand {
    #[command(about = say!("cli.show_every_part_where_its_results_come_from"))]
    List {
        #[arg(help = say!("cli.everything_home_knows_as_json"))]
        #[arg(long)]
        json: bool,
    },
    #[command(about = say!("cli.take_in_a_signed_part_nobody_but_you_may_use"))]
    Add {
        folder: PathBuf,
        #[arg(help = say!("cli.the_signature_file_without_it_sig_json"))]
        #[arg(long)]
        signature: Option<PathBuf>,
        #[arg(help = say!("cli.the_one_folder_of_this_computer_that_the_part"))]
        #[arg(long)]
        reads: Option<PathBuf>,
    },
    #[command(about = say!("cli.say_what_the_owner_of_another_home_needs_from"))]
    Here {
        #[arg(help = say!("cli.also_save_where_this_home_is_for_a_home_that"))]
        #[arg(long)]
        save: Option<PathBuf>,
    },
    #[command(about = say!("cli.add_what_another_home_lets_this_one_use"))]
    Connect {
        #[arg(help = say!("cli.its_identity_from_elastos_abilities_here"))]
        home: String,
        #[arg(help = say!("cli.what_you_call_that_home"))]
        #[arg(long)]
        name: String,
        #[arg(help = say!("cli.the_file_that_it_saved_when_this_home_does"))]
        #[arg(long)]
        address: Option<PathBuf>,
    },
    #[command(about = say!("cli.let_an_app_an_ais_helper_or_another_home_use"))]
    Allow {
        part: String,
        #[arg(help = say!("cli.the_name_of_an_app_here_agent_or_home"))]
        #[arg(long)]
        to: String,
        #[arg(help = say!("cli.one_ability_of_the_part_without_it_all_of"))]
        #[arg(long)]
        ability: Option<String>,
        #[arg(help = say!("cli.an_action_by_name_repeated_for_more_without"))]
        #[arg(long = "action")]
        actions: Vec<String>,
        #[arg(help = say!("cli.the_name_under_which_it_sees_the_part"))]
        #[arg(long)]
        label: Option<String>,
    },
    #[command(about = say!("cli.end_a_permission_at_once"))]
    TakeBack {
        part: String,
        #[arg(long)]
        from: String,
    },
    #[command(about = say!("cli.use_a_part_yourself"))]
    Use {
        part: String,
        #[arg(help = say!("cli.or_not_needed_when_there_is_one"))]
        what: Option<String>,
        #[arg(help = say!("cli.what_the_action_takes_as_a_json_object"))]
        #[arg(long, default_value = "{}")]
        input: String,
        #[arg(help = say!("cli.where_to_save_a_picture_or_data"))]
        #[arg(long)]
        save: Option<PathBuf>,
    },
    #[command(about = say!("cli.take_a_part_out_with_every_permission_for_it"))]
    Remove { part: String },
    #[command(about = say!("cli.show_who_used_what"))]
    Record {
        #[arg(long, default_value_t = 20)]
        last: usize,
    },
    #[command(about = say!("cli.open_the_page_that_shows_all_of_this"))]
    Show {
        #[arg(long, default_value_t = 0)]
        port: u16,
        #[arg(help = say!("cli.print_the_address_and_open_no_browser"))]
        #[arg(long)]
        no_open: bool,
    },
    #[command(about = say!("cli.answer_an_ai_program_on_standard_input_and"))]
    Helper { name: String },
}

/// The person names an app as the list shows it.
fn who(parts: &Abilities, text: &str) -> anyhow::Result<Who> {
    if let Ok(who) = text.parse() {
        return Ok(who);
    }
    let book = parts.book().map_err(anyhow::Error::msg)?;
    let part = book.named(text).map_err(anyhow::Error::msg)?;
    Ok(Who::App(part.id.clone()))
}

pub async fn run(command: AbilitiesCommand) -> anyhow::Result<()> {
    let data_dir = default_data_dir();
    let parts = open(&data_dir, Box::new(RunningHome::new(&data_dir)))?;
    // A part is a program, so it runs only while Home is open.
    let runs = matches!(
        command,
        AbilitiesCommand::Add { .. }
            | AbilitiesCommand::Connect { .. }
            | AbilitiesCommand::Use { .. }
            | AbilitiesCommand::Show { .. }
            | AbilitiesCommand::Helper { .. }
    );
    if runs {
        elastos_server::runtime_control::refuse_start_while_home_is_locked(&data_dir).await?;
    }
    match command {
        AbilitiesCommand::Add {
            folder,
            signature,
            reads,
        } => {
            let part = add(&data_dir, &parts, &folder, signature, reads).await?;
            let book = parts.book().map_err(anyhow::Error::msg)?;
            let origin = part.origin(&book);
            tell!(
                "cli.added_name_words",
                name = part.name,
                words = origin.words
            );
            println!("  {}", origin.home_knows);
            println!("  {}", origin.maker_says);
            if let Some(doubt) = origin.doubt {
                tell!("cli.careful_doubt", doubt = doubt);
            }
            Ok(())
        }
        AbilitiesCommand::Here { save } => {
            let (identity, address) = this_home(&data_dir).await?;
            println!("{}", identity.trim_start_matches("did:key:"));
            if let Some(file) = save {
                std::fs::write(&file, address)?;
                tell!("cli.where_it_is_saved_in_file", file = file.display());
            }
            Ok(())
        }
        AbilitiesCommand::Show { port, no_open } => {
            let page = ShownPage::bind(parts, port).await?;
            let url = page.url();
            tell!("cli.open_this_address_on_this_computer_whoever", url = url);
            std::io::stdout().flush()?;
            if !no_open {
                crate::open_browser(&url);
            }
            let served = async {
                tokio::select! {
                    ended = page.serve() => ended,
                    _ = tokio::signal::ctrl_c() => Ok(()),
                }
            };
            until_home_locks_or_ends(&data_dir, served).await?
        }
        AbilitiesCommand::Helper { name } => {
            let tools = Tools::new(parts, &name).map_err(anyhow::Error::msg)?;
            let answers = tokio::task::spawn_blocking(move || -> anyhow::Result<()> {
                let mut out = std::io::stdout();
                for line in std::io::stdin().lock().lines() {
                    if let Some(answer) = tools.answer(&line?) {
                        writeln!(out, "{answer}")?;
                        out.flush()?;
                    }
                }
                Ok(())
            });
            until_home_locks_or_ends(&data_dir, answers).await??
        }
        command => tokio::task::spawn_blocking(move || at_once(&parts, command)).await?,
    }
}

/// The commands that ask once and end.
fn at_once(parts: &Arc<Abilities>, command: AbilitiesCommand) -> anyhow::Result<()> {
    let say = anyhow::Error::msg::<String>;
    match command {
        AbilitiesCommand::List { json: true } => {
            println!(
                "{}",
                serde_json::to_string_pretty(&parts.view().map_err(say)?)?
            );
        }
        AbilitiesCommand::List { json: false } => {
            let book = parts.book().map_err(say)?;
            if book.parts.is_empty() {
                tell!("cli.there_is_no_part_yet_add_one_with_elastos");
            }
            for part in &book.parts {
                let origin = part.origin(&book);
                println!("{}: {}", part.name, origin.words);
                println!("  {}", origin.home_knows);
                if let Some(doubt) = origin.doubt {
                    tell!("cli.careful_doubt", doubt = doubt);
                }
                for ability in &part.portrait.abilities {
                    let actions = ability.actions.iter().map(|action| action.name.as_str());
                    println!(
                        "  {}: {}",
                        ability.name,
                        actions.collect::<Vec<_>>().join(", ")
                    );
                }
                for it in book.permissions.iter().filter(|it| it.part == part.id) {
                    tell!(
                        "cli.who_may_use_it_as_label_actions",
                        who = book.name_of(&it.who),
                        label = it.label,
                        actions = it.actions.join(", ")
                    );
                }
            }
            let view = parts.view().map_err(say)?;
            for it in view["could_use"].as_array().into_iter().flatten() {
                let text = |key: &str| it[key].as_str().unwrap_or_default();
                tell!(
                    "cli.text_could_use_text_2_as_a_text_3_you_have",
                    text = text("name"),
                    text_2 = text("part_name"),
                    text_3 = text("ability")
                );
            }
        }
        AbilitiesCommand::Connect {
            home,
            name,
            address,
        } => {
            let address = address.map(std::fs::read_to_string).transpose()?;
            let address = address.as_deref().map(str::trim);
            let new = parts.connect(&home, &name, address).map_err(say)?;
            match new.as_slice() {
                [] => tell!("cli.name_shares_nothing_new_with_this_home", name = name),
                new => new
                    .iter()
                    .for_each(|part| tell!("cli.added_name", name = part.name)),
            }
        }
        AbilitiesCommand::Allow {
            part,
            to,
            ability,
            actions,
            label,
        } => {
            let who = who(parts, &to)?;
            let actions = (!actions.is_empty()).then_some(actions);
            let given = parts.allow(
                &who,
                &part,
                ability.as_deref(),
                actions.as_deref(),
                label.as_deref(),
            );
            for it in given.map_err(say)? {
                tell!(
                    "cli.to_may_use_part_as_label_actions",
                    to = to,
                    part = part,
                    label = it.label,
                    actions = it.actions.join(", ")
                );
            }
        }
        AbilitiesCommand::TakeBack { part, from } => {
            let who = who(parts, &from)?;
            match parts.take_back(&who, &part).map_err(say)? {
                0 => tell!(
                    "cli.from_had_no_permission_for_part",
                    from = from,
                    part = part
                ),
                _ => tell!(
                    "cli.from_may_not_use_part_any_more",
                    from = from,
                    part = part
                ),
            }
        }
        AbilitiesCommand::Use {
            part,
            what,
            input,
            save,
        } => {
            let input = serde_json::from_str(&input)?;
            let book = parts.book().map_err(say)?;
            let abilities = &book.named(&part).map_err(say)?.portrait.abilities;
            let (ability, action) =
                what.as_deref()
                    .map_or((None, None), |what| match what.split_once('/') {
                        Some((ability, action)) => (Some(ability), Some(action)),
                        None => (Some(what), None),
                    });
            let mut fits = abilities
                .iter()
                .filter(|it| ability.is_none_or(|name| it.name == name));
            let (Some(ability), None) = (fits.next(), fits.next()) else {
                let names: Vec<_> = abilities.iter().map(|it| it.name.as_str()).collect();
                anyhow::bail!(
                    say!("cli.say_which_ability_names"),
                    names = names.join(", ")
                );
            };
            let action = match (action, ability.actions.as_slice()) {
                (Some(action), _) => action,
                (None, [only]) => &only.name,
                (None, many) => {
                    let names: Vec<_> = many.iter().map(|it| it.name.as_str()).collect();
                    anyhow::bail!(
                        say!("cli.say_which_action_name_names"),
                        name = ability.name,
                        names = names.join(", ")
                    );
                }
            };
            for entry in parts
                .try_it(&part, &ability.name, action, &input)
                .map_err(say)?
            {
                match (&entry.value, &save) {
                    (Value::Picture(bytes) | Value::Data(bytes), Some(file)) => {
                        std::fs::write(file, bytes)?;
                        tell!(
                            "cli.name_saved_in_file",
                            name = entry.name,
                            file = file.display()
                        );
                    }
                    (Value::Picture(bytes) | Value::Data(bytes), None) => {
                        tell!(
                            "cli.name_bytes_bytes_save_keeps_them",
                            name = entry.name,
                            bytes = bytes.len()
                        );
                    }
                    _ => {
                        let value = to_json(std::slice::from_ref(&entry));
                        println!("{}: {}", entry.name, value[&entry.name]);
                    }
                }
            }
        }
        AbilitiesCommand::Remove { part } => {
            tell!(
                "cli.removed_name",
                name = parts.remove(&part).map_err(say)?.name
            );
        }
        AbilitiesCommand::Record { last } => {
            let book = parts.book().map_err(say)?;
            let mut lines = parts.latest(last).map_err(say)?;
            lines.reverse();
            for line in lines {
                println!("{} {}", line.number, sentence(&book, &line));
            }
            let (lines, wrong) = parts.check_record().map_err(say)?;
            match wrong.as_slice() {
                [] => tell!("cli.the_record_is_whole_lines_lines", lines = lines),
                wrong => tell!(
                    "cli.the_record_is_not_whole_wrong",
                    wrong = wrong.join("; ")
                ),
            }
        }
        AbilitiesCommand::Add { .. }
        | AbilitiesCommand::Here { .. }
        | AbilitiesCommand::Show { .. }
        | AbilitiesCommand::Helper { .. } => {
            unreachable!("run() does these")
        }
    }
    Ok(())
}
