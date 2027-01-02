//! Static preview assets. The dev host verifies them before it binds a port.
use axum::{body::Bytes, routing::get, Router};
use base64::{engine::general_purpose::STANDARD, Engine};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

const HOME_FRAME: &[u8] = include_bytes!("../../../../capsules/home/browser/home-frame.js");
const DEV_SHELL: &[u8] = include_bytes!("dev_loader/dev-shell.js");
/// What the two scripts say, in each language (docs/WORDS.md).
const DEV_WORDS: &[u8] = include_bytes!("dev_loader/words.js");

#[derive(Clone, Copy, Debug)]
struct Script {
    sha256: &'static str,
    sri: &'static str,
}

impl Script {
    fn verify(self, name: &str, bytes: &[u8]) -> Result<(), String> {
        let digest = Sha256::digest(bytes);
        let hex = hex::encode(digest);
        if !bool::from(hex.as_bytes().ct_eq(self.sha256.as_bytes())) {
            return Err(format!(
                say!("cli.the_sha_256_digest_for_name_does_not_match"),
                name = name
            ));
        }
        let sri = format!("sha256-{}", STANDARD.encode(digest));
        if !bool::from(sri.as_bytes().ct_eq(self.sri.as_bytes())) {
            return Err(format!(
                say!("cli.the_integrity_tag_for_name_does_not_match_the"),
                name = name
            ));
        }
        Ok(())
    }
}

/// Only the verifier can issue the receipt used by the router and metadata.
#[derive(Clone, Copy, Debug)]
pub struct EmbeddedLoaderReceipt {
    frame: Script,
    shell: Script,
    words: Script,
}

impl EmbeddedLoaderReceipt {
    pub fn loader_sha256(&self) -> &'static str {
        self.frame.sha256
    }
}

pub fn verify_embedded_loader() -> Result<EmbeddedLoaderReceipt, String> {
    verify_scripts(
        Script {
            sha256: option_env!("ELASTOS_EMBEDDED_HOME_FRAME_SHA256").unwrap_or_default(),
            sri: env!("ELASTOS_EMBEDDED_HOME_FRAME_SRI"),
        },
        Script {
            sha256: env!("ELASTOS_EMBEDDED_DEV_SHELL_SHA256"),
            sri: env!("ELASTOS_EMBEDDED_DEV_SHELL_SRI"),
        },
        Script {
            sha256: env!("ELASTOS_EMBEDDED_DEV_WORDS_SHA256"),
            sri: env!("ELASTOS_EMBEDDED_DEV_WORDS_SRI"),
        },
    )
}

fn verify_scripts(
    frame: Script,
    shell: Script,
    words: Script,
) -> Result<EmbeddedLoaderReceipt, String> {
    frame.verify("home-frame.js", HOME_FRAME)?;
    shell.verify("dev-shell.js", DEV_SHELL)?;
    words.verify("words.js", DEV_WORDS)?;
    Ok(EmbeddedLoaderReceipt {
        frame,
        shell,
        words,
    })
}

pub fn render_dev_index_html(receipt: &EmbeddedLoaderReceipt) -> String {
    format!(
        r#"<!doctype html>
<html lang="en"><head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title data-say="cli.capsule_preview">Capsule preview</title>
<link rel="stylesheet" href="/loader/style.css">
<link rel="modulepreload" href="/loader/words.js" integrity="{}" crossorigin="anonymous">
<link rel="modulepreload" href="/loader/home-frame.js" integrity="{}" crossorigin="anonymous">
<script type="module" src="/loader/dev-shell.js" integrity="{}" crossorigin="anonymous"></script>
</head><body>
<header id="dev-verification" role="status" data-sha256="{}" data-say="cli.checking_the_preview_session">Checking the preview session…</header>
<main>
<p id="dev-frame-status" role="status"></p>
<section id="dev-frame-root" aria-describedby="dev-frame-status" hidden></section>
</main></body></html>"#,
        receipt.words.sri,
        receipt.frame.sri,
        receipt.shell.sri,
        receipt.loader_sha256()
    )
}

const STYLE: &str = "
body { max-width: 48rem; margin: auto; padding: 1rem; font: 1rem/1.5 system-ui; }
header { white-space: pre-line; overflow-wrap: anywhere; padding: 1rem;
         background: #edf6ff; color: #173451; border-inline-start: .25rem solid #276494; }
button, textarea, select { font: inherit; padding: .5rem; box-sizing: border-box; }
textarea { display: block; width: 100%; }
/* The renderer's own heading is the running app's id; the header names the app. */
[data-frame-part=heading] { display: none; }
";
const CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; \
                   img-src blob:; frame-ancestors 'none'; base-uri 'none'; form-action 'none'";

pub fn dev_loader_router(receipt: EmbeddedLoaderReceipt) -> Router {
    let asset = move |mime: &'static str, body: Bytes| {
        let headers = [
            ("content-type", mime),
            ("cache-control", "no-store"),
            ("x-content-type-options", "nosniff"),
            ("x-elastos-loader-sha256", receipt.loader_sha256()),
            ("content-security-policy", CSP),
        ];
        get(move || async move { (headers, body) })
    };
    let html = render_dev_index_html(&receipt);
    let js = "text/javascript; charset=utf-8";
    Router::new()
        .route("/", asset("text/html; charset=utf-8", html.into()))
        .route("/loader/home-frame.js", asset(js, HOME_FRAME.into()))
        .route("/loader/dev-shell.js", asset(js, DEV_SHELL.into()))
        .route("/loader/words.js", asset(js, DEV_WORDS.into()))
        .route(
            "/loader/style.css",
            asset("text/css; charset=utf-8", STYLE.into()),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        body::{to_bytes, Body},
        http::Request,
    };
    use tower::ServiceExt;

    #[tokio::test]
    async fn static_routes_refuse_writes_and_unknown_assets() {
        let router = dev_loader_router(verify_embedded_loader().unwrap());
        for path in [
            "/",
            "/loader/home-frame.js",
            "/loader/dev-shell.js",
            "/loader/words.js",
            "/loader/style.css",
        ] {
            let write = Request::post(path).body(Body::from("x")).unwrap();
            assert_eq!(router.clone().oneshot(write).await.unwrap().status(), 405);
        }
        for path in [
            "/loader/",
            "/loader/../home-frame.js",
            "/loader/./dev-shell.js",
            "/loader/HOME-FRAME.JS",
            "/loader/devShell.js",
            "/loader/styles.css?name=style.css",
        ] {
            let get = Request::get(path).body(Body::empty()).unwrap();
            assert_eq!(router.clone().oneshot(get).await.unwrap().status(), 404);
        }
    }

    #[test]
    fn refuses_tampered_digest_or_sri_for_each_script() {
        let EmbeddedLoaderReceipt {
            frame,
            shell,
            words,
        } = verify_embedded_loader().unwrap();
        for (name, script, other) in [
            ("home-frame.js", frame, shell),
            ("dev-shell.js", shell, words),
            ("words.js", words, frame),
        ] {
            let refusal = |bad| {
                match name {
                    "home-frame.js" => verify_scripts(bad, shell, words),
                    "dev-shell.js" => verify_scripts(frame, bad, words),
                    _ => verify_scripts(frame, shell, bad),
                }
                .unwrap_err()
            };
            assert_eq!(
                refusal(Script {
                    sha256: other.sha256,
                    ..script
                }),
                format!("The SHA-256 digest for {name} does not match the build.")
            );
            assert_eq!(
                refusal(Script {
                    sri: other.sri,
                    ..script
                }),
                format!("The integrity tag for {name} does not match the script.")
            );
        }
    }

    async fn fetch(router: &Router, path: &str, mime: &str) -> Bytes {
        let request = Request::get(path).body(Body::empty()).unwrap();
        let response = router.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), 200, "{path}");
        let headers = response.headers();
        assert_eq!(headers["content-type"], mime);
        assert_eq!(headers["cache-control"], "no-store");
        assert_eq!(headers["x-content-type-options"], "nosniff");
        assert_eq!(
            headers["x-elastos-loader-sha256"],
            hex::encode(Sha256::digest(HOME_FRAME))
        );
        assert_eq!(
            headers["content-security-policy"],
            "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; \
             img-src blob:; frame-ancestors 'none'; base-uri 'none'; form-action 'none'"
        );
        to_bytes(response.into_body(), 128 * 1024).await.unwrap()
    }

    #[tokio::test]
    async fn serves_only_external_scripts_with_matching_sri_and_strict_headers() {
        let receipt = verify_embedded_loader().unwrap();
        let router = dev_loader_router(receipt);
        let index = fetch(&router, "/", "text/html; charset=utf-8").await;
        let html = std::str::from_utf8(&index).unwrap();
        assert_eq!(html, render_dev_index_html(&receipt));
        let js = "text/javascript; charset=utf-8";
        let frame = fetch(&router, "/loader/home-frame.js", js).await;
        let shell = fetch(&router, "/loader/dev-shell.js", js).await;
        let words = fetch(&router, "/loader/words.js", js).await;
        let style = fetch(&router, "/loader/style.css", "text/css; charset=utf-8").await;
        assert_eq!(frame, HOME_FRAME);
        assert_eq!(shell, DEV_SHELL);
        assert_eq!(words, DEV_WORDS);
        assert_eq!(style, STYLE);
        let sri = |bytes: &[u8]| STANDARD.encode(Sha256::digest(bytes));
        assert!(html.contains(&format!(
            r#"<link rel="modulepreload" href="/loader/home-frame.js" integrity="sha256-{}" crossorigin="anonymous">"#,
            sri(&frame)
        )));
        assert!(html.contains(&format!(
            r#"<link rel="modulepreload" href="/loader/words.js" integrity="sha256-{}" crossorigin="anonymous">"#,
            sri(&words)
        )));
        // Each of the two scripts brings the words by their name beside it.
        for script in [&frame, &shell] {
            let script = std::str::from_utf8(script).unwrap();
            let brought = script
                .lines()
                .filter(|line| *line == "import \"./words.js\";");
            assert_eq!(brought.count(), 1);
        }
        assert_eq!(html.to_ascii_lowercase().matches("<script").count(), 1);
        assert!(html.contains(&format!(
            r#"<script type="module" src="/loader/dev-shell.js" integrity="sha256-{}" crossorigin="anonymous"></script>"#,
            sri(&shell)
        )));
        assert!(html.contains(&format!(r#"data-sha256="{}""#, receipt.loader_sha256())));
        for id in ["dev-verification", "dev-frame-root", "dev-frame-status"] {
            assert!(html.contains(&format!(r#"id="{id}""#)));
        }
        assert!(html.contains(r#"<link rel="stylesheet" href="/loader/style.css">"#));
    }
}
