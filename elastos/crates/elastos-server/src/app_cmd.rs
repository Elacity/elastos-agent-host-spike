//! `elastos capsule install`, `remove` and `remove-service`. The running Home does
//! the work after its owner approves exactly this change with a passkey.
use anyhow::Context;
use elastos_server::{api::gateway::AppChange, app_install};
use serde_json::Value;

pub async fn install(cid: &str) -> anyhow::Result<()> {
    if let Some(answer) = installed(cid).await? {
        println!("{answer}");
    }
    Ok(())
}

/// Installs the app, and gives Home's record of it for a program to read.
/// `None` when Home keeps the version it has until the owner looked at Inbox.
pub async fn installed(cid: &str) -> anyhow::Result<Option<Value>> {
    let dir = elastos_server::sources::default_data_dir();
    // Say what the app wants before anyone approves.
    eprintln!(
        "{}",
        elastos_server::words::again(app_install::describe_staged_app(&dir, cid)?)
    );
    let change = AppChange::Install {
        cid: cid.into(),
        number: app_install::list_number(&dir)?,
    };
    let (status, answer) = ask_home("/api/home/apps/install", change).await?;
    if answer["code"] == "app_update_pending" {
        tell!("cli.this_version_asks_for_more_review_it_in_inbox");
        return Ok(None);
    }
    accepted(status, &answer)?;
    Ok(Some(answer))
}

pub async fn remove(name: &str, publisher: Option<String>) -> anyhow::Result<()> {
    let dir = elastos_server::sources::default_data_dir();
    let mut found: Vec<_> = app_install::list_installed_apps(&dir)?
        .into_iter()
        .filter(|app| app.app_name == name)
        .filter(|app| {
            publisher
                .as_ref()
                .is_none_or(|did| *did == app.publisher_did)
        })
        .collect();
    let app = found.pop().context(say!("cli.this_app_is_not_installed"))?;
    anyhow::ensure!(
        found.is_empty(),
        say!("cli.two_publishers_have_an_app_of_this_name")
    );
    let change = AppChange::Remove {
        publisher_did: app.publisher_did,
        app_name: app.app_name,
        install_number: app.install_number,
    };
    let (status, answer) = ask_home("/api/home/apps/remove", change).await?;
    finish(status, &answer)
}

/// Remove one service that the owner approved in Inbox.
pub async fn remove_service(cid: &str) -> anyhow::Result<()> {
    let dir = elastos_server::sources::default_data_dir();
    elastos_server::provider_install::service_name(&dir, cid)?;
    let change = AppChange::RemoveServiceBundle { cid: cid.into() };
    let (status, answer) = ask_home("/api/home/provider-bundles/uninstall", change).await?;
    finish(status, &answer)
}

pub(crate) fn finish(status: u16, answer: &Value) -> anyhow::Result<()> {
    accepted(status, answer)?;
    println!("{answer}");
    Ok(())
}

fn accepted(status: u16, answer: &Value) -> anyhow::Result<()> {
    anyhow::ensure!(
        status == 200,
        say!("cli.home_declined_error"),
        error = answer["error"]
            .as_str()
            .unwrap_or(say!("cli.check_the_approval_in_home"))
    );
    if let Some(message) = answer["message"].as_str() {
        eprintln!("{}", elastos_server::words::again(message));
    }
    Ok(())
}

#[cfg(unix)]
pub(crate) async fn ask_home(path: &str, change: AppChange) -> anyhow::Result<(u16, Value)> {
    use elastos_server::api::gateway::request_app_change_grant;
    let (base, client) = crate::security_cmd::running_home().await?;
    let url = base.join(path)?;
    let token = request_app_change_grant(base.as_str(), &change).await?;
    // The route takes the fields of the change itself.
    let change = serde_json::to_value(&change)?;
    let body = change.as_object().and_then(|change| change.values().next());
    let response = client
        .post(url)
        .header("x-elastos-home-token", token)
        // Installing checks the app, and removing waits until its copies stopped.
        .timeout(std::time::Duration::from_secs(180))
        .json(&body)
        .send()
        .await?;
    let status = response.status().as_u16();
    Ok((status, response.json().await.unwrap_or_default()))
}

#[cfg(not(unix))]
pub(crate) async fn ask_home(_: &str, _: AppChange) -> anyhow::Result<(u16, Value)> {
    anyhow::bail!(say!("cli.installed_app_storage_unsupported"))
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_declined_install_prints_the_sentence_home_gives() {
        let answer = serde_json::json!({
            "code": "bundle_paid_app_not_installable",
            "error": "Home cannot install a paid app yet."
        });
        assert_eq!(
            super::accepted(403, &answer).unwrap_err().to_string(),
            "Home declined. Home cannot install a paid app yet."
        );
    }
}
