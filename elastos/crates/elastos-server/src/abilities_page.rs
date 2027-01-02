//! The owner's page for parts that describe themselves: `elastos abilities
//! show`. It listens on this computer only. Whoever opens it needs the secret
//! that the command printed: it stands behind the `#` of the address, so it is
//! in no request and in no log, and the page sends it in a header.

use std::sync::Arc;

use axum::extract::{DefaultBodyLimit, Path, Request, State};
use axum::http::{header, StatusCode};
use axum::middleware::{from_fn_with_state, Next};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use elastos_abilities::Abilities;
use serde_json::Value;
use subtle::ConstantTimeEq;
use tokio::net::TcpListener;

const PAGE: &str = include_str!("abilities_page.html");
const SECRET_HEADER: &str = "x-elastos-parts";
/// Uses that run at one time. The page waits for the others.
const MOST_AT_ONCE: usize = 4;

struct Page {
    parts: Arc<Abilities>,
    secret: String,
    /// `127.0.0.1:<port>`, the only name under which this page answers.
    host: String,
    places: tokio::sync::Semaphore,
}

pub struct ShownPage {
    listener: TcpListener,
    page: Arc<Page>,
}

impl ShownPage {
    pub async fn bind(parts: Arc<Abilities>, port: u16) -> anyhow::Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", port)).await?;
        let mut secret = [0u8; 32];
        getrandom::getrandom(&mut secret)
            .map_err(|_| anyhow::anyhow!("random source unavailable"))?;
        let page = Arc::new(Page {
            parts,
            secret: hex::encode(secret),
            host: listener.local_addr()?.to_string(),
            places: tokio::sync::Semaphore::new(MOST_AT_ONCE),
        });
        Ok(Self { listener, page })
    }

    /// The whole address, with the secret. Only the owner should see it.
    pub fn url(&self) -> String {
        format!("http://{}/#{}", self.page.host, self.page.secret)
    }

    pub async fn serve(self) -> anyhow::Result<()> {
        Ok(axum::serve(self.listener, router(self.page)).await?)
    }
}

fn router(page: Arc<Page>) -> Router {
    Router::new()
        .route("/", get(html))
        .route("/api/:question", post(answer))
        .layer(DefaultBodyLimit::max(4 * 1024 * 1024))
        .layer(from_fn_with_state(page.clone(), guard))
        .with_state(page)
}

/// Only this page, under its own address, reaches anything. A page of another
/// site cannot, also when its name leads to this computer.
async fn guard(State(page): State<Arc<Page>>, request: Request, next: Next) -> Response {
    let headers = request.headers();
    let only = |name: &str, wanted: &str| headers.get_all(name).iter().all(|it| it == wanted);
    if !headers.contains_key(header::HOST) || !only("host", &page.host) {
        return (
            StatusCode::FORBIDDEN,
            say!("server.open_this_page_at_its_own_address"),
        )
            .into_response();
    }
    if request.uri().path() != "/" {
        let own = format!("http://{}", page.host);
        let mut secrets = headers.get_all(SECRET_HEADER).iter();
        let same =
            |it: &header::HeaderValue| bool::from(it.as_bytes().ct_eq(page.secret.as_bytes()));
        let known = secrets.next().is_some_and(same) && secrets.next().is_none();
        if !known || !only("origin", &own) {
            let why = say!("server.open_the_page_with_the_whole_address_that_the");
            return (StatusCode::FORBIDDEN, why).into_response();
        }
    }
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    for (name, value) in [
        (header::CACHE_CONTROL, "no-store"),
        (header::REFERRER_POLICY, "no-referrer"),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::X_FRAME_OPTIONS, "DENY"),
    ] {
        headers.insert(name, value.parse().expect("a fixed value"));
    }
    response
}

async fn html() -> impl IntoResponse {
    // Script and style are inside the page. Nothing else is loaded.
    let policy = "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; \
                  img-src data:; connect-src 'self'; form-action 'none'; base-uri 'none'; frame-ancestors 'none'";
    ([(header::CONTENT_SECURITY_POLICY, policy)], Html(PAGE))
}

async fn answer(
    State(page): State<Arc<Page>>,
    Path(question): Path<String>,
    Json(request): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let Ok(_place) = page.places.acquire().await else {
        return Err((
            StatusCode::SERVICE_UNAVAILABLE,
            say!("server.the_page_is_closing").into(),
        ));
    };
    let parts = page.parts.clone();
    let answer = tokio::task::spawn_blocking(move || parts.answer_owner(&question, &request));
    let answer = answer.await.map_err(|_| {
        let why = say!("server.something_went_wrong_in_home").to_string();
        (StatusCode::INTERNAL_SERVER_ERROR, why)
    })?;
    answer
        .map(Json)
        .map_err(|why| (StatusCode::BAD_REQUEST, why))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{to_bytes, Body};
    use tower::ServiceExt;

    async fn ask(
        router: &Router,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
    ) -> (StatusCode, String) {
        let mut request = Request::builder().method(method).uri(path);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let request = request
            .header("content-type", "application/json")
            .body(Body::from("{}"))
            .unwrap();
        let response = router.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let body = to_bytes(response.into_body(), 1 << 20).await.unwrap();
        (status, String::from_utf8_lossy(&body).into_owned())
    }

    #[tokio::test]
    async fn only_the_page_with_its_secret_reaches_the_parts() {
        let folder = tempfile::tempdir().unwrap();
        let far = Box::new(elastos_abilities::NoWay);
        let (on, trust) = (Box::new(|| Ok(())), Box::new(|_: &str, _: &str| Ok(())));
        let boxes = Box::new(crate::abilities::NoBoxes);
        let parts = Abilities::open(folder.path(), on, trust, far, boxes).unwrap();
        let shown = ShownPage::bind(Arc::new(parts), 0).await.unwrap();
        let (host, secret) = (shown.page.host.clone(), shown.page.secret.clone());
        assert_eq!(shown.url(), format!("http://{host}/#{secret}"));
        assert!(host.starts_with("127.0.0.1:"));
        let own = format!("http://{host}");
        let router = router(shown.page.clone());

        // The page itself says nothing that is private.
        let (status, page) = ask(&router, "GET", "/", &[("host", &host)]).await;
        assert_eq!(status, StatusCode::OK);
        assert!(!page.contains(&secret));
        let good = [
            ("host", &*host),
            (SECRET_HEADER, &*secret),
            ("origin", &*own),
        ];
        let (status, view) = ask(&router, "POST", "/api/view", &good).await;
        assert_eq!(
            (status, view.contains("\"parts\":[]")),
            (StatusCode::OK, true)
        );
        for headers in [
            vec![("host", &*host)],
            vec![("host", &*host), (SECRET_HEADER, "")],
            vec![("host", &*host), (SECRET_HEADER, &secret[1..])],
            vec![
                ("host", &*host),
                (SECRET_HEADER, "x"),
                (SECRET_HEADER, &secret),
            ],
            vec![
                ("host", &*host),
                (SECRET_HEADER, &secret),
                (SECRET_HEADER, &secret),
            ],
            vec![("host", "parts.example"), (SECRET_HEADER, &secret)],
            vec![(SECRET_HEADER, &secret)],
            vec![
                ("host", &*host),
                (SECRET_HEADER, &secret),
                ("origin", "http://parts.example"),
            ],
        ] {
            let (status, _) = ask(&router, "POST", "/api/view", &headers).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{headers:?}");
        }
        let (status, _) = ask(&router, "GET", "/", &[("host", "parts.example")]).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, why) = ask(&router, "POST", "/api/add", &good).await;
        assert_eq!(
            (status, why.as_str()),
            (StatusCode::BAD_REQUEST, "Home does not know this question")
        );
    }
}
