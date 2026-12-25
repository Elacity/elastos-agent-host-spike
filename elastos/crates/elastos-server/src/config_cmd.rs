use std::path::Path;

use anyhow::Context as _;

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
                println!("No config file found. Run `elastos serve` to create one at:");
                println!("  {}", config_path.display());
            }
        }
        crate::ConfigCommand::Set { key, value } => {
            set_config(&data_dir, &key, &value)?;
            println!("Set {} in {}", key, config_path.display());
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
    Number,
    Text,
    Address,
    Hosts,
    Proxy,
}

/// Every setting that Home reads and this command can write. A name that is not
/// here changes nothing in Home, so it is refused.
const SETTINGS: &[(&str, Takes)] = &[
    ("developer_mode", Takes::Switch),
    ("dev_mode", Takes::Switch),
    (ENABLED_CONFIG_KEY, Takes::Switch),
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
            Self::Number => "a whole number",
            Self::Text => "text",
            Self::Address => "an address with a port, for example 0.0.0.0:4433",
            Self::Hosts => "a JSON array of authorities, for example [\"home.example.com\"]",
            Self::Proxy => "the IP address of the proxy, or an empty text for none",
        }
    }
}

fn unknown_setting(key: &str) -> anyhow::Error {
    use std::fmt::Write as _;
    let mut text = format!("Home has no setting '{key}', so nothing was changed. It has:");
    for (name, takes) in SETTINGS {
        let _ = write!(text, "\n  {name}: {}", takes.words());
    }
    text.push_str("\nA list such as trusted_keys is changed in config.toml itself. `elastos config show` names the file.");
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
        Takes::Number => toml::Value::Integer(value.parse::<u32>().with_context(requires)?.into()),
        Takes::Text => toml::Value::String(value.to_string()),
        Takes::Address => {
            value
                .parse::<std::net::SocketAddr>()
                .with_context(requires)?;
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
        .context("Invalid config.toml; existing settings preserved")?;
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
    out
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
    fn the_exported_host_key_requires_a_boolean() {
        assert!(super::updated_config("", super::ENABLED_CONFIG_KEY, "yes").is_err());
        let updated = super::updated_config("", super::ENABLED_CONFIG_KEY, "true").unwrap();
        let table: toml::Table = updated.parse().unwrap();
        assert_eq!(table[super::ENABLED_CONFIG_KEY].as_bool(), Some(true));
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
}
