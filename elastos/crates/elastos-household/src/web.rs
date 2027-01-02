//! What the page of the door and the pages of the places have in common.
//!
//! The pages are for browsers on this computer. A page from somewhere else can
//! send requests here too, so a request that changes something needs a header
//! that only our own page can send, and every request needs our own address.

use crate::Said;
use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use serde::Serialize;
use std::future::IntoFuture as _;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;

/// A browser asks before it sends this from another page, and gets no answer.
/// At a place its value can be the mark of the browser of the person there.
pub const OWN_PAGE: &str = "x-elastos-household";
const MAX_BODY: usize = 64 * 1024;
const FAILED: &str = "That did not work. The household keeps the reason in its log.";
const POLICY: &str = "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; form-action 'none'; base-uri 'none'; frame-ancestors 'none'";

/// A page file that is part of this program.
pub fn page_file(kind: &'static str, text: &'static str) -> impl IntoResponse {
    ([(header::CONTENT_TYPE, kind)], text)
}

pub const HTML: &str = "text/html; charset=utf-8";
pub const SCRIPT: &str = "text/javascript; charset=utf-8";
pub const STYLE: &str = "text/css; charset=utf-8";
pub const SHEET: &str = include_str!("pages/household.css");
pub const SHARED: &str = include_str!("pages/shared.js");

/// The answer to a page: a value, or the sentence that says why not.
pub fn answer<T: Serialize>(result: anyhow::Result<T>) -> Response {
    match result {
        Ok(value) => Json(value).into_response(),
        Err(error) => match error.downcast_ref::<Said>() {
            Some(said) => (StatusCode::CONFLICT, said.0.clone()).into_response(),
            None => {
                eprintln!("household: {error:#}");
                (StatusCode::INTERNAL_SERVER_ERROR, FAILED).into_response()
            }
        },
    }
}

/// The two names of this computer in the address bar, with our port.
#[derive(Clone)]
struct OwnAddress(u16);

impl OwnAddress {
    fn is(&self, host: &str) -> bool {
        let port = self.0;
        host == format!("localhost:{port}") || host == format!("127.0.0.1:{port}")
    }

    fn admits(&self, method: &Method, headers: &HeaderMap) -> bool {
        let text = |name: header::HeaderName| headers.get(name).and_then(|v| v.to_str().ok());
        if !text(header::HOST).is_some_and(|host| self.is(host)) {
            return false;
        }
        let from_here = match text(header::ORIGIN) {
            Some(origin) => origin
                .strip_prefix("http://")
                .is_some_and(|host| self.is(host)),
            None => !headers.contains_key(header::ORIGIN),
        };
        method == Method::GET || (from_here && headers.contains_key(OWN_PAGE))
    }
}

async fn guard(State(own): State<OwnAddress>, request: Request, next: Next) -> Response {
    if !own.admits(request.method(), request.headers()) {
        return (
            StatusCode::FORBIDDEN,
            "This page is only for this computer.",
        )
            .into_response();
    }
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    for (name, value) in [
        (header::CACHE_CONTROL, "no-store"),
        (header::CONTENT_SECURITY_POLICY, POLICY),
        (header::REFERRER_POLICY, "no-referrer"),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
    ] {
        headers.insert(name, HeaderValue::from_static(value));
    }
    response
}

/// Only this computer can reach the address. `localhost` has two forms on most
/// computers, and nobody else may answer at the other one.
pub async fn listen(port: u16) -> anyhow::Result<Vec<TcpListener>> {
    let own: [std::net::IpAddr; 2] = [
        std::net::Ipv4Addr::LOCALHOST.into(),
        std::net::Ipv6Addr::LOCALHOST.into(),
    ];
    let mut listeners = Vec::new();
    for address in own {
        match TcpListener::bind((address, port)).await {
            Ok(listener) => listeners.push(listener),
            // This computer has only the first form.
            Err(error)
                if !listeners.is_empty() && error.kind() == std::io::ErrorKind::AddrNotAvailable => {}
            Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => anyhow::bail!(
                "another program is using port {port}. Stop it, or start the household with another --port"
            ),
            Err(error) => return Err(error.into()),
        }
    }
    Ok(listeners)
}

/// Whether a program answers at this port of this computer.
pub async fn answers(port: u16) -> bool {
    TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, port))
        .await
        .is_ok()
}

/// Answers until `stop` is told, and finishes what was begun.
pub async fn serve(
    listeners: Vec<TcpListener>,
    port: u16,
    pages: Router,
    stop: watch::Receiver<bool>,
) -> anyhow::Result<()> {
    let pages = pages
        .layer(axum::extract::DefaultBodyLimit::max(MAX_BODY))
        .layer(axum::middleware::from_fn_with_state(
            OwnAddress(port),
            guard,
        ));
    let served = listeners.into_iter().map(|listener| {
        let mut stop = stop.clone();
        let stopped = async move {
            // An error says that the sender is gone, which is a stop as well.
            let _ = stop.wait_for(|stop| *stop).await;
        };
        axum::serve(listener, pages.clone())
            .with_graceful_shutdown(stopped)
            .into_future()
    });
    futures_util::future::try_join_all(served).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(rows: &[(&str, &str)]) -> HeaderMap {
        rows.iter()
            .map(|(name, value)| {
                let name = header::HeaderName::from_bytes(name.as_bytes()).unwrap();
                (name, HeaderValue::from_str(value).unwrap())
            })
            .collect()
    }

    #[test]
    fn only_our_own_page_changes_something() {
        let own = OwnAddress(8100);
        let host = ("host", "localhost:8100");
        let mark = (OWN_PAGE, "1");
        let admits = |method, rows: &[(&str, &str)]| own.admits(&method, &headers(rows));
        assert!(admits(Method::GET, &[host]));
        assert!(admits(
            Method::POST,
            &[host, mark, ("origin", "http://localhost:8100")]
        ));
        assert!(admits(Method::POST, &[("host", "127.0.0.1:8100"), mark]));
        // A page from elsewhere, a page of another place, and another name.
        assert!(!admits(Method::POST, &[host]));
        assert!(!admits(
            Method::POST,
            &[host, mark, ("origin", "https://example.com")]
        ));
        assert!(!admits(
            Method::POST,
            &[host, mark, ("origin", "http://localhost:8101")]
        ));
        assert!(!admits(Method::POST, &[host, mark, ("origin", "null")]));
        assert!(!admits(Method::GET, &[("host", "example.com:8100")]));
        assert!(!admits(Method::GET, &[("host", "localhost:8101")]));
        assert!(!admits(Method::GET, &[]));
    }
}
