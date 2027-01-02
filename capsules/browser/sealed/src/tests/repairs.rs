use super::*;

fn changed(app: &mut Browser, home: &mut FakeHome) {
    does(app, home, Happening::ServiceChanged("browser".into()));
}

#[test]
fn cancel_keeps_the_tabs_and_downloads_and_consumes_the_change() {
    let mut home = FakeHome::with(with_download("ready", Value::Null));
    let mut app = running(&mut home);
    presses(&mut app, &mut home, "menu-settings");
    home.deeds();
    let change = || Happening::Chosen("display".into(), vec!["local".into()]);
    does(&mut app, &mut home, change());
    assert!(home.deeds().is_empty());
    assert!(home.says().contains("tabs"));
    assert!(home.says().contains("downloads"));
    does(
        &mut app,
        &mut home,
        Happening::Left("change-services".into()),
    );
    let confirm = || Happening::Confirmed("change-services".into());
    does(&mut app, &mut home, confirm());
    assert!(home.find(page::SETTINGS).is_some());
    assert!(home.deeds().is_empty());
    assert_eq!(app.facts.tabs.len(), 2);
    assert_eq!(app.facts.downloads.len(), 1);

    does(&mut app, &mut home, change());
    confirm_change(&mut app, &mut home);
    does(&mut app, &mut home, confirm());
    assert_eq!(
        home.deeds(),
        [
            ("choose".into(), json!({ "display": "local" })),
            ("choices".into(), json!({})),
        ]
    );
}

fn row_action(app: &mut Browser, home: &mut FakeHome, id: &str, button: &str) {
    let press = Happening::RowPressed(page::DOWNLOAD_LIST.into(), id.into(), button.into());
    does(app, home, press);
}

fn small_download() -> FakeHome {
    let mut home = FakeHome::with(with_download("ready", Value::Null));
    home.download = vec![7];
    home.state["downloads"][0]["size"] = json!(1);
    home.state["downloads"][0]["got"] = json!(1);
    home
}

#[test]
fn stale_stop_never_requests_deletion() {
    let mut home = FakeHome::with(with_download("running", Value::Null));
    let mut app = running(&mut home);
    home.state["downloads"][0]["state"] = json!("ready");
    for _ in 0..3 {
        home.refuse
            .push_back(("state", BusError::Timeout("Busy".into())));
    }
    changed(&mut app, &mut home);
    for _ in 0..3 {
        drive(app.work(&mut home)).unwrap();
    }
    presses(&mut app, &mut home, "dismiss");
    presses(&mut app, &mut home, "downloads");
    assert_eq!(page::download_rows(&app)[0].buttons[0].id, "end");
    row_action(&mut app, &mut home, "download:1", "end");
    assert_eq!(
        home.deeds(),
        one("download-drop", json!({ "stop": "download:1" }))
    );
    assert_eq!(page::download_rows(&app)[0].buttons[0].id, "device");
}

#[test]
fn device_save_can_stop_while_the_last_request_is_missing() {
    let mut home = small_download();
    let mut app = running(&mut home);
    presses(&mut app, &mut home, "downloads");
    row_action(&mut app, &mut home, "download:1", "device");
    drive(app.work(&mut home)).unwrap();
    assert_eq!(drive(app.work(&mut home)).unwrap(), Pace::Idle);
    let row = &page::download_rows(&app)[0];
    assert_eq!(row.cells[1][0].text, "Saving… 100 %");
    assert_eq!(row.buttons[0].id, "end");
    row_action(&mut app, &mut home, "download:1", "end");
    assert_eq!(home.ended_saves, [1]);
    assert_eq!(page::download_rows(&app)[0].buttons[0].id, "device");
    row_action(&mut app, &mut home, "download:1", "device");
    does(&mut app, &mut home, Happening::Ended(1, Ending::Cancelled));
    assert_eq!(home.saves.len(), 2);
    assert_eq!(page::download_rows(&app)[0].buttons[0].id, "end");
    assert!(home.deeds().iter().all(|(op, _)| op != "download-drop"));
}

#[test]
fn library_failure_after_a_change_names_the_original_file() {
    let mut home = small_download();
    let mut app = running(&mut home);
    presses(&mut app, &mut home, "downloads");
    row_action(&mut app, &mut home, "download:1", "library");
    drive(app.work(&mut home)).unwrap();
    does(
        &mut app,
        &mut home,
        Happening::Left(page::DOWNLOADS_SHEET.into()),
    );
    presses(&mut app, &mut home, "menu-settings");
    home.deeds();
    let change = Happening::Chosen("display".into(), vec!["local".into()]);
    does(&mut app, &mut home, change);
    home.state = closed("on");
    confirm_change(&mut app, &mut home);
    assert!(home.ended_saves.is_empty());
    home.state = with_download("ready", Value::Null);
    home.state["downloads"][0]["name"] = json!("Second.pdf");
    changed(&mut app, &mut home);
    does(
        &mut app,
        &mut home,
        Happening::Ended(1, Ending::Failed(Refused::conflict("There is no room."))),
    );
    assert!(home.screen().iter().any(|item| {
        item.parent.as_deref() == Some(page::SETTINGS)
            && matches!(&item.body, Body::Status(status) if status.text.contains("Invoice 12.pdf"))
    }));
    does(&mut app, &mut home, Happening::Left(page::SETTINGS.into()));
    assert!(home.says().contains("Invoice 12.pdf"));
    assert!(home.says().contains("There is no room."));
    assert!(page::download_rows(&app)[0].badges.is_empty());
}

#[test]
fn a_new_picture_can_reuse_a_download_id_while_library_finishes() {
    let mut home = small_download();
    let mut app = running(&mut home);
    presses(&mut app, &mut home, "downloads");
    row_action(&mut app, &mut home, "download:1", "library");
    drive(app.work(&mut home)).unwrap();
    home.state["picture"] = json!("browser:4567");
    home.state["downloads"][0]["name"] = json!("Second.pdf");
    changed(&mut app, &mut home);
    assert_eq!(page::download_rows(&app)[0].buttons[0].id, "device");
    does(
        &mut app,
        &mut home,
        Happening::Ended(1, Ending::Failed(Refused::conflict("There is no room."))),
    );
    assert!(home.says().contains("Invoice 12.pdf"));
    assert!(home.says().contains("There is no room."));
}

#[test]
fn dismissing_an_address_error_reveals_the_download_warning() {
    let mut home = FakeHome::with(news_and_shop());
    let mut app = running(&mut home);
    home.refuse
        .push_back(("open", BusError::Invalid("Bad address".into())));
    types(&mut app, &mut home, "two words");
    home.state["notice"] = json!("too_many_downloads");
    changed(&mut app, &mut home);
    assert!(home.says().contains("Bad address"));
    assert!(!home.says().contains("Delete a download"));
    home.deeds();
    presses(&mut app, &mut home, "dismiss");
    assert!(home.deeds().is_empty());
    assert!(home.says().contains("Delete a download"));
    home.state["notice"] = Value::Null;
    presses(&mut app, &mut home, "dismiss");
    assert_eq!(home.deeds(), one("seen", json!({})));
    assert!(!home.says().contains("Delete a download"));
}

#[test]
fn late_stop_waits_for_the_library_result() {
    let mut home = small_download();
    let mut app = running(&mut home);
    presses(&mut app, &mut home, "downloads");
    row_action(&mut app, &mut home, "download:1", "library");
    drive(app.work(&mut home)).unwrap();
    assert!(page::download_rows(&app)[0].buttons.is_empty());
    for button in ["end", "delete", "library"] {
        row_action(&mut app, &mut home, "download:1", button);
    }
    assert!(home.ended_saves.is_empty());
    assert_eq!(home.saves.len(), 1);
    assert!(home.deeds().iter().all(|(op, _)| op != "download-drop"));
    does(&mut app, &mut home, Happening::Ended(1, Ending::Done(1)));
    row_action(&mut app, &mut home, "download:1", "end");
    assert_eq!(page::download_rows(&app)[0].badges[0].label, "Saved");
}

#[test]
fn a_failed_write_releases_the_next_save() {
    let mut home = small_download();
    let mut other = home.state["downloads"][0].clone();
    other["id"] = json!("download:2");
    home.state["downloads"].as_array_mut().unwrap().push(other);
    home.blocked_save = Some(1);
    let mut app = running(&mut home);
    presses(&mut app, &mut home, "downloads");
    for id in ["download:1", "download:2"] {
        row_action(&mut app, &mut home, id, "library");
    }
    assert_eq!(drive(app.work(&mut home)).unwrap(), Pace::Soon);
    drive(app.work(&mut home)).unwrap();
    assert_eq!(home.saved, [7], "the second save can pass the first");
    drive(app.work(&mut home)).unwrap();
    drive(app.work(&mut home)).unwrap();
    assert_eq!(home.ended_saves, [1]);
    assert!(home.says().contains("Disk full"));
    assert_eq!(page::download_rows(&app)[0].buttons[0].id, "device");
    assert_eq!(drive(app.work(&mut home)).unwrap(), Pace::Idle);
}

#[test]
fn the_last_download_refresh_recovers_without_another_event() {
    let mut home = FakeHome::with(with_download("running", Value::Null));
    let mut app = running(&mut home);
    presses(&mut app, &mut home, "downloads");
    home.state["downloads"][0]["state"] = json!("ready");
    home.refuse
        .push_back(("state", BusError::Timeout("Busy".into())));
    changed(&mut app, &mut home);
    assert!(home.says().contains("Busy"));
    assert_eq!(drive(app.work(&mut home)).unwrap(), Pace::Soon);
    drive(app.work(&mut home)).unwrap();
    assert_eq!(home.parts.last().unwrap().rows[0].buttons[0].id, "device");
    assert!(!home.says().contains("Busy"));
    assert_eq!(drive(app.work(&mut home)).unwrap(), Pace::Idle);
}

#[test]
fn the_full_list_says_how_to_make_room() {
    let mut home = small_download();
    home.state["notice"] = json!("too_many_downloads");
    let mut app = running(&mut home);
    assert!(home.says().contains("Delete"));
    presses(&mut app, &mut home, "downloads");
    assert!(home.screen().iter().any(|item| {
        item.parent.as_deref() == Some(page::DOWNLOADS_SHEET)
            && matches!(&item.body, Body::Status(status) if status.text.contains("Delete"))
    }));
    for why in ["too_many", "no_room"] {
        home.state = with_download("failed", json!(why));
        changed(&mut app, &mut home);
        let rows = page::download_rows(&app);
        let help = &rows[0].cells[1][0].text;
        assert!(help.contains("Delete") && !help.contains("Save or"));
    }
}

#[test]
fn leaving_settings_after_a_failed_retry_restores_home_messages() {
    for exit in ["reset", "downloads", "all-tabs"] {
        let mut home = FakeHome::with(news_and_shop());
        let mut app = running(&mut home);
        for button in ["menu-settings", "retry-choices"] {
            home.refuse
                .push_back(("choices", BusError::Timeout("Busy".into())));
            presses(&mut app, &mut home, button);
            assert!(home.enabled("retry-choices"));
            assert!(home.says().contains("Busy"));
        }
        if exit == "reset" {
            home.state = closed("on");
            home.state["said"] = json!({ "text": "Browser is reset.", "tone": "neutral" });
        }
        presses(&mut app, &mut home, exit);
        assert!(home.find(page::SETTINGS).is_none());
        assert!(!home.says().contains("Busy"), "{exit}");
        assert!(app.choices_error.is_none());
        if exit == "reset" {
            assert!(home.says().contains("Browser is reset."));
            assert!(home.enabled("dismiss"));
        }
    }
}

#[test]
fn persistent_refresh_failures_stop_and_a_new_event_can_retry() {
    for error in [
        BusError::Timeout("Busy".into()),
        BusError::Unavailable("Busy".into()),
    ] {
        let mut home = FakeHome::with(closed("on"));
        let mut app = running(&mut home);
        for _ in 0..4 {
            home.refuse.push_back(("state", error.clone()));
        }
        changed(&mut app, &mut home);
        for _ in 0..2 {
            assert_eq!(drive(app.work(&mut home)).unwrap(), Pace::Soon);
        }
        assert_eq!(drive(app.work(&mut home)).unwrap(), Pace::Idle);
        assert_eq!(drive(app.work(&mut home)).unwrap(), Pace::Idle);
        assert_eq!(home.calls.len(), 3);
        assert!(home.enabled("dismiss"));
        presses(&mut app, &mut home, "dismiss");
        assert!(!home.says().contains("Busy"));
        presses(&mut app, &mut home, "menu-settings");
        let choice = Happening::Chosen("display".into(), vec!["local".into()]);
        does(&mut app, &mut home, choice);
        assert!(home.find(page::CHANGE).is_some(), "the last state is stale");
        changed(&mut app, &mut home);
        assert_eq!(drive(app.work(&mut home)).unwrap(), Pace::Soon);
        drive(app.work(&mut home)).unwrap();
        assert!(!home.says().contains("Busy"));
        assert_eq!(drive(app.work(&mut home)).unwrap(), Pace::Idle);
    }
}

#[test]
fn an_unreadable_state_waits_for_an_event() {
    let mut home = FakeHome::with(news_and_shop());
    let mut app = running(&mut home);
    home.refuse
        .push_back(("state", BusError::Internal("Unreadable".into())));
    changed(&mut app, &mut home);
    assert_eq!(drive(app.work(&mut home)).unwrap(), Pace::Idle);
    assert!(home.enabled("dismiss"));
    assert!(home.says().contains("Unreadable"));
    changed(&mut app, &mut home);
    assert!(!home.says().contains("Unreadable"));
}

#[test]
fn settings_retries_without_showing_old_choices() {
    let mut home = FakeHome::with(news_and_shop());
    let mut app = running(&mut home);
    for _ in 0..2 {
        home.refuse
            .push_back(("choices", BusError::Timeout("Busy".into())));
        presses(&mut app, &mut home, "menu-settings");
        assert!(home.find("way-out").is_none());
        assert!(home.enabled("retry-choices"));
        assert!(home.screen().iter().any(|item| {
            item.parent.as_deref() == Some(page::SETTINGS)
                && matches!(&item.body, Body::Status(status) if status.tone == Tone::Bad)
        }));
        presses(&mut app, &mut home, "retry-choices");
        assert!(home.find("way-out").is_some());
        assert!(home.find("retry-choices").is_none());
        assert!(!home.says().contains("Busy"));
    }
}
