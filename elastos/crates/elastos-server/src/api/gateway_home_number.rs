//! System's Number section: a person's Elastos Number (`docs/ELASTOS_NUMBERS.md`).
//! The device page and the number page use the same section. Only the owner
//! sees the switch.
use super::*;
use crate::collaboration_direct_messages::numbers;
use elastos_number::ElastosNumber;

/// What a person asks. The number is their own, so their sign-in decides. A
/// visitor does not get here: `gateway_guest_saves` refuses the route.
#[derive(Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Change {
    Take {
        digits: u8,
    },
    /// `from`: who offers it, as I see it. Without that it is one of mine.
    TakeAgain {
        number: ElastosNumber,
        #[serde(default)]
        from: Option<String>,
    },
    /// This number, which I see as mine. Another window or device may have
    /// changed it since.
    GiveBack {
        number: ElastosNumber,
    },
    /// Ask the book what it has of me now.
    Look {},
    /// Offer this number of mine to this contact. `null` takes the offer back.
    Offer {
        number: ElastosNumber,
        #[serde(deserialize_with = "Deserialize::deserialize")]
        to: Option<String>,
    },
    Whose {
        number: String,
    },
    /// The number changed its person, and I take it for this one.
    Believe {
        number: ElastosNumber,
        id: String,
    },
    /// For the owner of this Home: `off`, `here`, `connection`, or the ID of the
    /// Home that keeps the numbers.
    Switch {
        to: String,
    },
}

fn owner(home: &FsPath, headers: &HeaderMap) -> bool {
    gateway_home_system_ai_provider::require_system_passkey_admin(home, headers)
        .is_ok_and(|context| context.root().kind() == Some(crate::auth::PrincipalKind::Human))
}

/// The section to show on both pages, and whether this person is an admin.
/// The name of the keeper is enough. Its address stays on the owner's page.
pub(super) fn section(home: &FsPath, headers: &HeaderMap) -> (&'static str, bool) {
    use crate::config_file::{number_keeper, NumberKeeper};
    let admin = gateway_home_system_ai_provider::require_system_admin(home, headers).is_ok();
    let name = match number_keeper(home) {
        Ok(None) if !admin => "hidden",
        Ok(None) => "off",
        Ok(Some(NumberKeeper::ThisHome)) => "here",
        Ok(Some(NumberKeeper::Home(id))) => {
            let own = crate::collaboration_profile_authority::load_existing_device_did(home);
            if own.ok().flatten().as_ref() == Some(&id) {
                "here"
            } else {
                "home"
            }
        }
        Ok(Some(NumberKeeper::Connection)) => "connection",
        Err(_) => "unread",
    };
    (name, admin)
}

#[derive(Serialize)]
struct Shown {
    #[serde(flatten)]
    view: numbers::NumberView,
    section: &'static str,
    passkey: bool,
}

fn refuse(status: StatusCode, why: impl Into<String>) -> Response {
    (status, Json(serde_json::json!({ "error": why.into() }))).into_response()
}

pub(super) async fn read(State(state): State<GatewayState>, headers: HeaderMap) -> Response {
    match require_home_launch_token_context(&state.data_dir, &headers, SYSTEM_CAPSULE_ID) {
        Ok(context) => shown(&state, &headers, &context, None),
        Err(_) => refuse(StatusCode::FORBIDDEN, say!("server.sign_in_to_home_first")),
    }
}

fn shown(
    state: &GatewayState,
    headers: &HeaderMap,
    context: &HomeLaunchTokenContext,
    rests: Option<bool>,
) -> Response {
    let (section, admin) = section(&state.data_dir, headers);
    let mut view = match (section, state.collaboration_discovery_service.as_ref()) {
        ("hidden" | "off" | "unread", _) | (_, None) => numbers::NumberView::default(),
        (_, Some(people)) => people
            .direct_message_service()
            .number_view(&state.data_dir, context.principal_id()),
    };
    if section == "unread" {
        view.problem = Some(say!("server.the_setting_elastos_numbers_cannot_be_read_it").into());
    } else if !view.on && !matches!(section, "off" | "hidden") {
        view.problem = Some(say!("server.people_is_not_ready_on_this_home").into());
    }
    view.rests = rests;
    if owner(&state.data_dir, headers) {
        let mut switch = numbers::switch_now(&state.data_dir);
        if section == "unread" {
            switch.now = "?".into();
        }
        view.switch = Some(switch);
    }
    Json(Shown {
        section,
        passkey: admin && view.switch.is_none(),
        view,
    })
    .into_response()
}

pub(super) async fn change(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(change): Json<Change>,
) -> Response {
    let context =
        match require_home_launch_token_context(&state.data_dir, &headers, SYSTEM_CAPSULE_ID) {
            Ok(context) => context,
            Err(_) => return refuse(StatusCode::FORBIDDEN, say!("server.sign_in_to_home_first")),
        };
    if let Change::Switch { to } = &change {
        if !owner(&state.data_dir, &headers) {
            return refuse(StatusCode::FORBIDDEN, "admin passkey required");
        }
        return match numbers::switch(&state.data_dir, to) {
            Ok(()) => shown(&state, &headers, &context, None),
            Err(why) => refuse(StatusCode::CONFLICT, why),
        };
    }
    let Some(people) = state.collaboration_discovery_service.as_ref() else {
        return refuse(
            StatusCode::CONFLICT,
            say!("server.people_is_not_ready_on_this_home"),
        );
    };
    let (numbers, person) = (people.direct_message_service(), context.principal_id());
    let whose = |found| match found {
        Ok::<numbers::Whose, numbers::NotFound>(whose) => Json(whose).into_response(),
        Err(why) => (StatusCode::CONFLICT, Json(why)).into_response(),
    };
    let done = match change {
        Change::Take { digits } => numbers.take_number(person, digits, None, None).await,
        Change::TakeAgain { number, from } => {
            let from = from.as_deref();
            numbers.take_number(person, 8, Some(number), from).await
        }
        Change::GiveBack { number } => match numbers.give_number_back(person, &number).await {
            Ok(rests) => return shown(&state, &headers, &context, Some(rests)),
            Err(why) => Err(why),
        },
        Change::Look {} => {
            numbers.look_again(person).await;
            Ok(())
        }
        Change::Offer { number, to } => numbers.offer_number(person, &number, to.as_deref()).await,
        Change::Whose { number } => return whose(numbers.whose_number(person, &number).await),
        Change::Believe { number, id } => {
            return whose(numbers.believe_number(person, &number, &id).await)
        }
        // Answered above, before anything needs a Profile.
        Change::Switch { .. } => Ok(()),
    };
    match done {
        Ok(()) => shown(&state, &headers, &context, None),
        Err(why) => refuse(StatusCode::CONFLICT, why),
    }
}
