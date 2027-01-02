use std::path::Path;

use anyhow::Context as _;

use elastos_server::config_file::{NumberKeeper, COMMAND_SET, COMMAND_SET_FOLDER, NUMBERS_KEY};
use elastos_server::owned_copies;
use elastos_server::paid_apps::PAID_APPS_CONFIG_KEY;
use elastos_server::protected_content_runtime::ENABLED_CONFIG_KEY;
use elastos_server::sources::default_data_dir;

pub fn run_config(cmd: crate::ConfigCommand) -> anyhow::Result<()> {
    let data_dir = default_data_dir();
    let config_path = data_dir.join("config.toml");
    match cmd {
        crate::ConfigCommand::Show => {
            if config_path.exists() {
                let contents = std::fs::read_to_string(&config_path)?;
                print!("{}", render_config_show(&config_path, &contents));
            } else {
                tell!("cli.no_config_file_found_run_elastos_serve_to");
                println!("  {}", config_path.display());
                print!("{}", absent_protected_content_note(""));
            }
        }
        crate::ConfigCommand::Set { key, value } => {
            set_config(&data_dir, &key, &value)?;
            tell!(
                "cli.set_key_in_config_path",
                key = key,
                config_path = config_path.display()
            );
        }
    }
    Ok(())
}

fn set_config(data_dir: &Path, key: &str, value: &str) -> anyhow::Result<()> {
    elastos_server::config_file::update(data_dir, |table| {
        let updated = updated_config(&toml::to_string(table)?, key, value)?;
        *table = updated.parse()?;
        Ok(())
    })
}

/// What a setting takes.
#[derive(Clone, Copy)]
enum Takes {
    Switch,
    SwitchOrFolder,
    Folder,
    Number,
    Text,
    Address,
    Hosts,
    Proxy,
    Numbers,
}

/// Every setting that Home reads and this command can write. A name that is not
/// here changes nothing in Home, so it is refused.
const SETTINGS: &[(&str, Takes)] = &[
    ("developer_mode", Takes::Switch),
    ("dev_mode", Takes::Switch),
    (ENABLED_CONFIG_KEY, Takes::Switch),
    (COMMAND_SET, Takes::Switch),
    (COMMAND_SET_FOLDER, Takes::Folder),
    (owned_copies::ENABLED_CONFIG_KEY, Takes::Switch),
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    (elastos_server::paid_witness::SWITCH, Takes::Switch),
    (elastos_server::c_apps::SWITCH, Takes::Switch),
    (elastos_server::lasting::ENABLED_CONFIG_KEY, Takes::Switch),
    #[cfg(unix)]
    (elastos_server::person_move::SWITCH, Takes::Switch),
    (NUMBERS_KEY, Takes::Numbers),
    (elastos_server::household::SWITCH, Takes::Switch),
    ("same_computer_pipe", Takes::SwitchOrFolder),
    (elastos_server::sealed::SWITCH, Takes::Switch),
    (elastos_server::abilities::ENABLED_CONFIG_KEY, Takes::Switch),
    (elastos_server::connection_lines::SWITCH, Takes::Switch),
    (elastos_server::built_webspaces::SWITCH, Takes::Switch),
    ("wake_when_asked", Takes::Switch),
    (PAID_APPS_CONFIG_KEY, Takes::Switch),
    ("public_metadata", Takes::Switch),
    ("protected_content_remote_dash_sealing", Takes::Switch),
    ("protected_content_remote_object_sealing", Takes::Switch),
    ("gateway_allowed_hosts", Takes::Hosts),
    ("gateway_trusted_proxy", Takes::Proxy),
    ("gateway_public_publisher_bootstrap", Takes::Switch),
    ("browser_exit_number", Takes::Text),
    ("public_ipfs_swarm_port", Takes::Number),
    ("carrier_bind_addr", Takes::Address),
    ("carrier_relay_bind_addr", Takes::Address),
    ("carrier_relay_discovery_bind_addr", Takes::Address),
    ("carrier_relay_tls_cert", Takes::Text),
    ("carrier_relay_tls_key", Takes::Text),
    ("carrier_relay_connections", Takes::Number),
    ("carrier_relay_pending", Takes::Number),
    ("carrier_relay_per_network", Takes::Number),
    ("carrier_relay_pending_per_network", Takes::Number),
    ("carrier_relay_home_bytes_per_second", Takes::Number),
    ("carrier_relay_home_burst_bytes", Takes::Number),
    ("carrier_relay_bytes_per_second", Takes::Number),
    ("carrier_relay_burst_bytes", Takes::Number),
    ("carrier_relay_network_bytes_per_second", Takes::Number),
    ("carrier_relay_network_burst_bytes", Takes::Number),
];

impl Takes {
    fn words(self) -> &'static str {
        match self {
            Self::Switch => "true or false",
            Self::SwitchOrFolder => "true, false or the full path of a folder",
            Self::Folder => "the full path of a folder",
            Self::Number => "a whole number",
            Self::Text => "text",
            Self::Address => "an address with a port, for example 0.0.0.0:4433",
            Self::Hosts => "a JSON array of authorities, for example [\"home.example.com\"]",
            Self::Numbers => "off, here, connection or the device ID of a Home",
            Self::Proxy => "the IP address of the proxy, or an empty text for none",
        }
    }
}

fn unknown_setting(key: &str) -> anyhow::Error {
    use std::fmt::Write as _;
    let mut text = format!(
        say!("cli.home_has_no_setting_key_so_nothing_was"),
        key = key
    );
    for (name, takes) in SETTINGS {
        let _ = write!(text, "\n  {name}: {}", takes.words());
    }
    text.push_str(say!("cli.a_list_such_as_trusted_keys_is_changed_in"));
    anyhow::anyhow!(text)
}

fn updated_config(contents: &str, key: &str, value: &str) -> anyhow::Result<String> {
    let (_, takes) = SETTINGS
        .iter()
        .find(|(name, _)| *name == key)
        .ok_or_else(|| unknown_setting(key))?;
    let requires = || format!("{key} requires {}", takes.words());
    let toml_val = match takes {
        Takes::Switch => toml::Value::Boolean(value.parse().with_context(requires)?),
        Takes::SwitchOrFolder => match value.parse() {
            Ok(on) => toml::Value::Boolean(on),
            Err(_) if Path::new(value).is_absolute() => toml::Value::String(value.into()),
            Err(error) => return Err(error).with_context(requires),
        },
        Takes::Folder => {
            anyhow::ensure!(Path::new(value).is_absolute(), requires());
            toml::Value::String(value.into())
        }
        Takes::Number => toml::Value::Integer(value.parse::<u32>().with_context(requires)?.into()),
        Takes::Text => toml::Value::String(value.to_string()),
        Takes::Address => {
            value
                .parse::<std::net::SocketAddr>()
                .with_context(requires)?;
            toml::Value::String(value.to_string())
        }
        Takes::Numbers => {
            NumberKeeper::read(value)?;
            toml::Value::String(value.to_string())
        }
        Takes::Proxy => {
            if !value.is_empty() {
                value.parse::<std::net::IpAddr>().with_context(requires)?;
            }
            toml::Value::String(value.to_string())
        }
        Takes::Hosts => {
            let hosts: Vec<String> = serde_json::from_str(value).with_context(requires)?;
            if hosts.len() > 32 {
                anyhow::bail!("gateway_allowed_hosts exceeds 32 names");
            }
            for host in &hosts {
                let authority = host
                    .parse::<axum::http::uri::Authority>()
                    .context("invalid gateway host")?;
                if host.trim() != host
                    || host.contains(['/', '@', '?', '#'])
                    || authority.host().ends_with('.')
                    || authority.host().contains('%')
                    || authority.as_str() != authority.host() && authority.port_u16().is_none()
                {
                    anyhow::bail!("invalid gateway host");
                }
            }
            toml::Value::Array(hosts.into_iter().map(toml::Value::String).collect())
        }
    };
    let mut table: toml::Table = contents
        .parse()
        .context(say!("cli.invalid_config_toml_existing_settings"))?;
    table.insert(key.to_string(), toml_val);
    Ok(toml::to_string_pretty(&table)?)
}

fn render_config_show(path: &Path, contents: &str) -> String {
    let mut out = format!("# {}\n", path.display());
    if contents.trim().is_empty() {
        out.push_str("# (empty config file)\n");
    } else {
        out.push_str(contents);
        if !contents.ends_with('\n') {
            out.push('\n');
        }
    }
    out.push_str(&absent_protected_content_note(contents));
    out
}

/// What an absent `protected_content` setting does.
fn absent_protected_content_note(contents: &str) -> String {
    match contents.parse::<toml::Table>() {
        Ok(table) if !table.contains_key(ENABLED_CONFIG_KEY) => format!(
            "# {}\n",
            said!("cli.an_absent_protected_content_stays_on_for_a_home")
        ),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    #[test]
    fn config_writer_uses_the_shared_publisher_lock() {
        let dir = tempfile::tempdir().unwrap();
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(dir.path().join(".config.lock"))
            .unwrap();
        lock.lock().unwrap();
        assert!(super::set_config(dir.path(), "developer_mode", "true").is_err());
        assert!(!dir.path().join("config.toml").exists());
        lock.unlock().unwrap();
        super::set_config(dir.path(), "developer_mode", "true").unwrap();
        assert_eq!(
            elastos_server::config_file::read(dir.path()).unwrap()["developer_mode"].as_bool(),
            Some(true)
        );
    }

    /// A misspelled name changes nothing in Home. So it is refused, with the
    /// names that Home knows, and every name in the guides is one of them.
    #[test]
    fn only_a_setting_that_home_knows_is_set() {
        let dir = tempfile::tempdir().unwrap();
        super::set_config(dir.path(), "developer_mode", "true").unwrap();
        let before = std::fs::read(dir.path().join("config.toml")).unwrap();
        for unknown in ["develper_mode", "enable_cache", "Developer_mode", ""] {
            let error = super::set_config(dir.path(), unknown, "false").unwrap_err();
            let text = error.to_string();
            assert!(text.contains("nothing was changed"), "{text}");
            assert!(text.contains("  developer_mode: true or false"), "{text}");
        }
        for (key, value) in [("public_ipfs_swarm_port", "many"), ("dev_mode", "0")] {
            assert!(super::set_config(dir.path(), key, value).is_err(), "{key}");
        }
        let after = std::fs::read(dir.path().join("config.toml")).unwrap();
        assert_eq!(after, before);
        // Text stays text, also when it looks like a number.
        let text = super::updated_config("", "browser_exit_number", "0102").unwrap();
        assert_eq!(text.trim(), "browser_exit_number = \"0102\"");

        let docs = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../docs");
        let mut named = 0;
        for guide in std::fs::read_dir(docs).unwrap() {
            let guide = guide.unwrap().path();
            if guide.extension().is_none_or(|kind| kind != "md") {
                continue;
            }
            let text = std::fs::read_to_string(&guide).unwrap();
            for rest in text.split("elastos config set ").skip(1) {
                let name = rest
                    .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                    .next()
                    .unwrap();
                let known = super::SETTINGS.iter().any(|(known, _)| *known == name);
                assert!(known, "{}: {name}", guide.display());
                named += 1;
            }
        }
        assert!(named > 5, "{named}");
    }

    #[test]
    fn the_switch_of_the_command_set_requires_a_boolean() {
        assert!(super::updated_config("", super::COMMAND_SET, "yes").is_err());
        let updated = super::updated_config("", super::COMMAND_SET, "true").unwrap();
        let table: toml::Table = updated.parse().unwrap();
        assert_eq!(table[super::COMMAND_SET].as_bool(), Some(true));
        // Where the example of the command set lets its two Homes meet.
        let key = super::COMMAND_SET_FOLDER;
        for invalid in ["true", "between", ""] {
            assert!(super::updated_config("", key, invalid).is_err());
        }
        let updated = super::updated_config("", key, "/tmp/between").unwrap();
        let table: toml::Table = updated.parse().unwrap();
        assert_eq!(table[key].as_str(), Some("/tmp/between"));
    }

    #[test]
    fn the_switch_for_apps_in_c_requires_a_boolean() {
        let key = elastos_server::c_apps::SWITCH;
        for invalid in ["yes", "1", "True", ""] {
            assert!(super::updated_config("", key, invalid).is_err());
        }
        let updated = super::updated_config("dev_mode = true\n", key, "true").unwrap();
        let table: toml::Table = updated.parse().unwrap();
        assert_eq!(table[key].as_bool(), Some(true));
        assert_eq!(table["dev_mode"].as_bool(), Some(true));
    }

    #[cfg(unix)]
    #[test]
    fn the_switch_for_moves_is_on_or_off() {
        let switch = elastos_server::person_move::SWITCH;
        for wrong in ["yes", "1", ""] {
            assert!(super::updated_config("", switch, wrong).is_err(), "{wrong}");
        }
        let on: toml::Table = super::updated_config("", switch, "true")
            .unwrap()
            .parse()
            .unwrap();
        assert_eq!(on[switch].as_bool(), Some(true));
    }

    #[test]
    fn the_household_switch_requires_a_boolean() {
        let switch = elastos_server::household::SWITCH;
        assert!(super::updated_config("", switch, "yes").is_err());
        let updated = super::updated_config("", switch, "true").unwrap();
        let table: toml::Table = updated.parse().unwrap();
        assert_eq!(table[switch].as_bool(), Some(true));
    }

    #[test]
    fn the_exported_host_key_requires_a_boolean() {
        for key in [
            super::ENABLED_CONFIG_KEY,
            elastos_server::abilities::ENABLED_CONFIG_KEY,
        ] {
            assert!(super::updated_config("", key, "yes").is_err());
            let updated = super::updated_config("", key, "true").unwrap();
            let table: toml::Table = updated.parse().unwrap();
            assert_eq!(table[key].as_bool(), Some(true));
        }
    }

    /// "off" would be stored as a word, and Home reads any word as a yes.
    /// Falsifier: leave the switch out of the list of yes-or-no settings.
    #[test]
    fn the_sealing_switch_is_turned_off_by_the_word_that_turns_it_off() {
        let switch = elastos_server::sealed::SWITCH;
        let home = tempfile::tempdir().unwrap();
        for (word, on) in [("true", true), ("false", false)] {
            super::set_config(home.path(), switch, word).unwrap();
            assert_eq!(elastos_server::sealed::is_on(home.path()), on);
        }
        for word in ["off", "no", "0", ""] {
            assert!(super::set_config(home.path(), switch, word).is_err());
        }
        assert!(!elastos_server::sealed::is_on(home.path()));
    }

    #[test]
    fn the_switch_for_owned_copies_requires_a_boolean() {
        let key = super::owned_copies::ENABLED_CONFIG_KEY;
        assert!(super::updated_config("", key, "on").is_err());
        let updated = super::updated_config("", key, "true").unwrap();
        let table: toml::Table = updated.parse().unwrap();
        assert_eq!(table[key].as_bool(), Some(true));
    }

    #[test]
    fn developer_mode_update_requires_a_boolean_and_preserves_settings() {
        for enabled in [true, false] {
            let updated = super::updated_config(
                "dev_mode = true\ncarrier_bind_addr = '127.0.0.1:61967'\n",
                "developer_mode",
                &enabled.to_string(),
            )
            .unwrap();
            let table: toml::Table = updated.parse().unwrap();
            assert_eq!(table["developer_mode"].as_bool(), Some(enabled));
            assert_eq!(table["dev_mode"].as_bool(), Some(true));
            assert_eq!(table["carrier_bind_addr"].as_str(), Some("127.0.0.1:61967"));
        }
        for invalid in ["1", "yes", "True", ""] {
            assert!(super::updated_config("", "developer_mode", invalid).is_err());
        }
    }

    #[test]
    fn gateway_hosts_are_explicit_authorities_and_preserve_other_settings() {
        let updated = super::updated_config(
            "dev_mode = true\n",
            "gateway_allowed_hosts",
            r#"["home.example.test", "127.0.0.1:61180", "[::1]:61180"]"#,
        )
        .unwrap();
        let table: toml::Table = updated.parse().unwrap();
        assert_eq!(table["dev_mode"].as_bool(), Some(true));
        assert_eq!(table["gateway_allowed_hosts"].as_array().unwrap().len(), 3);
        for invalid in [
            r#"["https://home.example.test"]"#,
            r#"["home.example.test."]"#,
            r#"["user@home.example.test"]"#,
            r#"["home.example.test:99999"]"#,
            r#"[" home.example.test"]"#,
            r#"[1]"#,
        ] {
            assert!(
                super::updated_config("dev_mode = true", "gateway_allowed_hosts", invalid).is_err(),
                "{invalid}"
            );
        }
        let too_many = serde_json::to_string(&vec!["home.example.test"; 33]).unwrap();
        assert!(super::updated_config("", "gateway_allowed_hosts", &too_many).is_err());
    }

    /// Falsifier: save the value without `NumberKeeper::read`.
    #[test]
    fn the_switch_for_numbers_takes_only_what_home_can_read() {
        let home = elastos_identity::derive_did(&[7; 32]).1;
        for value in ["off", "here", "connection", home.as_str()] {
            let updated = super::updated_config("", super::NUMBERS_KEY, value).unwrap();
            let table: toml::Table = updated.parse().unwrap();
            assert_eq!(table[super::NUMBERS_KEY].as_str(), Some(value));
        }
        for value in ["", "on", "true", "1", "Here", "did:key:z6Mk"] {
            assert!(super::updated_config("", super::NUMBERS_KEY, value).is_err());
        }
    }

    #[test]
    fn a_trusted_proxy_is_one_address_or_nothing() {
        for value in ["127.0.0.1", "2001:db8::1", ""] {
            let updated = super::updated_config("", "gateway_trusted_proxy", value).unwrap();
            let table: toml::Table = updated.parse().unwrap();
            assert_eq!(table["gateway_trusted_proxy"].as_str(), Some(value));
        }
        for invalid in ["localhost", "10.0.0.0/8", "127.0.0.1:443", "true"] {
            assert!(super::updated_config("", "gateway_trusted_proxy", invalid).is_err());
        }
    }

    #[test]
    fn public_publisher_bootstrap_requires_an_explicit_boolean() {
        for value in ["yes", "1", "TRUE", ""] {
            assert!(
                super::updated_config("", "gateway_public_publisher_bootstrap", value).is_err()
            );
        }
        let updated =
            super::updated_config("", "gateway_public_publisher_bootstrap", "true").unwrap();
        let table: toml::Table = updated.parse().unwrap();
        assert_eq!(
            table["gateway_public_publisher_bootstrap"].as_bool(),
            Some(true)
        );
    }

    #[test]
    fn carrier_binding_update_preserves_settings_and_rejects_invalid_input() {
        let updated =
            super::updated_config("dev_mode = true\n", "carrier_bind_addr", "127.0.0.1:61967")
                .unwrap();
        let table: toml::Table = updated.parse().unwrap();
        assert_eq!(table["dev_mode"].as_bool(), Some(true));
        assert_eq!(table["carrier_bind_addr"].as_str(), Some("127.0.0.1:61967"));
        assert!(super::updated_config("dev_mode = true", "carrier_bind_addr", "invalid").is_err());
        assert!(
            super::updated_config("broken = [", "carrier_bind_addr", "127.0.0.1:61967").is_err()
        );
    }

    #[test]
    fn the_pipe_on_this_computer_is_switched_by_true_false_or_a_folder() {
        for (value, saved) in [
            ("true", toml::Value::Boolean(true)),
            ("false", toml::Value::Boolean(false)),
            ("/some/folder", toml::Value::String("/some/folder".into())),
        ] {
            let updated = super::updated_config("dev_mode = true", "same_computer_pipe", value);
            let table: toml::Table = updated.unwrap().parse().unwrap();
            assert_eq!(table["same_computer_pipe"], saved);
            assert_eq!(table["dev_mode"].as_bool(), Some(true));
        }
        for wrong in ["yes", "1", "", "some/folder", "~/pipes"] {
            assert!(super::updated_config("", "same_computer_pipe", wrong).is_err());
        }
    }

    use std::path::Path;

    use super::render_config_show;

    #[test]
    fn render_config_show_marks_empty_file() {
        let rendered = render_config_show(Path::new("/tmp/config.toml"), "");
        assert!(rendered.contains("# /tmp/config.toml"));
        assert!(rendered.contains("# (empty config file)"));
    }

    #[test]
    fn render_config_show_preserves_non_empty_contents() {
        let rendered = render_config_show(Path::new("/tmp/config.toml"), "dev_mode = true");
        assert!(rendered.contains("# /tmp/config.toml"));
        assert!(rendered.contains("dev_mode = true"));
        assert!(!rendered.contains("(empty config file)"));
        assert!(rendered.ends_with('\n'));
    }

    #[test]
    fn render_config_show_says_what_an_absent_protected_content_setting_does() {
        let path = Path::new("/tmp/config.toml");
        let said = "protected_content stays on for a Home that already holds";
        for absent in ["", "dev_mode = true\n"] {
            let rendered = render_config_show(path, absent);
            let line = rendered.lines().last().unwrap();
            assert!(line.starts_with("# ") && line.contains(said), "{rendered}");
        }
        let set = render_config_show(path, "protected_content = false\n");
        assert!(!set.contains(said), "{set}");
    }
}
