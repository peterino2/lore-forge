//! `desktop.toml`: the workspaces the service looks after. The service writes it when a
//! frontend adds or removes a workspace; hand edits made while it runs are overwritten then.
//!
//! ```toml
//! [[workspace]]
//! name = "my-game"
//! path = "/Users/me/lore/my-game"
//! remote = "lore://localhost:41337/me/my-game"   # read from the working copy when empty
//! autosync = "off"            # off, interval or on_change
//! interval_s = 300            # seconds between autosyncs
//! lock_on_edit = false        # lock binary files when first edited
//! binary = ["fbx"]            # extensions that count as binary whatever their content
//! text = ["svg"]              # extensions that never do
//! ```

use std::path::Path;

use forge_protocol::Autosync;
use serde::Deserialize;
use serde::Serialize;

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default, rename = "workspace")]
    pub workspaces: Vec<WorkspaceConfig>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceConfig {
    pub name: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub remote: String,
    #[serde(default)]
    pub autosync: Autosync,
    #[serde(default = "default_interval", skip_serializing_if = "is_default_interval")]
    pub interval_s: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub lock_on_edit: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub binary: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub text: Vec<String>,
}

fn default_interval() -> u64 {
    forge_protocol::DEFAULT_INTERVAL_S
}

fn is_default_interval(value: &u64) -> bool {
    *value == forge_protocol::DEFAULT_INTERVAL_S
}

impl WorkspaceConfig {
    /// A workspace with the default policies.
    pub fn new(name: String, path: String, remote: String) -> WorkspaceConfig {
        WorkspaceConfig {
            name,
            path,
            remote,
            autosync: Autosync::Off,
            interval_s: default_interval(),
            lock_on_edit: false,
            binary: Vec::new(),
            text: Vec::new(),
        }
    }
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

    /// Writes `path` through a temporary file, so a crash leaves the old file or the new one.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        let text = toml::to_string(self).map_err(|error| error.to_string())?;
        let temporary = path.with_extension("toml.tmp");
        let write = || -> std::io::Result<()> {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&temporary, text.as_bytes())?;
            std::fs::rename(&temporary, path)
        };
        write().map_err(|error| format!("{}: {error}", path.display()))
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

    #[test]
    fn saves_and_reloads() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub/desktop.toml");
        let config = Config {
            workspaces: vec![WorkspaceConfig::new("game".into(), "/w/game".into(), String::new())],
        };
        config.save(&path).unwrap();
        let loaded = Config::load(&path).unwrap();
        assert_eq!(loaded.workspaces[0].path, "/w/game");
        assert!(!std::fs::read_to_string(&path).unwrap().contains("remote"));
    }
}
