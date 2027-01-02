//! `elastos service`: make a service for the Homes of other people, and see and
//! remove the ones that are on this Home.
use std::path::{Path, PathBuf};

use anyhow::Context;
use elastos_server::api::gateway::AppChange;
use elastos_server::{outside_services as services, publisher_key, service_kit};

#[derive(clap::Subcommand)]
pub enum ServiceCommand {
    #[command(about = say!("cli.create_the_project_of_a_small_service_that"))]
    Init {
        #[arg(help = say!("cli.the_services_name_small_letters_digits_and"))]
        name: String,

        #[arg(help = say!("cli.parent_directory_for_the_project_defaults_to"))]
        #[arg(long)]
        dir: Option<PathBuf>,
    },

    #[command(about = say!("cli.build_the_service_for_this_computer_and_make"))]
    Build {
        #[arg(help = say!("cli.project_directory"))]
        #[arg(default_value = ".")]
        dir: PathBuf,

        #[arg(help = say!("cli.new_folder_for_the_bundle_defaults_to_dist"))]
        #[arg(long)]
        out: Option<PathBuf>,

        #[arg(help = say!("cli.a_bundle_of_the_same_version_that_you_built"))]
        #[arg(long)]
        add: Vec<PathBuf>,
    },

    #[command(about = say!("cli.list_the_services_of_other_publishers_on_this"))]
    List,

    #[command(about = say!("cli.remove_a_service_from_the_running_home_and"))]
    Remove {
        #[arg(help = say!("cli.name_of_the_service_as_list_shows_it"))]
        name: String,

        #[arg(help = say!("cli.also_delete_the_files_that_the_service_saved"))]
        #[arg(long)]
        delete_files: bool,
    },
}

pub async fn run(command: ServiceCommand) -> anyhow::Result<()> {
    match command {
        ServiceCommand::Init { name, dir } => init(&name, dir.as_deref()),
        ServiceCommand::Build { dir, out, add } => build(&dir, out, &add),
        ServiceCommand::List => {
            let home = elastos_server::sources::default_data_dir();
            print!("{}", services::list_text(&home)?);
            Ok(())
        }
        ServiceCommand::Remove { name, delete_files } => remove(&name, delete_files).await,
    }
}

fn init(name: &str, dir: Option<&Path>) -> anyhow::Result<()> {
    let project = service_kit::init(dir.unwrap_or_else(|| Path::new(".")), name)?;
    let project = project.display();
    tell!(
        "cli.made_project_1_write_what_it_does_in_project",
        project = project,
        publisher_key_data_dir =
            publisher_key::publisher_key_path(&publisher_key::publisher_key_data_dir()?).display()
    );
    Ok(())
}

fn build(dir: &Path, out: Option<PathBuf>, add: &[PathBuf]) -> anyhow::Result<()> {
    let built = service_kit::build(dir, out.as_deref(), add)?;
    let out = built.folder.display().to_string();
    println!(
        "{}",
        serde_json::json!({
            "bundle_dir": out, "service": built.name, "computers": built.computers,
        })
    );
    tell_error!(
        "cli.an_app_asks_for_it_as_localhost_name",
        name = built.name
    );
    Ok(())
}

async fn remove(name: &str, delete_files: bool) -> anyhow::Result<()> {
    let home = elastos_server::sources::default_data_dir();
    let change = AppChange::RemoveService(services::removal_of(&home, name, delete_files)?);
    let (status, answer) = crate::app_cmd::ask_home("/api/home/services/remove", change)
        .await
        .context(say!("cli.the_service_was_not_removed"))?;
    crate::app_cmd::finish(status, &answer)
}
