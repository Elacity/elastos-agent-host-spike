//! What a person does in Browser, and what the app asks of Home for it.

use std::collections::BTreeMap;

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use serde_json::{json, Value};

use crate::page;
use crate::state::{Choices, Download, Facts, Got, Permission, Said, Stage, Tab};
use elastos_capsule_os::v3::words::{Element, Event, RowsPart};
use elastos_capsule_os::v3::{
    Ending, FileRef, FormValue, Happening, NewFile, Refused, Row, Target, Tone, Value as Entered,
    Why,
};
use elastos_capsule_os::HostError as BusError;

/// Where Browser begins when nothing else was asked for.
pub const FIRST_ADDRESS: &str = "https://ela.city/";
/// What one website may get, as Home's service takes it.
pub const MAX_GIVEN: u64 = 16 * 1024 * 1024;
const GIVEN_PART: u32 = 512 * 1024;
/// As base64 in JSON this is under the 1 MiB that a service may answer.
const SAVED_PART: u64 = 512 * 1024;

/// What Home does for the app.
pub trait Home {
    async fn show(&mut self, elements: Vec<Element>) -> Result<(), BusError>;
    async fn name(&mut self, title: &str) -> Result<(), BusError>;
    async fn focus(&mut self, id: &str) -> Result<(), BusError>;
    async fn rows(&mut self, part: RowsPart) -> Result<(), BusError>;
    /// One operation of the service `browser`.
    async fn browser(&mut self, operation: &str, params: Value) -> Result<Value, BusError>;
    async fn open_app(
        &mut self,
        press: Option<u64>,
        app: &str,
        start: &Value,
    ) -> Result<(), BusError>;
    async fn read_file(&mut self, grant: &str, from: u64, max: u32) -> Result<Vec<u8>, BusError>;
    async fn save(&mut self, press: Option<u64>, file: NewFile) -> Result<u64, BusError>;
    async fn put(&mut self, save: u64, from: u64, part: Vec<u8>) -> Result<(), BusError>;
    async fn end_save(&mut self, save: u64) -> Result<(), BusError>;
}

/// What stands in front of the page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sheet {
    Settings,
    Tabs,
    Downloads,
}

/// A file on its way from the person to a website.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Giving {
    request: String,
    grant: String,
    pub name: String,
    media_type: String,
    pub size: u64,
    pub from: u64,
}

/// A download on its way out of Browser.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Saving {
    Under {
        save: u64,
        from: u64,
        size: u64,
        device: bool,
        failures: u8,
    },
    /// All parts are given. Home keeps the file now.
    Ending {
        save: u64,
        device: bool,
    },
    Sent,
    Saved,
}

/// How soon the app wants to go on with its own work.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pace {
    Now,
    /// Home was busy.
    Soon,
    Idle,
}

/// Addresses that were written and not opened.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Draft {
    /// It stands in the field instead of the address of the page.
    typed: String,
    /// Another page came since. The field says which one, so nobody takes this
    /// for it, and a line below offers it.
    put_by: String,
    /// Each offer has a number of its own, and its buttons have it in their names.
    /// So a press that was meant for another tab or another address opens nothing.
    offer: u64,
}

#[derive(Default)]
pub struct Browser {
    pub facts: Facts,
    pub choices: Option<Choices>,
    pub change: Option<Value>,
    pub choices_error: Option<Said>,
    /// What the person left in the address field and has not sent, by the tab
    /// where they wrote it. Before the first page that is the tab without a name.
    drafts: BTreeMap<String, Draft>,
    offers: u64,
    pub refresh_error: Option<Said>,
    /// None means fresh. After the last retry, dismissing the error still leaves stale facts.
    refresh_retries: Option<u8>,
    defer_refresh: bool,
    pub sheet: Option<Sheet>,
    /// The app's own word about the last thing that did not work.
    pub word: Option<Said>,
    /// The word about Wallet that the person has put away.
    pub wallet_word: String,
    pub giving: Option<Giving>,
    pub savings: BTreeMap<String, Saving>,
    /// Home still owns the result after the Engine releases the original row.
    pending_library: BTreeMap<u64, String>,
    /// The first window or a start message has already chosen how to begin.
    pub begun: bool,
    /// A finished download that nobody has looked at yet.
    pub news: Option<String>,
    known: Vec<String>,
    lists: Lists,
    shown: Vec<Element>,
    title: String,
    tired: bool,
}

/// The rows of the two lists and which version of them Home has.
#[derive(Default)]
struct Lists {
    version: u64,
    tabs: Vec<Row>,
    downloads: Vec<Row>,
}

/// Home's no in the words that this app has for it.
pub fn refused(no: Refused) -> BusError {
    let why = match no.why {
        Why::Denied => BusError::Denied,
        Why::NotFound => BusError::NotFound,
        Why::Invalid => BusError::Invalid,
        Why::Unavailable => BusError::Unavailable,
        Why::Timeout => BusError::Timeout,
        Why::Conflict => BusError::Conflict,
        Why::Internal => BusError::Internal,
    };
    why(no.said)
}

fn told(error: &BusError) -> &str {
    match error {
        BusError::Denied(why)
        | BusError::NotFound(why)
        | BusError::Invalid(why)
        | BusError::Unavailable(why)
        | BusError::Timeout(why)
        | BusError::Conflict(why)
        | BusError::Internal(why) => why,
    }
}

impl Browser {
    pub async fn start(&mut self, home: &mut impl Home) -> Result<(), BusError> {
        self.look(home).await;
        self.show(home).await
    }

    /// The start value, or what another app or a link asks for while Browser
    /// is open.
    pub async fn message(&mut self, home: &mut impl Home, bytes: &[u8]) -> Result<(), BusError> {
        if let Ok(start) = serde_json::from_slice::<Value>(bytes) {
            let asked = start["address"].as_str().or(start["url"].as_str());
            if asked.is_some() || start == json!({}) {
                return self.begin(home, asked).await;
            }
        }
        // A later WindowShown cannot turn a bad start into an icon launch.
        self.begun = true;
        Ok(())
    }

    async fn begin(&mut self, home: &mut impl Home, asked: Option<&str>) -> Result<(), BusError> {
        let first = !std::mem::replace(&mut self.begun, true);
        match asked.filter(|address| !address.trim().is_empty()) {
            Some(address) => {
                let operation = if self.facts.stage == Stage::Open && self.facts.many_tabs {
                    "new-tab"
                } else {
                    "open"
                };
                self.replace_address(home, operation, json!({ "address": address }))
                    .await;
            }
            None if first
                && self.facts.stage == Stage::Closed
                && self.facts.opening.is_empty()
                && self.facts.permission != Permission::Off =>
            {
                self.deed(home, "open", json!({ "address": FIRST_ADDRESS }))
                    .await;
            }
            None => {}
        }
        self.show(home).await
    }

    /// Browser's right to ask Home ended. There is nothing to show any more.
    pub async fn right_ended(&mut self, home: &mut impl Home) -> Result<(), BusError> {
        *self = Self {
            begun: true,
            shown: std::mem::take(&mut self.shown),
            title: std::mem::take(&mut self.title),
            word: Some(Said {
                text: say!("browser-app.browser_may_not_ask_home_any_more_close_it_and_o").into(),
                tone: Tone::Bad,
            }),
            ..Self::default()
        };
        self.show(home).await
    }

    pub async fn event(&mut self, home: &mut impl Home, event: Event) -> Result<(), BusError> {
        let press = event.press;
        if let Some(question) = &self.facts.question {
            let sheet = question.control("ask");
            let answer = match &event.what {
                Happening::Left(id) if *id == sheet => Some((question.kind == "alert", "")),
                Happening::Confirmed(id) if *id == sheet && question.kind != "prompt" => {
                    Some((true, ""))
                }
                Happening::FormSent(id, values)
                    if question.kind == "prompt" && *id == question.control("send") =>
                {
                    values.iter().find_map(|value| match &value.value {
                        Entered::Text(text) if value.id == question.control("reply") => {
                            Some((true, text.as_str()))
                        }
                        _ => None,
                    })
                }
                _ => None,
            };
            if let Some((accept, text)) = answer {
                let params = json!({ "id": question.id, "accept": accept, "text": text });
                self.deed(home, "answer-page", params).await;
                return self.show(home).await;
            }
        }
        match event.what {
            // An icon launch can show the window without a start message.
            Happening::WindowShown(_) if !self.begun => return self.begin(home, None).await,
            Happening::Pressed(id) => self.pressed(home, &id, press).await,
            Happening::Typed(id, text) if id == page::ADDRESS => {
                self.write(&text);
            }
            Happening::FormSent(form, values) if form == page::ADDRESS_FORM => {
                self.address(home, &values).await;
            }
            Happening::PageShown(_, id) => {
                if let Some(tab) = self.tab_of(&id) {
                    self.deed(home, "show-tab", json!({ "tab": tab })).await;
                }
            }
            Happening::RowOpened(list, key) if list == page::TAB_LIST => {
                self.set_sheet(None);
                self.deed(home, "show-tab", json!({ "tab": key })).await;
            }
            Happening::RowPressed(list, key, button) => match list.as_str() {
                page::TAB_LIST => {
                    self.deed(home, "close-tab", json!({ "tab": key })).await;
                }
                page::DOWNLOAD_LIST => self.download(home, &key, &button, press).await,
                _ => {}
            },
            Happening::Chosen(id, keys) => self.choose(home, &id, keys.first()).await,
            Happening::Confirmed(id)
                if id == page::CHANGE && self.sheet == Some(Sheet::Settings) =>
            {
                if let Some(params) = self.change.take() {
                    self.apply_choice(home, params).await;
                }
            }
            Happening::Left(id) => self.left(home, &id).await,
            Happening::FilesChosen(id, files) => self.give(&id, files),
            Happening::FilesRefused(_, why) => {
                self.word = Some(Said {
                    text: page::homes(&why),
                    tone: Tone::Bad,
                });
            }
            Happening::RowsWanted(list, version, first, count) => {
                return self.rows(home, list, version, first, count).await;
            }
            Happening::Ended(save, ending) => self.save_ended(home, save, ending).await,
            Happening::ServiceChanged(service) if service == "browser" => {
                self.refresh_retries = None;
                self.look(home).await;
            }
            _ => return Ok(()),
        }
        self.show(home).await
    }

    fn set_sheet(&mut self, sheet: Option<Sheet>) {
        self.change = None;
        self.choices_error = None;
        self.sheet = sheet;
    }

    async fn pressed(&mut self, home: &mut impl Home, id: &str, press: Option<u64>) {
        let front = self.facts.front.clone();
        match id {
            "back" | "forward" | "reload" | "stop" | "menu-forward" | "menu-reload" => {
                let word = id.trim_start_matches("menu-");
                self.deed(home, word, json!({ "tab": front })).await;
            }
            "new-tab" | "menu-new-tab" | "tabs-new" => self.new_tab(home).await,
            "all-tabs" | "menu-all-tabs" => self.set_sheet(Some(Sheet::Tabs)),
            "downloads" | "menu-downloads" | "news" => {
                self.set_sheet(Some(Sheet::Downloads));
                self.news = None;
            }
            "menu-settings" | "word-settings" | "retry-choices" => {
                self.set_sheet(Some(Sheet::Settings));
                self.look_at_choices(home).await;
            }
            "menu-end" => {
                self.replace_address(home, "close", json!({})).await;
            }
            "reset-services" => {
                self.propose(home, json!({ "display": "", "way_out": "" }))
                    .await;
            }
            "reset"
                if self
                    .replace_address(home, "forget-everything", json!({}))
                    .await =>
            {
                self.drafts.clear();
                self.set_sheet(None);
            }
            "dismiss" => {
                if self.word.take().is_some() || self.choices_error.is_some() {
                    return;
                }
                if self.retrying_refresh() || self.refresh_error.take().is_some() {
                    return;
                }
                if self.facts.said.is_some() || self.facts.notice.is_some() {
                    self.deed(home, "seen", json!({})).await;
                    return;
                }
                if let Some((id, _)) = &self.facts.wallet_lacks {
                    if *id != self.wallet_word {
                        self.wallet_word = id.clone();
                        return;
                    }
                }
                self.news = None;
            }
            "ask" => {
                self.replace_address(home, "open", json!({ "address": FIRST_ADDRESS }))
                    .await;
            }
            "inbox" | "manage" => {
                let mut start = json!({ "notification_id": "browser-internet:permission" });
                if let Some(request) = &self.facts.request {
                    start["browser_request_id"] = json!(request);
                }
                if let Err(error) = home.open_app(press, "inbox", &start).await {
                    self.complain(&error);
                }
            }
            // The offer that stood there when the person chose this.
            _ if self.offered(id, page::OPEN_OFFER) => {
                let text = std::mem::take(&mut self.here().put_by);
                self.open(home, &text).await;
            }
            _ if self.offered(id, page::DROP_OFFER) => self.here().put_by.clear(),
            // The tab that stood in front when the person chose this.
            _ => {
                let tab = id.strip_prefix(page::CLOSE);
                if let Some(tab) = tab.and_then(|tab| self.tab_of(tab)) {
                    self.deed(home, "close-tab", json!({ "tab": tab })).await;
                }
            }
        }
    }

    fn here(&mut self) -> &mut Draft {
        self.drafts.entry(self.facts.front.clone()).or_default()
    }

    /// Without a letter the field shows the address of the page again.
    fn write(&mut self, text: &str) {
        self.here().typed = match text.trim() {
            "" => String::new(),
            _ => text.into(),
        };
    }

    /// What stands in the address field instead of the address of the page.
    pub fn draft(&self) -> Option<&str> {
        let draft = self.drafts.get(&self.facts.front)?;
        Some(draft.typed.as_str()).filter(|text| !text.is_empty())
    }

    /// What was written for another page of this tab and not opened, and the
    /// number of this offer.
    pub fn unopened(&self) -> Option<(&str, u64)> {
        let draft = self.drafts.get(&self.facts.front)?;
        Some((draft.put_by.as_str(), draft.offer)).filter(|(text, _)| !text.is_empty())
    }

    /// Whether this is a button of the offer that stands there now.
    fn offered(&self, id: &str, button: &str) -> bool {
        let number = id.strip_prefix(button);
        let here = self.unopened().map(|(_, number)| number.to_string());
        number.is_some() && number == here.as_deref()
    }

    /// Offers the written address of this tab below the field from now on.
    fn put_by(&mut self, tab: &str) {
        let draft = self.drafts.get_mut(tab);
        if let Some(draft) = draft.filter(|draft| !draft.typed.is_empty()) {
            self.offers += 1;
            (draft.put_by, draft.offer) = (std::mem::take(&mut draft.typed), self.offers);
        }
    }

    /// The facts of Home are other ones now. A draft goes with its tab, and is put
    /// by when another page stands there. While Browser still waits for its first
    /// one, no news of Home takes it out of the field.
    fn move_drafts(&mut self, before: &Facts) {
        let was_open = before.stage == Stage::Open;
        if was_open && self.facts.stage == Stage::Open {
            // A website moves on in a tab that nobody looks at, too.
            let was = |tab: &Tab| before.tabs.iter().find(|it| it.id == tab.id);
            let moved = self.facts.tabs.iter();
            let moved = moved.filter(|tab| was(tab).is_some_and(|was| was.address != tab.address));
            for tab in moved.map(|tab| tab.id.clone()).collect::<Vec<_>>() {
                self.put_by(&tab);
            }
            let now = &self.facts;
            self.drafts
                .retain(|tab, _| now.tabs.iter().any(|it| it.id == *tab));
            return;
        }
        if was_open {
            self.put_by(&before.front);
        }
        let last = self.drafts.remove(&before.front);
        self.drafts.clear();
        if let Some(draft) = last {
            self.drafts.insert(self.facts.front.clone(), draft);
        }
    }

    /// An explicit choice puts the draft by once Home accepts it. The automatic
    /// first page and updates from Home can arrive while the person is typing.
    async fn replace_address(
        &mut self,
        home: &mut impl Home,
        operation: &str,
        params: Value,
    ) -> bool {
        let replaced = self.replaced(home, operation, params).await;
        replaced.is_some()
    }

    /// The same, and the tab whose draft it was.
    async fn replaced(
        &mut self,
        home: &mut impl Home,
        operation: &str,
        params: Value,
    ) -> Option<String> {
        let before = self.facts.front.clone();
        self.deed(home, operation, params).await?;
        // With the first page the draft has a tab.
        let tab = match self.drafts.contains_key(&before) {
            true => before,
            false => self.facts.front.clone(),
        };
        self.put_by(&tab);
        Some(tab)
    }

    async fn new_tab(&mut self, home: &mut impl Home) {
        self.set_sheet(None);
        if self.replace_address(home, "new-tab", json!({})).await && self.show(home).await.is_ok() {
            // The next thing that a person does in an empty tab is to type.
            let _ = home.focus(page::ADDRESS).await;
        }
    }

    async fn address(&mut self, home: &mut impl Home, values: &[FormValue]) {
        let typed = values.iter().find_map(|value| match &value.value {
            Entered::Text(text) if value.id == page::ADDRESS => Some(text.as_str()),
            _ => None,
        });
        let Some(typed) = typed.filter(|typed| !typed.trim().is_empty()) else {
            return;
        };
        self.open(home, typed).await;
    }

    async fn open(&mut self, home: &mut impl Home, typed: &str) {
        // The person's own address comes before the first page.
        self.begun = true;
        let tab = Some(&self.facts.front).filter(|_| self.facts.stage == Stage::Open);
        let params = json!({ "address": typed.trim(), "tab": tab });
        // What Home refuses stays there to be put right.
        self.write(typed);
        let offered = self.unopened().filter(|(text, _)| *text != typed);
        let offered = offered.map(|(text, number)| (text.to_string(), number));
        let Some(tab) = self.replaced(home, "open", params).await else {
            return;
        };
        // This one is open now. One that was put by before is still offered, and
        // what another tab offers is a matter of that one.
        let draft = self.drafts.get_mut(&tab);
        if let Some(draft) = draft.filter(|it| it.put_by == typed) {
            (draft.put_by, draft.offer) = offered.unwrap_or_default();
        }
        if self.facts.picture.is_some() {
            // The keys belong to the page now.
            let _ = home.focus(page::PICTURE).await;
        }
    }

    async fn choose(&mut self, home: &mut impl Home, id: &str, key: Option<&String>) {
        let name = match id {
            "display" => "display",
            "way-out" => "way_out",
            _ => return,
        };
        let way = key
            .map(String::as_str)
            .filter(|key| *key != page::BY_ITSELF);
        self.propose(home, json!({ name: way.unwrap_or_default() }))
            .await;
    }

    async fn propose(&mut self, home: &mut impl Home, params: Value) {
        let choosing = self.sheet == Some(Sheet::Settings) && self.choices.is_some();
        if !choosing || self.change.is_some() {
            return;
        }
        if self.facts.stage == Stage::Closed && self.refresh_retries.is_none() {
            self.apply_choice(home, params).await;
        } else {
            self.change = Some(params);
        }
    }

    async fn apply_choice(&mut self, home: &mut impl Home, params: Value) {
        self.deed(home, "choose", params).await;
        self.look_at_choices(home).await;
    }

    async fn left(&mut self, home: &mut impl Home, id: &str) {
        if let Some(request) = self.facts.file_request(page::FILE_SHEET, id) {
            self.giving = None;
            self.deed(home, "refuse-file", json!({ "request": request }))
                .await;
            return;
        }
        match id {
            page::CHANGE => self.change = None,
            page::SETTINGS | page::TABS_SHEET | page::DOWNLOADS_SHEET => {
                self.set_sheet(None);
            }
            page::START => {
                self.replace_address(home, "close", json!({})).await;
            }
            _ => {}
        }
    }

    // -- files ----------------------------------------------------------------

    /// The person chose a file for the request whose button they pressed.
    fn give(&mut self, id: &str, files: Vec<FileRef>) {
        let request = self.facts.file_request(page::FILE, id);
        let (Some(request), Some(file)) = (request, files.into_iter().next()) else {
            return;
        };
        let wrong = match file.size {
            0 => Some(say!("browser-app.this_file_is_empty")),
            size if size > MAX_GIVEN => Some(say!(
                "browser-app.browser_can_give_a_website_a_file_of_at_most_16"
            )),
            _ => None,
        };
        if let Some(why) = wrong {
            self.word = Some(Said {
                text: why.into(),
                tone: Tone::Bad,
            });
            return;
        }
        self.word = None;
        self.giving = Some(Giving {
            request,
            grant: file.grant,
            name: file.name,
            media_type: file.media_type,
            size: file.size,
            from: 0,
        });
    }

    async fn download(&mut self, home: &mut impl Home, id: &str, button: &str, press: Option<u64>) {
        let Some(download) = self.facts.downloads.iter().find(|it| it.id == id).cloned() else {
            return;
        };
        let saving = self.savings.get(id);
        // Library may already be committing the file. A device save still
        // waits for the page to collect it, so the person can stop waiting.
        if let Some(Saving::Ending { save, device }) = saving {
            if *device && button == "end" {
                match home.end_save(*save).await {
                    Ok(()) => {
                        self.savings.remove(id);
                    }
                    Err(error) => self.complain(&error),
                }
            }
            return;
        }
        let target = match button {
            "device" => Target::Device,
            "library" => Target::Library,
            "delete" | "end" => {
                if let Some(Saving::Under { save, .. }) = saving {
                    let _ = home.end_save(*save).await;
                    self.savings.remove(id);
                }
                let params = if button == "end" {
                    if download.state != Got::Running {
                        return;
                    }
                    // An older Home requires "id" for deletion and will refuse Stop.
                    json!({ "stop": id })
                } else {
                    json!({ "id": id })
                };
                self.deed(home, "download-drop", params).await;
                return;
            }
            _ => return,
        };
        if download.state != Got::Ready || matches!(saving, Some(Saving::Under { .. })) {
            return;
        }
        let size = download.size.unwrap_or(download.got);
        let device = target == Target::Device;
        let file = NewFile {
            media_type: page::media_type(&download.name).into(),
            name: page::file_name(&download.name),
            size,
            target,
        };
        match home.save(press, file).await {
            Ok(save) => {
                self.word = None;
                let saving = if size == 0 {
                    Saving::Ending { save, device }
                } else {
                    Saving::Under {
                        save,
                        from: 0,
                        size,
                        device,
                        failures: 0,
                    }
                };
                self.savings.insert(id.into(), saving);
            }
            Err(error) => self.complain(&error),
        }
    }

    async fn save_ended(&mut self, home: &mut impl Home, save: u64, ending: Ending) {
        if let Some(name) = self.pending_library.remove(&save) {
            if let Ending::Failed(why) = ending {
                let mut problem = Self::problem(&refused(why));
                let reason = page::cut(&problem.text, 680);
                problem.text = format!("{}: {reason}", page::theirs(&name));
                self.word = Some(problem);
            }
            return;
        }
        let found = self.savings.iter().find_map(|(id, saving)| match saving {
            Saving::Under {
                save: n, device, ..
            }
            | Saving::Ending { save: n, device } => (*n == save).then(|| (id.clone(), *device)),
            _ => None,
        });
        let Some((id, device)) = found else {
            return;
        };
        match ending {
            Ending::Done(_) => {
                // Only Library can confirm that the file reached its destination.
                let result = if device { Saving::Sent } else { Saving::Saved };
                self.savings.insert(id, result);
            }
            Ending::Failed(why) => {
                self.savings.remove(&id);
                self.complain(&refused(why));
            }
            // The person did not choose a place.
            Ending::Cancelled => {
                self.savings.remove(&id);
            }
        }
        self.look(home).await;
    }

    pub fn retrying_refresh(&self) -> bool {
        self.refresh_retries.is_some_and(|left| left > 0)
    }

    /// One piece of the app's own work: a part of a file. The person's next
    /// press waits for one piece at most.
    pub async fn work(&mut self, home: &mut impl Home) -> Result<Pace, BusError> {
        let refresh = self.retrying_refresh() && !std::mem::take(&mut self.defer_refresh);
        if refresh {
            self.look(home).await;
            self.defer_refresh = false;
        }
        if !self.retrying_refresh()
            && self.giving.is_none()
            && !self
                .savings
                .values()
                .any(|it| matches!(it, Saving::Under { .. }))
        {
            if refresh {
                self.show(home).await?;
            }
            return Ok(Pace::Idle);
        }
        self.tired = false;
        if self.giving.is_some() {
            self.give_part(home).await;
        }
        // Let a different file progress while this one waits for a retry.
        let next = self
            .savings
            .iter()
            .filter_map(|(id, saving)| match saving {
                Saving::Under { failures, .. } => Some((*failures, id, saving)),
                _ => None,
            })
            .min_by_key(|(failures, ..)| *failures);
        if let Some((_, id, saving)) = next {
            self.save_part(home, id.clone(), saving.clone()).await;
        }
        self.show(home).await?;
        Ok(if self.tired || self.retrying_refresh() {
            Pace::Soon
        } else {
            Pace::Now
        })
    }

    async fn give_part(&mut self, home: &mut impl Home) {
        let Some(giving) = self.giving.clone() else {
            return;
        };
        if self.facts.asks_file.as_ref() != Some(&giving.request) {
            self.giving = None;
            return;
        }
        let max = GIVEN_PART.min(u32::try_from(giving.size - giving.from).unwrap_or(GIVEN_PART));
        let given = match home.read_file(&giving.grant, giving.from, max).await {
            Ok(part) if part.is_empty() => Err(BusError::Unavailable(
                say!("browser-app.the_file_ended_too_early").into(),
            )),
            Ok(part) => {
                let answer = home.browser("give-file", json!({
                    "request": giving.request, "name": giving.name, "media_type": giving.media_type,
                    "size": giving.size, "from": giving.from, "part": STANDARD.encode(&part),
                }));
                answer.await.map(|_| part.len() as u64)
            }
            Err(error) => Err(error),
        };
        match given {
            Ok(count) if giving.from + count >= giving.size => {
                self.giving = None;
                self.look(home).await;
            }
            Ok(count) => {
                self.giving = Some(Giving {
                    from: giving.from + count,
                    ..giving
                })
            }
            Err(error) => {
                self.giving = None;
                self.complain(&error);
                self.look(home).await;
            }
        }
    }

    async fn save_part(&mut self, home: &mut impl Home, id: String, saving: Saving) {
        let Saving::Under {
            save,
            from,
            size,
            device,
            failures,
        } = saving
        else {
            return;
        };
        let params = json!({ "id": id, "from": from, "max": SAVED_PART });
        let part = match home.browser("download-read", params).await {
            Ok(answer) => STANDARD
                .decode(answer["part"].as_str().unwrap_or_default())
                .unwrap_or_default(),
            // Home counts the questions of a minute. It goes on a little later.
            Err(BusError::Unavailable(_)) if failures < 30 => {
                self.retry_part(&id);
                return;
            }
            Err(error) => return self.give_up(home, &id, save, &error).await,
        };
        if part.is_empty() || from + part.len() as u64 > size {
            let short = BusError::Unavailable(
                say!("browser-app.the_download_is_not_whole_any_more").into(),
            );
            return self.give_up(home, &id, save, &short).await;
        }
        let next = from + part.len() as u64;
        match home.put(save, from, part).await {
            Ok(()) if next == size => {
                self.savings.insert(id, Saving::Ending { save, device });
            }
            Ok(()) => {
                self.savings.insert(
                    id,
                    Saving::Under {
                        save,
                        from: next,
                        size,
                        device,
                        failures: 0,
                    },
                );
            }
            // A write can also fail because the disk is full.
            Err(BusError::Unavailable(_)) if failures < 2 => self.retry_part(&id),
            Err(error) => self.give_up(home, &id, save, &error).await,
        }
    }

    fn retry_part(&mut self, id: &str) {
        if let Some(Saving::Under { failures, .. }) = self.savings.get_mut(id) {
            *failures += 1;
            self.tired = true;
        }
    }

    async fn give_up(&mut self, home: &mut impl Home, id: &str, save: u64, error: &BusError) {
        self.savings.remove(id);
        let _ = home.end_save(save).await;
        self.complain(error);
    }

    // -- between the app and Home ---------------------------------------------

    /// Asks for one thing and looks at what came of it.
    async fn deed(
        &mut self,
        home: &mut impl Home,
        operation: &str,
        params: Value,
    ) -> Option<Value> {
        let done = match home.browser(operation, params).await {
            Ok(answer) => {
                self.word = None;
                Some(answer)
            }
            Err(error) => {
                self.complain(&error);
                None
            }
        };
        self.look(home).await;
        done
    }

    async fn look(&mut self, home: &mut impl Home) {
        let answer = match home.browser("state", json!({})).await {
            Ok(answer) => answer,
            Err(error) => {
                self.refresh_retries = match error {
                    // The initial read and at most two delayed retries.
                    BusError::Unavailable(_) | BusError::Timeout(_) => {
                        Some(self.refresh_retries.unwrap_or(3).saturating_sub(1))
                    }
                    BusError::Internal(_) => Some(0),
                    _ => None,
                };
                if self.refresh_retries.is_some() {
                    self.refresh_error = Some(Self::problem(&error));
                    self.defer_refresh = true;
                } else {
                    self.refresh_error = None;
                    self.complain(&error);
                }
                return;
            }
        };
        self.refresh_error = None;
        self.refresh_retries = None;
        let before = std::mem::replace(&mut self.facts, Facts::read(&answer));
        self.move_drafts(&before);
        // A refusal in the same words as Home's own word ends with that word.
        let text = |said: &Option<Said>| said.as_ref().map(|said| said.text.clone());
        let word = text(&self.word);
        if text(&before.said) == word && text(&self.facts.said) != word {
            self.word = None;
        }
        let ready = |it: &&Download| it.state == Got::Ready;
        let ready: Vec<_> = self
            .facts
            .downloads
            .iter()
            .filter(ready)
            .map(|it| it.id.clone())
            .collect();
        let new = self
            .facts
            .downloads
            .iter()
            .find(|it| it.state == Got::Ready && !self.known.contains(&it.id));
        if let Some(new) = new.filter(|_| self.sheet != Some(Sheet::Downloads)) {
            self.news = Some(new.name.clone());
        }
        self.known = ready;
        let there = &self.facts.downloads;
        let same_page = before.picture == self.facts.picture;
        let mut unfinished = Vec::new();
        self.savings.retain(|id, saving| {
            if same_page && there.iter().any(|it| it.id == *id) {
                return true;
            }
            // Home can finish a whole file even after its tab has closed.
            match saving {
                Saving::Under { save, .. } => unfinished.push(*save),
                Saving::Ending {
                    save,
                    device: false,
                } => {
                    if let Some(file) = before.downloads.iter().find(|it| it.id == *id) {
                        self.pending_library
                            .insert(*save, page::file_name(&file.name));
                    }
                }
                _ => {}
            }
            false
        });
        for save in unfinished {
            let _ = home.end_save(save).await;
        }
        // It goes to the request that it was chosen for, and to no other.
        let asked = &self.facts.asks_file;
        let stopped = self
            .giving
            .take_if(|giving| asked.as_ref() != Some(&giving.request));
        if let Some(giving) = stopped {
            self.word = Some(Said {
                text: format!(
                    say!("browser-app.name_did_not_go_to_the_website"),
                    name = page::theirs(&page::cut(&page::line(&giving.name), 150))
                ),
                tone: Tone::Bad,
            });
        }
        if there.is_empty() {
            self.news = None;
        }
    }

    async fn look_at_choices(&mut self, home: &mut impl Home) {
        self.choices_error = None;
        match home.browser("choices", json!({})).await {
            Ok(answer) => self.choices = Some(Choices::read(&answer)),
            Err(error) => {
                self.choices = None;
                self.choices_error = Some(Self::problem(&error));
            }
        }
    }

    fn complain(&mut self, error: &BusError) {
        // Home asked, and the person said no. They know that.
        if matches!(error, BusError::Denied(why) if why == "the person said no") {
            return;
        }
        self.word = Some(Self::problem(error));
    }

    fn problem(error: &BusError) -> Said {
        let text = match told(error).trim() {
            "" => say!("browser-app.browser_could_not_do_this_try_again"),
            why => why,
        };
        Said {
            text: page::cut(&page::homes(text), 900),
            tone: Tone::Bad,
        }
    }

    fn tab_of(&self, page: &str) -> Option<String> {
        let tab = self
            .facts
            .tabs
            .iter()
            .find(|tab| page::page_id(&tab.id) == page);
        tab.map(|tab| tab.id.clone())
    }

    pub fn list_version(&self) -> u64 {
        self.lists.version
    }

    async fn rows(
        &mut self,
        home: &mut impl Home,
        id: String,
        version: u64,
        first: u32,
        count: u32,
    ) -> Result<(), BusError> {
        let all = match id.as_str() {
            page::TAB_LIST => &self.lists.tabs,
            page::DOWNLOAD_LIST => &self.lists.downloads,
            _ => return Ok(()),
        };
        if version != self.lists.version {
            return Ok(());
        }
        let rows: Vec<_> = all
            .iter()
            .skip(first as usize)
            .take(count as usize)
            .cloned()
            .collect();
        if rows.is_empty() {
            return Ok(());
        }
        ignore_gone(
            home.rows(RowsPart {
                id,
                version,
                first,
                rows,
            })
            .await,
        )
    }

    /// Shows what changed: the screen, the name of the window, the rows.
    pub async fn show(&mut self, home: &mut impl Home) -> Result<(), BusError> {
        // Settings that are open show a choice that Home can read again.
        let stale = !self.facts.choose_again && self.choices.as_ref().is_some_and(Choices::unread);
        if stale && self.sheet == Some(Sheet::Settings) {
            self.look_at_choices(home).await;
        }
        let (tabs, downloads) = (page::tab_rows(self), page::download_rows(self));
        let keys = |rows: &[Row]| rows.iter().map(|row| row.key.clone()).collect::<Vec<_>>();
        let same_rows = keys(&tabs) == keys(&self.lists.tabs)
            && keys(&downloads) == keys(&self.lists.downloads);
        let open = match self.sheet {
            Some(Sheet::Tabs) => (tabs != self.lists.tabs).then(|| (page::TAB_LIST, tabs.clone())),
            Some(Sheet::Downloads) => (downloads != self.lists.downloads)
                .then(|| (page::DOWNLOAD_LIST, downloads.clone())),
            _ => None,
        };
        if !same_rows {
            self.lists.version += 1;
        }
        (self.lists.tabs, self.lists.downloads) = (tabs, downloads);
        let screen = page::screen(self);
        if screen != self.shown {
            home.show(screen.clone()).await?;
            self.shown = screen;
        }
        // A new version is asked for. The same one with other words is sent.
        if let Some((id, rows)) = open.filter(|(_, rows)| same_rows && !rows.is_empty()) {
            let part = RowsPart {
                id: id.into(),
                version: self.lists.version,
                first: 0,
                rows,
            };
            ignore_gone(home.rows(part).await)?;
        }
        let title = page::title(self);
        if title != self.title {
            home.name(&title).await?;
            self.title = title;
        }
        Ok(())
    }
}

/// The person closed the list while its rows were on the way.
fn ignore_gone(sent: Result<(), BusError>) -> Result<(), BusError> {
    match sent {
        Err(BusError::NotFound(_)) => Ok(()),
        sent => sent,
    }
}
