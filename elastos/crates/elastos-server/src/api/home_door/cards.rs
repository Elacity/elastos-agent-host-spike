//! The cards of an app, the rights that a person gives, and the answer to each call.

use super::*;

/// How a request from a launch of this Home is shown.
pub(in crate::api) enum Shown {
    /// Not an app that Home opened by its bundle.
    Unknown,
    /// Not to be shown or answered: it is about another person's messages, or
    /// the request is not one that can be answered as it stands.
    Hidden,
    /// The app's name from the record, for somebody who may answer.
    Theirs(String),
}

/// One request as the child lists it now.
pub(in crate::api) struct Request<'a> {
    pub id: &'a str,
    pub launch: &'a str,
    pub resource: &'a str,
    pub action: &'a str,
}

impl Request<'_> {
    pub(super) fn card(&self) -> Card {
        Card {
            launch: self.launch.to_string(),
            resource: self.resource.to_string(),
            action: self.action.to_string(),
        }
    }
}

/// Forgets cards whose request is no longer open.
pub(in crate::api) fn keep_cards(data_dir: &Path, open: &[&str]) {
    with_home(data_dir, |home| {
        home.cards.retain(|id, _| open.contains(&id.as_str()))
    });
}

/// Whoever looked at what waits has to look again: see `looks_to_repeat`.
pub(in crate::api) fn look_again(data_dir: &Path) {
    with_home(data_dir, |home| {
        home.looks_to_repeat = home.looks_to_repeat.wrapping_add(1)
    });
}

/// Goes into Home's news, so that every such look is followed by another one.
pub(in crate::api) fn looks_to_repeat(data_dir: &Path) -> u64 {
    with_home(data_dir, |home| home.looks_to_repeat).unwrap_or(0)
}

/// What is only about the person who opened the app is theirs alone, and so
/// are their messages. The files of a person and what belongs to the Home are
/// answered by somebody else, whoever opened the app. Inbox decides by whom
/// before it asks here.
pub(super) fn may_see(record: &Launch, principal_id: &str, resource: &str) -> bool {
    use crate::principal_did::{belongs, Belongs};
    let openers = record.context.principal_id() == principal_id;
    match belongs(resource) {
        Belongs::Folder(_) => true,
        Belongs::Home => openers || !resource.starts_with(MESSAGING),
        Belongs::Asker => openers,
        Belongs::Nobody => false,
    }
}

/// Whether this launch goes on, as this app, for the sign-in of `context`. A
/// window of the app that comes back shows it again.
pub(in crate::api) fn goes_on(
    data_dir: &Path,
    launch: &str,
    (name, cid): (&str, Option<&str>),
    context: &HomeLaunchTokenContext,
) -> bool {
    with_home(data_dir, |home| {
        let launch = home.launches.get(launch);
        launch.is_some_and(|launch| {
            let same_app = match &launch.app {
                App::Bundle(own) => cid == Some(own.to_string().as_str()),
                App::Release(own) => cid.is_none() && own == name,
            };
            same_app && launch.is_open_in(context.principal_id(), context.session_id())
        })
    })
    .unwrap_or(false)
}

/// Whether opening this run again leaves its record as it is. The run then has
/// all that the person allowed it, and can go on with a new start value.
pub(in crate::api) fn stays(
    data_dir: &Path,
    launch: &str,
    context: &HomeLaunchTokenContext,
) -> bool {
    with_home(data_dir, |home| {
        let launch = home.launches.get(launch);
        launch.is_some_and(|launch| launch.sign_ins().any(|known| known == context))
    })
    .unwrap_or(false)
}

/// The apps that this sign-in has open, by name.
pub(in crate::api) fn open_apps(data_dir: &Path, context: &HomeLaunchTokenContext) -> Vec<String> {
    with_home(data_dir, |home| {
        let mine = |it: &&Launch| it.is_open_in(context.principal_id(), context.session_id());
        let launches = home.launches.values().filter(mine);
        launches.map(|it| it.name().to_owned()).collect()
    })
    .unwrap_or_default()
}

/// Whether this person opened the app of this launch.
pub(crate) fn opened_by(data_dir: &Path, launch: &str, principal_id: &str) -> bool {
    with_home(data_dir, |home| {
        let launch = home.launches.get(launch);
        launch.is_some_and(|launch| launch.context.principal_id() == principal_id)
    })
    .unwrap_or(false)
}

/// Keeps the request as this person now sees it. Inbox asks this when it
/// shows a request and again when the person answers it, so a request that
/// changed in between is not answered.
pub(in crate::api) fn show_card(
    data_dir: &Path,
    principal_id: &str,
    request: &Request<'_>,
) -> Shown {
    with_home(data_dir, |home| show_in(home, principal_id, request)).unwrap_or(Shown::Unknown)
}

pub(super) fn show_in(home: &mut Home, principal_id: &str, request: &Request<'_>) -> Shown {
    let Some(record) = home.launches.get(request.launch) else {
        let closed = home.closed.iter().any(|it| it.launch == request.launch);
        return match home.launching {
            0 if !closed => Shown::Unknown,
            _ => Shown::Hidden,
        };
    };
    if !may_see(record, principal_id, request.resource) {
        return Shown::Hidden;
    }
    // No answer can give an app a right that belongs to one of Home's own.
    if crate::provider_resource::home_app_name(request.resource).is_some() {
        return Shown::Hidden;
    }
    // One card is one service and one thing to do there.
    if let Some(service) = crate::principal_did::home_service(request.resource) {
        let exact = request.resource == service.resource();
        if !(exact && matches!(request.action, "read" | "write")) {
            return Shown::Hidden;
        }
    }
    // One card is one operation: a pattern over messages is not shown.
    let names_one = [
        SEND_RESOURCE,
        NEXT_EVENT_RESOURCE,
        SHOWN_RESOURCE,
        CHOOSE_RESOURCE,
    ]
    .contains(&request.resource);
    if request.resource.starts_with(MESSAGING) && !(names_one && request.action == "message") {
        return Shown::Hidden;
    }
    let one_reach = command_set::Reach::named(request.resource).is_some();
    if command_set::is_about_people(request.resource) && !(one_reach && request.action == "message")
    {
        return Shown::Hidden;
    }
    // The same for a right to other people's apps, which is for one service.
    let names_one = crate::principal_did::connection_right(request.resource).is_some();
    if crate::principal_did::is_about_connections(request.resource)
        && !(names_one && request.action == "message")
    {
        return Shown::Hidden;
    }
    let card = request.card();
    let name = record.app_name.clone();
    let of_launch = home.cards.values().filter(|c| c.launch == card.launch);
    let full = of_launch.count() >= MAX_CARDS_PER_LAUNCH;
    match home.cards.get(request.id) {
        Some(seen) if *seen == card => Shown::Theirs(name),
        None if !full => {
            home.cards.insert(request.id.to_string(), card);
            Shown::Theirs(name)
        }
        _ => Shown::Hidden,
    }
}

/// The request, taken for this person's answer to it: shown and taken in one
/// step, so another look at Inbox cannot come between. `None` when it is not
/// theirs to answer.
pub(in crate::api) fn take_card(
    data_dir: &Path,
    principal_id: &str,
    request: &Request<'_>,
    words: Words,
) -> Option<Given> {
    let shown = with_home(data_dir, |home| {
        let shown = show_in(home, principal_id, request);
        // A refused answer leaves the card as it was shown.
        if matches!(shown, Shown::Theirs(_)) {
            home.cards.remove(request.id);
        }
        shown
    });
    (!matches!(shown, Some(Shown::Hidden))).then(|| Given {
        id: request.id.to_string(),
        card: request.card(),
        giver: principal_id.to_string(),
        words,
        leaving: false,
    })
}

/// The person approved this. Its launch may do what the card named, and
/// nothing else. An approval that is given again stands once.
pub(in crate::api) fn allow(data_dir: &Path, given: &Given) {
    with_home(data_dir, |home| {
        let launch = &given.card.launch;
        let allowed = match home.launches.get_mut(launch) {
            Some(launch) => &mut launch.allowed,
            // It ended while the person answered.
            None if home.closed.iter().any(|it| it.launch == *launch) => return,
            None => home.others.entry(launch.clone()).or_default(),
        };
        allowed.retain(|right| right.id != given.id);
        allowed.push(given.clone());
        home.taken.retain(|card| *card != given.card);
    });
}

/// The person chose this contact for the app of `launch`. The app asks for it
/// once; it is no right, so it stands in no list.
pub(in crate::api) fn choose(data_dir: &Path, launch: &str, contact: Option<String>) {
    with_home(data_dir, |home| {
        if let Some(launch) = home.launches.get_mut(launch) {
            launch.chosen = contact;
        }
    });
}

/// Everybody that this person can choose. `None` when nobody can say.
pub(in crate::api) async fn contacts(
    data_dir: &Path,
    person: &str,
) -> Option<Vec<app_inbox::Contact>> {
    let registry = with_home(data_dir, |home| home.registry.clone())?;
    app_inbox::contacts(&registry, person).await
}

/// Nobody knows whether this approval reached the app. It counts for nothing
/// here, and stays in System until the apps' Runtime says that it is gone.
pub(in crate::api) fn doubt(data_dir: &Path, given: &Given) {
    with_home(data_dir, |home| {
        for right in home.given_to(&given.card.launch).into_iter().flatten() {
            right.leaving |= right.id == given.id;
        }
    });
}

/// The apps' Runtime said that these grants are gone.
pub(in crate::api) fn confirm_gone(data_dir: &Path, grants: &[String]) {
    with_home(data_dir, |home| {
        let known = home.launches.values_mut().map(|launch| &mut launch.allowed);
        for allowed in known.chain(home.others.values_mut()) {
            allowed.retain(|right| !grants.contains(&right.id));
        }
    });
}

/// Whether the app had just this right, it was taken back, and no other right
/// that the app has includes it.
pub(in crate::api) fn was_taken_back(data_dir: &Path, request: &Request<'_>) -> bool {
    let card = request.card();
    with_home(data_dir, |home| {
        let mut given = home.given().map(|right| &right.card);
        home.taken.contains(&card)
            && !given.any(|right| right.launch == card.launch && right.includes(&card))
    })
    .unwrap_or(false)
}

/// One running app and what this person can take back from it.
pub(in crate::api) struct AppRights {
    pub launch: String,
    pub app: String,
    pub opened_by_another: bool,
    pub rights: Vec<ShownRight>,
}

pub(in crate::api) struct ShownRight {
    pub id: String,
    pub does: String,
    pub unfinished: bool,
}

/// The running apps that this person opened, and those of other people that
/// have a right which this person can take back.
pub(in crate::api) fn rights_of(data_dir: &Path, person: &str, admin: bool) -> Vec<AppRights> {
    let named = |allowed: &[Given]| {
        let mut names = allowed.iter().map(|right| &right.words.app);
        names.find(|name| !name.is_empty()).cloned()
    };
    let mut apps = with_home(data_dir, |home| {
        let mut apps = Vec::new();
        for (id, launch) in &home.launches {
            let rights = shown_once(&launch.allowed, person, admin);
            let opened = launch.context.principal_id() == person;
            // Home's own apps have what they are for, and nobody gave it.
            let installed = matches!(launch.app, App::Bundle(_));
            if (opened && installed) || !rights.is_empty() {
                apps.push(AppRights {
                    launch: id.clone(),
                    app: named(&launch.allowed).unwrap_or(format!("{:?}", launch.app_name)),
                    opened_by_another: !opened,
                    rights,
                });
            }
        }
        for (id, allowed) in &home.others {
            let rights = shown_once(allowed, person, admin);
            if !rights.is_empty() {
                apps.push(AppRights {
                    launch: id.clone(),
                    app: named(allowed).unwrap_or("An app".into()),
                    opened_by_another: false,
                    rights,
                });
            }
        }
        apps
    })
    .unwrap_or_default();
    apps.sort_by(|a, b| (&a.app, &a.launch).cmp(&(&b.app, &b.launch)));
    apps
}

/// The rights without repeats: an app can ask twice for the same thing.
pub(super) fn shown_once(allowed: &[Given], person: &str, admin: bool) -> Vec<ShownRight> {
    let mut seen: Vec<&Given> = Vec::new();
    for right in allowed {
        let same = |it: &&Given| it.card == right.card && it.leaving == right.leaving;
        if right.may_be_taken_by(person, admin) && !seen.iter().any(same) {
            seen.push(right);
        }
    }
    let shown = |right: &Given| ShownRight {
        id: right.id.clone(),
        does: right.words.does.clone(),
        unfinished: right.leaving,
    };
    seen.into_iter().map(shown).collect()
}

/// What `take_back` ended here.
#[derive(Default)]
pub(in crate::api) struct TakenBack {
    /// Every grant that gave the right, for the apps' Runtime to end. None when
    /// there is no such right, or it is not this person's to take back.
    pub grants: Vec<String>,
    /// The app keeps another right that includes this one, in its words.
    pub still: Option<String>,
    /// The other rights that the app keeps to a part of this one, in their
    /// words.
    pub parts: Vec<String>,
}

/// The person takes one right back. It counts here at once, for every copy of
/// the app that the same person has open. Asked again, it names the grants
/// that are not confirmed yet. A wait for messages ends with the right to read
/// them, and what the app held is free for another app.
pub(in crate::api) fn take_back(
    data_dir: &Path,
    person: &str,
    admin: bool,
    launch: &str,
    right: &str,
) -> TakenBack {
    let taken = with_home(data_dir, |home| {
        let mut held = home.given_to(launch)?.iter();
        let right = held.find(|it| it.id == right && it.may_be_taken_by(person, admin))?;
        let (card, again) = (right.card.clone(), right.leaving);
        let same = |it: &Given| it.card.resource == card.resource && it.card.action == card.action;
        let copy_of = home.launches.get(launch);
        let copy_of = copy_of.map(|it| (it.app.clone(), it.context.root.clone()));
        let mut taken = TakenBack::default();
        let mut end = |allowed: &mut Vec<Given>| {
            let before = taken.grants.len();
            for it in allowed.iter_mut() {
                // A new approval of the same right stands for itself.
                if same(it) && it.may_be_taken_by(person, admin) && (it.leaving || !again) {
                    it.leaving = true;
                    taken.grants.push(it.id.clone());
                }
            }
            for it in allowed.iter().filter(|it| !it.leaving) {
                let does = &it.words.does;
                if it.card.includes(&card) {
                    taken.still.get_or_insert_with(|| does.clone());
                } else if card.includes(&it.card) && !taken.parts.contains(does) {
                    taken.parts.push(does.clone());
                }
            }
            taken.grants.len() > before
        };
        let mut ended = Vec::new();
        let mut sender = None;
        for (id, copy) in &mut home.launches {
            let is_copy = copy_of
                .as_ref()
                .is_some_and(|(app, root)| copy.app == *app && copy.context.root == *root);
            if !(is_copy && end(&mut copy.allowed)) {
                continue;
            }
            ended.push(id.clone());
            sender =
                (card.resource == SEND_RESOURCE).then(|| (copy.context.clone(), copy.app.id()));
        }
        if let Some(allowed) = home.others.get_mut(launch) {
            if end(allowed) {
                ended.push(launch.to_string());
            }
        }
        for launch in ended {
            let card = Card {
                launch,
                ..card.clone()
            };
            // A new approval of the same right keeps what goes on under it.
            let is_same = |it: &Given| it.is_for(&card.resource, &card.action);
            let given = home.given_to(&card.launch);
            if !given.is_some_and(|given| given.iter().any(is_same)) {
                commands::right_ended(&card.launch, &card.resource);
            }
            if !home.taken.contains(&card) {
                home.taken.push(card);
            }
        }
        // What waited had its end when the person asked first. What waits now can
        // come from any copy with a newer right.
        let stands = again && home.still_allows(launch, &card);
        Some((taken, sender.filter(|_| !stands)))
    });
    let (taken, sender) = taken.flatten().unwrap_or_default();
    if let Some((context, app)) = sender {
        end_what_waits(data_dir, &context, app);
    }
    taken
}

/// What the app gave Home to send and has not gone out stays here, also when
/// Home ends before it could look.
pub(super) fn end_what_waits(data_dir: &Path, context: &HomeLaunchTokenContext, app: String) {
    let whose = app_inbox::Folder {
        data_root: data_dir,
        principal_id: context.principal_id(),
        localhost_root: context.root().localhost_root(),
    };
    if let Err(error) = app_inbox::note_withdrawal(whose, &app) {
        let error = format!("{error:#}");
        tracing::warn!(error, "that an app may not send any more was not stored");
    }
    let registry = with_home(data_dir, |home| Arc::downgrade(&home.registry));
    if let (Some(registry), Ok(here)) = (registry, tokio::runtime::Handle::try_current()) {
        let person = context.principal_id().to_string();
        here.spawn(async move { app_inbox::withdraw(registry, &person, &app).await });
    }
}

/// The person took this right of a running app back.
pub(in crate::api) fn take_right_back(data_dir: &Path, launch: &str, resource: &str, action: &str) {
    let card = Card {
        launch: launch.to_string(),
        resource: resource.to_string(),
        action: action.to_string(),
    };
    let sender = with_home(data_dir, |home| {
        let sender = home.opened(&card.launch);
        let sender = sender.filter(|_| card.resource == SEND_RESOURCE);
        let sender = sender.map(|(context, app, _)| (context.clone(), app.id()));
        let mut again = home.taken.contains(&card);
        if let Some(allowed) = home.given_to(&card.launch) {
            again = !allowed.iter().any(|it| it.card == card && !it.leaving);
            allowed.retain(|right| right.card != card);
        }
        // As in `take_back`.
        let stands = again && home.still_allows(&card.launch, &card);
        if !home.taken.contains(&card) {
            home.taken.push(card);
        }
        sender.filter(|_| !stands)
    });
    commands::right_ended(launch, resource);
    if let Some((context, app)) = sender.flatten() {
        end_what_waits(data_dir, &context, app);
    }
}

/// A session, a passkey, a publisher or an app is no longer accepted. Ends
/// the launches this is true for. One that stands forgets its sign-ins that
/// are over.
pub(crate) fn retire_ended(data_dir: &Path) {
    let open: Vec<_> = with_home(data_dir, |home| {
        let launches = home.launches.iter();
        launches
            .map(|(id, launch)| {
                let sign_ins = launch.sign_ins().cloned().collect::<Vec<_>>();
                (id.clone(), sign_ins, launch.app.clone())
            })
            .collect()
    })
    .unwrap_or_default();
    // The files are read without holding the record.
    for (ended, sign_ins, app) in open {
        let standing = standing_sign_ins(data_dir, &sign_ins, &app);
        if standing.len() == sign_ins.len() {
            continue;
        }
        // Not one that another window has opened meanwhile.
        let still = |launch: &Launch| launch.sign_ins().eq(&sign_ins);
        let mut standing = standing.into_iter().map(|(context, _)| context.clone());
        with_home(data_dir, |home| match standing.next() {
            None => home.retire(|id, launch| id == ended && still(launch)),
            Some(first) => {
                let launch = home.launches.get_mut(&ended);
                if let Some(launch) = launch.filter(|launch| still(launch)) {
                    (launch.context, launch.joined) = (first, standing.collect());
                }
            }
        });
    }
    // An archive is open under the sign-in in which it was opened.
    let sign_ins = with_archives(data_dir, |archives| archives.sign_ins());
    let mut ended = sign_ins.unwrap_or_default();
    ended.retain(|context| super::super::gateway::home_session_expiry(data_dir, context).is_none());
    with_archives(data_dir, |archives| archives.close(&ended));
}

/// Those of these sign-ins that have not ended, each with its end. None when
/// Home would not accept the app now.
pub(super) fn standing_sign_ins<'a>(
    data_dir: &Path,
    sign_ins: &'a [HomeLaunchTokenContext],
    app: &App,
) -> Vec<(&'a HomeLaunchTokenContext, u64)> {
    let ends = |context| {
        Some((
            context,
            super::super::gateway::home_session_expiry(data_dir, context)?,
        ))
    };
    let standing: Vec<_> = sign_ins.iter().filter_map(ends).collect();
    match standing.is_empty() || app.accepted_name(data_dir).is_ok() {
        true => standing,
        false => Vec::new(),
    }
}

/// The one of these sign-ins that ends last, and when it ends.
fn standing_sign_in(
    data_dir: &Path,
    sign_ins: &[HomeLaunchTokenContext],
    app: &App,
) -> Option<(HomeLaunchTokenContext, u64)> {
    let standing = standing_sign_ins(data_dir, sign_ins, app).into_iter();
    let (context, last) = standing.max_by_key(|(_, ends)| *ends)?;
    Some((context.clone(), last))
}

/// The owner removed this app of this publisher. What Home did for its copies
/// ends here at once, also for one that does not stop. Its bundle would still be
/// accepted: the owner can open it by its CID.
pub(in crate::api) fn app_removed(data_dir: &Path, publisher_did: &str, app_name: &str) {
    let open: Vec<_> = with_home(data_dir, |home| {
        let launches = home.launches.iter();
        let launches = launches.filter(|(_, launch)| launch.app_name == app_name);
        let bundles = launches.filter_map(|(id, launch)| match &launch.app {
            App::Bundle(cid) => Some((id.clone(), *cid)),
            App::Release(_) => None,
        });
        bundles.collect()
    })
    .unwrap_or_default();
    for (removed, cid) in open {
        let accepted = crate::runtime::accepted_bundle(data_dir, &cid);
        if accepted.map_or(true, |(_, signer)| signer == publisher_did) {
            with_home(data_dir, |home| home.retire(|id, _| id == removed));
        }
    }
}

/// Home was locked, or its owner was replaced.
pub(crate) fn retire_all(data_dir: &Path) {
    with_home(data_dir, |home| {
        home.others.clear();
        home.retire(|_, _| true);
        home.archives.clear();
    });
}

/// The archives people opened in this process's Home. A new second process
/// does not end them: the first app that is opened starts it.
pub(in super::super) fn with_archives<T>(
    data_dir: &Path,
    act: impl FnOnce(&mut OpenedArchives) -> T,
) -> Option<T> {
    with_home(data_dir, |home| act(&mut home.archives))
}

pub(super) fn allows(launch: &Launch, resource: &str, action: &str) -> bool {
    launch.allowed.iter().any(|right| {
        let pattern = ResourceId::new(right.card.resource.as_str());
        !right.leaving && right.card.action == action && ResourceId::new(resource).matches(&pattern)
    })
}

pub(super) fn is_allowed(launch: &Launch, resource: &str, action: &str) -> bool {
    let mut allowed = launch.allowed.iter();
    allowed.any(|right| right.is_for(resource, action))
}

/// Whether this launch has the right that `call` needs. The caller asked for it
/// before it holds the record, because the answer can come from a file.
pub(super) fn has_right(launch: &Launch, call: &HomeCall, right: &Right<'_>) -> bool {
    // A file that the app may save over needs the right to change as well.
    let changes = matches!(call, HomeCall::Service(call) if call.opens_to_change());
    match right {
        Right::Allowed(resource, action) => {
            is_allowed(launch, resource, action)
                && (!changes || is_allowed(launch, resource, "write"))
                && (launch.app.is_own(wallet_app_for(call)) || !is_wallet_service(resource))
        }
        Right::Reach(reach) => is_allowed(launch, &reach.uri(), "message"),
        Right::Covered(resource, action) => allows(launch, resource, action),
        Right::Own(name) => launch.app.is_own(name),
        Right::FromTheStart(resource, action) => {
            let rights = launch.app.rights_from_the_start();
            rights
                .iter()
                .any(|(own, act)| own == resource && act == action)
        }
        Right::Opened(_) | Right::Never => false,
        Right::Given | Right::Asks => true,
    }
}

pub(super) fn not_allowed() -> Value {
    refused("denied", "the person did not allow this app that")
}

#[cfg(test)]
pub(crate) use crate::resource_bridge::capability_wait::by_grant;
use crate::resource_bridge::capability_wait::granted;

/// Whether this is a Runtime that was started by hand: no Home started it, and
/// it keeps no door for `data_dir`.
pub(crate) fn has_no_door(data_dir: &Path) -> bool {
    !home_is_elsewhere() && !homes().contains_key(&home_key(data_dir))
}

/// The launches that may read messages now.
pub(crate) fn readers() -> Vec<String> {
    let homes = homes();
    let launches = homes.values().flat_map(|home| &home.launches);
    let known = launches.filter(|(_, launch)| is_allowed(launch, NEXT_EVENT_RESOURCE, "message"));
    let mut readers: Vec<_> = known.map(|(id, _)| id.clone()).collect();
    readers.extend(granted(None, NEXT_EVENT_RESOURCE));
    readers
}

/// Whether an open app may still do this.
pub(crate) fn may_do(launch: &str, resource: &str) -> bool {
    if !granted(Some(launch), resource).is_empty() {
        return true;
    }
    let homes = homes();
    let mut launches = homes.values().filter_map(|home| home.launches.get(launch));
    launches.any(|launch| is_allowed(launch, resource, "message"))
}

/// A replacement or cancellation ends this particular wait immediately.
pub(crate) fn waiting_for_question(launch: &str, service: &str, id: u64) -> bool {
    homes().values().any(|home| {
        home.launches
            .get(launch)
            .and_then(|app| app.answering.get(service))
            == Some(&id)
    })
}

pub(super) struct Admitted {
    pub(super) id: u64,
    pub(super) registry: Arc<ProviderRegistry>,
    pub(super) gateway: Option<GatewayState>,
    pub(super) picture: PictureParts,
    pub(super) contacts: Option<CollaborationDiscoveryService>,
    pub(super) services: Option<Arc<dyn Services>>,
    pub(super) context: HomeLaunchTokenContext,
    pub(super) app: App,
    pub(super) retired: Arc<AtomicBool>,
    pub(super) session_ends: u64,
}

/// The sign-in under which the person opened this file, and when it ends.
pub(super) fn opener(data_dir: &Path, ask: &ArchiveAsk) -> Option<(HomeLaunchTokenContext, u64)> {
    let openers = with_archives(data_dir, |archives| archives.openers(ask))?;
    // The files are read without holding the record.
    openers.into_iter().find_map(|context| {
        let ends = super::super::gateway::home_session_expiry(data_dir, &context)?;
        Some((context, ends))
    })
}

/// Whether the person still has this archive open under this sign-in. Work that
/// goes on after its answer asks this before each step.
pub(in super::super) fn has_archive_open(
    data_dir: &Path,
    context: &HomeLaunchTokenContext,
    uri: &str,
) -> bool {
    with_archives(data_dir, |archives| archives.is_open(context, uri)) == Some(true)
        && super::super::gateway::home_session_expiry(data_dir, context).is_some()
}

/// Whether this launch may do this now, by the record and by the files: under
/// which sign-in, and when that ends. A launch that is over is retired.
pub(super) fn standing(
    data_dir: &Path,
    id: &str,
    call: &HomeCall,
) -> Result<(HomeLaunchTokenContext, u64), Value> {
    let right = call.right(data_dir)?;
    if let Right::Opened(ask) = right {
        return opener(data_dir, ask).ok_or_else(opened_archives::not_opened);
    }
    let not_opened = || refused("denied", "this app was not opened from Home");
    let (sign_ins, used, app, allowed) = with_home(data_dir, |home| {
        let launch = home.launches.get(id)?;
        let sign_ins = launch.sign_ins().cloned().collect::<Vec<_>>();
        let used = launch.used_in.as_deref();
        let used = launch.sign_ins().find(|it| Some(it.session_id()) == used);
        let opening = launch.opening.as_ref().map(|(_, context)| context);
        let used = opening.or(used);
        Some((
            sign_ins,
            used.cloned(),
            launch.app.clone(),
            has_right(launch, call, &right),
        ))
    })
    .flatten()
    .ok_or_else(not_opened)?;
    let one = |sign_in| standing_sign_in(data_dir, std::slice::from_ref(sign_in), &app);
    let stands = standing_sign_in(data_dir, &sign_ins, &app);
    let stands = match call {
        // A yes counts only for the sign-in that Home asked. If that has ended,
        // the person's other one does not take its place.
        HomeCall::Service(call) if call.sign_in.is_some() && stands.is_some() => {
            let of =
                |it: &&HomeLaunchTokenContext| Some(it.session_id()) == call.sign_in.as_deref();
            let asked = sign_ins.iter().find(of).and_then(one);
            Some(asked.ok_or_else(|| sign_in_ended(call))?)
        }
        // An app works in the window in which the person did something last. What
        // it reads and prepares there is what its next question is about.
        _ => used.as_ref().and_then(one).or(stands),
    };
    let Some(sign_in) = stands else {
        let still = |launch: &Launch| launch.sign_ins().eq(&sign_ins);
        with_home(data_dir, |home| {
            home.retire(|ended, launch| ended == id && still(launch))
        });
        return Err(match call {
            HomeCall::Service(call) if call.sign_in.is_some() => sign_in_ended(call),
            _ => not_opened(),
        });
    };
    match allowed {
        true => Ok(sign_in),
        false => Err(not_allowed()),
    }
}

/// The person signed out where Home had asked them. What a wallet did after
/// their yes is not known then, so that is never called a no.
pub(super) fn sign_in_ended(call: &ServiceCall) -> Value {
    match (call.service, call.step) {
        (Service::Wallet, ServiceStep::Do) => refused(
            "timeout",
            say!("server.home_does_not_know_what_your_wallet_did"),
        ),
        _ => refused(
            "denied",
            say!("server.this_question_was_for_another_session"),
        ),
    }
}

/// Whether the app of this call is open and may not make it any more.
pub(super) fn is_withdrawn(data_dir: &Path, launch: &str, call: &HomeCall) -> bool {
    let given = |right: &Right<'_>| {
        use Right::{Allowed, Covered, Reach};
        matches!(right, Allowed(..) | Covered(..) | Reach(_))
    };
    let Some(right) = call.right(data_dir).ok().filter(given) else {
        return false;
    };
    with_home(data_dir, |home| {
        let launch = home.launches.get(launch);
        launch.is_some_and(|launch| !has_right(launch, call, &right))
    })
    .unwrap_or(false)
}

/// Lets a call in that may be made now and is inside its limits.
pub(super) fn admit(
    data_dir: &Path,
    id: u64,
    launch: &str,
    call: &HomeCall,
    cancelled: &AtomicBool,
) -> Result<Admitted, Value> {
    if let Right::Opened(ask) = call.right(data_dir)? {
        let opened = opener(data_dir, ask).ok_or_else(opened_archives::not_opened)?;
        let registry = with_home(data_dir, |home| home.registry.clone());
        return Ok(Admitted {
            id,
            registry: registry.ok_or_else(opened_archives::not_opened)?,
            gateway: None,
            picture: PictureParts::default(),
            contacts: None,
            services: None,
            context: opened.0,
            app: App::Release(opened_archives::ARCHIVE_APP.into()),
            retired: Arc::default(),
            session_ends: opened.1,
        });
    }
    let sign_in = standing(data_dir, launch, call)?;
    let_in(data_dir, id, launch, call, cancelled, sign_in)
}

/// The second half of `admit`. The files were read without holding the record,
/// so the person can have taken the right back since: the right counts as it is
/// when the call takes its place.
pub(super) fn let_in(
    data_dir: &Path,
    id: u64,
    launch: &str,
    call: &HomeCall,
    cancelled: &AtomicBool,
    (context, session_ends): (HomeLaunchTokenContext, u64),
) -> Result<Admitted, Value> {
    let right = call.right(data_dir)?;
    with_home(data_dir, |home| {
        // A cancelled call takes no place. One that is cancelled after this
        // gives its place back in `end_wait`.
        if cancelled.load(Ordering::Acquire) {
            return Some(Err(refused("stopped", "this call has ended")));
        }
        let launch = home.launches.get_mut(launch)?;
        if !has_right(launch, call, &right) {
            return Some(Err(not_allowed()));
        }
        launch.signed_in_until = session_ends;
        let person = launch.context.principal_id().to_string();
        let sends = home.sends.entry(person).or_default();
        Some(call.within_limits(id, launch, sends).map(|()| Admitted {
            id,
            registry: home.registry.clone(),
            gateway: home.gateway.clone(),
            picture: launch.picture.clone(),
            contacts: home.contacts.clone(),
            services: home.services.clone(),
            context,
            app: launch.app.clone(),
            retired: launch.retired.clone(),
            session_ends,
        }))
    })
    .flatten()
    .unwrap_or_else(|| Err(refused("denied", "this app was not opened from Home")))
}

/// The call `id` waits no longer, so its launch may wait again.
pub(super) fn end_wait(data_dir: &Path, id: u64) {
    with_home(data_dir, |home| {
        for launch in home.launches.values_mut() {
            launch.waiting.take_if(|waiting| *waiting == id);
            launch.questions.retain(|question| *question != id);
            launch.answering.retain(|_, waiting| *waiting != id);
        }
    });
}

/// An app runs before Home has the answer that names it, so its first call can
/// come before Home wrote down who opened it. One that runs since an earlier
/// sign-in has lost its record with that, and gets a new one in the same way.
/// While Home opens an app, a call of one that it does not know waits a moment.
pub(super) async fn wait_for_record(data_dir: &Path, launch: &str, over: impl Fn() -> bool) {
    let limit = tokio::time::Instant::now() + RECORD_TIMEOUT;
    while !over() && tokio::time::Instant::now() < limit {
        let recorded = with_home(data_dir, |home| {
            let unknown = !home.launches.contains_key(launch);
            // One that ended before that will have no record.
            let comes = unknown && !home.ended_early.iter().any(|id| id == launch);
            (home.launching > 0 && comes).then(|| home.recorded.subscribe())
        });
        let Some(mut recorded) = recorded.flatten() else {
            return;
        };
        // A call that is over may end this wait, and nothing tells of that.
        let _ = tokio::time::timeout(Duration::from_millis(250), recorded.changed()).await;
    }
}

pub(super) async fn answer_call(
    data_dir: &Path,
    launch: &str,
    mut call: HomeCall,
    cancelled: Arc<AtomicBool>,
    id: u64,
) -> Value {
    // The checks below count too, so Home's limit ends before the child's.
    let since = Instant::now();
    if matches!(&call, HomeCall::Commands(media) if media.is_media()) {
        return answer_media(data_dir, launch, Arc::new(call), &cancelled, since).await;
    }
    if let HomeCall::Archive(ask) = &mut call {
        with_archives(data_dir, |archives| archives.resolve(ask));
    }
    // A message needs a right that the person gave after the app was opened. An
    // app can ask for somebody it knows as the first thing it does.
    let later = matches!(call, HomeCall::Message(_) | HomeCall::Archive(_));
    if !later || matches!(call, HomeCall::Message(AppCall::Again(_))) {
        wait_for_record(data_dir, launch, || cancelled.load(Ordering::Acquire)).await;
    }
    // The checks read files.
    let call = Arc::new(call);
    let checked = tokio::task::spawn_blocking({
        let (data_dir, launch, call) = (data_dir.to_path_buf(), launch.to_string(), call.clone());
        let cancelled = cancelled.clone();
        move || {
            // Another app whose session ran out holds no event back.
            if matches!(*call, HomeCall::Message(AppCall::NextEvent(_))) {
                retire_ended(&data_dir);
            }
            admit(&data_dir, id, &launch, &call, &cancelled)
        }
    });
    let unavailable = |_| Err(refused("unavailable", "this is not available on this Home"));
    let admitted = match checked.await.unwrap_or_else(unavailable) {
        Ok(admitted) => admitted,
        Err(refusal) => return refusal,
    };
    let ended = || {
        admitted.retired.load(Ordering::Acquire) || crate::auth::now_ts() >= admitted.session_ends
    };
    // A question is never handed to a wait that a newer one has replaced, or to
    // an app whose right to answer was taken back meanwhile.
    let replaced = || match &*call {
        HomeCall::Connection(ConnectionCall::Next { service }) => with_home(data_dir, |home| {
            let launch = home.launches.get(launch);
            launch.is_none_or(|launch| launch.answering.get(service) != Some(&id))
        })
        .unwrap_or(true),
        _ => false,
    };
    let taken_back = || {
        let ends_a_wait = match &*call {
            HomeCall::Connection(_) | HomeCall::Message(AppCall::NextEvent(_)) => true,
            // A message that is on its way may have arrived.
            HomeCall::Commands(command) => command.waits(),
            _ => false,
        };
        ends_a_wait && is_withdrawn(data_dir, launch, &call)
    };
    let over = || cancelled.load(Ordering::Acquire) || ended() || replaced() || taken_back();
    let looks = || {
        let looked = |home: &mut Home| home.launches.get(launch).map(Launch::is_looked_at);
        with_home(data_dir, looked).flatten().unwrap_or(false)
    };
    // Every way an app's call comes in meets here, and all that Home can do lies
    // behind. A type of its own keeps the compiler from following both at once (E0275).
    let answering: Pin<Box<dyn Future<Output = Value> + Send + '_>> =
        Box::pin(call.answer(data_dir, &admitted, launch, since, over, looks));
    let mut answer = answering.await;
    let stands = || {
        let (data_dir, launch, call) = (data_dir.to_path_buf(), launch.to_string(), call.clone());
        tokio::task::spawn_blocking(move || standing(&data_dir, &launch, &call).is_ok())
    };
    // The time of the sign-in ran out meanwhile. Without another one the launch
    // is over, and the app may never ask again to find that.
    if ended() {
        let _ = stands().await;
    }
    // A call or a stream that began while its right or its app ended.
    if let HomeCall::Commands(command) = &*call {
        let is_open = with_home(data_dir, |home| home.launches.contains_key(launch));
        if is_open != Some(true) {
            commands::launch_ended(launch);
        } else if is_withdrawn(data_dir, launch, &call) {
            commands::right_ended(launch, &command.reach.uri());
        }
    }
    // The right was taken back while Home took this message over. What withdrew
    // the others may have come before it.
    let sends = matches!(*call, HomeCall::Message(AppCall::Send(_)));
    if sends && is_withdrawn(data_dir, launch, &call) {
        end_what_waits(data_dir, &admitted.context, admitted.app.id());
    }
    if !call.waits() {
        return answer;
    }
    if answer["status"] == "ok" {
        // The answer came after a wait. The app gets it only if all that let
        // the call in is still true. If not, the launch is no reader any
        // more, and an event is the next one again.
        if !stands().await.unwrap_or(false) || ended() {
            answer = match *call {
                HomeCall::Archive(_) => opened_archives::not_opened(),
                // The other app may have done it. The answer is not for this one.
                HomeCall::Connection(ConnectionCall::Ask { .. }) => call.no_answer(),
                _ => refused("stopped", "this app may no longer read this"),
            };
        }
    }
    // The app is open, so it hears why its wait ended and can ask again.
    let is_command = matches!(*call, HomeCall::Commands(_));
    if (answer["code"] == "stopped" || is_command) && is_withdrawn(data_dir, launch, &call) {
        answer = refused("denied", "this right was taken back");
    }
    // Before the answer: the app may ask again as soon as it has it.
    end_wait(data_dir, id);
    answer
}

/// One frame, or a wait for one. There are many each second, so the files are
/// not read for each: the command that opened the session had them read, and
/// so has every wait for an event. The record itself is asked each time, also
/// after the wait. It ends with the session, a Home lock and the app. The files
/// are read again when the time of the sign-in is over.
pub(super) async fn answer_media(
    data_dir: &Path,
    launch: &str,
    whole: Arc<HomeCall>,
    cancelled: &AtomicBool,
    since: Instant,
) -> Value {
    let not_allowed = || refused("denied", "the person did not allow this app that");
    let HomeCall::Commands(call) = &*whole else {
        return not_allowed();
    };
    let look = async || {
        let recorded = || {
            with_home(data_dir, |home| {
                let launch = home.launches.get(launch)?;
                let allowed = is_allowed(launch, &call.reach.uri(), "message");
                let app = launch.app.id();
                let record = (launch.context.clone(), app, launch.retired.clone());
                allowed.then_some((record, launch.signed_in_until))
            })
            .flatten()
        };
        let (record, until) = recorded()?;
        if crate::auth::now_ts() < until {
            return Some(record);
        }
        let (dir, id, whole) = (data_dir.to_path_buf(), launch.to_string(), whole.clone());
        let looked = tokio::task::spawn_blocking(move || {
            let (_, until) = standing(&dir, &id, &whole).ok()?;
            with_home(&dir, |home| {
                home.launches.get_mut(&id)?.signed_in_until = until;
                Some(())
            })
        });
        looked.await.ok()??;
        recorded().map(|(record, _)| record)
    };
    let Some((context, app, retired)) = look().await else {
        return not_allowed();
    };
    let asker = app_inbox::Asker {
        person: Some(context.principal_id()),
        app: &app,
        launch,
        since,
    };
    let over = || cancelled.load(Ordering::Acquire) || retired.load(Ordering::Acquire);
    let answer = commands::answer(data_dir, &asker, call, over).await;
    match look().await {
        Some(_) => answer,
        None => not_allowed(),
    }
}

/// The same for an app that runs in this process, beside its Home.
pub(crate) async fn ask_here(
    data_dir: &Path,
    launch: &str,
    call: HomeCall,
    stopped: impl Fn() -> bool,
) -> Value {
    static CALLS: AtomicU64 = AtomicU64::new(1 << 63);
    let id = CALLS.fetch_add(1, Ordering::Relaxed);
    let no_answer = call.no_answer();
    let (timeout, cancelled) = (call.timeout(), Arc::new(AtomicBool::new(false)));
    let ended = async {
        while !stopped() {
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    };
    // All that Home can do for its apps is in there. An app's call has it on the
    // heap, for it is far larger than the rest of the way.
    let answer = Box::pin(answer_call(data_dir, launch, call, cancelled.clone(), id));
    let answer = tokio::select! {
        answer = tokio::time::timeout(timeout, answer) => answer.unwrap_or(no_answer),
        () = ended => refused("stopped", "this app is stopping"),
    };
    cancelled.store(true, Ordering::Release);
    end_wait(data_dir, id);
    answer
}
