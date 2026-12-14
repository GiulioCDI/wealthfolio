//! Decides which parsed rows are new to an account.
//!
//! History imported earlier may carry other comments, other types (a withdrawal
//! later turned into a transfer) and no import keys, so rows are matched on what
//! every source agrees on: the day, the direction of the money and the amount.
//! Matching is count-based, so three identical charges on one day stay three.

use std::collections::HashMap;

use chrono::{Duration, NaiveDate};
use rust_decimal::prelude::ToPrimitive;
use rust_decimal::Decimal;

use super::formats::ParsedRow;

/// What matching needs to know about an activity already in the account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExistingActivity {
    pub date: NaiveDate,
    pub inflow: bool,
    pub amount_cents: i64,
}

/// The outcome for one account's rows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MatchPlan {
    /// Indexes (into the given rows) of rows to import.
    pub new_rows: Vec<usize>,
    /// Rows that match an activity already in the account.
    pub already_present: usize,
    /// Rows older than the account's history window, treated as already covered.
    pub before_window: usize,
}

/// Whether an activity type brings money into the account.
pub fn is_inflow(activity_type: &str) -> bool {
    matches!(
        activity_type,
        "DEPOSIT" | "CREDIT" | "INTEREST" | "TRANSFER_IN" | "DIVIDEND" | "SELL"
    )
}

/// Amount in cents, as a magnitude.
pub fn to_cents(amount: Decimal) -> i64 {
    (amount.abs() * Decimal::from(100))
        .round()
        .to_i64()
        .unwrap_or(i64::MAX)
}

fn row_cents(row: &ParsedRow) -> Vec<i64> {
    let mut cents = vec![to_cents(row.amount)];
    if let (Some(quantity), Some(price)) = (row.quantity, row.unit_price) {
        let gross = to_cents(quantity * price);
        if !cents.contains(&gross) {
            cents.push(gross);
        }
    }
    cents
}

type Key = (NaiveDate, bool, i64);

/// Takes one activity with this key out of the pool, if any is left.
fn take(key: Key, pool: &mut HashMap<Key, usize>) -> bool {
    match pool.get_mut(&key) {
        Some(count) if *count > 0 => {
            *count -= 1;
            true
        }
        _ => false,
    }
}

/// Plans which rows to import into one account.
///
/// Rows dated more than `overlap_days` before the account's latest activity are
/// left out: history that far back is already complete, and a row there could
/// only be a duplicate written differently. Inside the window a row matches an
/// existing activity on the same day first, then one a day either side
/// (statements post some deposits a day after the app does).
pub fn plan_rows(
    rows: &[&ParsedRow],
    existing: &[ExistingActivity],
    overlap_days: i64,
) -> MatchPlan {
    let mut plan = MatchPlan::default();
    let Some(latest) = existing.iter().map(|a| a.date).max() else {
        plan.new_rows = (0..rows.len()).collect();
        return plan;
    };
    let cutoff = latest - Duration::days(overlap_days.max(0));
    // Rows from before the account's first activity cannot be in its history (an export
    // that reaches further back than what was imported so far), so they are new. One day
    // of slack keeps a posting-date shift on the first day from importing it twice.
    let earliest = existing.iter().map(|a| a.date).min().unwrap_or(latest);
    let history_start = earliest - Duration::days(1);

    let mut pool: HashMap<Key, usize> = HashMap::new();
    for activity in existing
        .iter()
        .filter(|a| a.date >= cutoff - Duration::days(1))
    {
        *pool
            .entry((activity.date, activity.inflow, activity.amount_cents))
            .or_default() += 1;
    }

    let mut unmatched = Vec::new();
    for (index, row) in rows.iter().enumerate() {
        if row.date < history_start {
            plan.new_rows.push(index);
            continue;
        }
        if row.date < cutoff {
            plan.before_window += 1;
            continue;
        }
        let inflow = is_inflow(row.activity_type);
        let matched = row_cents(row)
            .into_iter()
            .any(|cents| take((row.date, inflow, cents), &mut pool));
        if matched {
            plan.already_present += 1;
        } else {
            unmatched.push(index);
        }
    }

    for index in unmatched {
        let row = rows[index];
        let inflow = is_inflow(row.activity_type);
        let matched = row_cents(row).into_iter().any(|cents| {
            [-1, 1].into_iter().any(|offset| {
                take(
                    (row.date + Duration::days(offset), inflow, cents),
                    &mut pool,
                )
            })
        });
        if matched {
            plan.already_present += 1;
        } else {
            plan.new_rows.push(index);
        }
    }
    plan.new_rows.sort_unstable();
    plan
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    fn day(d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 11, d).expect("valid day")
    }

    fn row(d: u32, activity_type: &'static str, amount: Decimal) -> ParsedRow {
        ParsedRow {
            account_key: "a".to_string(),
            line_number: 1,
            date: day(d),
            activity_type,
            subtype: None,
            amount,
            currency: "CAD".to_string(),
            comment: String::new(),
            symbol: None,
            quantity: None,
            unit_price: None,
            fee: None,
            source_record_id: None,
        }
    }

    fn existing(d: u32, inflow: bool, cents: i64) -> ExistingActivity {
        ExistingActivity {
            date: day(d),
            inflow,
            amount_cents: cents,
        }
    }

    #[test]
    fn an_empty_account_takes_every_row() {
        let rows = [row(1, "WITHDRAWAL", dec!(5)), row(2, "CREDIT", dec!(1))];
        let refs: Vec<_> = rows.iter().collect();
        assert_eq!(plan_rows(&refs, &[], 10).new_rows, vec![0, 1]);
    }

    #[test]
    fn identical_charges_on_one_day_match_one_for_one() {
        let rows = [
            row(20, "WITHDRAWAL", dec!(3.01)),
            row(20, "WITHDRAWAL", dec!(3.01)),
            row(20, "WITHDRAWAL", dec!(3.01)),
        ];
        let refs: Vec<_> = rows.iter().collect();
        let plan = plan_rows(
            &refs,
            &[existing(20, false, 301), existing(20, false, 301)],
            10,
        );
        assert_eq!(plan.already_present, 2);
        assert_eq!(plan.new_rows, vec![2]);
    }

    #[test]
    fn a_withdrawal_matches_a_transfer_out_of_the_same_amount() {
        // Direction is all that is compared: a row later relabelled stays matched.
        let rows = [row(17, "TRANSFER_OUT", dec!(150.00))];
        let refs: Vec<_> = rows.iter().collect();
        let plan = plan_rows(&refs, &[existing(17, false, 15000)], 10);
        assert_eq!(plan.already_present, 1);
        assert!(plan.new_rows.is_empty());
    }

    #[test]
    fn a_deposit_a_day_late_still_matches() {
        let rows = [row(3, "DEPOSIT", dec!(50.00))];
        let refs: Vec<_> = rows.iter().collect();
        let plan = plan_rows(
            &refs,
            &[existing(2, true, 5000), existing(12, false, 100)],
            10,
        );
        assert_eq!(plan.already_present, 1);
    }

    #[test]
    fn rows_older_than_the_window_are_left_out_and_new_ones_kept() {
        let rows = [
            row(10, "WITHDRAWAL", dec!(9)),
            row(25, "WITHDRAWAL", dec!(9)),
        ];
        let refs: Vec<_> = rows.iter().collect();
        let plan = plan_rows(
            &refs,
            &[existing(2, false, 100), existing(20, false, 500)],
            5,
        );
        assert_eq!(plan.before_window, 1);
        assert_eq!(plan.new_rows, vec![1]);
    }

    #[test]
    fn rows_from_before_the_account_history_are_new() {
        // An export reaching further back than the first import: Oct rows for a card whose
        // history starts mid-November.
        let rows = [
            row(1, "WITHDRAWAL", dec!(80.00)),
            row(2, "WITHDRAWAL", dec!(25.00)),
            row(13, "WITHDRAWAL", dec!(40.00)),
            row(28, "CREDIT", dec!(2.00)),
        ];
        let refs: Vec<_> = rows.iter().collect();
        let plan = plan_rows(
            &refs,
            &[existing(13, false, 4000), existing(28, true, 200)],
            10,
        );
        assert_eq!(plan.new_rows, vec![0, 1]);
        assert_eq!(plan.before_window, 1);
        assert_eq!(plan.already_present, 1);
    }

    #[test]
    fn opposite_directions_never_match() {
        let rows = [row(20, "CREDIT", dec!(3.00))];
        let refs: Vec<_> = rows.iter().collect();
        let plan = plan_rows(&refs, &[existing(20, false, 300)], 10);
        assert_eq!(plan.new_rows, vec![0]);
    }
}
