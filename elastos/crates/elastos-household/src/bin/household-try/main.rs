//! A household to try, without an installed ElastOS. Everything is real except
//! the Homes: each person gets a small notebook instead of a whole Home.
//!
//! `examples/household/README.md` shows what to do with it.

#[cfg(not(unix))]
fn main() {
    eprintln!("A household needs a Mac or Linux.");
    std::process::exit(2);
}

#[cfg(unix)]
mod notebook;

#[cfg(unix)]
#[tokio::main]
async fn main() -> std::process::ExitCode {
    let mut words = std::env::args().skip(1).collect::<Vec<_>>();
    let word = if words.first().is_some_and(|word| !word.starts_with('-')) {
        words.remove(0)
    } else {
        "start".into()
    };
    let result = match word.as_str() {
        "start" => start(words).await,
        "door" => elastos_household::start::door_program().await,
        "keep" => {
            let homes = std::sync::Arc::new(notebook::Notebooks);
            elastos_household::start::keeper_program(homes).await
        }
        "notebook" => notebook::run(words).await,
        "open" => open(words),
        _ => Err(anyhow::anyhow!("unknown word {word}\n\n{USAGE}")),
    };
    match result {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error:#}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(unix)]
const USAGE: &str = "household-try [--folder DIR] [--port 8100] [--places 6] [--first-account 60600]
household-try open FILE NEW-FOLDER    opens the file of somebody who left; the passphrase or paper code comes on a line";

#[cfg(unix)]
async fn start(words: Vec<String>) -> anyhow::Result<()> {
    use elastos_household::start::{Options, Ports};
    let mut options = Options {
        folder: std::env::temp_dir().join("household-try"),
        places: 6,
        ports: Ports::new(8100)?,
        first_account: elastos_household::account::FIRST,
        program: vec![std::env::current_exe()?.into()],
    };
    let mut words = words.into_iter();
    while let Some(word) = words.next() {
        let value = words
            .next()
            .ok_or_else(|| anyhow::anyhow!("{word} needs a value\n\n{USAGE}"))?;
        match word.as_str() {
            "--folder" => options.folder = std::path::absolute(value)?,
            "--port" => options.ports = Ports::new(value.parse()?)?,
            "--places" => options.places = value.parse()?,
            "--first-account" => options.first_account = value.parse()?,
            _ => anyhow::bail!("unknown option {word}\n\n{USAGE}"),
        }
    }
    elastos_household::start::run(options, &notebook::Notebooks, |text| println!("{text}\n")).await
}

#[cfg(unix)]
fn open(words: Vec<String>) -> anyhow::Result<()> {
    let [file, folder] = &words[..] else {
        anyhow::bail!("{USAGE}");
    };
    let name = elastos_household::space_file::whose(file.as_ref())?;
    eprintln!("The passphrase of {name}, or the code on their paper:");
    let mut line = zeroize::Zeroizing::new(String::new());
    std::io::stdin().read_line(&mut line)?;
    let secret = line.trim_end_matches(['\r', '\n']);
    elastos_household::space_file::open_into(file.as_ref(), folder.as_ref(), secret)?;
    println!("The space of {name} is in {folder}");
    Ok(())
}
