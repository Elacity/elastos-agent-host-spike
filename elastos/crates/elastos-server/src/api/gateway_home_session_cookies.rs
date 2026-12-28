//! The cookies that hold a browser's Home session: one shared name, and one that belongs to
//! the sign-in alone. `gateway_home_token.rs` checks the token that a cookie carries.

use super::*;

pub(crate) fn home_session_cookie_header_for_token(
    headers: &HeaderMap,
    token: &str,
    secure: bool,
) -> anyhow::Result<HeaderValue> {
    home_launch_cookie_header(
        &home_session_cookie_name(headers)?,
        token,
        HOME_LAUNCH_TOKEN_TTL_SECS,
        "/",
        secure,
    )
}

/// Gives the browser the session of `home_token` under two names.
///
/// The shared name is for the published release. That release reads
/// `{payload, signature, signer_did}` and refuses any other field. The
/// response body stays the v1 launch token. Undo restarts that release with
/// this cookie still in the browser; a v1 cookie never verifies, Home stays
/// on the passkey gate, and the update rehearsal reloads until its wait ends.
///
/// The own name belongs to this session alone. An answer changes the shared
/// cookie and those that its request carried, so one that comes late, as after
/// a sign-out whose apps stop slowly, never takes a newer session away. The
/// names are in the order of the sign-ins, so the last one is always known.
pub(in crate::api) fn give_home_session_cookies(
    data_dir: &std::path::Path,
    headers: &HeaderMap,
    home_token: &str,
    secure: bool,
    answer: &mut HeaderMap,
) {
    let cookies = (|| {
        let shared = home_session_cookie_name(headers)?;
        let token = legacy_session_cookie_token(data_dir, home_token)?;
        let own = own_home_session_cookie_name(headers, &shared, &token);
        let mut cookies = vec![
            home_session_cookie_header_for_token(headers, &token, secure)?,
            home_launch_cookie_header(&own, &token, HOME_LAUNCH_TOKEN_TTL_SECS, "/", secure)?,
        ];
        for (name, _) in home_session_cookies(headers, &shared) {
            if name != shared && name != own {
                cookies.push(clear_cookie_header(&name, secure)?);
            }
        }
        anyhow::Ok(cookies)
    })();
    for cookie in cookies.unwrap_or_default() {
        answer.append(SET_COOKIE, cookie);
    }
}

/// Takes back the shared cookie and those that this request carried.
pub(in crate::api) fn take_back_home_session_cookies(
    headers: &HeaderMap,
    secure: bool,
    answer: &mut HeaderMap,
) {
    let Ok(shared) = home_session_cookie_name(headers) else {
        return;
    };
    let mut cookies = vec![home_session_clear_cookie_header(headers, secure)];
    for (name, _) in home_session_cookies(headers, &shared) {
        if name != shared {
            cookies.push(clear_cookie_header(&name, secure));
        }
    }
    for cookie in cookies.into_iter().flatten() {
        answer.append(SET_COOKIE, cookie);
    }
}

/// This start of Home, and how many own names it has given. No clock is asked.
static HOME_START: std::sync::LazyLock<String> =
    std::sync::LazyLock::new(|| crate::auth::random_secret_hex()[..16].to_owned());
static OWN_NAMES_GIVEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The own name of this token's session: the one the browser has for it, or the
/// next one in the order since Home started.
fn own_home_session_cookie_name(headers: &HeaderMap, shared: &str, token: &str) -> String {
    let started = format!("{shared}-{}-", *HOME_START);
    let session = session_in_cookie(token);
    let mut cookies = home_session_cookies(headers, shared).into_iter();
    let had =
        cookies.find(|(name, had)| name.starts_with(&started) && session_in_cookie(had) == session);
    had.map_or_else(
        || {
            let next = OWN_NAMES_GIVEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            format!("{started}{next:016x}")
        },
        |(name, _)| name,
    )
}

/// The session that a cookie names. The route checks the token itself.
fn session_in_cookie(token: &str) -> Option<String> {
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(token);
    let token: serde_json::Value = serde_json::from_slice(&bytes.ok()?).ok()?;
    Some(token["payload"]["session_id"].as_str()?.to_owned())
}

/// The Home session cookies of this request: the shared one, then the own ones
/// of each start in their order.
fn home_session_cookies(headers: &HeaderMap, shared: &str) -> Vec<(String, String)> {
    let mut cookies: Vec<_> = headers
        .get_all(axum::http::header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|entry| entry.split_once('='))
        .map(|(name, token)| (name.trim().to_owned(), token.trim().to_owned()))
        .filter(|(name, token)| {
            let own = name.strip_prefix(shared);
            own.is_some_and(|own| own.is_empty() || own.starts_with('-')) && !token.is_empty()
        })
        .collect();
    cookies.sort();
    cookies
}

/// The cookie of this browser's last sign-in. When that session has ended, the
/// browser is signed out: no older one comes up instead. The shared cookie does
/// not tell, because it can be from an answer that came late. Of cookies from
/// before this start of Home the shared one counts, and none when they name
/// several sessions: nobody knows which was last, and the person signs in again.
pub(super) fn held_home_session_cookie_name(headers: &HeaderMap) -> anyhow::Result<String> {
    let shared = home_session_cookie_name(headers)?;
    let cookies = home_session_cookies(headers, &shared);
    let started = format!("{shared}-{}-", *HOME_START);
    if let Some((last, _)) = cookies.iter().rfind(|(name, _)| name.starts_with(&started)) {
        return Ok(last.clone());
    }
    let one =
        |pair: &[(String, String)]| session_in_cookie(&pair[0].1) == session_in_cookie(&pair[1].1);
    anyhow::ensure!(
        cookies.windows(2).all(one),
        HomeLaunchTokenError::SessionInactive
    );
    Ok(shared)
}

pub(crate) fn home_session_clear_cookie_header(
    headers: &HeaderMap,
    secure: bool,
) -> anyhow::Result<HeaderValue> {
    clear_cookie_header(&home_session_cookie_name(headers)?, secure)
}

fn clear_cookie_header(name: &str, secure: bool) -> anyhow::Result<HeaderValue> {
    let mut value = format!("{name}=; Max-Age=0; Path=/; HttpOnly; SameSite=Strict");
    if secure {
        value.push_str("; Secure");
    }
    HeaderValue::from_str(&value).map_err(|err| anyhow::anyhow!("invalid Set-Cookie header: {err}"))
}
