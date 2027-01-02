//! An app of another maker opens files in a WebSpace that people built. It knows
//! the names of files and nothing else, and it asks as every app asks.
#![cfg(all(
    not(elastos_unsupported_os_check),
    any(target_arch = "x86_64", target_arch = "aarch64"),
    any(target_os = "linux", target_os = "macos")
))]
use super::*;
use crate::built_webspaces::tests::{run, says_yes, Fixture, ROOT};

/// What Home answers the app of `person`, which asks with its right for `action`.
async fn asked(
    registry: &Arc<elastos_runtime::provider::ProviderRegistry>,
    person: &str,
    (operation, action): (&str, Action),
    path: &str,
    mut body: serde_json::Value,
) -> serde_json::Value {
    let mut ctx = bridge_context();
    ctx.provider_registry = registry.clone();
    ctx.principal_id = Some(person.to_string());
    ctx.manifest_capabilities = any_action(vec!["localhost://WebSpaces/*".to_string()]);
    let uri = format!("{ROOT}/{path}");
    body["path"] = uri.as_str().into();
    let token = bridge_token(&ctx, &format!("{ROOT}/shelf/*"), action);
    let request = serde_json::json!({
        "uri": uri, "operation": operation, "body": body, "token": token,
    });
    authorize_and_dispatch_resource_invoke(&request, &ctx).await
}

/// How an app with the interfaces of 3.0 reads a whole file.
fn whole() -> serde_json::Value {
    serde_json::json!({"check_revision": true, "offset": 0, "length": 1025})
}

#[test]
fn an_app_of_another_maker_uses_files_there_without_knowing_it() {
    run(async {
        let here = Fixture::with_members(&says_yes()).await;
        here.put("ana", "shelf/Poems/a.txt", "Ana's text")
            .await
            .unwrap();
        here.put("ana", "talk/x", "Hello").await.unwrap();
        let registry = here.registry().await;
        let read = ("read", Action::Read);
        let list = ("list", Action::Read);

        let there = asked(&registry, "bo", list, "shelf/Poems", serde_json::json!({})).await;
        assert_eq!(there["result"]["data"][0]["name"], "a.txt", "{there}");
        let text = asked(&registry, "bo", read, "shelf/Poems/a.txt", whole()).await;
        let text = text["result"]["data"]["content"]["b64"].as_str().unwrap();
        let text = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, text);
        assert_eq!(text.unwrap(), b"Ana's text");

        let new = serde_json::json!({"content": "Bo's text"});
        let write = ("write", Action::Write);
        let put = asked(&registry, "bo", write, "shelf/b.txt", new.clone()).await;
        assert_eq!(put["result"]["status"], "ok", "{put}");

        // The app's right from its person comes first. It is for the shelf only,
        // and one for reading does not write.
        let talk = asked(&registry, "bo", read, "talk/_all.txt", whole()).await;
        assert_eq!(talk["type"], "error", "{talk}");
        let sly = ("write", Action::Read);
        let sly = asked(&registry, "bo", sly, "shelf/c.txt", new).await;
        assert_eq!(sly["type"], "error", "{sly}");
        // Then the person's own key counts. The app brings nobody in.
        let cem = asked(&registry, "cem", read, "shelf/b.txt", whole()).await;
        assert_eq!(cem["result"]["code"], "denied", "{cem}");

        // Where the owner has not turned them on, the read is refused as ever.
        let off =
            tokio::spawn(async move { asked(&registry, "bo", read, "shelf/b.txt", whole()).await });
        assert_eq!(off.await.unwrap()["code"], "root_not_offered");
    });
}
