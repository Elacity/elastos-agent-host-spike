//! What a run of Browser does: permission, pages, tabs, files and the watch over the page.

use super::*;

impl Inner {
    pub(super) fn page_mut(&mut self, id: &str) -> Option<&mut Open> {
        match &mut self.stage {
            Stage::Open(open) if open.page_id == id => Some(open),
            _ => None,
        }
    }

    /// A look can see either side of a deed, never the new page with the old count.
    pub(super) fn take_deed(&mut self, id: &str, answer: &Value, change: impl FnOnce(&mut Open)) {
        if let Some(open) = self.page_mut(id) {
            open.take(answer);
            change(open);
            self.acted += 1;
        }
    }

    fn take_status(&mut self, id: &str, acted: u64, status: &Value) {
        let current = self.acted == acted;
        if let Some(open) = self.page_mut(id) {
            open.lost = 0;
            if current {
                open.take(status);
            }
        }
    }
}

/// What a website may ask the person for: a file.
impl Open {
    /// One rule for every request: a website asks for a file when the Engine
    /// names the request and the address that gets it. Any other gets none, and
    /// the person reads why.
    pub(super) fn wish(&self) -> Option<Result<(&str, String), &'static str>> {
        let chooser = &self.status["file_chooser"];
        if chooser["pending"] != true {
            return None;
        }
        let request = text(chooser, "request_id");
        let named = request.strip_prefix("file-chooser:").is_some_and(|tag| {
            let fits = |b: u8| matches!(b, b'0'..=b'9' | b'a'..=b'z');
            (1..=32).contains(&tag.len()) && tag.bytes().all(fits)
        });
        let website = url::Url::parse(text(chooser, "address"))
            .ok()
            .filter(|url| {
                let host = url.host_str().unwrap_or_default();
                matches!(url.scheme(), "http" | "https") && !host.is_empty()
            });
        Some(match website.filter(|_| named) {
            Some(address) => Ok((request, address.into())),
            // Before this release an Engine told no address.
            None if chooser.get("address").is_none() => Err("file_older_home"),
            None => Err("file_without_name"),
        })
    }

    pub(super) fn asks_file(&self) -> Option<(String, bool)> {
        let (request, _) = self.wish()?.ok()?;
        let many = self.status["file_chooser"]["multiple"] == true;
        Some((request.to_string(), many))
    }

    /// Why the website in front gets no file, until the person has read it.
    pub(super) fn file_word(&self) -> Option<(Value, &'static str)> {
        let why = self.wish()?.err()?;
        let request = &self.status["file_chooser"]["request_id"];
        let which = json!([self.status["tabs"]["front"], request]);
        (which != self.status["file_word_read"]).then_some((which, why))
    }

    /// This request has its answer. One that came after it stays.
    pub(super) fn file_answered(&mut self, request: &str) {
        if text(&self.status["file_chooser"], "request_id") == request {
            self.status["file_chooser"] = Value::Null;
        }
    }
}

impl Run {
    // -- may Browser open websites --------------------------------------------

    pub(super) async fn look_at_permission(&self) {
        let Ok(record) = self.ask(permission::summary).await else {
            return;
        };
        self.take_permission(&record);
    }

    pub(super) fn take_permission(&self, record: &Value) {
        let request = record["request"]["request_id"]
            .as_str()
            .or(record["request_id"].as_str())
            .unwrap_or_default();
        let mut inner = self.inner();
        inner.permission = match text(record, "status") {
            "granted" => Permission::On,
            // A request that ran out is no request any more.
            "requested" if record["request"].is_object() => Permission::Asked,
            "off" => Permission::Never,
            _ => Permission::Off,
        };
        let waits = inner.asked.clone();
        match (inner.permission, waits) {
            (Permission::On, Some(asked)) => {
                let in_time = asked.until == 0 || asked.until > crate::auth::now_ts();
                if asked.request == request && in_time && inner.goal.is_none() {
                    inner.goal = asked.address.map(Goal::new);
                }
                inner.asked = None;
            }
            (Permission::Asked, waits) => {
                let address = waits.and_then(|asked| asked.address);
                inner.asked = Some(Asked {
                    request: request.to_string(),
                    address,
                    until: record["request"]["expires_at"].as_u64().unwrap_or(0),
                });
            }
            (_, _) => inner.asked = None,
        }
    }

    pub(super) async fn ask_permission(&self, address: Option<String>) -> Result<Value, Refused> {
        let address = address.as_deref().map(website).transpose()?;
        self.request_permission(address).await?;
        let request = self
            .inner()
            .asked
            .as_ref()
            .map(|asked| asked.request.clone());
        Ok(json!({ "request": request }))
    }

    /// Puts the question into Inbox. When Home still ends what was allowed
    /// before, it asks as soon as that is done.
    pub(super) async fn request_permission(&self, address: Option<String>) -> Result<(), Refused> {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let asked = self
                .ask(|state, headers| {
                    let action = serde_json::from_value(json!({ "action": "request" }));
                    let action = action.expect("the action has this form");
                    permission::action(state, headers, Json(action))
                })
                .await;
            match asked {
                Ok(record) => {
                    self.take_permission(&record);
                    let mut inner = self.inner();
                    if let (Some(asked), Some(address)) = (inner.asked.as_mut(), &address) {
                        asked.address = Some(address.clone());
                    }
                    if inner.permission == Permission::On && address.is_some() {
                        inner.goal = address.map(Goal::new);
                    }
                    return Ok(());
                }
                Err(no) => {
                    let now = self.ask(permission::summary).await.unwrap_or_default();
                    if now["stop_pending"] != true {
                        self.take_permission(&now);
                        return refused(
                            Why::Denied,
                            if no.session_over() {
                                say!("server.your_sign_in_ended_open_browser_again").to_string()
                            } else {
                                say!("server.only_an_administrator_of_this_home_can_let")
                                    .to_string()
                            },
                        );
                    }
                    if Instant::now() >= deadline {
                        return refused(
                            Why::Unavailable,
                            say!("server.home_still_ends_the_websites_that_were_open"),
                        );
                    }
                    tokio::time::sleep(Duration::from_millis(250)).await;
                }
            }
        }
    }

    // -- open and steer -------------------------------------------------------

    pub(super) async fn open(
        self: &Arc<Self>,
        typed: &str,
        tab: Option<String>,
    ) -> Result<Value, Refused> {
        let address = website(typed)?;
        self.whole_choice()?;
        {
            let mut inner = self.inner();
            inner.said = None;
            inner.course += 1;
        }
        // An open page takes the address by itself, once it is known whether it has tabs.
        if let Some(open) = self.fitting_page().filter(|open| open.tabs.is_some()) {
            match self.go(&open, &address, tab.as_deref()).await {
                Ok(done) => return done.map(|()| json!({})),
                Err(No { status: 401, body }) => return Err(plain(No { status: 401, body })),
                Err(_) => {}
            }
            self.inner().goal = Some(Goal {
                address,
                anew: true,
            });
        } else {
            self.inner().goal = Some(Goal::new(address));
        }
        self.start_changed.notify_waiters();
        tokio::spawn(self.clone().drive());
        Ok(json!({}))
    }

    /// The open page, when it has the Engine and the way out that are chosen now.
    pub(super) fn fitting_page(&self) -> Option<Open> {
        let choice = self.inner().choice.whole()?;
        self.open_page().filter(|open| open.choice == choice)
    }

    /// A working Engine can refuse a closed tab. Only a failed call can need a new Engine.
    pub(super) async fn go(
        &self,
        open: &Open,
        address: &str,
        tab: Option<&str>,
    ) -> Result<Result<(), Refused>, No> {
        let event = match open.tabs {
            Some(true) => {
                json!({ "type": "tabs", "command": "navigate", "url": address, "tab": tab })
            }
            _ => json!({ "type": "browser_command", "command": "navigate", "url": address }),
        };
        let answer = self.engine(&open.page_id, event).await?;
        Ok(self.finish_deed(&open.page_id, &answer, |kept| {
            kept.set_destination(tab, Some(address));
        }))
    }

    /// Takes up what the Engine answered to a deed of the person.
    pub(super) fn deed_done(&self, page_id: &str, answer: &Value) -> Result<(), Refused> {
        self.finish_deed(page_id, answer, |_| {})
    }

    fn finish_deed(
        &self,
        page_id: &str,
        answer: &Value,
        change: impl FnOnce(&mut Open),
    ) -> Result<(), Refused> {
        if answer["accepted"] == false {
            return refused(
                match text(answer, "code") {
                    "invalid" => Why::Invalid,
                    "tab_gone" | "download_gone" | "file_request_gone" => Why::NotFound,
                    _ => Why::Conflict,
                },
                answer["reason"]
                    .as_str()
                    .unwrap_or(say!("server.browser_could_not_do_this")),
            );
        }
        self.inner().take_deed(page_id, answer, change);
        self.tell();
        Ok(())
    }

    pub(super) async fn steer(&self, command: &str, tab: Option<String>) -> Result<Value, Refused> {
        let open = self.page()?;
        let event = match open.tabs {
            Some(true) => json!({ "type": "tabs", "command": command, "tab": tab }),
            _ if command == "stop" => {
                return refused(
                    Why::Unavailable,
                    say!("server.this_engine_cannot_stop_a_page"),
                )
            }
            _ => json!({ "type": "browser_command", "command": command }),
        };
        let answer = self.engine(&open.page_id, event).await.map_err(plain)?;
        self.finish_deed(&open.page_id, &answer, |kept| {
            kept.set_destination(tab.as_deref(), None);
        })?;
        Ok(json!({}))
    }

    /// Leads from the address that waits to a page that shows it.
    pub(super) async fn drive(self: Arc<Self>) {
        let _one = self.work.lock().await;
        while let Some((goal, course)) = self.next_goal() {
            let mut failed = None;
            let mut led = false;
            if let Some(open) = self.fitting_page().filter(|_| !goal.anew) {
                if let Ok(done) = self.go(&open, &goal.address, None).await {
                    led = true;
                    failed = done.err().map(|no| no.said);
                }
            }
            if !led {
                failed = self.lead_to(&goal.address).await.err();
            }
            {
                let mut inner = self.inner();
                inner.led_to = None;
                if let Some(why) = failed {
                    if matches!(inner.stage, Stage::Opening { .. }) {
                        inner.stage = Stage::Closed;
                    }
                    if inner.course == course && inner.goal.is_none() {
                        inner.said = Some(Said {
                            text: why,
                            tone: Tone::Bad,
                        });
                    }
                }
            }
            self.tell();
        }
    }

    pub(super) fn next_goal(&self) -> Option<(Goal, u64)> {
        if self.is_over() {
            return None;
        }
        let mut inner = self.inner();
        let course = inner.course;
        let goal = inner.goal.take()?;
        inner.led_to = Some(goal.address.clone());
        Some((goal, course))
    }

    /// A new run has its own work lock. Wait for the old run's last close,
    /// including retries, unless this window ends or the person changes course.
    pub(super) async fn wait_for_previous_engine(&self, address: &str) -> Result<bool, String> {
        let (home, _) = key(&self.state.data_dir, "");
        let mut over = self.over.subscribe();
        let limit = tokio::time::sleep(Duration::from_secs(120));
        tokio::pin!(limit);
        loop {
            // Listen before checking, so a close between the check and the wait counts.
            let ended = ENGINE_ENDED.notified();
            let changed = self.start_changed.notified();
            let waiting = runs()
                .closing
                .iter()
                .any(|((of, _), person)| *of == home && person == self.context.principal_id());
            {
                let mut inner = self.inner();
                let wanted =
                    matches!(&inner.stage, Stage::Opening { address: now, .. } if now == address);
                if *over.borrow_and_update() || !wanted || inner.goal.is_some() {
                    inner.stage = Stage::Closed;
                    return Ok(false);
                }
                if let Stage::Opening { before, .. } = &mut inner.stage {
                    if *before != waiting {
                        *before = waiting;
                        drop(inner);
                        self.tell();
                    }
                }
            }
            if !waiting {
                return Ok(true);
            }
            tokio::select! {
                () = ended => {}
                () = changed => {}
                _ = over.changed() => {}
                () = &mut limit => return Err(say!("server.browser_still_ends_the_page_before_this_one").into()),
            }
        }
    }

    pub(super) async fn lead_to(&self, address: &str) -> Result<(), String> {
        self.whole_choice().map_err(|refused| refused.said)?;
        self.look_at_permission().await;
        if self.inner().permission != Permission::On {
            self.request_permission(Some(address.to_string()))
                .await
                .map_err(|refused| refused.said)?;
            if self.inner().permission != Permission::On {
                return Ok(());
            }
            self.inner().goal = None;
        }
        if !self.close_page().await {
            return Err(say!("server.browser_still_ends_the_page_before_this_one").into());
        }
        {
            let mut inner = self.inner();
            inner.led_to = None;
            inner.stage = Stage::Opening {
                since: Instant::now(),
                address: address.to_string(),
                before: false,
            };
        }
        self.tell();
        // From now on the person sees for how long it starts.
        self.wake.notify_one();
        if !self.wait_for_previous_engine(address).await? {
            return Ok(());
        }
        let choice = self.whole_choice().map_err(|refused| refused.said)?;
        let summary = self
            .summary(!choice.display.is_empty())
            .await
            .map_err(|no| words(&no))?;
        let answer = self
            .ask(|state, headers| {
                let input = serde_json::from_value(json!({
                    "url": address,
                    "reason": "open browser page",
                    "display_mode": "webrtc_remote_display",
                    "guarantee_level": guarantee(&summary, &choice.display),
                    "adapter_id": (!choice.display.is_empty()).then(|| choice.display.clone()),
                    "remote_exit_id": (!choice.way_out.is_empty()).then(|| choice.way_out.clone()),
                    "browser_instance": self.instance,
                }));
                let input = input.expect("the request has this form");
                page::browser_app_open(state, headers, Json(input))
            })
            .await
            .map_err(|no| words(&no))?;
        let mut open = Open::from_answer(&answer, choice)
            .ok_or(say!("server.browser_did_not_open_the_page_try_again"))?;
        let way = &open.choice.way_out;
        let other_way = !way.is_empty() && answer["stream_session"]["backend"] != **way;
        let known =
            matches!(&self.inner().stage, Stage::Opening { address: now, .. } if now == address);
        self.inner().stage = Stage::Open(Box::new(open.clone()));
        if other_way || !known || self.is_over() {
            self.close_page().await;
            return match other_way {
                true => Err(say!("server.browser_could_not_use_the_connection_you").into()),
                false => Ok(()),
            };
        }
        self.tell();
        // Only a no says that this Engine has no tabs. An answer that was lost
        // says nothing, and an Engine that has them already says so again.
        let on = json!({ "type": "tabs", "command": "on" });
        let mut tabs = self.engine(&open.page_id, on.clone()).await;
        if tabs.is_err() {
            tabs = self.engine(&open.page_id, on).await;
        }
        open.tabs = Some(matches!(&tabs, Ok(answer) if answer["accepted"] == true));
        self.with_page(&open.page_id.clone(), |kept| {
            kept.tabs = open.tabs;
            if let Ok(answer) = &tabs {
                kept.take(answer);
            }
        });
        self.wake.notify_one();
        Ok(())
    }

    // -- tabs -----------------------------------------------------------------

    pub(super) async fn new_tab(
        self: &Arc<Self>,
        address: Option<String>,
    ) -> Result<Value, Refused> {
        let address = address.as_deref().map(website).transpose()?;
        let Some(open) = self.fitting_page() else {
            if self.open_page().is_some() {
                return refused(
                    Why::Conflict,
                    say!("server.no_page_is_open_type_a_website_address"),
                );
            }
            return self
                .open(address.as_deref().unwrap_or(DEFAULT_ADDRESS), None)
                .await;
        };
        if open.tabs != Some(true) {
            return refused(
                Why::Unavailable,
                say!("server.this_engine_shows_one_page_at_a_time"),
            );
        }
        let event = json!({ "type": "tabs", "command": "new", "url": address });
        let answer = self.engine(&open.page_id, event).await.map_err(plain)?;
        self.deed_done(&open.page_id, &answer)?;
        Ok(json!({ "tab": answer["tab"] }))
    }

    pub(super) async fn tab_deed(
        &self,
        command: &str,
        tab: Option<String>,
    ) -> Result<Value, Refused> {
        let open = self.page()?;
        let event = json!({ "type": "tabs", "command": command, "tab": tab });
        let answer = self.engine(&open.page_id, event).await.map_err(plain)?;
        self.deed_done(&open.page_id, &answer)?;
        Ok(json!({}))
    }

    pub(super) async fn close_tab(self: &Arc<Self>, tab: Option<String>) -> Result<Value, Refused> {
        match self.page()?.tabs {
            Some(true) => self.tab_deed("close", tab).await,
            _ => self.close_all().await,
        }
    }

    // -- the Engine and the way out -------------------------------------------

    pub(super) async fn choose(self: &Arc<Self>, params: &Value) -> Result<Value, Refused> {
        let mut choice = self.choice();
        for (name, kept) in [
            ("display", &mut choice.display),
            ("way_out", &mut choice.way_out),
        ] {
            match &params[name] {
                Value::Null => {}
                Value::String(id) if id.len() <= 512 => *kept = Some(id.clone()),
                _ => return refused(Why::Invalid, format!("{name} is not valid")),
            }
        }
        let usual = |id: &Option<String>| id.as_deref().is_none_or(str::is_empty);
        if !(usual(&choice.display) && usual(&choice.way_out)) {
            let summary = self.summary(true).await.map_err(plain)?;
            let there = |id: &Option<String>, list: Vec<&Value>| {
                usual(id)
                    || list
                        .iter()
                        .any(|entry| entry["id"].as_str() == id.as_deref())
            };
            if !there(&choice.display, displays(&summary).collect()) {
                return refused(
                    Why::NotFound,
                    say!("server.this_display_is_not_available_any_more_choose"),
                );
            }
            if !there(&choice.way_out, ways_out(&summary).collect()) {
                return refused(
                    Why::NotFound,
                    say!("server.this_connection_is_not_available_any_more"),
                );
            }
        }
        choice.keep(&self.state, &self.context).map_err(|error| {
            tracing::warn!(%error, "Browser's choice could not be kept");
            Refused {
                why: Why::Unavailable,
                said: say!("server.home_could_not_keep_this_choice_so_nothing").into(),
            }
        })?;
        let (address, close_blank) = {
            let mut inner = self.inner();
            let before = std::mem::replace(&mut inner.choice, choice.clone());
            // What stood there was about the choice of before.
            inner.said = None;
            match &inner.stage {
                Stage::Open(open) if Some(&open.choice) != choice.whole().as_ref() => {
                    let address = open.address();
                    let blank = address.is_none().then(|| open.page_id.clone());
                    (address, blank)
                }
                // An address that waits takes the new choice by itself.
                Stage::Opening { address, .. } if before != choice && inner.goal.is_none() => (
                    Some(address.clone()).filter(|address| !address.is_empty()),
                    None,
                ),
                _ => (None, None),
            }
        };
        // A blank tab has no address to open again, so the old page ends.
        if let Some(page_id) = close_blank {
            let run = self.clone();
            tokio::spawn(async move {
                let _one = run.work.lock().await;
                // Navigation or another choice may have won the lock.
                if run.open_page().is_some_and(|open| {
                    open.page_id == page_id && Some(open.choice) != run.choice().whole()
                }) {
                    run.close_page().await;
                    run.tell();
                }
            });
        }
        // The page in front, or on its way, opens again with the new choice.
        if let Some(address) = address {
            self.inner().goal = Some(Goal::new(address));
            tokio::spawn(self.clone().drive());
        }
        self.tell();
        Ok(json!({}))
    }

    // -- close ----------------------------------------------------------------

    pub(super) async fn close_all(self: &Arc<Self>) -> Result<Value, Refused> {
        {
            let mut inner = self.inner();
            inner.goal = None;
            inner.said = None;
            inner.course += 1;
            if let Stage::Opening { address, .. } = &mut inner.stage {
                // What still opens is closed as soon as it is there.
                address.clear();
                self.start_changed.notify_waiters();
            }
        }
        let run = self.clone();
        tokio::spawn(async move {
            let _one = run.work.lock().await;
            run.close_page().await;
            run.tell();
        });
        Ok(json!({}))
    }

    /// Ends the Engine's session. `true` when it is confirmed gone.
    pub(super) async fn close_page(&self) -> bool {
        let open = {
            let mut inner = self.inner();
            match std::mem::take(&mut inner.stage) {
                Stage::Open(open) | Stage::Closing(open) => {
                    inner.stage = Stage::Closing(open.clone());
                    open
                }
                Stage::Opening { .. } | Stage::Closed => return true,
            }
        };
        self.tell();
        let mut waits = CLOSE_AGAIN.iter();
        loop {
            // The run holds the page, so this goes also after the sign-out.
            let home = self.home();
            let answer = page::close_browser_page(
                &home,
                &open.page_id,
                self.context.principal_id(),
                &self.launch,
                &open.cleanup_id,
                Some(&self.instance),
            );
            let answer = read(answer.await).await;
            let gone = match &answer {
                Ok(answer) => {
                    answer["schema"] == "elastos.browser.close-result/v1"
                        && answer["cleanup_id"] == *open.cleanup_id
                        && (answer["closed"] == true || answer["already_closed"] == true)
                }
                // Home keeps no such session: it was ended from another side.
                Err(no) => no.page_gone(),
            };
            if gone {
                let unsaved = answer.is_ok_and(|answer| {
                    matches!(text(&answer, "profile_durability"), "failed" | "unknown")
                });
                let mut inner = self.inner();
                inner.stage = Stage::Closed;
                if unsaved {
                    inner.said = Some(Said {
                        text: say!("server.browser_closed_but_it_could_not_save_your").into(),
                        tone: Tone::Warning,
                    });
                }
                return true;
            }
            let Some(wait) = waits.next() else {
                return false;
            };
            tokio::time::sleep(*wait).await;
        }
    }

    pub(super) async fn forget_everything(self: &Arc<Self>) -> Result<Value, Refused> {
        self.inner().goal = None;
        let _one = self.work.lock().await;
        if !self.close_page().await {
            return refused(
                Why::Unavailable,
                say!("server.browser_is_still_closing_try_again_in_a"),
            );
        }
        let answer = self
            .ask(page::browser_app_profile_reset)
            .await
            .map_err(plain)?;
        let removed = answer["removed_profile_disk"] == true;
        self.say(
            Tone::Neutral,
            match removed {
                true => say!("server.browser_is_reset_you_are_signed_out_of_all"),
                false => say!("server.browser_had_nothing_to_reset"),
            },
        );
        self.tell();
        Ok(json!({ "removed": removed }))
    }

    pub(super) async fn seen(&self) -> Result<Value, Refused> {
        // Home's message stands in front of a notice from the Engine.
        if self.inner_now().said.take().is_some() {
            self.tell();
            return Ok(json!({}));
        }
        let open = self.open_page();
        if let Some((open, (which, _))) = open.as_ref().and_then(|it| Some((it, it.file_word()?))) {
            self.with_page(&open.page_id, |kept| kept.status["file_word_read"] = which);
            self.tell();
            return Ok(json!({}));
        }
        if let Some(open) = open.filter(|open| open.tabs == Some(true)) {
            let event = json!({ "type": "tabs", "command": "seen" });
            if let Ok(answer) = self.engine(&open.page_id, event).await {
                self.with_page(&open.page_id, |kept| kept.take(&answer));
            }
        }
        self.tell();
        Ok(json!({}))
    }

    // -- files ----------------------------------------------------------------

    /// The page in front, when this is the request that stands there now.
    fn page_that_asks(&self, request: &str) -> Result<Open, Refused> {
        let open = self.page()?;
        if open.asks_file().is_none_or(|(asked, _)| asked != request) {
            let mut inner = self.inner();
            inner.gathering.take_if(|file| file.request == request);
            return refused(
                Why::NotFound,
                say!("server.the_website_does_not_ask_for_a_file_any_more"),
            );
        }
        Ok(open)
    }

    /// One part of a file that a website asked for. The last one gives it.
    pub(super) async fn give_file(&self, params: &Value) -> Result<Value, Refused> {
        let request = word(params, "request")?;
        let open = self.page_that_asks(&request)?;
        let size = params["size"]
            .as_u64()
            .and_then(|size| usize::try_from(size).ok());
        let from = params["from"]
            .as_u64()
            .and_then(|from| usize::try_from(from).ok());
        let (Some(size), Some(from)) = (size, from) else {
            return refused(Why::Invalid, "size and from are numbers");
        };
        if size == 0 {
            return refused(Why::Invalid, say!("server.this_file_is_empty"));
        }
        if size > MAX_GIVEN_FILE {
            return refused(
                Why::Invalid,
                say!("server.browser_can_give_a_website_a_file_of_at_most"),
            );
        }
        let part = base64::engine::general_purpose::STANDARD
            .decode(params["part"].as_str().unwrap_or_default());
        let Ok(part) = part else {
            return refused(Why::Invalid, "part is not base64");
        };
        let in_parts = size > MAX_WHOLE_FILE_ELSEWHERE
            && !page::browser_page_is_on_this_computer(
                &self.state.data_dir,
                self.context.principal_id(),
                &open.page_id,
            );
        let (name, media_type, whole) = {
            let mut inner = self.inner();
            if from == 0 {
                inner.gathering = Some(Gathering {
                    request: request.clone(),
                    name: optional(params, "name")?.unwrap_or_else(|| "File".into()),
                    media_type: optional(params, "media_type")?.unwrap_or_default(),
                    size,
                    bytes: Vec::with_capacity(size),
                });
            }
            let fits = inner.gathering.as_ref().is_some_and(|file| {
                file.request == request
                    && file.size == size
                    && file.bytes.len() == from
                    && !part.is_empty()
                    && part.len() <= MAX_FILE_PART
                    && from + part.len() <= size
            });
            let Some(file) = inner.gathering.as_mut().filter(|_| fits) else {
                inner.gathering = None;
                return refused(
                    Why::Invalid,
                    "This part of the file does not fit the one before",
                );
            };
            file.bytes.extend_from_slice(&part);
            let got = file.bytes.len();
            if got < size && !in_parts {
                return Ok(json!({ "got": got }));
            }
            let (name, media_type) = (file.name.clone(), file.media_type.clone());
            let whole = inner.gathering.take_if(|_| got == size);
            (name, media_type, whole)
        };
        let event = |bytes: &[u8]| {
            json!({
                "type": "file_upload", "request_id": request, "file_name": name,
                "mime_type": if media_type.is_empty() { "application/octet-stream" } else { &media_type },
                "content_base64": base64::engine::general_purpose::STANDARD.encode(bytes),
                "object_uri": "",
            })
        };
        let answer = match &whole {
            Some(file) if !in_parts => self.engine(&open.page_id, event(&file.bytes)).await,
            _ => {
                let mut answer = Ok(Value::Null);
                for (at, piece) in part.chunks(FILE_PART_ELSEWHERE).enumerate() {
                    let begin = from + at * FILE_PART_ELSEWHERE;
                    let mut event = event(piece);
                    event["type"] = json!("file_part");
                    event["from"] = json!(begin);
                    event["size"] = json!(size);
                    answer = self.engine(&open.page_id, event).await;
                    let taken = matches!(&answer, Ok(answer) if answer["accepted"] == true);
                    if taken || begin + piece.len() == size {
                        continue;
                    }
                    self.inner()
                        .gathering
                        .take_if(|file| file.request == request);
                    if answer.is_ok() {
                        // An Engine from before the parts takes none, and the website got nothing.
                        return refused(
                            Why::Unavailable,
                            say!("server.the_chosen_display_takes_files_of_at_most"),
                        );
                    }
                    break;
                }
                answer
            }
        };
        // Its answer can be lost after the website got the file.
        let answer = answer.map_err(|_| Refused {
            why: Why::Conflict,
            said: say!("server.the_website_may_not_have_this_file").into(),
        })?;
        if whole.is_some() {
            self.file_done(&open.page_id, answer, |kept| kept.file_answered(&request))?;
        }
        Ok(json!({ "got": from + part.len() }))
    }

    pub(super) async fn answer_page(&self, params: &Value) -> Result<Value, Refused> {
        let open = self.page()?;
        let id = word(params, "id")?;
        let question = &open.status["page_question"];
        if question["id"] != id {
            return refused(Why::Conflict, say!("server.browser_could_not_do_this"));
        }
        let (Some(accept), Some(reply)) = (params["accept"].as_bool(), params["text"].as_str())
        else {
            return refused(Why::Invalid, say!("server.browser_could_not_do_this"));
        };
        if reply.len() > 4096 || (!reply.is_empty() && (!accept || question["kind"] != "prompt")) {
            return refused(Why::Invalid, say!("server.browser_could_not_do_this"));
        }
        let event = json!({
            "type": "page_answer", "question_id": id, "accept": accept, "text": reply,
        });
        let answer = self.engine(&open.page_id, event).await.map_err(plain)?;
        self.deed_done(&open.page_id, &answer)?;
        Ok(json!({}))
    }

    pub(super) async fn refuse_file(&self, request: &str) -> Result<Value, Refused> {
        let open = self.page_that_asks(request)?;
        self.inner().gathering = None;
        let said_no = |kept: &mut Open| {
            kept.file_answered(request);
            kept.status["file_refused"] = json!(request);
        };
        if open.tabs == Some(true) {
            let event = json!({ "type": "tabs", "command": "refuse_file", "request_id": request });
            let answer = self.engine(&open.page_id, event).await.map_err(plain)?;
            self.file_done(&open.page_id, answer, said_no)?;
        } else {
            self.with_page(&open.page_id, said_no);
            self.tell();
        }
        Ok(json!({}))
    }

    /// The Engine's answer about a file. What it says of requests is of the tab
    /// that asked, and another one can be in front by now.
    fn file_done(
        &self,
        page_id: &str,
        mut answer: Value,
        change: impl FnOnce(&mut Open),
    ) -> Result<(), Refused> {
        if let Some(answer) = answer.as_object_mut() {
            answer.remove("file_chooser");
        }
        self.finish_deed(page_id, &answer, change)
    }

    pub(super) async fn read_download(&self, params: &Value) -> Result<Value, Refused> {
        let open = self.page()?;
        let event = json!({
            "type": "download", "command": "read", "id": word(params, "id")?,
            "from": params["from"], "max": params["max"],
        });
        let answer = self.engine(&open.page_id, event).await.map_err(plain)?;
        if answer["accepted"] != true {
            self.deed_done(&open.page_id, &answer)?;
        }
        let part = &answer["download"];
        Ok(json!({ "size": part["size"], "from": part["from"], "part": part["part"] }))
    }

    pub(super) async fn drop_download(&self, params: &Value) -> Result<Value, Refused> {
        let (command, id) = if params.get("stop").is_some() {
            ("stop", word(params, "stop")?)
        } else {
            ("drop", word(params, "id")?)
        };
        let open = self.page()?;
        let event = json!({ "type": "download", "command": command, "id": id });
        let answer = self.engine(&open.page_id, event).await.map_err(plain)?;
        self.deed_done(&open.page_id, &answer)?;
        Ok(json!({}))
    }

    // -- the watch over the page ----------------------------------------------

    /// Looks at the page and at the permission until the run is over, and then
    /// ends the Engine.
    /// Home says to the app that `state` is new. What happens while it does so
    /// is said once more, together.
    pub(super) async fn tell_the_app(self: Arc<Self>) {
        let (mut news, mut over) = (changes(), self.over.subscribe());
        while !*over.borrow_and_update() {
            let mine = tokio::select! {
                _ = over.changed() => break,
                changed = news.recv() => match changed {
                    Ok(changed) => {
                        changed.run == self.name && changed.data_dir == self.state.data_dir
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => true,
                    Err(broadcast::error::RecvError::Closed) => break,
                },
            };
            if mine {
                news = changes();
                let launch = held(&self.token).clone();
                let (state, app) = (&self.state, BROWSER_CAPSULE_ID);
                super::super::gateway_screen::service_changed(state, &launch, &self.name, app)
                    .await;
            }
        }
    }

    pub(super) async fn keep(self: Arc<Self>) {
        let mut over = self.over.subscribe();
        let (mut acted, mut soon) = (0, LOOKS_AFTER_A_DEED.len());
        while !*over.borrow_and_update() {
            let deeds = self.inner().acted;
            if deeds != acted {
                (acted, soon) = (deeds, 0);
            }
            let watched = held(&self.looked).is_some_and(|at| at.elapsed() < SOMEBODY_LOOKS);
            let wait = match (self.open_page(), LOOKS_AFTER_A_DEED.get(soon)) {
                (Some(_), Some(next)) => *next,
                (Some(open), None) if watched || open.busy() => LOOK,
                (Some(_), None) => SIGN_OF_LIFE,
                // The person sees for how long it starts.
                (None, _) if self.is_opening() => Duration::from_secs(1),
                (None, _) if self.inner().asked.is_some() => PERMISSION_LOOK,
                // `tell` looks at it again, and the app hears of what is new.
                (None, _) if self.inner().choice.whole().is_none() => CHOICE_LOOK,
                (None, _) => Duration::MAX,
            };
            soon = soon.saturating_add(1);
            tokio::select! {
                _ = over.changed() => break,
                () = self.wake.notified() => {}
                () = sleep(wait) => {}
            }
            self.look_at_the_page().await;
            if self.inner().asked.is_some() || self.open_page().is_some() {
                self.look_at_permission().await;
            }
            self.end_what_is_not_allowed().await;
            // The yes may have been read by a look of the app at `state`. Whoever
            // drives already takes the new address by itself.
            if self.inner().goal.is_some() && self.work.try_lock().is_ok() {
                tokio::spawn(self.clone().drive());
            }
            self.tell();
        }
        let _one = self.work.lock().await;
        self.inner().goal = None;
        // Home wrote down that this page has to go before the first try, and
        // goes on with that by itself, also after a restart.
        if !self.close_page().await {
            tracing::warn!(launch = %self.launch, "Browser's Engine did not confirm its end yet");
        }
        if let Err(error) = permission::end_instance(&self.home(), &self.launch).await {
            tracing::debug!(launch = %self.launch, %error, "Browser's run ended without its last step");
        }
        runs()
            .closing
            .remove(&key(&self.state.data_dir, &self.name));
        ENGINE_ENDED.notify_waiters();
    }

    /// The person took back that Browser may open websites. The page they still
    /// see goes too, and the screen says why by the permission.
    pub(super) async fn end_what_is_not_allowed(&self) {
        let refused = matches!(
            self.inner().permission,
            Permission::Off | Permission::Never | Permission::Asked
        );
        if !refused || self.open_page().is_none() {
            return;
        }
        // Whoever opens a page right now looks at the permission first.
        if let Ok(_one) = self.work.try_lock() {
            self.close_page().await;
        }
    }

    pub(super) fn is_opening(&self) -> bool {
        matches!(self.inner().stage, Stage::Opening { .. })
    }

    pub(super) async fn look_at_the_page(&self) {
        let (id, acted) = {
            let inner = self.inner();
            let Stage::Open(open) = &inner.stage else {
                return;
            };
            (open.page_id.clone(), inner.acted)
        };
        let seen = self
            .ask(|state, headers| {
                page::browser_app_page_status(state, headers, Path(id.clone()), Default::default())
            })
            .await;
        let lost = match seen {
            Ok(status) if status["page_id"] == *id && status["direct_network"] == false => {
                self.inner().take_status(&id, acted, &status);
                return;
            }
            Ok(_) => LOST_AFTER,
            Err(no) if no.page_gone() => LOST_AFTER,
            Err(_) => self
                .with_page(&id, |kept| {
                    kept.lost += 1;
                    kept.lost
                })
                .unwrap_or(0),
        };
        if lost < LOST_AFTER {
            return;
        }
        // The page is over: the permission was taken back, or the Engine ended.
        let Ok(_one) = self.work.try_lock() else {
            return;
        };
        self.close_page().await;
        self.look_at_permission().await;
        if self.inner().permission == Permission::On && !self.is_over() {
            self.say(
                Tone::Bad,
                say!("server.this_page_stopped_open_the_address_again"),
            );
        }
    }
}
