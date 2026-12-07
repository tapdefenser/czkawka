mod editor;
mod selection;

use std::cell::RefCell;
use std::collections::HashSet;
use std::io::{self, ErrorKind};
use std::path::PathBuf;
use std::rc::Rc;

use czkawka_core::common::config_cache_path::get_config_cache_path;
use serde::{Deserialize, Serialize};

use crate::MainWindow;

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum RuleKind {
    DuplicateType,
    PreferredLocation,
    MediaIndex,
    StorageLocation,
    FolderDepth,
    ModificationDate,
    FileSize,
}

impl RuleKind {
    const ORDER: [Self; 7] = [
        Self::DuplicateType,
        Self::PreferredLocation,
        Self::MediaIndex,
        Self::StorageLocation,
        Self::FolderDepth,
        Self::ModificationDate,
        Self::FileSize,
    ];

    fn available(self) -> bool {
        cfg!(target_os = "android") || !matches!(self, Self::MediaIndex | Self::StorageLocation)
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
struct Rule {
    kind: RuleKind,
    #[serde(default = "enabled_by_default")]
    enabled: bool,
    #[serde(default)]
    reversed: bool,
}

fn enabled_by_default() -> bool {
    true
}

impl Rule {
    fn new(kind: RuleKind) -> Self {
        Self {
            kind,
            enabled: true,
            reversed: false,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
struct RuleConfig {
    rules: Vec<Rule>,
    preferred_folders: Vec<PathBuf>,
}

impl Default for RuleConfig {
    fn default() -> Self {
        Self {
            rules: RuleKind::ORDER.map(Rule::new).into(),
            preferred_folders: Vec::new(),
        }
    }
}

impl RuleConfig {
    fn load() -> Self {
        let Some(path) = config_path() else {
            return Self::default();
        };
        let config = match std::fs::read(&path) {
            Ok(data) => serde_json::from_slice::<Self>(&data).map_err(io::Error::from),
            Err(error) if error.kind() == ErrorKind::NotFound => return Self::default(),
            Err(error) => Err(error),
        };
        match config {
            Ok(mut config) => {
                let mut seen = HashSet::new();
                config.rules.retain(|rule| seen.insert(rule.kind));
                config.rules.extend(RuleKind::ORDER.into_iter().filter(|kind| !seen.contains(kind)).map(Rule::new));
                config
            }
            Err(error) => {
                log::warn!("Cannot load retention rules from {}: {error}", path.display());
                Self::default()
            }
        }
    }

    fn save(&self) -> io::Result<()> {
        let path = config_path().ok_or_else(|| io::Error::other("No configuration directory"))?;
        let folder = path.parent().ok_or_else(|| io::Error::other("No parent for the retention rules file"))?;
        std::fs::create_dir_all(folder)?;
        let mut file = tempfile::NamedTempFile::new_in(folder)?;
        serde_json::to_writer_pretty(file.as_file_mut(), self)?;
        file.as_file().sync_all()?;
        file.persist(path).map_err(|error| error.error)?;
        Ok(())
    }
}

fn config_path() -> Option<PathBuf> {
    Some(get_config_cache_path()?.config_folder.join("cedinia_retention_rules.json"))
}

struct RuleEditor {
    saved: RuleConfig,
    draft: Option<RuleConfig>,
}

pub(crate) fn wire(window: &MainWindow) {
    let editor = Rc::new(RefCell::new(RuleEditor {
        saved: RuleConfig::load(),
        draft: None,
    }));
    editor::wire_editor(window, &editor);
    selection::wire_selection(window, editor);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn existing_installs_have_all_seven_rules_enabled_in_default_order() {
        let config: RuleConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(config.rules.iter().map(|rule| rule.kind).collect::<Vec<_>>(), RuleKind::ORDER);
        assert!(config.rules.iter().all(|rule| rule.enabled && !rule.reversed));
        assert!(config.preferred_folders.is_empty());
    }

    #[test]
    fn configuration_round_trips_order_modes_checkboxes_and_folders() {
        let mut config = RuleConfig::default();
        config.rules.swap(0, 6);
        config.rules[0].enabled = false;
        config.rules[1].reversed = true;
        config.preferred_folders.push(PathBuf::from("preferred"));
        let json = serde_json::to_string(&config).unwrap();
        assert_eq!(serde_json::from_str::<RuleConfig>(&json).unwrap(), config);
    }
}
