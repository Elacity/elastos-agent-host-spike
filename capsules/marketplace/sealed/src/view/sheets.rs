//! The sheets of Marketplace: one app, offer, model or item, shown whole.

use super::*;

// -- sheets ------------------------------------------------------------------

pub(super) fn sheet(page: &mut Screen, market: &Market, sheet: &Sheet) {
    match sheet {
        Sheet::Paid => market.sales.show(page, market),
        Sheet::App(id) => match market.app(id) {
            Some(app) => app_sheet(page, market, app),
            None => gone(page),
        },
        Sheet::Service(id) => match market.service(id) {
            Some(service) => service_sheet(page, market, service),
            None => gone(page),
        },
        Sheet::Webspace(id) => match market.webspace(id) {
            Some(space) => webspace_sheet(page, market, space),
            None => gone(page),
        },
        Sheet::Copy(copy) => match market.copies.here.as_ref().and_then(|now| now.now(copy)) {
            Some(copy) => copy_sheet(page, market, copy),
            None => gone(page),
        },
        Sheet::Fee { deal, effect, .. } => fee_sheet(page, market, deal, effect),
        Sheet::Offer(id) => match market.offer_shown(id) {
            Some(offer) => offer_sheet(page, market, offer),
            None => gone(page),
        },
        Sheet::Model(id) => match market.model(id) {
            Some(model) => model_sheet(page, market, model),
            None => gone(page),
        },
        Sheet::Shared(id) => match market.shared_model(id) {
            Some(shared) => shared_sheet(page, shared),
            None => gone(page),
        },
        Sheet::Buy { mint, .. } => match market.item(mint) {
            Some(item) => buy_sheet(page, market, item),
            None => gone(page),
        },
        Sheet::Share(mint) => match market
            .item(mint)
            .and_then(|item| Some((item, item.link.as_ref()?)))
        {
            Some((item, link)) => {
                let title = format!("Share {}", market.title(item));
                page.sheet(&title, "", true, |page| share(page, link));
            }
            None => gone(page),
        },
        Sheet::Listing {
            listing,
            details,
            changed,
        } => {
            listing_sheet(page, market, listing, *details, changed.as_deref());
        }
    }
}

/// What the sheet was about went away while it was open.
pub(super) fn gone(page: &mut Screen) {
    page.sheet("No longer there", "", true, |page| {
        page.say(
            "gone",
            "This is no longer on the list. Close this and look again.",
        );
    });
}

pub(super) fn publisher(maker: &Maker) -> &'static str {
    match maker {
        Maker::Home => "Release signature verified",
        Maker::Other { .. } => "Signed by its publisher",
        Maker::Unknown => "Publisher verification unavailable",
    }
}

pub(super) fn trust(word: &str) -> &'static str {
    match word {
        "verified-at-install" => "Signature checked when it was installed",
        "revoked" => "Withdrawn by its publisher",
        "cid-with-manifest-signature" => "Published content with a declared signature",
        "local-manifest-signature" => "Local signature declared",
        "cid-without-manifest-signature" => "Published content declared",
        "local-dev" => "Local app",
        _ => "Not declared",
    }
}

pub(super) fn signed(word: &str) -> &'static str {
    match word {
        "verified-at-install" => "Signature checked when it was installed",
        "manifest-signature-declared" => "Signature declared",
        "no-manifest-signature" => "Signature not declared",
        _ => "Signature status unavailable",
    }
}

pub(super) fn app_sheet(page: &mut Screen, market: &Market, app: &App) {
    let verb = if app.opens.is_some() { "Open" } else { "" };
    let kind = match app.kind {
        Kind::App => "App",
        Kind::Viewer => "Viewer",
        Kind::Content => "Content",
    };
    page.sheet(&app.name, verb, true, |page| {
        page.group("sheet-head", Arrangement::Row, "", |page| {
            if let Some(picture) = &app.picture {
                let source = Picture::Home(picture.clone());
                let alt = format!("Icon of {}", cut(&app.name, 180));
                page.image("sheet-icon", source, &alt).size(Size::Small);
            }
            page.group("sheet-names", Arrangement::Column, "", |page| {
                if !app.line().is_empty() {
                    page.small("sheet-maker", &app.line());
                }
                if !app.version.is_empty() {
                    page.small("sheet-version", &format!("Version {}", app.version));
                }
                page.group("sheet-badges", Arrangement::Row, "", |page| {
                    page.badge("badge-kind", kind, Tone::Neutral);
                    if app.installed {
                        page.badge("badge-installed", "Installed", Tone::Good);
                    }
                    if app.withdrawn() {
                        page.badge("badge-withdrawn", "Withdrawn", Tone::Bad);
                    }
                });
            });
        });
        if app.withdrawn() {
            page.tells("withdrawn", "Its publisher withdrew this app. It does not open any more. Your saved data stays on this computer.", Tone::Bad);
        }
        if app.withdrawn() && !app.withdrawal_reason.is_empty() {
            page.head("reason-title", 3, "Why the publisher withdrew it");
            page.say("reason", &app.withdrawal_reason);
        } else {
            page.head("about-title", 3, "About");
            page.say("about", &app.about);
        }
        if !app.note.is_empty() {
            page.head("note-title", 3, "Its maker");
            page.say("note", &app.note);
        }
        if app.withdrawn() && app.removable && app.available_version.is_none() {
            page.say("another", "Look for Update in Discover first. If the same publisher offers another version with only an Install button, remove this one and install that one.");
        }
        if app.needs_publisher() {
            page.group("approve", Arrangement::Card, "Publisher", |page| {
                page.say("approve-why", "You no longer approve its publisher, so this app does not open. Home can ask you again.");
                let free = market.owner && market.asking_publisher.is_none();
                page.press("ask-publisher", "Approve publisher", Some("unlock"), Look::Primary, free);
                if !market.owner {
                    page.small("approve-who", "Only the owner of this Home can approve a publisher.");
                }
            });
        }
        if let Some((version, _)) = &app.available_version {
            page.group("available", Arrangement::Card, "Update", |page| {
                page.say("available-why", &format!("Version {version} is available. Open Inbox to update this app."));
                page.press("update-inbox", "Open Inbox", Some("bell"), Look::Plain, true);
            });
        }
        if let Some((version, asks)) = &app.next {
            page.group("next", Arrangement::Card, "Update", |page| {
                page.say("next-why", &format!("Version {version} asks for more. Review it in Inbox. The version you have stays until then."));
                page.bullets("next-asks", "What the new version asks for", asks);
                page.press("inbox", "Open Inbox", Some("bell"), Look::Plain, true);
            });
        }
        if let Some(asks) = &app.asks {
            page.part("asks", "What it may ask for", asks);
        }
        let opened = match &app.opens {
            Some(opens) if opens.app == "wallet" && app.id != "wallet" => "Opens through Wallet".to_string(),
            Some(_) => "Opens from Home".into(),
            None => "Does not open from Home".into(),
        };
        let mut status = vec![
            format!("Trust: {}", trust(&app.trust)),
            if app.installed { "Installed on this Home" } else { "Not installed on this Home" }.to_string(),
            opened,
        ];
        if app.pays {
            status.push("Supports payments".into());
        }
        if app.protected {
            status.push("Uses protected content".into());
        }
        page.part("state", "Status", &status);
        let mut works = Vec::new();
        works.extend(app.viewer.iter().map(|viewer| format!("Opens with {viewer}")));
        if !app.takes.is_empty() {
            works.push(format!("Accepts {}", app.takes.join(", ")));
        }
        if !app.needs.is_empty() {
            works.push(format!("Needs {}", app.needs.join(", ")));
        }
        page.part("works", "Works with", &works);
        page.part("can", "What it does for you", &app.can);
        let mut technical = vec![
            format!("Source: {}", if app.shared_content { "Published content" } else { "This computer" }),
            format!("Kind: {kind}"),
            signed(&app.signed).to_string(),
            publisher(&app.maker).to_string(),
        ];
        if !app.form.is_empty() {
            technical.push(format!("Form: {}", app.form));
        }
        page.part("technical", "Technical details", &technical);
        if app.removable {
            let free = market.owner && market.removing.is_none();
            page.press("remove", "Remove this app", Some("trash"), Look::Danger, free);
            if !market.owner {
                page.small("remove-who", "Only the owner of this Home can remove apps.");
            }
        }
    });
}

pub(super) fn offer_sheet(page: &mut Screen, market: &Market, offer: &Offer) {
    let held = matches!(market.passes.get(&offer.id), Some(Pass::Held));
    // An offer that ended is only here for a purchase that goes on.
    let there = market.offer(&offer.id).is_some() && (held || !offer.sells());
    let verb = offer.verb().filter(|_| there).unwrap_or_default();
    let free = market.owner && market.installing.is_none() && offer.can_come();
    page.sheet(&offer.name, verb, free, |page| {
        page.small("sheet-maker", &format!("Publisher key {}", offer.key));
        for (index, picture) in offer.screenshots.iter().enumerate() {
            let alt = format!("Screenshot {} of {}", index + 1, cut(&offer.name, 160));
            page.image(&format!("screenshot-{index}"), Picture::Home(picture.clone()), &alt)
                .size(Size::Large);
        }
        if !offer.version.is_empty() {
            page.small("sheet-version", &format!("Version {}", offer.version));
        }
        if offer.service {
            page.badge("badge-service", "Service", Tone::Neutral);
        }
        if offer.webspace {
            page.badge("badge-webspace", "WebSpace", Tone::Neutral);
        }
        if offer.paid {
            page.badge("badge-paid", "Paid app", Tone::Neutral);
        }
        if let Some(price) = &offer.price {
            page.rich("price", TextRole::Paragraph, vec![strong(price.clone())]);
        }
        match offer.approved {
            true => page.badge("badge-maker", "You approved this publisher", Tone::Good),
            false => page.badge("badge-maker", "New publisher", Tone::Neutral),
        };
        page.head("about-title", 3, "About");
        page.say("about", &offer.about);
        if !offer.cannot.is_empty() {
            page.say("computer", &offer.cannot);
        }
        if offer.sells() {
            pass_part(page, market, offer);
        }
        let asks = match (offer.service, offer.webspace) {
            (true, _) => "What it does and what it can reach",
            (_, true) => "What is in it, and who may come",
            _ => "What it asks for",
        };
        page.part("asks", asks, &offer.asks);
        let needs: Vec<_> = offer.needs.iter().map(Need::says).collect();
        page.part("needs", "Services it uses", &needs);
        if offer.service {
            page.head("runs-title", 3, "Before it runs");
            page.say("runs", "Home asks you in Inbox if you want to use it.");
        }
        if !offer.approved {
            page.head("before-title", 3, "Before it installs");
            page.say("before", "Home asks you to approve this publisher. Check that the key matches the one the publisher gave you.");
        }
        match offer.state {
            OfferState::Waiting => page.say("waiting", "This service is waiting in Inbox."),
            OfferState::Here if offer.webspace => {
                page.say("here", "It is here. Open it in Library, under Spaces.")
            }
            OfferState::Here => page.say("here", "You have this app. Open it from Installed."),
            OfferState::Update => page.say("update", "Your saved data stays."),
            OfferState::New => {}
        }
        if !market.owner {
            page.small("who", "Only the owner of this Home can install apps.");
        }
    });
}

/// The price of a paid app, or how its purchase stands. Home's last answer alone
/// has a price to press.
pub(super) fn pass_part(page: &mut Screen, market: &Market, offer: &Offer) {
    let id = offer.id.as_str();
    let numbered = market.has_copies(offer);
    let press = market.presses.get(id).map(|(_, press)| press);
    page.head("price-title", 3, "Price");
    if let Some(press) = press.filter(|press| !press.over) {
        page.small(
            "purchase-terms",
            &format!("{} from {}", press.terms.says, press.terms.seller()),
        );
        let asks = !offer.approved && press.stage.is_none();
        page.tells("pass-says", press.says(numbered, asks), Tone::Neutral);
        match press.in_wallet() {
            true => page.press("wallet", "Open Wallet", Some("card"), Look::Primary, true),
            false => page.press("pass-wait", "Buying…", None, Look::Plain, false),
        }
        return;
    }
    let ended = press.and_then(|press| Some((press.refused.as_ref()?, &press.terms)));
    let said = ended.map(|(refusal, terms)| pass::why(refusal, Some(terms), numbered));
    let mut says = Vec::new();
    let mut tone = Tone::Neutral;
    if let Some(said) = said {
        says.push(said);
        tone = Tone::Warning;
    }
    let look = market.pass_look(id);
    // The price of an offer goes with it.
    let ended_offer = Pass::Refused(pass::Refusal::code("terms_changed"));
    let now = match market.passes.get(id) {
        Some(Pass::Offered { .. }) if market.offer(id).is_none() => Some(&ended_offer),
        now => now,
    };
    match now {
        None if numbered => says.push("Home looks up the price.".into()),
        None => says.push("Home asks the chain for the price.".into()),
        Some(Pass::Held) if numbered => says.push("You have a copy of this app.".into()),
        Some(Pass::Held) => says.push("You have the pass for this app.".into()),
        Some(Pass::Buying { mine: false, .. }) => says.push(pass::ELSEWHERE.into()),
        Some(Pass::Buying { paid, terms, .. }) if says.is_empty() => {
            let what = match (paid, terms) {
                (true, _) => "Your payment is confirmed. Home is checking for your pass.".into(),
                (_, Some(terms)) => format!("You started to buy this pass for {}.", terms.says),
                _ => "You started to buy this pass. Home could not load the price.".into(),
            };
            says.push(format!("{what} Home starts no second purchase."));
        }
        // The same reason once is enough.
        Some(Pass::Refused(refusal)) if ended.is_none_or(|(old, _)| !old.is_like(refusal)) => {
            says.push(pass::why(refusal, None, numbered));
        }
        _ => {}
    }
    // A fresh price alone does not tell the buyer how the previous press ended.
    let unknown = press.is_some()
        && ended.is_none()
        && !matches!(now, Some(Pass::Held | Pass::Buying { .. }));
    if unknown {
        says.push(if numbered {
            "Home could not confirm the purchase. Check Your copies before you buy again.".into()
        } else {
            "Home could not confirm the purchase. Check Wallet before you buy again.".into()
        });
        tone = Tone::Warning;
    }
    page.tells("pass-says", &says.join(" "), tone);
    if !numbered && (unknown || ended.is_some_and(|(reason, _)| reason.short_of_funds())) {
        page.press("wallet", "Open Wallet", Some("card"), Look::Plain, true);
    }
    match now {
        Some(Pass::Buying {
            mine: true,
            terms: Some(_),
            ..
        }) => page.press(
            "pass-go-on",
            "Continue",
            Some("play"),
            Look::Primary,
            market.owner,
        ),
        Some(Pass::Offered { chain, offers }) => {
            // Nobody pays for an app that this Home could not install.
            let free = market.owner && offer.can_come();
            for (place, terms) in offers.iter().enumerate() {
                let name = format!("Offer from {}", terms.seller());
                page.group(&format!("pass-{place}"), Arrangement::Card, &name, |page| {
                    let price = vec![strong(terms.says.clone())];
                    page.rich(&format!("pass-{place}-price"), TextRole::Paragraph, price);
                    let from = format!("Sold by {} on {chain}", terms.seller());
                    page.small(format!("pass-{place}-from"), &from);
                    let buy = format!("Buy for {}", terms.says);
                    let id = format!("pass-{look}-{place}");
                    page.press(id, &buy, Some("card"), Look::Primary, free);
                });
            }
        }
        Some(Pass::Refused(reason)) if reason.off() && market.owner => {
            market.switch_button(page, true);
        }
        Some(Pass::Refused(_))
        | Some(Pass::Buying {
            mine: true,
            terms: None,
            ..
        }) => {
            if matches!(now, Some(Pass::Refused(_))) {
                market.sales.access(page, market);
            }
            page.press(
                "look-at-pass",
                "Look again",
                Some("refresh"),
                Look::Plain,
                true,
            );
        }
        _ => {}
    }
    if !market.owner {
        page.small("pass-who", "Only the owner of this Home can buy an app.");
    }
    page.part(
        "get",
        "What you get",
        &pass::what_you_get(&offer.name, numbered),
    );
}

pub(super) fn service_sheet(page: &mut Screen, market: &Market, service: &Service) {
    page.sheet(&service.word, "", true, |page| {
        page.small("sheet-maker", &format!("Publisher key {}", service.key));
        if !service.version.is_empty() {
            page.small("sheet-version", &format!("Version {}", service.version));
        }
        page.head("about-title", 3, "About");
        page.say("about", &service.about);
        let files = match service.saved {
            Some(saved) => format!("Its files take {}.", bytes(saved)),
            None => "Size unknown".into(),
        };
        page.part("state", "Status", &[service.says(), files]);
        page.part("can", "What it does and what it can reach", &service.can);
        let apps = match service.used_by.is_empty() {
            true => vec!["No app uses it.".to_string()],
            false => service.used_by.clone(),
        };
        page.part("used-by", "Apps that use it", &apps);
        if !service.used_by.is_empty() {
            let gone = format!(
                "These apps are removed with it: {}. Their saved data stays.",
                service.used_by.join(", ")
            );
            page.head("if-title", 3, "If you remove it");
            page.say("if", &gone);
        }
        let free = market.owner && !market.removing_service;
        page.group("service-do", Arrangement::Row, "", |page| {
            page.press(
                "remove-service",
                "Remove this service",
                Some("trash"),
                Look::Danger,
                free,
            );
            page.press(
                "remove-service-files",
                "Remove it and its files",
                Some("trash"),
                Look::Danger,
                free,
            );
        });
    });
}

pub(super) fn webspace_sheet(page: &mut Screen, market: &Market, space: &Webspace) {
    page.sheet(&space.title, "", true, |page| {
        page.small("sheet-maker", &format!("Publisher key {}", space.key));
        if !space.version.is_empty() {
            page.small("sheet-version", &format!("Version {}", space.version));
        }
        page.head("about-title", 3, "About");
        page.say("about", &space.about);
        if !space.state.is_empty() {
            page.part("state", "Status", std::slice::from_ref(&space.state));
        }
        page.part("says", "What is in it, and who may come", &space.says);
        page.say("where", "Open it in Library, under Spaces.");
        let free = market.owner && !market.ending_stay;
        page.press(
            "end-stay",
            "End its stay",
            Some("trash"),
            Look::Danger,
            free,
        );
        page.small("end-stay-means", "Everybody keeps what they put into it.");
    });
}

pub(super) fn copies_page(page: &mut Screen, market: &Market) {
    if let Some(problem) = &market.copies.problem {
        page.tells("copies-problem", problem, Tone::Bad);
        page.press(
            "copies-again",
            "Try again",
            Some("refresh"),
            Look::Plain,
            true,
        );
    }
    let Some(copies) = &market.copies.here else {
        if market.copies.problem.is_none() {
            page.say("loading", "Home looks for your copies…");
        }
        return;
    };
    let has = copies::coins(copies.coins);
    page.small(
        "coins",
        &format!("You have {has}. They are for trying this out and are not money."),
    );
    if market.copy_busy {
        page.tells("copy-busy", "Home changes your copies…", Tone::Neutral);
    }
    for (id, title) in [
        ("for-you", "For you"),
        ("yours", "Yours"),
        ("borrowed", "Lent to you"),
        ("for-sale", "For sale"),
    ] {
        shelf(page, market, id, title);
    }
    if market.lists.values().all(|list| list.keys.is_empty()) {
        let none = match market.search.is_empty() {
            true => "There are no numbered copies on this Home yet.",
            false => "No copy has this name.",
        };
        page.say("nothing", none);
    }
}

/// An own copy: what may be done with it, the form to pass it on, its owners.
pub(super) fn copy_sheet(page: &mut Screen, market: &Market, copy: &Copy) {
    let CopyState::Yours {
        may,
        lent,
        offered,
        owners,
    } = &copy.state
    else {
        return gone(page);
    };
    page.sheet(&copy.title, "", true, |page| {
        page.small("sheet-maker", &copy.which());
        match (lent, offered) {
            (Some((_, until)), _) => {
                let says = vec![span(copy.says()), moment(" · until ", *until)];
                page.rich("copy-state", TextRole::Paragraph, says);
                page.small("copy-back", "It comes back to you by itself.");
            }
            (_, Some(_)) => {
                page.say("copy-state", &copy.says());
                page.small("copy-stays", "Until somebody takes it, it stays yours.");
                let free = !market.copy_busy;
                page.press("withdraw", "Take the offer back", None, Look::Plain, free);
            }
            _ => pass_on(page, market, copy, may),
        }
        page.part("may", "What you may do", &may.says());
        page.small(
            "copy-where",
            "You find it among your apps in Home when it is installed.",
        );
        page.head("owners-title", 3, "Its owners");
        page.group("owners", Arrangement::Bullets, "Its owners", |page| {
            for (place, (name, since)) in owners.iter().enumerate() {
                let line = vec![span(outside(name)), moment(", since ", *since)];
                page.rich(&format!("owners.{place}"), TextRole::Paragraph, line);
            }
        });
    });
}

pub(super) fn pass_on(page: &mut Screen, market: &Market, copy: &Copy, may: &copies::May) {
    let Some(copies) = &market.copies.here else {
        return;
    };
    let kinds = copies.kinds(may);
    let Some(draft) = market.drafts.get(&market.copy_key(copy)) else {
        return;
    };
    if kinds.is_empty() {
        if may.give || may.lend_days > 0 {
            page.say(
                "nobody",
                "There is nobody to choose yet. Add somebody in People first.",
            );
        }
        return;
    }
    let row = |key: &str, name: &str| OptionRow {
        key: key.into(),
        label: label(name),
        detail: String::new(),
        icon: None,
    };
    let choice = |name: &str, look: ChoiceLook, options: Vec<OptionRow>, chosen: &str| {
        let chosen = options
            .iter()
            .filter(|row| row.key == chosen)
            .map(|row| row.key.clone())
            .collect();
        Body::Choice(Choice {
            label: name.into(),
            look,
            options,
            chosen,
            many: false,
            enabled: !market.copy_busy,
        })
    };
    page.head("pass-on-title", 3, "Pass it on");
    let form = page.form("offer-copy", "Pass it on", "Offer it", |page| {
        let kinds = kinds.iter().map(|(kind, name)| row(kind, name)).collect();
        page.put(
            "copy-kind",
            choice("What", ChoiceLook::Segments, kinds, &draft.kind),
        );
        let mut people: Vec<_> = copies
            .people
            .iter()
            .map(|(id, name)| row(id, name))
            .collect();
        if draft.kind == "sale" {
            people.push(row(ANYBODY, "Whoever pays first"));
        }
        page.put("copy-to", choice("To", ChoiceLook::Menu, people, &draft.to));
        if draft.kind == "loan" {
            let loans = copies::loans(may);
            let loans = loans.map(|(minutes, name)| row(&minutes.to_string(), name));
            let chosen = draft.minutes.to_string();
            page.put(
                "copy-minutes",
                choice("For how long", ChoiceLook::Menu, loans.collect(), &chosen),
            );
        }
        if draft.kind == "sale" {
            let price = page.field("copy-price", "Price in test coins").required();
            price
                .max_bytes(40)
                .value(&draft.price)
                .problem(&draft.problem);
        }
        let note = match draft.kind.as_str() {
            "gift" => "The copy stays yours until the other person takes it.",
            "loan" => {
                "The copy stays yours while it is lent. Only the other person can open it then."
            }
            _ => "The copy stays yours until somebody pays. Then it is theirs.",
        };
        page.small("copy-note", note);
        if draft.kind != "sale" && !draft.problem.is_empty() {
            page.tells("copy-problem", &draft.problem, Tone::Bad);
        }
    });
    form.enabled(!market.copy_busy);
}

pub(super) fn fee_sheet(page: &mut Screen, market: &Market, deal: &str, effect: &str) {
    page.sheet("Replacement hash", "", true, |page| {
        page.say("fee-why", "Did you speed this payment up in your own wallet? Then it has a new hash there. Home checks it on the chain and goes on with the same purchase.");
        let waits = market.fee_of(deal).is_some_and(|open| open == effect);
        if !waits {
            page.tells("fee-over", "This purchase no longer waits for that payment.", Tone::Neutral);
        }
        let send = match market.fee_busy {
            true => "Checking…",
            false => "Check it",
        };
        let free = waits && !market.fee_busy;
        let form = page.form("fee", "Replacement hash", send, |page| {
            let typed = market.fee_typed.get(effect).cloned().unwrap_or_default();
            let field = page.field("hash", "New transaction hash").required().enabled(free);
            field.max_bytes(200).value(&typed).problem(&note(&market.fee_said));
        });
        form.enabled(free);
    });
}

pub(super) fn model_sheet(page: &mut Screen, market: &Market, model: &Model) {
    let late = market.finishing_late(&model.id);
    let phase = model.runtime.phase(late);
    let working = model.runtime.at_work();
    let verb = match phase {
        Phase::Ready => "Open in Assistant",
        _ if working => "",
        Phase::Finishing => "",
        Phase::NoService if model.runtime.why.as_deref() == Some("catalog_updated") => "Use",
        Phase::Absent | Phase::Removed => "Get",
        _ => "Try again",
    };
    let may = !market.model_busy && (phase == Phase::Ready || model.fits == "fits");
    page.sheet(&model.name, verb, may, |page| {
        page.small("sheet-maker", &format!("Verified publisher · {}", model.maker));
        if !model.version.is_empty() {
            page.small("sheet-version", &format!("Version {}", model.version));
        }
        page.head("about-title", 3, "About");
        page.say("about", &model.about);
        page.head("state-title", 3, "Status");
        let says = match (&market.model_said, market.model_lost) {
            (Some(said), _) => (said.clone(), Tone::Bad),
            (None, true) => ("The state of this model is not known right now. Press Refresh before you try again.".into(), Tone::Warning),
            (None, false) => {
                let tone = match phase {
                    Phase::Ready => Tone::Good,
                    Phase::Failed | Phase::NoService => Tone::Bad,
                    _ => Tone::Neutral,
                };
                (model.runtime.says(late), tone)
            }
        };
        page.tells("model-status", &says.0, says.1);
        if let Some(work) = model.runtime.work.as_ref().filter(|work| working && work.of > 0) {
            let progress = page.progress("getting", "Download of the model", work.done, work.of);
            if !work.stopping && !market.model_busy {
                progress.can_stop();
            }
            let part = percent(work.done, work.of);
            page.small("getting-says", &format!("{} · {part}%", bytes_of(work.done, work.of)));
        }
        page.bullets("model-facts", "Facts", &[
            format!("Download size: {}", bytes(model.size)),
            model.memory().to_string(),
        ]);
        if model.blocked {
            page.tells("model-blocked", crate::store::MODEL_BLOCKED, Tone::Warning);
        }
        if market.model_said.is_some() || market.model_lost {
            page.press("look", "Refresh", Some("refresh"), Look::Plain, true);
        }
        if model.runtime.here {
            page.small("model-remove", "To remove it from this Home, open This Home > Models.");
        }
        page.part("technical", "Technical details", &[
            "The signature of the list was checked".to_string(),
            format!("Content ID: {}", model.id),
        ]);
    });
}

pub(super) fn shared_sheet(page: &mut Screen, shared: &Shared) {
    page.sheet(&shared.name, "Open in Assistant", true, |page| {
        page.small("sheet-maker", &format!("Shared by {}", shared.owner));
        page.head("about-title", 3, "About");
        page.say(
            "about",
            &format!("Shared with this Home by {}.", shared.owner),
        );
        let ends = Moment {
            at_ms: shared.ends_at.saturating_mul(1_000),
            look: MomentLook::DayAndClock,
        };
        page.rich(
            "ends",
            TextRole::Paragraph,
            vec![Span {
                when: Some(ends),
                ..span("Access ends ")
            }],
        );
        let facts: Vec<_> = shared
            .facts
            .iter()
            .map(|(term, value)| format!("{term}: {value}"))
            .collect();
        page.part("facts", "What to know", &facts);
    });
}

/// The price before the wallet asks: it asks for a signature and not for a
/// decision.
pub(super) fn buy_sheet(page: &mut Screen, market: &Market, item: &Item) {
    let digits = &item.price;
    let price = price(digits, &item.coin, &market.coins);
    let known = market.coins.iter().any(|coin| coin.address == item.coin);
    // A coin that this Home does not know has no price in words.
    let verb = match known {
        true => format!("Buy for {}", price.short),
        false => "Buy".into(),
    };
    page.sheet(&market.title(item), &label(&verb), true, |page| {
        page.small("sheet-file", &item.name);
        page.part("pay", "What you pay", &[
            format!("{} ({})", price.short, price.full),
            format!("One copy, of {} still listed", item.quantity),
            format!("Sold by {}", short_address(&item.seller)),
            item.kept.clone(),
        ]);
        let mut all = vec![
            format!("Seller: {}", item.seller),
            format!("Coin: {}", item.coin),
            format!("Amount: {digits} of its smallest unit"),
            format!("Type: {}", item.mime),
        ];
        if !item.codecs.is_empty() {
            all.push(format!("Codecs: {}", item.codecs));
        }
        all.push(format!("Token ID: {}", item.token));
        page.part("all-details", "All details", &all);
        page.head("then-title", 3, "What happens next");
        page.say("then", "Your wallet asks you to approve the payment. The item arrives in your Library once the payment is confirmed.");
    });
}

pub(super) fn listing_sheet(
    page: &mut Screen,
    market: &Market,
    listing: &Listing,
    details: bool,
    changed: Option<&str>,
) {
    let asset = listing.name.asset();
    let copying = market.copying.contains(&asset);
    let bought = listing.access == Access::Purchased;
    let can_copy = bought && !listing.keys_away && listing.opens != Opens::Elsewhere;
    let verb = match (can_copy, copying) {
        (true, true) => "Downloading…",
        (true, false) => "Download copy",
        _ => "",
    };
    page.sheet(&listing.title, verb, !copying, |page| {
        if let Some(picture) = &listing.picture {
            let source = Picture::Home(picture.clone());
            let alt = format!("Cover of {}", cut(&listing.title, 180));
            page.image("sheet-cover", source, &alt);
        }
        let running = market.running(listing);
        let deal = listing.deal();
        let own = match listing.access {
            Access::Purchased => Some("You own this."),
            Access::Creator => Some("You listed this."),
            Access::Available => None,
        };
        let mut notes: Vec<String> = Vec::new();
        notes.extend(listing.keys_away.then(|| KEYS_AWAY.to_string()));
        notes.extend(own.map(str::to_owned));
        let unsure = own.is_none() && listing.unsure() && !listing.keys_away && running.is_none();
        if unsure && !details {
            notes.push("Home could not check whether you already have this item.".into());
        }
        if market.buying.get(&deal).is_some_and(|buying| buying.lost) {
            notes.push(media::LOST_OFFER.into());
        }
        notes.extend(
            copying.then(|| {
                "Building your copy on this Home. This can take a few minutes.".to_string()
            }),
        );
        let gone =
            changed.and_then(|seller| listing.offers.iter().find(|offer| offer.seller == seller));
        notes.extend(gone.map(|offer| match offer.gone {
            true => "This offer is no longer available.".to_string(),
            false => "The seller changed the terms. Review and confirm.".to_string(),
        }));
        // The person who made it can pass the link on.
        page.tells(
            "listing-status",
            &notes.join(" "),
            if listing.keys_away {
                Tone::Warning
            } else {
                Tone::Neutral
            },
        );
        if listing.keys_away && market.owner {
            let name = match market.connecting {
                true => "Home asks you…",
                false => "Connect default hosting pool",
            };
            page.press(
                "connect-pool",
                name,
                None,
                Look::Primary,
                !market.connecting,
            );
        }
        if unsure && !details {
            let reading = market.reading.contains(&asset);
            let name = if reading {
                "Checking…"
            } else {
                "Check access"
            };
            page.press(
                "check-access",
                name,
                Some("refresh"),
                Look::Primary,
                !reading,
            );
        }
        if listing.access == Access::Creator {
            share(page, &listing.uri);
        }
        // Who bought it needs no other sellers; what it is, is what counts.
        if details || bought {
            return properties(page, market, listing);
        }
        match listing.opens {
            Opens::Unproven => page.small("opens", "Not yet verified to open here"),
            Opens::Elsewhere => page.small("opens", "Opens on ela.city"),
            _ => {}
        }
        if !listing.about.is_empty() {
            page.say("about", &listing.about);
        }
        page.head("offers-title", 3, "Offers");
        let recorded = running.as_ref().and_then(|(_, terms)| terms.as_ref());
        let offers = listing.offers_with(recorded);
        if offers.is_empty() {
            page.say("no-offers", "No live offers.");
        }
        let idle = own.is_none() && !listing.keys_away && !unsure;
        for (index, offer) in offers.iter().enumerate() {
            let new = changed == Some(offer.seller.as_str()) && !offer.gone;
            offer_card(page, market, listing, index, offer, new, idle);
        }
        if let Some((seller, _)) = running.filter(|_| own.is_none()) {
            if !offers
                .iter()
                .any(|offer| Some(&offer.seller) == seller.as_ref())
            {
                page.small("running", "Another purchase of this item is in progress.");
            }
        }
        if listing.more_offers {
            page.small(
                "more-offers",
                &format!("Showing the first {} sellers.", media::MOST_OFFERS),
            );
        }
    });
}

pub(super) fn share(page: &mut Screen, uri: &str) {
    page.group("share", Arrangement::Card, "Share", |page| {
        page.say("share-why", "Anyone with this link can add your listing and buy a copy. They paste it into Add a listing on their own Home.");
        page.button("copy-link", "Copy link").icon("copy").copies(uri);
        page.rich("share-link", TextRole::Code, vec![span(uri)]);
    });
}

pub(super) fn offer_card(
    page: &mut Screen,
    market: &Market,
    listing: &Listing,
    index: usize,
    offer: &Terms,
    new: bool,
    idle: bool,
) {
    let running = market.running(listing);
    let busy = market
        .buying
        .get(&listing.deal())
        .filter(|buying| buying.seller == offer.seller);
    let of_this = running
        .as_ref()
        .filter(|(seller, _)| seller.as_ref() == Some(&offer.seller));
    let price = price(&offer.price(), &offer.coin, &market.coins);
    let seller = short_address(&offer.seller);
    page.group(
        &format!("offer-{index}"),
        Arrangement::Card,
        &format!("Offer from {seller}"),
        |page| {
            let id = |name: &str| format!("offer-{index}-{name}");
            page.rich(
                &id("price"),
                TextRole::Paragraph,
                match offer.gone {
                    true => vec![span(seller.clone())],
                    false => vec![
                        strong(price.short.clone()),
                        quiet(format!(" ({}) from {seller}", price.full)),
                    ],
                },
            );
            let wait = busy.and_then(|buying| buying.wait.as_ref());
            let left = format!(
                "{} available{}",
                offer.quantity,
                if new { " · new terms" } else { "" }
            );
            let says = match (offer.gone, wait, of_this.is_some(), running.is_some()) {
                (true, ..) => "This offer is no longer available".to_string(),
                (_, Some(wait), ..) => wait.note(),
                (_, _, true, _) => format!("Purchase in progress · {}", price.short),
                (_, _, _, true) if idle => "Another purchase of this item is in progress".into(),
                _ => left,
            };
            page.small(id("says"), &says);
            // Home decides whether a payment can start; this only says what is
            // there.
            if let Some(has) = listing.has.get(&offer.coin).filter(|_| !offer.gone) {
                let has = words::price(has, &offer.coin, &market.coins);
                page.small(id("has"), &format!("You have {}", has.short));
            }
            if offer.gone || !idle {
                return;
            }
            match (wait, of_this.is_some(), running.is_some()) {
                (Some(wait), ..) => {
                    let paused = busy.is_some_and(|buying| buying.paused);
                    if wait.person {
                        page.press("wallet", "Approve in wallet", None, Look::Primary, true);
                    }
                    if paused {
                        let name = format!("buy-{}", offer.seller);
                        let look = if wait.person {
                            Look::Plain
                        } else {
                            Look::Primary
                        };
                        page.press(name, "Check status", Some("refresh"), look, true);
                    }
                    if wait.fee.is_some() {
                        page.press("fee", "Replacement hash", None, Look::Plain, true);
                    }
                    if !wait.person && !paused {
                        page.press(id("wait"), wait.label(), None, Look::Plain, false);
                    }
                }
                (_, true, _) => {
                    let name = format!("Continue the purchase from {seller}");
                    page.press(
                        format!("buy-{}", offer.seller),
                        &name,
                        Some("play"),
                        Look::Primary,
                        true,
                    );
                }
                (_, _, other) => {
                    let name = format!("Buy from {seller} for {}", price.short);
                    let look = if other { Look::Plain } else { Look::Primary };
                    page.press(
                        format!("buy-{}", offer.seller),
                        &name,
                        Some("card"),
                        look,
                        !other,
                    );
                }
            }
        },
    );
}

/// What an item is, from its own listing, and who listed it when the market
/// says so.
pub(super) fn properties(page: &mut Screen, market: &Market, listing: &Listing) {
    let row = market
        .items
        .here
        .iter()
        .flatten()
        .find(|item| item.asset() == listing.name.asset());
    let opens = match listing.opens {
        Opens::Here | Opens::Unproven => "Opens here",
        Opens::Elsewhere => "Opens on ela.city",
        Opens::Unknown => "",
    };
    let name = &listing.name;
    let kid = name.kid.clone().unwrap_or_default();
    let seller = row.map(|item| item.seller.clone()).unwrap_or_default();
    let facts: Vec<_> = [
        ("Title", listing.title.as_str()),
        ("Description", &listing.about),
        ("Listed by", &seller),
        ("Chain", &name.network),
        ("Ledger", &name.ledger),
        ("Token ID", &name.token),
        ("Operative", &name.operative),
        ("Key ID", &kid),
        ("Type", &listing.kind),
        ("Opens", opens),
    ]
    .into_iter()
    .filter(|(_, value)| !value.is_empty())
    .map(|(term, value)| format!("{term}: {value}"))
    .collect();
    page.part("properties", "Details", &facts);
}
