//! Recognizes a bank or broker export by its header and turns its rows into
//! activities-to-be. Each parser keeps the comment wording earlier imports of
//! the same source used, so categorization rules written against them still match.

use std::str::FromStr;

use chrono::NaiveDate;
use regex::Regex;
use rust_decimal::Decimal;

/// A file layout the inbox understands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IngestFormat {
    /// American Express Canada statement CSV.
    Amex,
    /// Neo Financial card export.
    Neo,
    /// CIBC account download: no header, date, description, debit, credit.
    Cibc,
    /// Wealthsimple app export of a cash account (`chequing-activities-*.csv`).
    WealthsimpleCashExport,
    /// Wealthsimple app export of investment accounts (`activities-export-*.csv`).
    WealthsimpleActivitiesExport,
    /// Wealthsimple monthly statement transactions CSV.
    WealthsimpleStatement,
}

impl IngestFormat {
    pub fn label(self) -> &'static str {
        match self {
            Self::Amex => "AMEX",
            Self::Neo => "Neo Financial",
            Self::Cibc => "CIBC",
            Self::WealthsimpleCashExport => "Wealthsimple cash account export",
            Self::WealthsimpleActivitiesExport => "Wealthsimple activities export",
            Self::WealthsimpleStatement => "Wealthsimple monthly statement",
        }
    }
}

/// One source row, ready to become an activity once its account is known.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedRow {
    /// Key the inbox configuration maps to an account, such as `amex` or
    /// `wealthsimple:WK0000000CAD`.
    pub account_key: String,
    /// 1-based line in the source file.
    pub line_number: usize,
    pub date: NaiveDate,
    pub activity_type: &'static str,
    pub subtype: Option<&'static str>,
    /// Positive magnitude; the activity type carries the direction.
    pub amount: Decimal,
    pub currency: String,
    pub comment: String,
    pub symbol: Option<String>,
    pub quantity: Option<Decimal>,
    pub unit_price: Option<Decimal>,
    pub fee: Option<Decimal>,
    /// The source's own transaction reference, when it has one.
    pub source_record_id: Option<String>,
}

impl ParsedRow {
    fn cash(
        account_key: &str,
        line_number: usize,
        date: NaiveDate,
        activity_type: &'static str,
        amount: Decimal,
        comment: String,
    ) -> Self {
        Self {
            account_key: account_key.to_string(),
            line_number,
            date,
            activity_type,
            subtype: None,
            amount: amount.abs(),
            currency: "CAD".to_string(),
            comment,
            symbol: None,
            quantity: None,
            unit_price: None,
            fee: None,
            source_record_id: None,
        }
    }

    fn with_subtype(mut self, subtype: &'static str) -> Self {
        self.subtype = Some(subtype);
        self
    }
}

/// A parsed file: the rows to consider and the rows deliberately left out.
#[derive(Debug, Clone)]
pub struct ParsedFile {
    pub format: IngestFormat,
    pub rows: Vec<ParsedRow>,
    /// Rows left out on purpose (pending, rejected, cancelled), with the reason.
    pub skipped: Vec<(usize, String)>,
}

/// Names that make a transfer one between the owner's own accounts.
#[derive(Debug, Clone, Default)]
pub struct ParseOptions {
    /// The owner's names as banks print them; e-transfers to or from them are transfers.
    pub self_names: Vec<String>,
    /// Bill payees that are the owner's own credit cards; paying them is a transfer.
    pub card_payment_payees: Vec<String>,
}

impl ParseOptions {
    fn is_self(&self, name: &str) -> bool {
        let name = name.trim();
        !name.is_empty()
            && self
                .self_names
                .iter()
                .any(|own| own.trim().eq_ignore_ascii_case(name))
    }

    fn mentions_self(&self, text: &str) -> bool {
        let upper = text.to_uppercase();
        self.self_names
            .iter()
            .map(|own| own.trim().to_uppercase())
            .any(|own| !own.is_empty() && upper.contains(&own))
    }

    fn is_card_payment(&self, payee: &str) -> bool {
        let upper = payee.to_uppercase();
        self.card_payment_payees
            .iter()
            .map(|card| card.trim().to_uppercase())
            .any(|card| !card.is_empty() && upper.contains(&card))
    }
}

/// Why a file could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseFailure {
    pub message: String,
}

impl ParseFailure {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl std::fmt::Display for ParseFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// A CSV record with its 1-based line number.
type Record = (usize, Vec<String>);
type Records = Vec<Record>;

/// Activity type, subtype and comment a row maps to.
type Mapped = (&'static str, Option<&'static str>, String);

fn read_records(content: &[u8]) -> Result<Records, ParseFailure> {
    let text = String::from_utf8_lossy(content);
    let text = text.trim_start_matches('\u{feff}');
    let mut reader = csv::ReaderBuilder::new()
        .has_headers(false)
        .flexible(true)
        .from_reader(text.as_bytes());
    let mut records = Vec::new();
    for record in reader.records() {
        let record = record.map_err(|err| ParseFailure::new(format!("Unreadable CSV: {err}")))?;
        let line = record.position().map(|p| p.line() as usize).unwrap_or(0);
        let fields: Vec<String> = record.iter().map(|f| f.trim().to_string()).collect();
        if fields.iter().all(String::is_empty) {
            continue;
        }
        records.push((line, fields));
    }
    Ok(records)
}

fn header_is(fields: &[String], expected: &[&str]) -> bool {
    fields.len() >= expected.len()
        && fields
            .iter()
            .zip(expected)
            .all(|(field, want)| field.eq_ignore_ascii_case(want))
}

/// Recognizes the format from the file's first record.
pub fn detect_format(content: &[u8]) -> Option<IngestFormat> {
    let records = read_records(content).ok()?;
    let (_, first) = records.first()?;
    if header_is(first, &["Date", "Date Processed", "Description", "Amount"]) {
        return Some(IngestFormat::Amex);
    }
    if header_is(
        first,
        &[
            "Transaction Date",
            "Posted Date",
            "Status",
            "Description",
            "Amount",
        ],
    ) {
        return Some(IngestFormat::Neo);
    }
    if header_is(
        first,
        &["transaction_date", "transaction_time", "account_number"],
    ) {
        return Some(IngestFormat::WealthsimpleCashExport);
    }
    if header_is(
        first,
        &[
            "effective_date",
            "effective_time",
            "settlement_date",
            "account_id",
        ],
    ) {
        return Some(IngestFormat::WealthsimpleActivitiesExport);
    }
    if header_is(
        first,
        &[
            "date",
            "transaction",
            "description",
            "amount",
            "balance",
            "currency",
        ],
    ) {
        return Some(IngestFormat::WealthsimpleStatement);
    }
    if first.len() == 4 && parse_iso_date(&first[0]).is_some() {
        return Some(IngestFormat::Cibc);
    }
    None
}

/// Parses a dropped file. `file_name` supplies the account code for formats that
/// only carry it in the name (Wealthsimple statements).
pub fn parse_file(
    file_name: &str,
    content: &[u8],
    options: &ParseOptions,
) -> Result<ParsedFile, ParseFailure> {
    let format = detect_format(content).ok_or_else(|| {
        ParseFailure::new(
            "Unrecognized file layout. Supported: AMEX, Neo Financial, CIBC, and Wealthsimple exports and statements.",
        )
    })?;
    let records = read_records(content)?;
    let mut parsed = ParsedFile {
        format,
        rows: Vec::new(),
        skipped: Vec::new(),
    };
    match format {
        IngestFormat::Amex => parse_amex(&records, &mut parsed)?,
        IngestFormat::Neo => parse_neo(&records, &mut parsed)?,
        IngestFormat::Cibc => parse_cibc(&records, options, &mut parsed)?,
        IngestFormat::WealthsimpleCashExport => {
            parse_wealthsimple_cash(&records, options, &mut parsed)?
        }
        IngestFormat::WealthsimpleActivitiesExport => {
            parse_wealthsimple_activities(&records, &mut parsed)?
        }
        IngestFormat::WealthsimpleStatement => {
            parse_wealthsimple_statement(file_name, &records, &mut parsed)?
        }
    }
    Ok(parsed)
}

fn parse_iso_date(value: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(value.trim(), "%Y-%m-%d").ok()
}

fn parse_decimal(value: &str) -> Option<Decimal> {
    let cleaned: String = value
        .trim()
        .chars()
        .filter(|c| !matches!(c, '$' | ',' | ' '))
        .collect();
    if cleaned.is_empty() {
        return None;
    }
    Decimal::from_str(&cleaned)
        .or_else(|_| Decimal::from_scientific(&cleaned))
        .ok()
}

fn collapse_whitespace(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Column lookup by header name.
struct Columns {
    names: Vec<String>,
}

impl Columns {
    fn new(header: &[String]) -> Self {
        Self {
            names: header.iter().map(|h| h.to_ascii_lowercase()).collect(),
        }
    }

    fn get<'a>(&self, fields: &'a [String], name: &str) -> &'a str {
        self.names
            .iter()
            .position(|n| n == name)
            .and_then(|i| fields.get(i))
            .map(String::as_str)
            .unwrap_or("")
    }
}

fn split_header(records: &Records) -> Result<(Columns, &[Record]), ParseFailure> {
    let (_, header) = records
        .first()
        .ok_or_else(|| ParseFailure::new("The file is empty."))?;
    Ok((Columns::new(header), &records[1..]))
}

fn required_date(line: usize, value: &str, format: &str) -> Result<NaiveDate, ParseFailure> {
    NaiveDate::parse_from_str(value.trim(), format)
        .map_err(|_| ParseFailure::new(format!("Line {line}: unreadable date '{value}'.")))
}

fn required_amount(line: usize, value: &str) -> Result<Decimal, ParseFailure> {
    parse_decimal(value)
        .ok_or_else(|| ParseFailure::new(format!("Line {line}: unreadable amount '{value}'.")))
}

fn parse_amex(records: &Records, out: &mut ParsedFile) -> Result<(), ParseFailure> {
    let (cols, rows) = split_header(records)?;
    for (line, fields) in rows {
        let date = required_date(*line, cols.get(fields, "date"), "%d %b %Y")?;
        let amount = required_amount(*line, cols.get(fields, "amount"))?;
        let description = collapse_whitespace(cols.get(fields, "description"));
        let activity_type = if amount > Decimal::ZERO {
            "WITHDRAWAL"
        } else if description.to_uppercase().starts_with("PAYMENT RECEIVED") {
            "TRANSFER_IN"
        } else {
            "CREDIT"
        };
        let mut row = ParsedRow::cash("amex", *line, date, activity_type, amount, description);
        let reference = cols.get(fields, "reference").trim_matches('\'').trim();
        if !reference.is_empty() {
            row.source_record_id = Some(reference.to_string());
        }
        out.rows.push(row);
    }
    Ok(())
}

fn parse_neo(records: &Records, out: &mut ParsedFile) -> Result<(), ParseFailure> {
    let (cols, rows) = split_header(records)?;
    for (line, fields) in rows {
        let status = cols.get(fields, "status");
        if !status.eq_ignore_ascii_case("posted") {
            out.skipped
                .push((*line, format!("status '{status}' (not posted yet)")));
            continue;
        }
        let date = required_date(*line, cols.get(fields, "transaction date"), "%Y-%m-%d")?;
        let amount = required_amount(*line, cols.get(fields, "amount"))?;
        let description = collapse_whitespace(cols.get(fields, "description"));
        let upper = description.to_uppercase();
        let row = if amount < Decimal::ZERO {
            ParsedRow::cash("neo", *line, date, "WITHDRAWAL", amount, description)
        } else if upper.contains("REWARD") || upper.contains("CASHBACK") {
            ParsedRow::cash("neo", *line, date, "CREDIT", amount, description).with_subtype("BONUS")
        } else if upper.contains("PAYMENT") {
            ParsedRow::cash("neo", *line, date, "TRANSFER_IN", amount, description)
        } else {
            ParsedRow::cash("neo", *line, date, "CREDIT", amount, description)
                .with_subtype("REFUND")
        };
        out.rows.push(row);
    }
    Ok(())
}

fn parse_cibc(
    records: &Records,
    options: &ParseOptions,
    out: &mut ParsedFile,
) -> Result<(), ParseFailure> {
    for (line, fields) in records {
        let get = |i: usize| fields.get(i).map(String::as_str).unwrap_or("");
        let date = required_date(*line, get(0), "%Y-%m-%d")?;
        let description = get(1).to_string();
        let debit = parse_decimal(get(2));
        let credit = parse_decimal(get(3));
        let (amount, outgoing) = match (debit, credit) {
            (Some(d), _) if !d.is_zero() => (d, true),
            (_, Some(c)) => (c, false),
            _ => {
                return Err(ParseFailure::new(format!(
                    "Line {line}: no debit or credit amount."
                )))
            }
        };
        let upper = description.to_uppercase();
        let transfer = if outgoing {
            "TRANSFER_OUT"
        } else {
            "TRANSFER_IN"
        };
        let row = if upper.contains("SERVICE CHARGE DISCOUNT") {
            ParsedRow::cash("cibc", *line, date, "CREDIT", amount, description)
                .with_subtype("REBATE")
        } else if upper.contains("SERVICE CHARGE") {
            ParsedRow::cash("cibc", *line, date, "FEE", amount, description)
        } else if upper.contains("FULFILL REQUEST")
            || upper.contains("WEALTHSIMPLE")
            || upper.contains("INTERNET TRANSFER")
        {
            ParsedRow::cash("cibc", *line, date, transfer, amount, description)
        } else if upper.contains("INTERNET DEPOSIT") {
            ParsedRow::cash("cibc", *line, date, "TRANSFER_IN", amount, description)
        } else if upper.contains("E-TRANSFER") && options.mentions_self(&description) {
            ParsedRow::cash("cibc", *line, date, transfer, amount, description)
        } else if upper.contains("REVERSAL") {
            ParsedRow::cash("cibc", *line, date, "CREDIT", amount, description)
                .with_subtype("REFUND")
        } else {
            let kind = if outgoing { "WITHDRAWAL" } else { "DEPOSIT" };
            ParsedRow::cash("cibc", *line, date, kind, amount, description)
        };
        out.rows.push(row);
    }
    Ok(())
}

fn parse_wealthsimple_cash(
    records: &Records,
    options: &ParseOptions,
    out: &mut ParsedFile,
) -> Result<(), ParseFailure> {
    let (cols, rows) = split_header(records)?;
    for (line, fields) in rows {
        let status = cols.get(fields, "status");
        if !status.eq_ignore_ascii_case("completed") {
            out.skipped.push((*line, format!("status '{status}'")));
            continue;
        }
        let date = required_date(*line, cols.get(fields, "transaction_date"), "%Y-%m-%d")?;
        let signed = required_amount(*line, cols.get(fields, "amount"))?;
        let kind = cols.get(fields, "transaction_type");
        let sub = cols.get(fields, "transaction_sub_type");
        let payee = collapse_whitespace(cols.get(fields, "payee"));
        let key = format!("wealthsimple:{}", cols.get(fields, "account_number"));
        let tagged = |text: &str| format!("{} [app export]", text.trim());
        let kind_text = collapse_whitespace(&format!("{kind} {sub}"));
        let incoming = signed > Decimal::ZERO;

        let (activity_type, subtype, comment): Mapped = match (kind, sub) {
            ("Interest", _) => ("INTEREST", None, tagged("Interest")),
            ("Deposit", "Aft") => (
                "DEPOSIT",
                None,
                tagged(&format!("Direct deposit from {payee}")),
            ),
            ("Deposit", "E Transfer") if options.is_self(&payee) => (
                "TRANSFER_IN",
                None,
                tagged(&format!("e-Transfer received from {payee}")),
            ),
            ("Deposit", "E Transfer") => (
                "DEPOSIT",
                None,
                tagged(&format!("e-Transfer received from {payee}")),
            ),
            ("Deposit", "E Transfer Funding" | "Payment Card Transaction")
            | ("Internal Transfer", "Destination") => ("TRANSFER_IN", None, tagged(&kind_text)),
            ("Internal Transfer", "Source") => ("TRANSFER_OUT", None, tagged(&kind_text)),
            ("Deposit", _) | ("P 2 P Payment", _) => ("DEPOSIT", None, tagged(&kind_text)),
            ("Referral", _) | ("Reimbursement", _) => ("CREDIT", Some("BONUS"), tagged(&kind_text)),
            ("Spend" | "Prepaid Card", _) if incoming => ("CREDIT", Some("REFUND"), tagged(&payee)),
            ("Spend" | "Prepaid Card", _) => ("WITHDRAWAL", None, tagged(&payee)),
            ("Withdrawal", "E Transfer") if options.is_self(&payee) => (
                "TRANSFER_OUT",
                None,
                tagged(&format!("e-Transfer sent to {payee}")),
            ),
            ("Withdrawal", "E Transfer") => (
                "WITHDRAWAL",
                None,
                tagged(&format!("e-Transfer sent to {payee}")),
            ),
            ("Withdrawal", _) if options.is_card_payment(&payee) => {
                ("TRANSFER_OUT", None, tagged(&payee))
            }
            ("Withdrawal", _) => (
                "WITHDRAWAL",
                None,
                tagged(if payee.is_empty() { &kind_text } else { &payee }),
            ),
            _ => {
                out.skipped
                    .push((*line, format!("unsupported transaction type '{kind_text}'")));
                continue;
            }
        };
        let mut row = ParsedRow::cash(&key, *line, date, activity_type, signed, comment);
        row.subtype = subtype;
        let currency = cols.get(fields, "currency");
        if !currency.is_empty() {
            row.currency = currency.to_string();
        }
        out.rows.push(row);
    }
    Ok(())
}

fn parse_wealthsimple_activities(
    records: &Records,
    out: &mut ParsedFile,
) -> Result<(), ParseFailure> {
    let (cols, rows) = split_header(records)?;
    for (line, fields) in rows {
        let date = required_date(*line, cols.get(fields, "effective_date"), "%Y-%m-%d")?;
        let kind = cols.get(fields, "activity_type");
        let sub = cols.get(fields, "activity_sub_type");
        let net = parse_decimal(cols.get(fields, "net_cash_amount")).unwrap_or(Decimal::ZERO);
        let key = format!("wealthsimple:{}", cols.get(fields, "account_id"));
        let description: String = cols.get(fields, "description").chars().take(200).collect();
        let symbol = cols.get(fields, "symbol").trim().to_string();

        let activity_type: &'static str = match kind {
            "Trade" if sub.eq_ignore_ascii_case("BUY") => "BUY",
            "Trade" if sub.eq_ignore_ascii_case("SELL") => "SELL",
            "Dividend" => "DIVIDEND",
            "Tax" => "TAX",
            "Interest" | "InterestCharged" if net > Decimal::ZERO => "INTEREST",
            "Interest" | "InterestCharged" => "FEE",
            "MoneyMovement" if sub == "EFT" && net > Decimal::ZERO => "DEPOSIT",
            "MoneyMovement" if sub == "EFT" => "WITHDRAWAL",
            "MoneyMovement" if net > Decimal::ZERO => "TRANSFER_IN",
            "MoneyMovement" => "TRANSFER_OUT",
            _ => {
                out.skipped
                    .push((*line, format!("unsupported activity type '{kind} {sub}'")));
                continue;
            }
        };
        let mut row = ParsedRow::cash(&key, *line, date, activity_type, net, description);
        let currency = cols.get(fields, "currency");
        if !currency.is_empty() {
            row.currency = currency.to_string();
        }
        if matches!(activity_type, "BUY" | "SELL" | "DIVIDEND") {
            if symbol.is_empty() {
                out.skipped
                    .push((*line, format!("{activity_type} without a symbol")));
                continue;
            }
            row.symbol = Some(symbol);
        }
        if matches!(activity_type, "BUY" | "SELL") {
            row.quantity = parse_decimal(cols.get(fields, "quantity")).map(|q| q.abs());
            row.unit_price = parse_decimal(cols.get(fields, "unit_price"));
            row.fee = parse_decimal(cols.get(fields, "commission"));
        }
        out.rows.push(row);
    }
    Ok(())
}

fn parse_wealthsimple_statement(
    file_name: &str,
    records: &Records,
    out: &mut ParsedFile,
) -> Result<(), ParseFailure> {
    let (cols, rows) = split_header(records)?;
    let account_code = Regex::new(r"([A-Z0-9]{8,}(?:CAD|USD))")
        .ok()
        .and_then(|re| re.captures(file_name).map(|c| c[1].to_string()))
        .unwrap_or_else(|| "statement".to_string());
    let key = format!("wealthsimple:{account_code}");
    for (line, fields) in rows {
        let date = required_date(*line, cols.get(fields, "date"), "%Y-%m-%d")?;
        let signed = required_amount(*line, cols.get(fields, "amount"))?;
        let code = cols.get(fields, "transaction");
        let description = cols.get(fields, "description");
        let activity_type: &'static str = match code {
            "INT" => "INTEREST",
            "TRFIN" => "TRANSFER_IN",
            "TRFOUT" => "TRANSFER_OUT",
            "CASHBACK" | "SPEND_REFUND" | "REFER" => "CREDIT",
            "CORRECTION" if signed > Decimal::ZERO => "CREDIT",
            "CORRECTION" => "WITHDRAWAL",
            "CONT" | "E_TRFIN" | "AFT_IN" | "EFT" | "P2P_RECEIVED" | "IFT" => "DEPOSIT",
            "SPEND" | "WD" | "OBP_OUT" | "OBP" | "E_TRFOUT" | "AFT_OUT" => "WITHDRAWAL",
            _ => {
                out.skipped
                    .push((*line, format!("unsupported transaction code '{code}'")));
                continue;
            }
        };
        let mut row = ParsedRow::cash(
            &key,
            *line,
            date,
            activity_type,
            signed,
            format!("{description} [{code}]"),
        );
        let currency = cols.get(fields, "currency");
        if !currency.is_empty() {
            row.currency = currency.to_string();
        }
        out.rows.push(row);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    fn options() -> ParseOptions {
        ParseOptions {
            self_names: vec!["Jane Q Doe".to_string()],
            card_payment_payees: vec!["AMEX BILL PYMT".to_string()],
        }
    }

    fn parse(name: &str, content: &str) -> ParsedFile {
        parse_file(name, content.as_bytes(), &options()).expect("fixture parses")
    }

    #[test]
    fn amex_rows_collapse_whitespace_and_classify_payments_and_credits() {
        let file = parse(
            "amex.csv",
            "\u{feff}Date,Date Processed,Description,Amount,Foreign Spend Amount,Commission,Exchange Rate,Additional Information,Merchant,Address,City / Province,Postal Code,Country,Reference\n\
             25 Aug 2026,26 Aug 2026,STREAMING SVC     0001,9.99,,,,,,,,,,'AT1'\n\
             18 Oct 2026,18 Oct 2026,PAYMENT RECEIVED - THANK YOU,-100.00,,,,,,,,,,'AT2'\n\
             21 Sep 2026,21 Sep 2026,Cash Back Credit Issued,-5.00,,,,,,,,,,'AT3'\n",
        );
        assert_eq!(file.format, IngestFormat::Amex);
        let types: Vec<_> = file.rows.iter().map(|r| r.activity_type).collect();
        assert_eq!(types, ["WITHDRAWAL", "TRANSFER_IN", "CREDIT"]);
        assert_eq!(file.rows[0].comment, "STREAMING SVC 0001");
        assert_eq!(file.rows[1].amount, dec!(100.00));
        assert_eq!(file.rows[0].source_record_id.as_deref(), Some("AT1"));
        assert_eq!(
            file.rows[0].date,
            NaiveDate::from_ymd_opt(2026, 8, 25).unwrap()
        );
    }

    #[test]
    fn neo_skips_pending_rows_and_marks_rewards_as_bonus_credits() {
        let file = parse(
            "neo.csv",
            "Transaction Date,Posted Date,Status,Description,Amount\n\
             2026-11-28,2026-11-28,Posted,Reward Cashed Out,2.00\n\
             2026-11-25,2026-11-26,Posted,CORNER BAKERY   Springfield  CAN,-12.50\n\
             2026-11-30,,Pending,COFFEE,-3.00\n",
        );
        assert_eq!(file.format, IngestFormat::Neo);
        assert_eq!(file.rows.len(), 2);
        assert_eq!(file.rows[0].activity_type, "CREDIT");
        assert_eq!(file.rows[0].subtype, Some("BONUS"));
        assert_eq!(file.rows[1].activity_type, "WITHDRAWAL");
        assert_eq!(file.rows[1].comment, "CORNER BAKERY Springfield CAN");
        assert_eq!(file.skipped.len(), 1);
    }

    #[test]
    fn cibc_without_header_splits_debits_and_credits() {
        let file = parse(
            "cibc.csv",
            "2026-11-12,Internet Banking FULFILL REQUEST 1234 Jane Q Doe,100.00,\n\
             2026-11-12,Automated Banking Machine ATM DEPOSIT,,200.00\n\
             2026-10-30,Branch Transaction SERVICE CHARGE DISCOUNT,,5.00\n\
             2026-10-30,Branch Transaction SERVICE CHARGE CAPPED MONTHLY FEE,5.00,\n",
        );
        assert_eq!(file.format, IngestFormat::Cibc);
        let types: Vec<_> = file
            .rows
            .iter()
            .map(|r| (r.activity_type, r.subtype))
            .collect();
        assert_eq!(
            types,
            [
                ("TRANSFER_OUT", None),
                ("DEPOSIT", None),
                ("CREDIT", Some("REBATE")),
                ("FEE", None)
            ]
        );
    }

    #[test]
    fn wealthsimple_cash_export_maps_types_and_keeps_rule_friendly_comments() {
        let file = parse(
            "chequing-activities.csv",
            "transaction_date,transaction_time,account_number,account_name,account_type,transaction_type,transaction_sub_type,status,payee,payee_email,amount,currency,notes,tags\n\
             2026-04-01,10:17:00,123,Chequing,Chequing,Deposit,Aft,Completed,CANADA,,50.00,CAD,,\n\
             2026-11-17,09:00:00,123,Chequing,Chequing,Withdrawal,Aft,Completed,AMEX BILL PYMT,,-100,CAD,,\n\
             2026-06-07,09:00:00,123,Chequing,Chequing,Withdrawal,E Transfer,Completed,Sam Roe,,-20,CAD,,\n\
             2026-06-08,09:00:00,123,Chequing,Chequing,Spend,Prepaid,Completed,Amazon.ca,,-15,CAD,,\n\
             2026-06-09,09:00:00,123,Chequing,Chequing,Spend,Prepaid,Completed,Amazon.ca,,15,CAD,,\n\
             2026-06-10,09:00:00,123,Chequing,Chequing,Deposit,E Transfer Funding,Rejected,,,50,CAD,,\n",
        );
        assert_eq!(file.format, IngestFormat::WealthsimpleCashExport);
        assert_eq!(file.rows[0].activity_type, "DEPOSIT");
        assert_eq!(
            file.rows[0].comment,
            "Direct deposit from CANADA [app export]"
        );
        assert_eq!(file.rows[0].account_key, "wealthsimple:123");
        assert_eq!(file.rows[1].activity_type, "TRANSFER_OUT");
        assert_eq!(
            file.rows[2].comment,
            "e-Transfer sent to Sam Roe [app export]"
        );
        assert_eq!(file.rows[2].activity_type, "WITHDRAWAL");
        assert_eq!(file.rows[3].activity_type, "WITHDRAWAL");
        assert_eq!(file.rows[4].activity_type, "CREDIT");
        assert_eq!(file.rows[4].subtype, Some("REFUND"));
        assert_eq!(file.skipped.len(), 1);
    }

    #[test]
    fn wealthsimple_activities_export_carries_trade_details() {
        let file = parse(
            "activities-export.csv",
            "effective_date,effective_time,settlement_date,account_id,account_name,account_type,activity_type,activity_sub_type,description,direction,symbol,name,currency,quantity,unit_price,commission,net_cash_amount\n\
             2026-01-02,10:00:00,,WK1CAD,TFSA,TFSA,Trade,BUY,Bought 2 VFV,,VFV,Vanguard,CAD,2,150.5,0,-301\n\
             2026-01-01,00:00:00,,WK1CAD,TFSA,TFSA,Interest,-,Interest received,,,,CAD,0.34,,,0.34\n\
             2026-01-03,00:00:00,,WK1CAD,TFSA,TFSA,MoneyMovement,EFT,Deposit,,,,CAD,100,,,100\n",
        );
        assert_eq!(file.format, IngestFormat::WealthsimpleActivitiesExport);
        let buy = &file.rows[0];
        assert_eq!(buy.activity_type, "BUY");
        assert_eq!(buy.symbol.as_deref(), Some("VFV"));
        assert_eq!(buy.quantity, Some(dec!(2)));
        assert_eq!(buy.amount, dec!(301));
        assert_eq!(file.rows[1].activity_type, "INTEREST");
        assert_eq!(file.rows[2].activity_type, "DEPOSIT");
    }

    #[test]
    fn wealthsimple_statement_takes_the_account_code_from_the_file_name() {
        let file = parse(
            "Chequing-monthly-statement-transactions-WK15ABC39CAD-2024-02-01.csv",
            "\"date\",\"transaction\",\"description\",\"amount\",\"balance\",\"currency\"\n\
             \"2024-02-01\",\"INT\",\"Interest earned\",\"0.94\",\"324.78\",\"CAD\"\n\
             \"2024-02-05\",\"SPEND\",\"Amazon\",\"-12.00\",\"312.78\",\"CAD\"\n",
        );
        assert_eq!(file.format, IngestFormat::WealthsimpleStatement);
        assert_eq!(file.rows[0].account_key, "wealthsimple:WK15ABC39CAD");
        assert_eq!(file.rows[1].comment, "Amazon [SPEND]");
        assert_eq!(file.rows[1].activity_type, "WITHDRAWAL");
    }

    #[test]
    fn unknown_layouts_are_refused() {
        let result = parse_file("x.csv", b"foo,bar\n1,2\n", &options());
        assert!(result.is_err());
    }
}
