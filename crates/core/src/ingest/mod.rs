//! Folder-drop ingest: bank and broker exports dropped into `<ingest>/inbox/`
//! become activities through the regular import path, which validates them,
//! links transfers and lets categorization rules label them.
//!
//! Files are recognized by their header, so one inbox takes every supported
//! source. `<ingest>/ingest.json` maps each source account to a Wealthfolio
//! account; see [`IngestConfig`].

mod config;
mod formats;
mod matching;
mod service;

pub use config::{IngestConfig, CONFIG_FILE_NAME};
pub use formats::{detect_format, parse_file, IngestFormat, ParseOptions, ParsedFile, ParsedRow};
pub use matching::{plan_rows, ExistingActivity, MatchPlan};
pub use service::{FileOutcome, FileStatus, IngestService, FAILED_DIR, INBOX_DIR, PROCESSED_DIR};
