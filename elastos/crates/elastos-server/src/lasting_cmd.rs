//! `elastos lasting`: a copy of an app that needs nobody to be opened again.
use std::path::PathBuf;

use clap::Subcommand;
use elastos_server::lasting::{self, Checked};
use elastos_server::{app_install, ask_publisher, stage_cmd};

#[derive(Subcommand)]
pub enum LastingCommand {
    #[command(about = say!("cli.put_an_installed_app_with_its_signatures_into"))]
    Keep {
        #[arg(help = say!("cli.name_of_the_installed_app"))]
        name: String,

        #[arg(help = say!("cli.its_publisher_when_two_installed_apps_have"))]
        #[arg(long)]
        publisher: Option<String>,

        #[arg(help = say!("cli.the_folder_in_which_the_new_one_is_made"))]
        #[arg(long, default_value = ".")]
        into: PathBuf,
    },
    #[command(about = say!("cli.check_a_kept_app_on_this_computer_alone"))]
    Check {
        #[arg(help = say!("cli.folder_made_by_elastos_lasting_keep"))]
        folder: PathBuf,
    },
    #[command(about = say!("cli.check_a_kept_app_and_install_it_in_the"))]
    Open {
        #[arg(help = say!("cli.folder_made_by_elastos_lasting_keep"))]
        folder: PathBuf,
    },
    #[command(about = say!("cli.say_what_home_knows_about_the_makers_of_the"))]
    List,
}

pub async fn run(command: LastingCommand) -> anyhow::Result<()> {
    let data_dir = elastos_server::sources::default_data_dir();
    lasting::require_enabled(&data_dir)?;
    match command {
        LastingCommand::Keep {
            name,
            publisher,
            into,
        } => {
            let kept = lasting::keep(&data_dir, &name, publisher.as_deref(), &into)?;
            tell!("cli.kept_in_folder", folder = kept.folder.display());
            tell!("cli.the_files_that_you_saved_with_the_app_are_not");
        }
        LastingCommand::Check { folder } => say(&lasting::check(&folder)?),
        LastingCommand::Open { folder } => {
            let app = lasting::check(&folder)?;
            say(&app);
            open(&data_dir, &app).await?;
        }
        LastingCommand::List => {
            let lines = lasting::list(&data_dir)?;
            if lines.is_empty() {
                tell!("cli.no_app_of_another_maker_is_installed");
            }
            for line in lines {
                println!("{line}");
            }
        }
    }
    Ok(())
}

fn say(app: &Checked) {
    println!("{} {}", app.name, app.version);
    tell!("cli.the_files_are_whole_and_the_makers_signature");
    tell!("cli.this_elastos_has_every_interface_that_the_app");
    tell!("cli.makers_key_maker_key", maker_key = app.maker_key);
    match app.leans_on.as_slice() {
        [] => tell!("cli.it_needs_nobody_else"),
        others => others.iter().for_each(|other| println!("  {other}")),
    }
}

/// The same way as `stage-bundle` and `capsule install`: every check and both
/// approvals of the owner are theirs.
async fn open(data_dir: &std::path::Path, app: &Checked) -> anyhow::Result<()> {
    let runtime = crate::create_runtime(data_dir.join("storage")).await?;
    let own = [(app.files.clone(), app.signature.clone())];
    for (files, signature) in app.needs.iter().chain(&own) {
        app_install::check_folder(data_dir, files)?;
        let stored = stage_cmd::stage_bundle(&runtime, data_dir, files, signature).await;
        if let Err(refusal) = stored {
            ask_publisher::after_stage_refusal(&runtime, data_dir, files, signature, &refusal)
                .await?;
            return Err(refusal.into());
        }
    }
    if crate::app_cmd::installed(&app.cid).await?.is_some() {
        tell!("cli.installed_open_name_in_home", name = app.name);
    }
    Ok(())
}
