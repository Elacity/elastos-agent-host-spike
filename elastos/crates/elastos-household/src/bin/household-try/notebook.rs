//! A person's notebook, in the place of their Home. Its text is closed with
//! their passphrase. This program keeps neither of them: whoever wants to read
//! or write says the passphrase, and only the person's own page remembers it.

use anyhow::{Context as _, Result};
use axum::extract::State;
use axum::http::{header, HeaderMap};
use axum::routing::{get, post};
use axum::{Json, Router};
use elastos_household::closed::{key_of_passphrase, random, Closed, Key};
use elastos_household::code::Code;
use elastos_household::home::{Homes, Program};
use elastos_household::{folder, need, say, web};
use serde::Deserialize;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

const ABOUT: &[u8] = b"household-try notebook";
const FIRST: &str = "household-try-first";

pub struct Notebooks;

impl Homes for Notebooks {
    fn share_program(&self, to: &Path) -> Result<PathBuf> {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::create_dir_all(to)?;
        let (new, program) = (to.join("new"), to.join("household-try"));
        std::fs::copy(std::env::current_exe()?, &new)?;
        // Everybody in the household runs it. Only the system can change it.
        for path in [to, &new] {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))?;
        }
        std::fs::rename(new, &program)?;
        Ok(program)
    }

    fn make(&self, folder: &Path, _shared: Option<&Path>, passphrase: &str) -> Result<()> {
        std::fs::create_dir(folder)?;
        std::fs::write(folder.join("program"), "the same in every notebook")?;
        std::fs::write(folder.join(FIRST), "")?;
        // Nobody has this first key yet.
        self.first_key(folder, 0)?;
        let salt: [u8; 16] = random();
        let key = key_of_passphrase(passphrase, &salt)?;
        folder::write(
            &folder.join("notes.json"),
            &Closed::close(&key, &salt, ABOUT, b"")?,
        )
    }

    fn is_new(&self, folder: &Path) -> Result<bool> {
        Ok(folder.join(FIRST).exists())
    }

    fn first_key(&self, folder: &Path, _port: u16) -> Result<Option<String>> {
        if !self.is_new(folder)? {
            return Ok(None);
        }
        let key = Code::random().shown().to_string();
        std::fs::write(folder.join(FIRST), &key)?;
        Ok(Some(format!(
            "{FIRST}={key}; Path=/; HttpOnly; SameSite=Strict"
        )))
    }

    fn program(&self, folder: &Path, port: u16) -> Result<Program> {
        let mut command = Command::new(std::env::current_exe()?);
        command.arg("notebook").arg(folder).arg(port.to_string());
        Ok(Program {
            command,
            held: None,
        })
    }

    fn page(&self) -> &'static str {
        ""
    }

    fn has_recovery_kit(&self) -> bool {
        false
    }

    fn program_parts(&self) -> Vec<PathBuf> {
        vec!["program".into()]
    }
}

struct Notebook {
    file: PathBuf,
    /// Here until somebody has opened this notebook.
    first: PathBuf,
}

#[derive(Deserialize)]
struct Typed {
    text: String,
}

#[derive(Deserialize)]
struct Written {
    passphrase: String,
    text: String,
}

type Here = State<Arc<Notebook>>;

impl Notebook {
    /// Whether this browser may open it: any browser, except the first time.
    fn admits(&self, headers: &HeaderMap) -> Result<()> {
        let Ok(first) = std::fs::read_to_string(&self.first) else {
            return Ok(());
        };
        let own = format!("{FIRST}={first}");
        let cookies = headers
            .get(header::COOKIE)
            .and_then(|all| all.to_str().ok());
        need(
            cookies.is_some_and(|all| all.split(';').any(|one| one.trim() == own)),
            "Nobody has opened this notebook yet. The first time, open it from your place.",
        )
    }

    /// The key, its salt and the text.
    fn open(&self, headers: &HeaderMap, passphrase: &str) -> Result<(Key, Vec<u8>, String)> {
        self.admits(headers)?;
        let closed: Closed = folder::read(&self.file)?.context("the notebook is gone")?;
        let salt = closed.salt()?;
        let key = key_of_passphrase(passphrase, &salt)?;
        let Some(text) = closed.open(&key, ABOUT)? else {
            return say("This passphrase does not open this notebook.");
        };
        let text = String::from_utf8(text.to_vec())?;
        match std::fs::remove_file(&self.first) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
            _ => Ok((key, salt, text)),
        }
    }

    fn save(&self, headers: &HeaderMap, written: &Written) -> Result<()> {
        let (key, salt, _) = self.open(headers, &written.passphrase)?;
        folder::write(
            &self.file,
            &Closed::close(&key, &salt, ABOUT, written.text.as_bytes())?,
        )
    }
}

pub async fn run(words: Vec<String>) -> Result<()> {
    let [folder, port] = &words[..] else {
        anyhow::bail!("notebook FOLDER PORT");
    };
    let port = port.parse()?;
    let listeners = web::listen(port).await?;
    let notebook = Arc::new(Notebook {
        file: Path::new(folder).join("notes.json"),
        first: Path::new(folder).join(FIRST),
    });
    let pages = Router::new()
        .route(
            "/",
            get(|| async { web::page_file(web::HTML, include_str!("notebook.html")) }),
        )
        .route(
            "/notebook.js",
            get(|| async { web::page_file(web::SCRIPT, include_str!("notebook.js")) }),
        )
        .route(
            "/shared.js",
            get(|| async { web::page_file(web::SCRIPT, web::SHARED) }),
        )
        .route(
            "/household.css",
            get(|| async { web::page_file(web::STYLE, web::SHEET) }),
        )
        .route(
            "/api/open",
            post(
                |State(book): Here, headers: HeaderMap, Json(body): Json<Typed>| async move {
                    let opened = book.open(&headers, &body.text);
                    web::answer(opened.map(|(_, _, text)| json!({"text": text})))
                },
            ),
        )
        .route(
            "/api/save",
            post(
                |State(book): Here, headers: HeaderMap, Json(body): Json<Written>| async move {
                    web::answer(book.save(&headers, &body))
                },
            ),
        )
        .with_state(notebook);
    let (stop, stopped) = tokio::sync::watch::channel(false);
    tokio::spawn(async move {
        let mut asked =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).unwrap();
        tokio::select! {
            _ = asked.recv() => {}
            _ = tokio::signal::ctrl_c() => {}
        }
        let _ = stop.send(true);
    });
    web::serve(listeners, port, pages, stopped).await
}
