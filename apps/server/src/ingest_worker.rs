//! Watches the folder named by `WF_INGEST_DIR` for dropped bank and broker
//! exports and imports them on a fixed interval (`WF_INGEST_INTERVAL_SECS`,
//! default 120). Without `WF_INGEST_DIR` nothing runs.

use std::path::PathBuf;
use std::sync::Arc;

use tokio::time::{interval, Duration, MissedTickBehavior};
use tracing::{info, warn};
use wealthfolio_core::accounts::AccountServiceTrait;
use wealthfolio_core::ingest::IngestService;

use crate::main_lib::AppState;

const DEFAULT_INTERVAL_SECS: u64 = 120;
const MIN_INTERVAL_SECS: u64 = 30;
const INITIAL_DELAY_SECS: u64 = 45;

fn ingest_dir() -> Option<PathBuf> {
    std::env::var("WF_INGEST_DIR")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

/// Whether an inbox folder is configured.
pub fn ingest_enabled() -> bool {
    ingest_dir().is_some()
}

fn interval_secs() -> u64 {
    std::env::var("WF_INGEST_INTERVAL_SECS")
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .unwrap_or(DEFAULT_INTERVAL_SECS)
        .max(MIN_INTERVAL_SECS)
}

/// Starts the inbox watcher for this profile when `WF_INGEST_DIR` is set.
pub fn start_ingest_worker(state: Arc<AppState>) {
    let Some(dir) = ingest_dir() else {
        return;
    };
    let every = interval_secs();
    let account_service: Arc<dyn AccountServiceTrait + Send + Sync> = state.account_service.clone();
    let service = IngestService::new(
        state.activity_service.clone(),
        account_service,
        state.asset_service.clone(),
    );
    info!(
        "Ingest inbox watcher started: {} every {every}s",
        dir.display()
    );
    let worker = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(INITIAL_DELAY_SECS)).await;
        let mut ticker = interval(Duration::from_secs(every));
        ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            ticker.tick().await;
            match service.run_once(&dir).await {
                Ok(outcomes) if !outcomes.is_empty() => {
                    let imported: usize = outcomes.iter().map(|o| o.imported).sum();
                    info!(
                        "Ingest pass: {} file(s), {imported} activities imported",
                        outcomes.len()
                    );
                }
                Ok(_) => {}
                Err(err) => warn!("Ingest pass failed: {err}"),
            }
        }
    });
    state
        .workers
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .push(worker);
}
