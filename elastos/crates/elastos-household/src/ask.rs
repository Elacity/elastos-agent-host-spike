//! How a keeper asks the door something: one line of JSON there, one back.
//!
//! The start gives each keeper a secret of its own, so the door knows from
//! which place a question comes. What a person decides is signed with their own
//! key as well, so a keeper alone decides nothing.

use crate::card::Signed;
use crate::folder::Folder;
use crate::record::Stay;
use crate::Said;
use anyhow::{Context as _, Result};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::UnixStream;

const MAX_LINE: u64 = 64 * 1024;

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case", tag = "ask")]
pub enum Ask {
    /// What everybody may know about this place.
    Place,
    /// Whether this invitation still lets somebody in here.
    Invitation {
        code: String,
    },
    MoveIn {
        code: String,
        person_id: String,
        name: String,
        public_key: String,
    },
    Request {
        signed: Signed,
    },
}

/// What the door knows about one place.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AboutPlace {
    pub person_id: Option<String>,
    pub stay: Option<Stay>,
    pub ends_at: Option<u64>,
    pub next_request: u64,
    /// This person may ask for somebody new.
    pub first: bool,
    pub others: Vec<Neighbour>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Neighbour {
    pub place: u8,
    pub name: String,
    pub stay: Stay,
    pub ends_at: Option<u64>,
    /// Still an invitation: nobody has moved in.
    pub invited: bool,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub enum Answer {
    Place(AboutPlace),
    Invitation {
        name: String,
        stay: Stay,
    },
    /// A new invitation: where to go, and the code.
    Invited {
        place: u8,
        code: String,
    },
    Done,
    /// For the person who asked.
    Refused(String),
    /// The reason is in the door's log.
    Failed,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Line {
    pub secret: String,
    pub ask: Ask,
}

/// One question and its answer.
pub async fn ask(folder: &Folder, secret: &str, ask: Ask) -> Result<Answer> {
    let mut stream = UnixStream::connect(folder.meeting_point())
        .await
        .context("the door of the household does not answer")?;
    let line = Line {
        secret: secret.to_owned(),
        ask,
    };
    write_line(&mut stream, &line).await?;
    match read_line(&mut stream).await? {
        Answer::Refused(sentence) => Err(Said(sentence).into()),
        Answer::Failed => anyhow::bail!("the door of the household could not do this"),
        answer => Ok(answer),
    }
}

pub(crate) async fn write_line(stream: &mut UnixStream, value: &impl Serialize) -> Result<()> {
    let mut line = zeroize::Zeroizing::new(serde_json::to_vec(value)?);
    line.push(b'\n');
    stream.write_all(&line).await?;
    Ok(())
}

pub(crate) async fn read_line<T: serde::de::DeserializeOwned>(
    stream: &mut UnixStream,
) -> Result<T> {
    let mut line = zeroize::Zeroizing::new(Vec::new());
    BufReader::new(stream.take(MAX_LINE))
        .read_until(b'\n', &mut line)
        .await?;
    Ok(serde_json::from_slice(&line)?)
}
