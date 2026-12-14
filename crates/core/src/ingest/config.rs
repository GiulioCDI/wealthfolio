//! The inbox's settings file, `ingest.json` in the ingest folder.

use std::collections::HashMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::formats::ParseOptions;
use crate::errors::{Error, Result};

/// Settings file name inside the ingest folder.
pub const CONFIG_FILE_NAME: &str = "ingest.json";

/// Account mapping value that leaves a source account's rows out of every import.
pub const SKIP_ACCOUNT: &str = "skip";

/// How dropped files map to accounts and how they are read.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct IngestConfig {
    /// Source account key (`amex`, `neo`, `cibc`, `wealthsimple:<account>`) to the
    /// Wealthfolio account's id or exact name.
    #[serde(default)]
    pub accounts: HashMap<String, String>,
    /// The owner's names as banks print them, for e-transfers between own accounts.
    #[serde(default)]
    pub self_names: Vec<String>,
    /// Bill payees that are the owner's own credit cards.
    #[serde(default)]
    pub card_payment_payees: Vec<String>,
    /// Days before an account's latest activity that new files may still add to.
    #[serde(default = "default_overlap_days")]
    pub overlap_days: i64,
    /// Parse, match and report without importing anything.
    #[serde(default)]
    pub dry_run: bool,
}

fn default_overlap_days() -> i64 {
    10
}

impl Default for IngestConfig {
    fn default() -> Self {
        Self {
            accounts: HashMap::new(),
            self_names: Vec::new(),
            card_payment_payees: Vec::new(),
            overlap_days: default_overlap_days(),
            dry_run: false,
        }
    }
}

impl IngestConfig {
    /// Reads the settings file, or `None` when the folder has none yet.
    pub fn load(root: &Path) -> Result<Option<Self>> {
        let path = root.join(CONFIG_FILE_NAME);
        if !path.exists() {
            return Ok(None);
        }
        let text = std::fs::read_to_string(&path)
            .map_err(|err| Error::ConfigIO(format!("{}: {err}", path.display())))?;
        serde_json::from_str(&text)
            .map(Some)
            .map_err(|err| Error::InvalidConfigValue(format!("{}: {err}", path.display())))
    }

    /// Whether rows for this source account are to be left out.
    pub fn is_skipped(&self, key: &str) -> bool {
        self.accounts
            .get(key)
            .is_some_and(|value| value.trim().eq_ignore_ascii_case(SKIP_ACCOUNT))
    }

    pub fn parse_options(&self) -> ParseOptions {
        ParseOptions {
            self_names: self.self_names.clone(),
            card_payment_payees: self.card_payment_payees.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_fields_take_their_defaults() {
        let config: IngestConfig =
            serde_json::from_str(r#"{"accounts":{"amex":"AMEX Credit Card"}}"#).expect("parses");
        assert_eq!(config.overlap_days, 10);
        assert!(!config.dry_run);
        assert_eq!(config.accounts["amex"], "AMEX Credit Card");
    }

    #[test]
    fn skip_leaves_an_account_out() {
        let config: IngestConfig =
            serde_json::from_str(r#"{"accounts":{"old":" Skip ","amex":"AMEX"}}"#).expect("parses");
        assert!(config.is_skipped("old"));
        assert!(!config.is_skipped("amex"));
        assert!(!config.is_skipped("unknown"));
    }
}
