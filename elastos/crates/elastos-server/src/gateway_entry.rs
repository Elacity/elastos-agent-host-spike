#[cfg(not(test))]
use crate::open_browser;
#[cfg(test)]
use tests::record_open as open_browser;

pub async fn run_gateway(
    addr: String,
    public: bool,
    cache_dir: Option<std::path::PathBuf>,
    publish: Option<std::path::PathBuf>,
) -> anyhow::Result<()> {
    elastos_server::gateway_cmd::run_gateway_direct(
        addr,
        public,
        cache_dir,
        publish,
        setup_gateway_control_plane,
        crate::localhost_file_migration::prepare_localhost_files,
    )
    .await
}

pub async fn run_browser_home(no_open: bool) -> anyhow::Result<()> {
    if let Err(error) = elastos_server::update_controller::enter_browser_home(no_open).await {
        return browser_home_refusal(error, no_open).await;
    }
    let port = elastos_server::update_controller::BROWSER_HOME_PORT;
    // The controller checks before it starts Home; a source Home and an update
    // restart are checked here, after the earlier Home has stopped.
    elastos_server::update_controller::refuse_browser_home_port_in_use(
        &elastos_server::sources::default_data_dir(),
        port,
    )?;
    elastos_server::gateway_cmd::run_gateway_direct_with_ready(
        format!("localhost:{port}"),
        false,
        None,
        None,
        setup_control_plane,
        crate::localhost_file_migration::prepare_localhost_files,
        Some(browser_home_ready_callback(no_open)),
    )
    .await
}

// Recovery runs before host authorization. A direct gateway start has the
// same managed boundary. Neither entry can resume legacy startup here, and
// the launcher's own result decides the exit status.
pub(crate) async fn browser_home_refusal(
    error: anyhow::Error,
    no_open: bool,
) -> anyhow::Result<()> {
    #[cfg(unix)]
    if error.is::<elastos_server::update_controller::ManagedHomeRequired>() {
        let ready = browser_home_ready_callback(no_open);
        return crate::server_infra::managed_launcher::enter_managed_home(ready, no_open).await;
    }
    #[cfg(not(unix))]
    let _ = no_open;
    Err(error)
}

fn browser_home_ready_callback(no_open: bool) -> fn(&str) {
    if no_open {
        browser_home_ready_no_open
    } else {
        browser_home_ready
    }
}

fn browser_home_ready(url: &str) {
    report_browser_home_ready(url, false);
}

fn browser_home_ready_no_open(url: &str) {
    report_browser_home_ready(url, true);
}

fn report_browser_home_ready(url: &str, no_open: bool) {
    // This is the marker's only production reader. It suppresses the opener
    // and these notices for restarts OR quiet initial starts; it must never
    // select restart-only work. Keep this invariant with LaunchPlan::command.
    if std::env::var("ELASTOS_UPDATE_RESTART").as_deref() == Ok("1") {
        return;
    }
    eprintln!("Home: {url}");
    eprintln!("Keep this terminal open. Press Ctrl+C to stop Home.");
    if !no_open {
        open_browser(url);
    }
}

async fn setup_control_plane() -> anyhow::Result<elastos_server::gateway_cmd::GatewayControlPlane> {
    let infra = crate::server_infra::setup_control_plane_infrastructure().await?;
    Ok(control_plane(infra))
}

async fn setup_gateway_control_plane(
) -> anyhow::Result<elastos_server::gateway_cmd::GatewayControlPlane> {
    let infra = crate::server_infra::setup_gateway_infrastructure().await?;
    Ok(control_plane(infra))
}

fn control_plane(
    infra: crate::server_infra::ServerInfrastructure,
) -> elastos_server::gateway_cmd::GatewayControlPlane {
    elastos_server::gateway_cmd::GatewayControlPlane {
        provider_registry: infra.provider_registry,
        approved_provider_runtime: infra.approved_provider_runtime,
        host_helpers: infra.host_helpers,
        carrier_service: infra.carrier_service,
        collaboration_context: infra.collaboration_context,
        collaboration_service: infra.collaboration_service,
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    thread_local! {
        static OPENED: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    }

    pub(super) fn record_open(url: &str) {
        OPENED.with_borrow_mut(|opened| opened.push(url.into()));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn managed_browser_home_requires_installer_identity() {
        let Some(home) = std::env::var_os("WIRE_U02_TEST_HOME") else {
            let root = tempfile::tempdir().unwrap();
            let mut child = tokio::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "gateway_entry::tests::managed_browser_home_requires_installer_identity",
                    "--nocapture",
                ])
                .env_clear()
                .env("HOME", root.path())
                .env("XDG_DATA_HOME", root.path())
                .env("WIRE_U02_TEST_HOME", root.path())
                .process_group(0)
                .kill_on_drop(true)
                .spawn()
                .unwrap();
            let pid = child.id().unwrap();
            match tokio::time::timeout(std::time::Duration::from_secs(15), child.wait()).await {
                Ok(status) => assert!(status.unwrap().success()),
                Err(_) => {
                    unsafe {
                        libc::killpg(pid as i32, libc::SIGKILL);
                    }
                    child.wait().await.unwrap();
                    panic!("managed browser start did not refuse within 15 seconds");
                }
            }
            assert!(root.path().read_dir().unwrap().next().is_some());
            return;
        };
        let data = elastos_server::sources::default_data_dir();
        assert!(data.starts_with(home));
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir(data.join("managed-install")).unwrap();
        let missing_source = super::run_browser_home(true).await.unwrap_err();
        assert_eq!(
            missing_source.to_string(),
            "Managed Home needs its trusted source. Ask your administrator to restore it and retry setup."
        );
        assert_eq!(std::fs::read_dir(&data).unwrap().count(), 1);
        std::fs::write(
            data.join("sources.json"),
            br#"{"default_source":"local","sources":[{"name":"local"}]}"#,
        )
        .unwrap();
        let refused = super::run_browser_home(true).await.unwrap_err();
        assert_eq!(
            refused.to_string(),
            "Managed Home cannot start because the installer did not provide a trusted identity. Ask your administrator to complete setup."
        );
        assert_eq!(std::fs::read_dir(data).unwrap().count(), 2);
    }

    #[test]
    fn home_browser_no_open_ready_callback() {
        for no_open in [false, true] {
            for restarting in [false, true] {
                for service in ["0", "1"] {
                    let output = std::process::Command::new(std::env::current_exe().unwrap())
                        .args([
                            "--exact",
                            "gateway_entry::tests::home_browser_ready_fixture",
                            "--ignored",
                            "--nocapture",
                        ])
                        .env("ELASTOS_SERVICE", service)
                        .env("ELASTOS_UPDATE_RESTART", if restarting { "1" } else { "0" })
                        .env("QUIET_START_TEST_NO_OPEN", if no_open { "1" } else { "0" })
                        .output()
                        .unwrap();
                    assert!(output.status.success(), "{output:?}");
                    let stderr = String::from_utf8(output.stderr).unwrap();
                    assert_eq!(stderr.contains("Home: http://localhost/home/"), !restarting);
                    assert_eq!(stderr.contains("Keep this terminal open."), !restarting);
                }
            }
        }
    }

    #[test]
    #[ignore = "isolated process for the real ready callback with a recording opener"]
    fn home_browser_ready_fixture() {
        let no_open = std::env::var("QUIET_START_TEST_NO_OPEN").unwrap() == "1";
        let restarting = std::env::var("ELASTOS_UPDATE_RESTART").unwrap() == "1";
        super::browser_home_ready_callback(no_open)("http://localhost/home/");
        OPENED.with_borrow(|opened| {
            let expected = if no_open || restarting {
                vec![]
            } else {
                vec!["http://localhost/home/".to_string()]
            };
            assert_eq!(*opened, expected);
        });
    }
}
