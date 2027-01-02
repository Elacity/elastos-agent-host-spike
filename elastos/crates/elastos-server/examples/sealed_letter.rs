//! What a connection can read of a letter, with sealing and without it.
//!
//! Start it with your own words, and look for them yourself:
//!
//! ```text
//! cargo run -p elastos-server --example sealed_letter -- "meet me at the harbour" "Divorce papers.pdf"
//! ```
//!
//! Anna writes to Ben. Between their Homes is a connection that keeps every
//! byte it is given. Home's own sealing is used here, the same code that a
//! Home runs; the two Homes around it are only a few lines. The page is
//! `docs/SEALED_CONNECTION.md`.

use std::io;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};

use ed25519_dalek::SigningKey;
use elastos_server::sealed::letter::{self, Letter};
use elastos_server::sealed::stream::{self, Arrived};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _, DuplexStream, WriteHalf};

/// The connection. It carries what it is given, and keeps all of it.
struct KeepsEverything {
    line: WriteHalf<DuplexStream>,
    kept: Arc<Mutex<Vec<u8>>>,
}

impl AsyncWrite for KeepsEverything {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        let carried = Pin::new(&mut self.line).poll_write(cx, bytes);
        if let Poll::Ready(Ok(count)) = carried {
            self.kept.lock().unwrap().extend_from_slice(&bytes[..count]);
        }
        carried
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.line).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.line).poll_shutdown(cx)
    }
}

/// A key that somebody signs with. Its public half is their ID.
fn new_key() -> anyhow::Result<SigningKey> {
    let mut seed = [0u8; 32];
    getrandom::getrandom(&mut seed).map_err(|error| anyhow::anyhow!("{error}"))?;
    Ok(SigningKey::from_bytes(&seed))
}

struct Homes {
    annas: SigningKey,
    bens: SigningKey,
    /// Ben himself. Cleo lives in the same Home.
    ben: SigningKey,
    cleo: SigningKey,
}

/// Anna's letter goes to Ben's Home. Gives back what arrived there, and what
/// the connection kept.
async fn send(homes: &Homes, message: &Value, sealed: bool) -> anyhow::Result<(Value, Vec<u8>)> {
    let (near, far) = tokio::io::duplex(1 << 20);
    let kept = Arc::new(Mutex::new(Vec::new()));
    let (near_read, line) = tokio::io::split(near);
    let mut connection = KeepsEverything {
        line,
        kept: kept.clone(),
    };
    let (far_read, far_write) = tokio::io::split(far);
    let mut arrived = Vec::new();
    if sealed {
        // First for Ben, then for his Home.
        let ben = public(&homes.ben);
        let (letter, _) = letter::seal(&ben, "example", &serde_json::to_vec(message)?)?;
        let bens_home = public(&homes.bens);
        let (mut ask, _) = stream::call(connection, near_read, &homes.annas, &bens_home)?;
        ask.write_all(&serde_json::to_vec(&letter)?).await?;
        ask.shutdown().await?;
        let caller = public(&homes.annas);
        let answer = stream::answer(far_write, far_read, &homes.bens, &caller).await?;
        let Arrived::Sealed(_, mut asked) = answer else {
            anyhow::bail!("a sealed stream arrives as one");
        };
        asked.read_to_end(&mut arrived).await?;
    } else {
        connection.write_all(&serde_json::to_vec(message)?).await?;
        connection.shutdown().await?;
        let mut asked = far_read;
        asked.read_to_end(&mut arrived).await?;
    }
    let kept = kept.lock().unwrap().clone();
    Ok((serde_json::from_slice(&arrived)?, kept))
}

fn public(key: &SigningKey) -> ed25519_dalek::VerifyingKey {
    key.verifying_key()
}

/// What Home does with it: into the folder of the app that it is for.
fn keep_for_the_app(home: &Path, message: &Value) -> anyhow::Result<PathBuf> {
    let folder = home.join("Users/ben/.AppData/letters/Received");
    std::fs::create_dir_all(&folder)?;
    let file = folder.join("1.json");
    std::fs::write(&file, serde_json::to_vec_pretty(message)?)?;
    Ok(file)
}

/// Whether the words are in there, as they are or as a message writes them.
fn look(kept: &[u8], for_what: &str) -> bool {
    let written = json!(for_what).to_string();
    let written = &written[1..written.len() - 1];
    [for_what, written].iter().any(|words| {
        kept.windows(words.len().max(1))
            .any(|part| part == words.as_bytes())
    })
}

fn show(kept: &[u8], words: &str, file: &str) -> (bool, bool) {
    let start: String = kept
        .iter()
        .take(150)
        .map(|byte| match byte {
            b' '..=b'~' => *byte as char,
            _ => '.',
        })
        .collect();
    let found = (look(kept, words), look(kept, file));
    let say = |found: bool| if found { "FOUND" } else { "not there" };
    println!("  it kept {} bytes, and they start like this:", kept.len());
    println!("    {start}");
    println!("  \"{words}\": {}", say(found.0));
    println!("  \"{file}\": {}", say(found.1));
    found
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> anyhow::Result<()> {
    let mut given = std::env::args().skip(1).filter(|text| !text.is_empty());
    let words = given.next().unwrap_or("meet me at the old harbour".into());
    let file = given.next().unwrap_or("Divorce papers.pdf".into());
    let homes = Homes {
        annas: new_key()?,
        bens: new_key()?,
        ben: new_key()?,
        cleo: new_key()?,
    };
    let message = json!({"from": "Anna", "words": words, "file": file});

    println!("Anna writes to Ben, and the connection keeps everything.\n");
    println!("Without sealing:");
    let (_, kept) = send(&homes, &message, false).await?;
    anyhow::ensure!(
        show(&kept, &words, &file) == (true, true),
        "it keeps nothing"
    );

    println!("\nWith sealing:");
    let (letter, kept) = send(&homes, &message, true).await?;
    let found = show(&kept, &words, &file);
    anyhow::ensure!(
        found == (false, false),
        "the connection can read the letter"
    );

    println!("\nAt Ben's Home:");
    let letter: Letter = serde_json::from_value(letter)?;
    for (who, key) in [
        ("Cleo, who lives in the same Home,", &homes.cleo),
        ("the Home itself, with its own key,", &homes.bens),
    ] {
        anyhow::ensure!(letter::open(key, "example", &letter).is_err());
        println!("  {who} cannot open it");
    }
    let (opened, _) = letter::open(&homes.ben, "example", &letter)?;
    let opened: Value = serde_json::from_slice(&opened)?;
    anyhow::ensure!(opened == message, "Ben got something else");
    let folder = tempfile::tempdir()?;
    let place = keep_for_the_app(folder.path(), &opened)?;
    let place = place.strip_prefix(folder.path())?.display().to_string();
    println!("  Ben reads: {}", opened["words"]);
    println!("  and his app finds it in its own folder: {place}");
    Ok(())
}
