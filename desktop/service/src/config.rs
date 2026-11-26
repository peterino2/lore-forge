//! `desktop.toml`: the workspaces the service looks after.
//!
//! ```toml
//! [[workspace]]
//! name = "my-game"
//! path = "/Users/me/lore/my-game"
//! remote = "lore://localhost:41337/me/my-game"
//! autosync = "off"            # off, interval or on_change
//! ```

use std::path::Path;

use forge_protocol::Autosync;
use serde::Deserialize;

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default, rename = "workspace")]
    pub workspaces: Vec<WorkspaceConfig>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceConfig {
    pub name: String,
    pub path: String,
    #[serde(default)]
    pub remote: String,
    #[serde(default)]
    pub autosync: Autosync,
}

impl Config {
    /// Reads `path`; a missing file is an empty configuration.
    pub fn load(path: &Path) -> Result<Config, String> {
        match std::fs::read_to_string(path) {
            Ok(text) => toml::from_str(&text).map_err(|error| format!("{}: {error}", path.display())),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
            Err(error) => Err(format!("{}: {error}", path.display())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_workspaces_and_defaults() {
        let config: Config = toml::from_str(
            r#"
            [[workspace]]
            name = "game"
            path = "/w/game"
            remote = "lore://h/me/game"
            autosync = "on_change"

            [[workspace]]
            name = "tools"
            path = "/w/tools"
            "#,
        )
        .unwrap();
        assert_eq!(config.workspaces.len(), 2);
        assert_eq!(config.workspaces[0].autosync, Autosync::OnChange);
        assert_eq!(config.workspaces[1].autosync, Autosync::Off);
        assert_eq!(config.workspaces[1].remote, "");
    }

    #[test]
    fn missing_file_is_empty() {
        let dir = tempfile::tempdir().unwrap();
        assert!(Config::load(&dir.path().join("none.toml")).unwrap().workspaces.is_empty());
    }

    #[test]
    fn unknown_keys_are_refused() {
        assert!(toml::from_str::<Config>("[[workspace]]\nname='a'\npath='/a'\ncolour='red'").is_err());
    }
}
