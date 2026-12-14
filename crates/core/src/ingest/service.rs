//! One pass over the ingest folder: read each file in `inbox/`, import what is
//! new through the regular import path, then file it under `processed/` or
//! `failed/` with a report beside it.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use chrono::Utc;
use log::{info, warn};

use super::config::{IngestConfig, CONFIG_FILE_NAME, SKIP_ACCOUNT};
use super::formats::{parse_file, ParsedRow};
use super::matching::{is_inflow, plan_rows, to_cents, ExistingActivity};
use crate::accounts::{Account, AccountServiceTrait};
use crate::activities::{ActivityImport, ActivityServiceTrait};
use crate::assets::{Asset, AssetKind, AssetServiceTrait};
use crate::errors::{Error, Result};

pub const INBOX_DIR: &str = "inbox";
pub const PROCESSED_DIR: &str = "processed";
pub const FAILED_DIR: &str = "failed";
const REPORT_LOG: &str = "ingest-log.txt";

/// A file still being copied in is left for the next pass.
const SETTLE_TIME: Duration = Duration::from_secs(30);

/// How a file ended up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileStatus {
    Imported,
    DryRun,
    Failed,
}

/// The result of one file, also written as its report.
#[derive(Debug, Clone)]
pub struct FileOutcome {
    pub file_name: String,
    pub status: FileStatus,
    pub imported: usize,
    pub report: Vec<String>,
}

/// Imports dropped bank and broker exports.
pub struct IngestService {
    activity_service: Arc<dyn ActivityServiceTrait + Send + Sync>,
    account_service: Arc<dyn AccountServiceTrait + Send + Sync>,
    asset_service: Arc<dyn AssetServiceTrait + Send + Sync>,
}

impl IngestService {
    pub fn new(
        activity_service: Arc<dyn ActivityServiceTrait + Send + Sync>,
        account_service: Arc<dyn AccountServiceTrait + Send + Sync>,
        asset_service: Arc<dyn AssetServiceTrait + Send + Sync>,
    ) -> Self {
        Self {
            activity_service,
            account_service,
            asset_service,
        }
    }

    /// Processes every settled file in `<root>/inbox`. Without a settings file the
    /// folders are created and nothing is imported.
    pub async fn run_once(&self, root: &Path) -> Result<Vec<FileOutcome>> {
        for dir in [INBOX_DIR, PROCESSED_DIR, FAILED_DIR] {
            std::fs::create_dir_all(root.join(dir))
                .map_err(|err| Error::ConfigIO(format!("{}: {err}", root.join(dir).display())))?;
        }
        let Some(config) = IngestConfig::load(root)? else {
            return Ok(Vec::new());
        };

        let mut outcomes = Vec::new();
        for path in settled_files(&root.join(INBOX_DIR))? {
            let file_name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let outcome = match std::fs::read(&path) {
                Ok(content) => self.process(&file_name, &content, &config).await,
                Err(err) => FileOutcome {
                    file_name: file_name.clone(),
                    status: FileStatus::Failed,
                    imported: 0,
                    report: vec![format!("Could not read the file: {err}")],
                },
            };
            file_away(root, &path, &outcome);
            outcomes.push(outcome);
        }
        Ok(outcomes)
    }

    async fn process(&self, file_name: &str, content: &[u8], config: &IngestConfig) -> FileOutcome {
        let mut outcome = FileOutcome {
            file_name: file_name.to_string(),
            status: FileStatus::Failed,
            imported: 0,
            report: Vec::new(),
        };
        let parsed = match parse_file(file_name, content, &config.parse_options()) {
            Ok(parsed) => parsed,
            Err(err) => {
                outcome.report.push(err.message);
                return outcome;
            }
        };
        outcome.report.push(format!(
            "Format: {}. {} rows read, {} left out on purpose.",
            parsed.format.label(),
            parsed.rows.len(),
            parsed.skipped.len()
        ));
        for (line, reason) in &parsed.skipped {
            outcome
                .report
                .push(format!("  line {line}: left out, {reason}"));
        }

        let accounts = match self.account_service.get_all_accounts() {
            Ok(accounts) => accounts,
            Err(err) => {
                outcome
                    .report
                    .push(format!("Could not load accounts: {err}"));
                return outcome;
            }
        };

        let mut by_key: BTreeMap<&str, Vec<&ParsedRow>> = BTreeMap::new();
        for row in &parsed.rows {
            by_key
                .entry(row.account_key.as_str())
                .or_default()
                .push(row);
        }

        let mut unmapped = false;
        let mut to_import: Vec<ActivityImport> = Vec::new();
        let assets = self.asset_service.get_assets().unwrap_or_default();
        for (key, rows) in by_key {
            if config.is_skipped(key) {
                outcome.report.push(format!(
                    "{} rows for '{key}' left out: it is set to \"{SKIP_ACCOUNT}\" in {CONFIG_FILE_NAME}.",
                    rows.len()
                ));
                continue;
            }
            let Some(account) = resolve_account(&accounts, config, key) else {
                unmapped = true;
                outcome.report.push(format!(
                    "{} rows for '{key}' skipped: add \"{key}\": \"<account name>\" to accounts in {CONFIG_FILE_NAME}.",
                    rows.len()
                ));
                continue;
            };
            let existing = match self
                .activity_service
                .get_activities_by_account_id(&account.id)
            {
                Ok(activities) => activities
                    .iter()
                    .map(|activity| {
                        let kind = activity
                            .activity_type_override
                            .as_deref()
                            .unwrap_or(&activity.activity_type);
                        let amount = activity.amount.or_else(|| {
                            activity
                                .quantity
                                .zip(activity.unit_price)
                                .map(|(q, p)| q * p)
                        });
                        ExistingActivity {
                            date: activity.activity_date.date_naive(),
                            inflow: is_inflow(kind),
                            amount_cents: amount.map(to_cents).unwrap_or(0),
                        }
                    })
                    .collect::<Vec<_>>(),
                Err(err) => {
                    unmapped = true;
                    outcome.report.push(format!(
                        "Could not read {}'s activities: {err}",
                        account.name
                    ));
                    continue;
                }
            };
            let plan = plan_rows(&rows, &existing, config.overlap_days);
            outcome.report.push(format!(
                "{}: {} new, {} already there, {} older than its history window.",
                account.name,
                plan.new_rows.len(),
                plan.already_present,
                plan.before_window
            ));
            for index in plan.new_rows {
                let row = rows[index];
                outcome.report.push(format!(
                    "  + {} {} {} {} {}",
                    row.date, row.activity_type, row.amount, row.currency, row.comment
                ));
                to_import.push(to_activity_import(row, account, &assets));
            }
        }

        if to_import.is_empty() {
            outcome.status = if unmapped {
                FileStatus::Failed
            } else if config.dry_run {
                FileStatus::DryRun
            } else {
                FileStatus::Imported
            };
            outcome.report.push("Nothing new to import.".to_string());
            return outcome;
        }
        if config.dry_run {
            outcome.status = if unmapped {
                FileStatus::Failed
            } else {
                FileStatus::DryRun
            };
            outcome.report.push(format!(
                "Dry run: {} rows would be imported. Set \"dryRun\": false in {CONFIG_FILE_NAME} to import.",
                to_import.len()
            ));
            return outcome;
        }

        match self.import(to_import, &mut outcome.report).await {
            Ok(imported) => {
                outcome.imported = imported;
                outcome.status = if unmapped {
                    FileStatus::Failed
                } else {
                    FileStatus::Imported
                };
            }
            Err(err) => outcome.report.push(format!("Import failed: {err}")),
        }
        outcome
    }

    /// Validates, then imports the rows that passed. Returns how many were written.
    async fn import(&self, rows: Vec<ActivityImport>, report: &mut Vec<String>) -> Result<usize> {
        let checked = self.activity_service.check_activities_import(rows).await?;
        let (valid, invalid): (Vec<_>, Vec<_>) = checked
            .into_iter()
            .partition(|row| row.errors.as_ref().is_none_or(HashMap::is_empty));
        for row in &invalid {
            let reasons = row
                .errors
                .iter()
                .flat_map(|errors| errors.values().flatten())
                .cloned()
                .collect::<Vec<_>>()
                .join("; ");
            report.push(format!(
                "  ! line {}: not imported, {reasons}",
                row.line_number.unwrap_or_default()
            ));
        }
        if valid.is_empty() {
            return Ok(0);
        }
        let result = self.activity_service.import_activities(valid).await?;
        report.push(format!(
            "Imported {} (duplicates skipped: {}, rejected: {}).",
            result.summary.imported,
            result.summary.duplicates,
            invalid.len() as u32 + result.summary.skipped
        ));
        if let Some(message) = result.summary.error_message {
            report.push(format!("Import note: {message}"));
        }
        Ok(result.summary.imported as usize)
    }
}

fn resolve_account<'a>(
    accounts: &'a [Account],
    config: &IngestConfig,
    key: &str,
) -> Option<&'a Account> {
    let target = config
        .accounts
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| v.trim())?;
    accounts.iter().find(|a| a.id == target).or_else(|| {
        accounts
            .iter()
            .find(|a| a.name.eq_ignore_ascii_case(target))
    })
}

fn find_asset<'a>(assets: &'a [Asset], symbol: &str) -> Option<&'a Asset> {
    assets.iter().find(|asset| {
        asset.kind == AssetKind::Investment
            && (asset.instrument_symbol.as_deref() == Some(symbol)
                || asset.display_code.as_deref() == Some(symbol))
    })
}

fn to_activity_import(row: &ParsedRow, account: &Account, assets: &[Asset]) -> ActivityImport {
    let asset = row.symbol.as_deref().and_then(|s| find_asset(assets, s));
    ActivityImport {
        id: None,
        date: row.date.format("%Y-%m-%d").to_string(),
        symbol: row.symbol.clone().unwrap_or_default(),
        activity_type: row.activity_type.to_string(),
        quantity: row.quantity,
        unit_price: row.unit_price,
        currency: row.currency.clone(),
        fee: row.fee,
        tax: None,
        amount: Some(row.amount),
        // The statement text is the activity's description; the comment is left
        // for the user's own notes.
        comment: None,
        description: Some(row.comment.clone()),
        payee: None,
        account_id: Some(account.id.clone()),
        account_name: Some(account.name.clone()),
        symbol_name: None,
        exchange_mic: asset.and_then(|a| a.instrument_exchange_mic.clone()),
        quote_ccy: asset.map(|a| a.quote_ccy.clone()),
        instrument_type: None,
        quote_mode: None,
        provider_id: None,
        provider_symbol: None,
        errors: None,
        warnings: None,
        duplicate_of_id: None,
        duplicate_of_line_number: None,
        is_draft: false,
        is_valid: true,
        line_number: Some(row.line_number as i32),
        fx_rate: None,
        subtype: row.subtype.map(str::to_string),
        asset_id: asset.map(|a| a.id.clone()),
        isin: None,
        force_import: false,
        is_external: None,
        source_group_id: None,
        charges: None,
        source_record_id: row.source_record_id.clone(),
        metadata: None,
    }
}

/// CSV files in the inbox that have not changed for a while, oldest first.
fn settled_files(inbox: &Path) -> Result<Vec<PathBuf>> {
    let entries = std::fs::read_dir(inbox)
        .map_err(|err| Error::ConfigIO(format!("{}: {err}", inbox.display())))?;
    let now = SystemTime::now();
    let mut files: Vec<(SystemTime, PathBuf)> = entries
        .filter_map(|entry| entry.ok())
        .filter_map(|entry| {
            let path = entry.path();
            let name = path.file_name()?.to_string_lossy().into_owned();
            let is_csv = path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("csv"));
            if name.starts_with('.') || !is_csv {
                return None;
            }
            let meta = entry.metadata().ok()?;
            let modified = meta.modified().ok()?;
            let settled = now.duration_since(modified).unwrap_or_default() >= SETTLE_TIME;
            (meta.is_file() && settled).then_some((modified, path))
        })
        .collect();
    files.sort();
    Ok(files.into_iter().map(|(_, path)| path).collect())
}

/// Moves the file out of the inbox and writes its report beside it.
fn file_away(root: &Path, path: &Path, outcome: &FileOutcome) {
    let folder = match outcome.status {
        FileStatus::Imported => PROCESSED_DIR,
        // A dry run leaves the file where it is so the real run can pick it up.
        FileStatus::DryRun => INBOX_DIR,
        FileStatus::Failed => FAILED_DIR,
    };
    let stamp = Utc::now().format("%Y-%m-%d_%H%M%S");
    let status = match outcome.status {
        FileStatus::Imported => "imported",
        FileStatus::DryRun => "dry run",
        FileStatus::Failed => "FAILED",
    };
    let header = format!(
        "{stamp} {} — {status}, {} imported",
        outcome.file_name, outcome.imported
    );
    let body = format!("{header}\n{}\n", outcome.report.join("\n"));

    let (destination, report_path) = if folder == INBOX_DIR {
        (
            path.to_path_buf(),
            root.join(INBOX_DIR)
                .join(format!("{}.report.txt", outcome.file_name)),
        )
    } else {
        let destination = root
            .join(folder)
            .join(format!("{stamp}_{}", outcome.file_name));
        let report =
            destination.with_file_name(format!("{stamp}_{}.report.txt", outcome.file_name));
        (destination, report)
    };
    if destination != path {
        if let Err(err) = std::fs::rename(path, &destination) {
            warn!("Ingest could not move {}: {err}", outcome.file_name);
        }
    }
    if let Err(err) = std::fs::write(&report_path, &body) {
        warn!(
            "Ingest could not write the report for {}: {err}",
            outcome.file_name
        );
    }
    let log_path = root.join(REPORT_LOG);
    let line = format!("{header}\n");
    if let Err(err) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .and_then(|mut file| std::io::Write::write_all(&mut file, line.as_bytes()))
    {
        warn!("Ingest could not append to {}: {err}", log_path.display());
    }
    info!("Ingest: {header}");
}
