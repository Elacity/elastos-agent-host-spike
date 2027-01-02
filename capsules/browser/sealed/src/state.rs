//! How things stand, as Home's service `browser` says it. What is missing or
//! has another form counts as empty: an app ignores what it does not know.

use serde_json::Value;

use elastos_capsule_os::v3::Tone;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Permission {
    /// Home did not say yet.
    #[default]
    Unknown,
    /// Nobody asked yet.
    Never,
    /// The question waits in Inbox.
    Asked,
    On,
    Off,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Stage {
    #[default]
    Closed,
    Opening,
    Open,
    Closing,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tab {
    pub id: String,
    pub address: String,
    pub title: String,
    pub loading: bool,
    pub failed: bool,
    pub back: bool,
    pub forward: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Got {
    #[default]
    Running,
    Ready,
    Failed,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Download {
    pub id: String,
    pub name: String,
    pub size: Option<u64>,
    pub got: u64,
    pub state: Got,
    pub why: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Said {
    pub text: String,
    pub tone: Tone,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Question {
    pub id: String,
    pub kind: String,
    pub site: String,
    pub message: String,
    pub default_text: String,
}

impl Question {
    fn read(value: &Value) -> Option<Self> {
        let id = some(value, "id")?;
        let tag = id.strip_prefix("page-question:")?;
        if tag.len() != 16 || !tag.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
            return None;
        }
        Some(Self {
            id,
            kind: text(value, "kind"),
            site: text(value, "site"),
            message: text(value, "message"),
            default_text: text(value, "default_text"),
        })
    }

    // A late press or form submission belongs to the question that was shown.
    pub fn control(&self, name: &str) -> String {
        format!("{name}-{}", self.id.trim_start_matches("page-question:"))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Notice {
    Tabs,
    Downloads,
    /// A website asked for a file, and nobody can say who would get it.
    FileWithoutName,
    /// The same, because Home on the computer of the Engine is older.
    FileOlderHome,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Facts {
    pub permission: Permission,
    pub request: Option<String>,
    pub stage: Stage,
    /// For how long it opens, and what.
    pub seconds: u64,
    pub opening: String,
    /// What Home waits for while it opens.
    pub waits_for: Option<&'static str>,
    pub picture: Option<String>,
    pub many_tabs: bool,
    pub front: String,
    pub tabs: Vec<Tab>,
    pub downloads: Vec<Download>,
    pub notice: Option<Notice>,
    /// What a website asked Wallet for in vain: its name, and the words.
    pub wallet_lacks: Option<(String, String)>,
    /// The name of a website's wish for a file.
    pub asks_file: Option<String>,
    pub file_address: String,
    pub question: Option<Question>,
    pub said: Option<Said>,
    /// Home could not read what the person had chosen, the display or the way
    /// out. It opens no page before they chose again.
    pub choose_again: bool,
}

fn text(value: &Value, name: &str) -> String {
    value[name].as_str().unwrap_or_default().to_string()
}

fn some(value: &Value, name: &str) -> Option<String> {
    Some(text(value, name)).filter(|text| !text.is_empty())
}

fn list(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

/// The site has its own answer. This is for the person, as long as the site is
/// shown; its name is what the Engine recorded.
fn wallet_lacks(notice: &Value) -> Option<(String, String)> {
    let site = crate::page::theirs(&crate::page::cut(
        &crate::page::line(&some(notice, "site")?),
        200,
    ));
    let digits = text(notice, "chain");
    let digits = digits.strip_prefix("eip155:").unwrap_or_default();
    let known = !digits.is_empty() && digits.bytes().all(|digit| digit.is_ascii_digit());
    let chain = match digits {
        "1" => "Ethereum".to_string(),
        "10" => "Optimism".into(),
        "56" => "BNB Smart Chain".into(),
        "137" => "Polygon".into(),
        "42161" => "Arbitrum".into(),
        "43114" => "Avalanche".into(),
        other => format!(say!("browser-app.chain_count"), count = other),
    };
    let words = match notice["about"].as_str()? {
        "address" => format!(
            say!("browser-app.site_asks_for_a_wallet_address_sites_can_use_onl"),
            site = site
        ),
        "chain" if known => format!(
            say!("browser-app.site_wants_to_use_chain_wallet_does_not_have_it"),
            site = site,
            chain = chain
        ),
        _ => return None,
    };
    Some((text(notice, "id"), words))
}

impl Facts {
    pub fn read(answer: &Value) -> Self {
        let tab = |tab: &Value| Tab {
            id: text(tab, "id"),
            address: text(tab, "address"),
            title: text(tab, "title"),
            loading: tab["loading"] == true,
            failed: tab["failed"] == true,
            back: tab["can_go_back"] == true,
            forward: tab["can_go_forward"] == true,
        };
        let download = |download: &Value| Download {
            id: text(download, "id"),
            name: some(download, "name").unwrap_or_else(|| "Download".into()),
            size: download["size"].as_u64(),
            got: download["got"].as_u64().unwrap_or(0),
            state: match text(download, "state").as_str() {
                "ready" => Got::Ready,
                "failed" => Got::Failed,
                _ => Got::Running,
            },
            why: text(download, "why"),
        };
        let stage = match text(answer, "stage").as_str() {
            "opening" => Stage::Opening,
            "open" => Stage::Open,
            "closing" => Stage::Closing,
            _ => Stage::Closed,
        };
        let named = |tab: &Tab| !tab.id.is_empty();
        Self {
            permission: match text(answer, "permission").as_str() {
                "never" => Permission::Never,
                "asked" => Permission::Asked,
                "on" => Permission::On,
                "off" => Permission::Off,
                _ => Permission::Unknown,
            },
            request: some(answer, "request"),
            stage,
            seconds: answer["seconds"].as_u64().unwrap_or(0),
            opening: text(answer, "address"),
            waits_for: match answer["waits_for"].as_str() {
                Some("before") => Some(say!(
                    "browser-app.home_waits_until_the_page_before_this_one_has_en"
                )),
                Some("browser") => Some(say!(
                    "browser-app.home_waits_for_browser_to_be_ready_and_to_open_t"
                )),
                Some("end") => Some(say!(
                    "browser-app.home_waits_for_browser_to_be_ready_and_then_clos"
                )),
                _ => None,
            },
            picture: some(answer, "picture").filter(|_| stage == Stage::Open),
            many_tabs: answer["many_tabs"] == true,
            front: text(answer, "front"),
            tabs: list(&answer["tabs"])
                .iter()
                .map(tab)
                .filter(named)
                .collect(),
            downloads: list(&answer["downloads"])
                .iter()
                .map(download)
                .filter(|it| !it.id.is_empty())
                .collect(),
            notice: match answer["notice"].as_str() {
                Some("too_many_tabs") => Some(Notice::Tabs),
                Some("too_many_downloads") => Some(Notice::Downloads),
                Some("file_without_name") => Some(Notice::FileWithoutName),
                Some("file_older_home") => Some(Notice::FileOlderHome),
                _ => None,
            },
            wallet_lacks: wallet_lacks(&answer["wallet_notice"]),
            asks_file: Self::file_wish(&answer["asks_file"]),
            file_address: text(&answer["asks_file"], "address"),
            question: Question::read(&answer["page_question"]),
            said: some(&answer["said"], "text").map(|text| Said {
                text: crate::page::homes(&text),
                tone: match answer["said"]["tone"].as_str() {
                    Some("bad") => Tone::Bad,
                    Some("warning") => Tone::Warning,
                    _ => Tone::Neutral,
                },
            }),
            choose_again: ["display", "way_out"]
                .iter()
                .any(|half| answer.get(half).is_some_and(Value::is_null)),
        }
    }

    /// The sheet says who asks. Its name and that of its button hold the name of
    /// the request, and Home takes no screen with a wrong one.
    fn file_wish(asks: &Value) -> Option<String> {
        let fits = |b: u8| matches!(b, b'0'..=b'9' | b'a'..=b'z');
        let address = text(asks, "address");
        let website = address.starts_with("http://") || address.starts_with("https://");
        let who = crate::page::line(crate::page::site(&address));
        some(asks, "request").filter(|request| {
            website
                && !who.trim().is_empty()
                && request
                    .strip_prefix("file-chooser:")
                    .is_some_and(|tag| (1..=32).contains(&tag.len()) && tag.bytes().all(fits))
        })
    }

    /// A late choice belongs to the request that was shown.
    pub fn file_control(&self, name: &str) -> Option<String> {
        let request = self.asks_file.as_ref()?;
        Some(format!(
            "{name}-{}",
            request.trim_start_matches("file-chooser:")
        ))
    }

    /// The request that stands there now, when `id` is its control `name`.
    pub fn file_request(&self, name: &str, id: &str) -> Option<String> {
        let mine = self.file_control(name).is_some_and(|control| control == id);
        self.asks_file.clone().filter(|_| mine)
    }

    pub fn front_tab(&self) -> Option<&Tab> {
        self.tabs.iter().find(|tab| tab.id == self.front)
    }

    /// The address that the person sees in the bar.
    pub fn address(&self) -> &str {
        match (self.stage, self.front_tab()) {
            (_, Some(tab)) if self.stage != Stage::Opening => &tab.address,
            // What opens now, or with the owner's yes.
            _ => &self.opening,
        }
    }
}

/// One Engine or one way out that the person can take.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Way {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Choices {
    pub displays: Vec<Way>,
    /// One display that Browser takes anyway is no choice.
    pub show_displays: bool,
    pub ways_out: Vec<Way>,
    /// Empty is the usual one, and `None` is one that could not be read.
    pub display: Option<String>,
    pub way_out: Option<String>,
}

impl Choices {
    pub fn read(answer: &Value) -> Self {
        let ways = |value: &Value| {
            let way = |way: &Value| Way {
                id: text(way, "id"),
                name: some(way, "name")
                    .unwrap_or_else(|| say!("browser-app.another_computer").into()),
            };
            list(value)
                .iter()
                .map(way)
                .filter(|way| !way.id.is_empty())
                .collect()
        };
        let taken = |name: &str| answer[name].as_str().map(str::to_string);
        Self {
            displays: ways(&answer["displays"]),
            show_displays: answer["show_displays"] == true,
            ways_out: ways(&answer["ways_out"]),
            display: taken("display"),
            way_out: taken("way_out"),
        }
    }

    /// Home could not read all of what the person had chosen.
    pub fn unread(&self) -> bool {
        self.display.is_none() || self.way_out.is_none()
    }
}
