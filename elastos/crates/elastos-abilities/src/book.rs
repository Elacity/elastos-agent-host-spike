//! What the owner has added and allowed. One small file, changed as a whole.

use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::files;
use crate::sandbox::Door;
use crate::sheet::{Ability, Portrait};

const NAME: &str = "book.json";
const SCHEMA: &str = "elastos.abilities.book/v1";
const MAX_BOOK: u64 = 8 * 1024 * 1024;
/// Wishes of programs that wait for the owner.
pub(crate) const MAX_WISHES: usize = 64;
pub(crate) const MAX_PARTS: usize = 256;

/// Who may use a part besides the owner. Each one gets its own permission.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(into = "String", try_from = "String")]
pub enum Who {
    /// A program of this Home, by the name of its signed files.
    App(String),
    /// An AI's helper, by the name that the owner gave it.
    Agent(String),
    /// Another Home, by its public identity.
    Home(String),
}

/// How an identity begins. A person neither reads nor types this.
const IDENTITY: &str = "did:key:";

impl std::fmt::Display for Who {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::App(id) => write!(f, "app:{id}"),
            Self::Agent(name) => write!(f, "agent:{name}"),
            Self::Home(id) => write!(f, "home:{id}"),
        }
    }
}

impl From<Who> for String {
    fn from(who: Who) -> Self {
        who.to_string()
    }
}

impl FromStr for Who {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let (kind, id) = text.split_once(':').unwrap_or_default();
        let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_');
        let short = (1..=40).contains(&id.len()) && id.chars().all(plain);
        match kind {
            "app" if (1..=128).contains(&id.len()) && id.chars().all(plain) => {
                Ok(Self::App(id.into()))
            }
            "agent" if short => Ok(Self::Agent(id.into())),
            // As `name_of` shows it.
            "home" if id.starts_with('z') => format!("home:{IDENTITY}{id}").parse(),
            "home"
                if id.len() <= 240
                    && id.starts_with("did:")
                    && id.chars().all(|c| c.is_ascii_graphic()) =>
            {
                Ok(Self::Home(id.into()))
            }
            _ => Err(format!(
                "{text:?} is not app:<id>, agent:<name> or home:<identity>"
            )),
        }
    }
}

impl TryFrom<String> for Who {
    type Error = String;

    fn try_from(text: String) -> Result<Self, String> {
        text.parse()
    }
}

/// Where the results come from, in one word.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Comes {
    MadeUp,
    ThisComputer,
    OtherParts,
    OtherHome,
}

impl Comes {
    pub fn words(self) -> &'static str {
        match self {
            Self::MadeUp => "made by a program",
            Self::ThisComputer => "from this computer",
            Self::OtherParts => "put together from other parts",
            Self::OtherHome => "from another Home",
        }
    }

    /// The same when another Home says it about its own part.
    pub(crate) fn words_of_a_home(self) -> &'static str {
        match self {
            Self::ThisComputer => "from its own computer",
            Self::OtherHome => "from a Home behind it",
            other => other.words(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum Place {
    /// On this computer, in the sandbox.
    Here {
        /// The fingerprint of the program's bytes.
        program: String,
        doors: Vec<Door>,
        /// The publisher whose signature was checked.
        signer: String,
        folder: Option<PathBuf>,
    },
    /// On another Home. This Home has only the description and the handle.
    There {
        home: String,
        home_name: String,
        handle: String,
        /// What that Home says about it.
        comes: Comes,
        /// Where the owner said that Home is, for one that is not found by itself.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        address: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Part {
    pub id: String,
    /// What the owner calls it. No two parts have the same name.
    pub name: String,
    pub added: u64,
    pub portrait: Portrait,
    pub place: Place,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Permission {
    pub who: Who,
    pub part: String,
    /// The fingerprint of the ability.
    pub ability: String,
    pub actions: Vec<String>,
    /// The only name of the part that this program sees.
    pub label: String,
    pub handle: String,
    pub since: u64,
}

/// A program looked for an ability that nobody has allowed it yet.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Wish {
    pub who: Who,
    pub ability: Ability,
    pub since: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Book {
    schema: String,
    /// Makes the handles of this Home unlike those of any other.
    secret: String,
    pub parts: Vec<Part>,
    pub permissions: Vec<Permission>,
    pub wishes: Vec<Wish>,
}

impl Book {
    pub(crate) fn read(folder: &Path) -> io::Result<Self> {
        let mut options = std::fs::OpenOptions::new();
        options.read(true);
        let path = folder.join(NAME);
        let file = match files::private_file(&mut options).open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Self::fresh(),
            Err(error) => return Err(error),
        };
        let mut bytes = Vec::new();
        file.take(MAX_BOOK + 1).read_to_end(&mut bytes)?;
        let read = serde_json::from_slice::<Self>(&bytes).ok();
        // A damaged list is never replaced by an empty one.
        read.filter(|book| book.schema == SCHEMA).ok_or_else(|| {
            let why = format!(
                "the list of parts in {} cannot be read; it was left as it is",
                path.display()
            );
            io::Error::new(io::ErrorKind::InvalidData, why)
        })
    }

    fn fresh() -> io::Result<Self> {
        let mut secret = [0u8; 32];
        getrandom::getrandom(&mut secret).map_err(|error| io::Error::other(error.to_string()))?;
        Ok(Self {
            schema: SCHEMA.into(),
            secret: hex::encode(secret),
            parts: vec![],
            permissions: vec![],
            wishes: vec![],
        })
    }

    /// Writes it beside the list that counts. [`Book::put`] makes it count.
    pub(crate) fn prepare(&self, folder: &Path) -> io::Result<()> {
        let bytes = serde_json::to_vec_pretty(self)?;
        if bytes.len() as u64 > MAX_BOOK {
            return Err(io::Error::other("the list of parts is full"));
        }
        files::prepare(folder, NAME, &bytes)
    }

    pub(crate) fn put(folder: &Path) -> io::Result<()> {
        files::put(folder, NAME)
    }

    pub fn part(&self, id: &str) -> Option<&Part> {
        self.parts.iter().find(|part| part.id == id)
    }

    /// A part by its name, its id, or enough of the id to know it.
    pub fn named(&self, text: &str) -> Result<&Part, String> {
        if let Some(part) = self
            .parts
            .iter()
            .find(|part| part.name == text || part.id == text)
        {
            return Ok(part);
        }
        let mut near = self
            .parts
            .iter()
            .filter(|part| text.len() >= 6 && part.id.starts_with(text));
        match (near.next(), near.next()) {
            (Some(part), None) => Ok(part),
            _ => Err(format!("there is no part {text:?}")),
        }
    }

    /// Where the owner said that this Home is.
    pub(crate) fn address_of(&self, wanted: &str) -> Option<&str> {
        self.parts.iter().find_map(|part| match &part.place {
            Place::There { home, address, .. } if home == wanted => address.as_deref(),
            _ => None,
        })
    }

    /// A name that no other part has.
    pub(crate) fn free_name(&self, wanted: &str) -> String {
        let taken = |name: &str| self.parts.iter().any(|part| part.name == name);
        let numbered = (2..).map(|number| format!("{wanted} {number}"));
        let mut names = std::iter::once(wanted.to_string()).chain(numbered);
        names.find(|name| !taken(name)).expect("numbers do not end")
    }

    /// The next free label for this program: `Camera 1`, `Camera 2`. It says
    /// nothing about the part.
    pub(crate) fn free_label(&self, who: &Who, ability: &Ability) -> String {
        let taken = |label: &str| {
            let mut own = self.permissions.iter().filter(|it| it.who == *who);
            own.any(|it| it.label == label)
        };
        let mut labels = (1..).map(|number| format!("{} {number}", ability.title()));
        labels
            .find(|label| !taken(label))
            .expect("numbers do not end")
    }

    /// Nobody can compute it without this Home's secret, and no two programs
    /// get the same one, so they cannot compare what they use.
    pub(crate) fn handle(&self, who: &Who, part: &str, ability: &str) -> String {
        let mut hash = Sha256::new();
        for text in [
            "elastos.ability-handle/v1",
            &self.secret,
            &who.to_string(),
            part,
            ability,
        ] {
            hash.update((text.len() as u64).to_be_bytes());
            hash.update(text);
        }
        format!("h{}", &hex::encode(hash.finalize())[..20])
    }

    pub fn name_of(&self, who: &Who) -> String {
        match who {
            Who::App(id) => self
                .part(id)
                .map_or_else(|| format!("a removed app ({id})"), |part| part.name.clone()),
            Who::Agent(name) => format!("{name} (AI helper)"),
            Who::Home(id) => {
                let known = self.parts.iter().find_map(|part| match &part.place {
                    Place::There {
                        home, home_name, ..
                    } if home == id => Some(home_name),
                    _ => None,
                });
                known.map_or_else(
                    || {
                        let short = id.strip_prefix(IDENTITY).unwrap_or(id);
                        format!("another Home ({short})")
                    },
                    |name| format!("the Home {name}"),
                )
            }
        }
    }
}
