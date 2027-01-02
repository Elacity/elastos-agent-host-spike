//! Whom a request names with the Home tokens it carries. Nothing here gives a
//! right: the route decides that by itself.

use sha2::{Digest as _, Sha256};

use super::*;

/// The people named by the signed Home tokens a request carries. The route
/// still decides whether a token is good for it. A token signed by anyone else
/// names nobody here, and no route takes it.
pub(in crate::api) fn signed_principals(
    data_dir: &std::path::Path,
    headers: &HeaderMap,
) -> Vec<String> {
    let of = |token: serde_json::Value| Some(token["principal_id"].as_str()?.to_owned());
    signed_tokens(data_dir, headers)
        .into_iter()
        .filter_map(of)
        .collect()
}

fn signed_tokens(data_dir: &std::path::Path, headers: &HeaderMap) -> Vec<serde_json::Value> {
    let Some(did) = load_existing_gateway_runtime_did(data_dir) else {
        return Vec::new();
    };
    let cookie = held_home_session_cookie_name(headers)
        .and_then(|name| single_cookie_value(headers, &name))
        .ok()
        .flatten();
    let header = headers
        .get_all("x-elastos-home-token")
        .iter()
        .filter_map(|value| Some(value.to_str().ok()?.trim().to_owned()));
    header
        .chain(cookie)
        .filter_map(|token| {
            let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
                .decode(token)
                .ok()?;
            let (_, mut token) = crate::auth::VerifiedLaunchTokenSigner::verify_with_payload(
                &bytes,
                std::slice::from_ref(&did),
            )
            .ok()?;
            Some(token["payload"].take())
        })
        .collect()
}

/// Whose live sign-in a request carries. It gives no right: it only decides
/// which connection goes first when there are too many. An error means that
/// Home could not look, not that nobody is signed in.
pub(in crate::api) fn signed_in_person(
    data_dir: &std::path::Path,
    headers: &HeaderMap,
) -> anyhow::Result<Option<crate::api::browser_door::SignedIn>> {
    let auth_dir = home_launch_auth_data_dir(data_dir);
    for token in signed_tokens(data_dir, headers) {
        let of = |field: &str| token[field].as_str();
        let (Some(person), Some(session), Some(grant)) =
            (of("principal_id"), of("session_id"), of("grant_id"))
        else {
            continue;
        };
        let proof = of("proof_binding_id");
        if proof.is_some() && !crate::auth::is_auth_session_active(&auth_dir, session, now_ts())?
            || ensure_live_session_grant(data_dir, session, person, grant, proof).is_err()
        {
            continue;
        }
        // A visitor of a Home that is open to everybody is a stranger there.
        if crate::resource_bridge::BridgePrincipal::visitor_id(data_dir, person)? {
            continue;
        }
        let guest = crate::resource_bridge::BridgePrincipal::foreign_id(data_dir, person)?;
        return Ok(Some(crate::api::browser_door::SignedIn {
            owner: !guest,
            name: hex::encode(&Sha256::digest(person)[..8]),
        }));
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sign_in(home: &std::path::Path, name: &str) -> (String, HeaderMap) {
        let now = now_ts();
        let person = crate::auth::store_test_human_principal(home, name);
        let grant = elastos_runtime::auth::AuthSessionGrantV1 {
            schema: elastos_runtime::auth::AuthSessionGrantV1::SCHEMA.into(),
            grant_id: format!("grant:{name}"),
            session_id: format!("auth:{name}"),
            principal_did: None,
            principal_id: person.principal_id,
            proof_binding_id: person.proof_binding_id,
            issued_at: now,
            expires_at: now + HOME_LAUNCH_TOKEN_TTL_SECS,
            apps: vec!["home".into(), "library".into()],
        };
        crate::auth::store_session_grant(home, grant.clone()).unwrap();
        let token = issue_home_launch_token_for_auth_grant(home, "library", &grant).unwrap();
        let mut headers = HeaderMap::new();
        headers.insert("x-elastos-home-token", token.parse().unwrap());
        (grant.session_id, headers)
    }

    /// Only a live sign-in counts, of an app as well as of Home itself, and
    /// the name does not say who it is.
    #[test]
    fn a_live_sign_in_names_its_person_and_an_ended_one_nobody() {
        let home = tempfile::tempdir().unwrap();
        elastos_identity::load_or_create_did(home.path()).unwrap();
        assert_eq!(
            signed_in_person(home.path(), &HeaderMap::new()).unwrap(),
            None
        );
        let (session, headers) = sign_in(home.path(), "person:local:guest");
        let (_, other) = sign_in(home.path(), "person:local:other");
        let guest = signed_in_person(home.path(), &headers).unwrap().unwrap();
        let other = signed_in_person(home.path(), &other).unwrap().unwrap();
        assert!(!guest.owner && guest.name != other.name);
        assert!(!guest.name.contains("guest"));

        let mut forged = headers.clone();
        let elsewhere = tempfile::tempdir().unwrap();
        elastos_identity::load_or_create_did(elsewhere.path()).unwrap();
        let (_, theirs) = sign_in(elsewhere.path(), "person:local:guest");
        forged.insert(
            "x-elastos-home-token",
            theirs["x-elastos-home-token"].clone(),
        );
        assert_eq!(signed_in_person(home.path(), &forged).unwrap(), None);

        crate::auth::revoke_session_grant(home.path(), &session, now_ts()).unwrap();
        assert_eq!(signed_in_person(home.path(), &headers).unwrap(), None);
    }

    /// The person who set this Home up is its owner, also before a passkey.
    #[test]
    fn the_first_person_on_this_computer_is_the_owner() {
        let home = tempfile::tempdir().unwrap();
        elastos_identity::load_or_create_did(home.path()).unwrap();
        let context = local_home_launch_token_context(home.path()).unwrap();
        let token =
            issue_home_launch_token_with_context(home.path(), HOME_CAPSULE_ID, &context).unwrap();
        let mut headers = HeaderMap::new();
        headers.insert("x-elastos-home-token", token.parse().unwrap());
        let owner = signed_in_person(home.path(), &headers).unwrap().unwrap();
        assert!(owner.owner);
    }

    /// A Home that is open to everybody gives a visitor no place of a friend.
    #[cfg(unix)]
    #[test]
    fn a_visitor_is_a_stranger() {
        let home = tempfile::tempdir().unwrap();
        elastos_identity::load_or_create_did(home.path()).unwrap();
        let (_, headers) = sign_in(home.path(), "person:local:visitor");
        assert!(signed_in_person(home.path(), &headers).unwrap().is_some());
        crate::host_trust::seed_wci_host_for_test(home.path());
        assert_eq!(signed_in_person(home.path(), &headers).unwrap(), None);
    }

    /// Home could not look. That is not the answer that nobody is signed in.
    #[test]
    fn a_sign_in_that_nobody_can_read_is_not_an_ended_one() {
        let home = tempfile::tempdir().unwrap();
        elastos_identity::load_or_create_did(home.path()).unwrap();
        let (_, headers) = sign_in(home.path(), "person:local:guest");
        let state = crate::auth::auth_state_path(home.path()).unwrap();
        std::fs::write(state, b"not readable").unwrap();
        assert!(signed_in_person(home.path(), &headers).is_err());
    }
}
