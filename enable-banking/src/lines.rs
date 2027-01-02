// SPDX-License-Identifier: GPL-3.0-or-later

//! An account's transactions as Enable Banking gives them, made Sioul's lines.
//!
//! **A line's id is its day, its amount and its rank among the lines of that
//! day and amount**, never the bank's `entry_reference`. Banks that number a
//! reference by its place in the answer give one payment another reference at
//! the next read: La Banque Postale does (`2026-11-30.1` one day, `.2` the
//! next, for one payment), and it rewrites labels in place too. The day and
//! the amount of a booked line stay. So a whole day must always be read at
//! once ([`crate::read`] hands nothing of a read cut short), and two equal
//! payments of one day are two lines, in whatever order the bank gives them.

use serde_json::Value;
use sioul_extension::{Balance, MOST_MONEY_LINES, MoneyLine, decimal};
use std::collections::BTreeMap;

/// The lines of `all`, `today` the day of one that has none (a card hold),
/// each id beginning with `account`; and how many did not read. The newest
/// whole days are kept when there are more than Sioul takes.
pub fn lines_of(all: &[Value], account: &str, today: &str) -> (Vec<MoneyLine>, usize) {
    let mut ranks: BTreeMap<String, usize> = BTreeMap::new();
    let (mut lines, mut unread) = (Vec::new(), 0);
    for one in all {
        let pending = match one["status"].as_str() {
            Some("BOOK") => false,
            Some("PDNG" | "HOLD") => true,
            // Cancelled, rejected, only scheduled, only said: no money moved.
            Some("CNCL" | "RJCT" | "SCHD" | "INFO") => continue,
            _ => day(one, "booking_date").is_none(),
        };
        let Some(amount) = amount_of(one) else {
            unread += 1;
            continue;
        };
        let on = ["booking_date", "value_date", "transaction_date"].iter().find_map(|name| day(one, name));
        let Some(on) = on.or_else(|| pending.then(|| today.to_string())) else {
            unread += 1;
            continue;
        };
        let key = format!("{account}/{}{on}/{amount}", if pending { "hold/" } else { "" });
        let rank = ranks.entry(key.clone()).or_default();
        *rank += 1;
        let (label, refs) = words_of(one);
        let other = if amount.starts_with('-') { &one["creditor"]["name"] } else { &one["debtor"]["name"] };
        let line = MoneyLine { id: format!("{key}/{rank}"), day: on, amount, label, who: spaced(other.as_str().unwrap_or("")), refs, pending, category: one["merchant_category_code"].as_str().unwrap_or("").to_string() };
        match line.bounded() {
            Some(line) => lines.push(line),
            None => unread += 1,
        }
    }
    // The newest first, so that whole old days go when there are too many.
    lines.sort_by(|a, b| b.day.cmp(&a.day).then_with(|| a.id.cmp(&b.id)));
    if let Some(first) = lines.get(MOST_MONEY_LINES).map(|line| line.day.clone()) {
        lines.retain(|line| line.day > first);
    }
    (lines, unread)
}

/// A text on one line, its runs of spaces made one.
fn spaced(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A day of a transaction, as `2026-12-14`.
fn day(one: &Value, name: &str) -> Option<String> {
    let text = one[name].as_str()?.get(..10)?;
    (text.as_bytes()[4] == b'-' && text.as_bytes()[7] == b'-' && sioul_extension::real_day(text)).then(|| text.to_string())
}

/// What moved, signed by the direction the bank says: `-23.98`.
fn amount_of(one: &Value) -> Option<String> {
    let amount = plain(one["transaction_amount"]["amount"].as_str()?)?;
    match one["credit_debit_indicator"].as_str() {
        Some("DBIT") => Some(format!("-{}", amount.trim_start_matches('-'))),
        Some("CRDT") => Some(amount.trim_start_matches('-').to_string()),
        // No direction said: an amount without a sign says nothing of it.
        _ => amount.starts_with('-').then_some(amount),
    }
}

/// A decimal written one way only, since ids are made of it: two digits after
/// the point at least, no zero in excess (`5`, `5.0` and `5.000` are `5.00`).
fn plain(text: &str) -> Option<String> {
    let text = text.trim();
    let text = text.strip_prefix('+').unwrap_or(text);
    if !decimal(text) {
        return None;
    }
    let (sign, digits) = text.strip_prefix('-').map_or(("", text), |rest| ("-", rest));
    let (whole, part) = digits.split_once('.').unwrap_or((digits, ""));
    let whole = whole.trim_start_matches('0');
    let whole = if whole.is_empty() { "0" } else { whole };
    let part = part.trim_end_matches('0');
    Some(format!("{sign}{whole}.{part:0<2}"))
}

/// The label, and the references it does not hold: the remittance's lines one
/// after the other, as many as a label holds whole; the others, and the
/// transfer's own reference, beside it, for the matching of an invoice's number.
fn words_of(one: &Value) -> (String, Vec<String>) {
    let parts: Vec<String> = match &one["remittance_information"] {
        Value::Array(all) => all.iter().filter_map(Value::as_str).map(spaced).filter(|t| !t.is_empty()).collect(),
        Value::String(text) => vec![spaced(text)].into_iter().filter(|t| !t.is_empty()).collect(),
        _ => Vec::new(),
    };
    let (mut label, mut refs) = (String::new(), Vec::new());
    for part in parts {
        if label.is_empty() {
            label = part;
        } else if label.contains(&part) {
            // Said already.
        } else if refs.is_empty() && label.chars().count() + part.chars().count() < sioul_extension::MOST_TEXT {
            label = format!("{label} {part}");
        } else {
            refs.push(part);
        }
    }
    if label.is_empty() {
        label = ["note"].iter().find_map(|n| one[*n].as_str()).or_else(|| one["bank_transaction_code"]["description"].as_str()).map(spaced).unwrap_or_default();
    }
    if let Some(reference) = one["reference_number"].as_str().map(spaced).filter(|r| !r.is_empty() && !label.contains(r.as_str())) {
        refs.insert(0, reference);
    }
    (label, refs)
}

/// The balance to show: the booked one first, since a card's holds are kept apart.
pub fn balance_of(answer: &Value, today: &str) -> Option<Balance> {
    let all = answer["balances"].as_array()?;
    ["CLBD", "ITBD", "XPCD", "CLAV", "ITAV", "OTHR"].iter().find_map(|kind| {
        let one = all.iter().find(|b| b["balance_type"] == *kind)?;
        let on = day(one, "reference_date").or_else(|| day(one, "last_change_date_time")).unwrap_or_else(|| today.to_string());
        Some(Balance { day: on, amount: plain(one["balance_amount"]["amount"].as_str()?)? })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn one(reference: &str, on: &str, amount: &str, way: &str, words: &[&str]) -> Value {
        json!({ "entry_reference": reference, "status": "BOOK", "booking_date": on, "transaction_amount": { "currency": "EUR", "amount": amount }, "credit_debit_indicator": way, "remittance_information": words })
    }

    /// La Banque Postale's ways, on invented payments: references numbered by
    /// place in the answer, a label rewritten, a twin that comes later. The ids stay.
    #[test]
    fn a_line_keeps_its_id_when_the_bank_renumbers_and_relabels() {
        let before = [one("2026-11-30.1", "2026-11-30", "4.50", "DBIT", &["CB BAKERY"]), one("2026-11-30.2", "2026-11-30", "1500.00", "CRDT", &["VIREMENT POUR M. EXEMPLE"])];
        let after = [one("2026-11-30.1", "2026-11-30", "1500.0", "CRDT", &["VIREMENT"]), one("2026-11-30.2", "2026-11-30", "4.5", "DBIT", &["CB BAKERY"]), one("2026-11-30.3", "2026-11-30", "4.50", "DBIT", &["CB BAKERY"])];
        let ids = |all: &[Value]| lines_of(all, "a1", "2026-12-01").0.into_iter().map(|l| l.id).collect::<Vec<_>>();
        assert_eq!(ids(&before), ["a1/2026-11-30/-4.50/1", "a1/2026-11-30/1500.00/1"]);
        assert_eq!(ids(&after), ["a1/2026-11-30/-4.50/1", "a1/2026-11-30/-4.50/2", "a1/2026-11-30/1500.00/1"], "the second bread is a line of its own, nothing else is new");
    }

    #[test]
    fn a_transfer_keeps_who_and_every_word_of_its_remittance() {
        let mut transfer = one("x", "2026-12-15", "120.00", "CRDT", &["VIREMENT  DE", "FACTURE F-2026-0042", &"z".repeat(250), "REF CLIENT 9"]);
        transfer["debtor"] = json!({ "name": "Client  Exemple" });
        transfer["creditor"] = json!({ "name": "The account's holder" });
        transfer["reference_number"] = json!("RF18539007547034");
        let (lines, unread) = lines_of(&[transfer], "a1", "2026-12-16");
        assert_eq!(unread, 0);
        assert_eq!((lines[0].who.as_str(), lines[0].label.as_str()), ("Client Exemple", "VIREMENT DE FACTURE F-2026-0042"));
        assert_eq!(lines[0].refs, ["RF18539007547034".to_string(), "z".repeat(250), "REF CLIENT 9".to_string()], "what the label could not hold");
    }

    #[test]
    fn holds_are_apart_and_what_moved_nothing_is_left_out() {
        let with = |status: &str, mut value: Value| {
            value["status"] = json!(status);
            value
        };
        let mut hold = with("PDNG", one("", "2026-12-15", "45.00", "DBIT", &["CB STATION"]));
        hold["booking_date"] = Value::Null;
        hold["merchant_category_code"] = json!("5542");
        let all = [hold, with("CNCL", one("", "2026-12-15", "1.00", "DBIT", &[])), with("BOOK", one("", "2026-12-15", "abc", "DBIT", &[])), with("BOOK", one("", "2026-12-15", "3.00", "", &[]))];
        let (lines, unread) = lines_of(&all, "a1", "2026-12-16");
        assert_eq!((lines.len(), unread), (1, 2), "no amount, no direction: not read, never guessed");
        assert!(lines[0].pending && lines[0].day == "2026-12-16" && lines[0].category == "5542" && lines[0].id.contains("/hold/"));
    }

    #[test]
    fn amounts_have_one_writing() {
        for (given, kept) in [("5", "5.00"), ("5.0", "5.00"), ("+05.000", "5.00"), ("-0.5", "-0.50"), ("1.2345", "1.2345"), ("0", "0.00")] {
            assert_eq!(plain(given).as_deref(), Some(kept), "{given}");
        }
        assert_eq!(plain("1,5"), None);
    }

    #[test]
    fn too_many_lines_leave_out_whole_old_days() {
        let mut all: Vec<Value> = (0..MOST_MONEY_LINES).map(|i| one("", "2026-12-15", &format!("{}.01", i + 1), "DBIT", &[])).collect();
        all.extend((0..5).map(|i| one("", "2026-12-14", &format!("{}.02", i + 1), "DBIT", &[])));
        let (lines, _) = lines_of(&all, "a1", "2026-12-16");
        assert!(lines.len() == MOST_MONEY_LINES && lines.iter().all(|l| l.day == "2026-12-15"));
    }

    #[test]
    fn the_booked_balance_comes_first() {
        let b = |kind: &str, amount: &str| json!({ "name": "B", "balance_type": kind, "balance_amount": { "currency": "EUR", "amount": amount }, "reference_date": "2026-12-15" });
        assert_eq!(balance_of(&json!({ "balances": [b("XPCD", "700"), b("CLBD", "812.4")] }), "2026-12-16"), Some(Balance { day: "2026-12-15".into(), amount: "812.40".into() }));
        assert_eq!(balance_of(&json!({ "balances": [b("INFO", "1")] }), "2026-12-16"), None);
    }
}
