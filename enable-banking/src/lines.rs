// SPDX-License-Identifier: GPL-3.0-or-later

//! An account's transactions as Enable Banking gives them, made Sioul's lines.
//!
//! **A line's id is its day, its amount and its rank among the lines of that
//! day and amount**, never the bank's `entry_reference`. Banks that number a
//! reference by its place in the answer give one payment another reference at
//! the next read: La Banque Postale does (`2026-11-30.1` one day, `.2` the
//! next, for one payment), and it rewrites labels in place too. So a whole day
//! must always be read at once ([`crate::read`] hands nothing of a read cut
//! short).
//!
//! **The id, once given, stays the line's** ([`Seen`]), for Sioul knows a line
//! by it alone: what was read is remembered from one refresh to the next, on
//! this device. A payment that left its day while one of its amount, never seen,
//! appears within a week is that payment, booked on another day: it
//! keeps its id, and counts once. Equal payments of one day are told apart by
//! their words first, so that one listed above another never takes its name.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sioul_extension::{Balance, MOST_MONEY_LINES, MoneyLine, decimal, ical};
use std::collections::{BTreeMap, BTreeSet};

/// How many days a booked payment may move and still be known.
const MOVES: i64 = 7;

/// What was read of an account before, on this device.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Seen {
    /// The first day all of whose lines are here; older ones are not all.
    #[serde(default)]
    f: String,
    /// The lines, `;` between them ([`Line::written`]): no quote, which weighs two bytes in a memo.
    #[serde(default)]
    t: String,
}

/// A booked line seen: its day now, its amount, its words' hash, and the day
/// and rank its id was made of when it was first read.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Line {
    day: String,
    amount: String,
    words: String,
    first: String,
    rank: usize,
}

impl Line {
    fn written(&self) -> String {
        let moved = if self.first == self.day { String::new() } else { format!("~{}", self.first) };
        format!("{}/{}/{}~{}{moved}", self.day, self.amount, self.rank, self.words)
    }

    fn read(text: &str) -> Option<Self> {
        let mut parts = text.split('~');
        let mut key = parts.next()?.split('/');
        let (day, amount, rank) = (key.next()?.to_string(), key.next()?.to_string(), key.next()?.parse().ok()?);
        let words = parts.next()?.to_string();
        let first = parts.next().map_or_else(|| day.clone(), str::to_string);
        (number(&day).is_some() && number(&first).is_some()).then_some(Self { day, amount, words, first, rank })
    }

    fn id(&self) -> (String, String, usize) {
        (self.first.clone(), self.amount.clone(), self.rank)
    }
}

impl Seen {
    fn lines(&self) -> Vec<Line> {
        self.t.split(';').filter_map(Line::read).collect()
    }

    fn of(f: String, lines: &[Line]) -> Self {
        Self { f, t: lines.iter().map(Line::written).collect::<Vec<_>>().join(";") }
    }
}

/// What was seen of every account, brought under `most` bytes: whole days go,
/// the oldest first. A line that moved goes last, since nothing else would
/// say that it is not another.
pub fn within(seen: &mut BTreeMap<String, Seen>, most: usize) {
    let weight = |seen: &BTreeMap<String, Seen>| seen.values().map(|s| s.t.len() + 64).sum::<usize>();
    let mut over = weight(seen).saturating_sub(most);
    if over == 0 {
        return;
    }
    let mut all: BTreeMap<String, Vec<Line>> = seen.iter().map(|(id, one)| (id.clone(), one.lines())).collect();
    for moved in [false, true] {
        let mut days: BTreeMap<String, usize> = BTreeMap::new();
        for line in all.values().flatten().filter(|l| (l.first != l.day) == moved) {
            *days.entry(line.day.clone()).or_default() += line.written().len() + 1;
        }
        let mut last = None;
        for (day, weighs) in days {
            if over == 0 {
                break;
            }
            over = over.saturating_sub(weighs);
            last = Some(day);
        }
        let Some(last) = last else { continue };
        let after = number(&last).map(|n| ical::rfc3339((n + 1) * 86_400)[..10].to_string()).unwrap_or_default();
        for (id, lines) in &mut all {
            let before = lines.len();
            lines.retain(|l| (l.first != l.day) != moved || l.day > last);
            // An account that lost nothing still knows all its days.
            if let Some(one) = seen.get_mut(id).filter(|_| lines.len() < before) {
                *one = Seen::of(one.f.clone().max(after.clone()), lines);
            }
        }
    }
}

/// A day as a number of days.
fn number(day: &str) -> Option<i64> {
    let n = |from: usize, to: usize| day.get(from..to)?.parse::<u32>().ok();
    (day.len() == 10 && sioul_extension::real_day(day)).then_some(())?;
    Some(ical::days(i64::from(n(0, 4)?), n(5, 7)?, n(8, 10)?))
}

/// An account read: its lines, and how many of its transactions did not read.
pub struct Read {
    pub lines: Vec<MoneyLine>,
    pub unread: usize,
    /// The account's currency, its transactions' when the bank gives it none.
    pub currency: String,
}

/// The lines of `all`, `today` the day of one that has none (a card hold),
/// each id beginning with `account`. `from` is the first day asked (none:
/// everything), `keep` the first day to remember; `seen` is what was read
/// before, and becomes what is read now. The newest whole days are kept when
/// there are more than Sioul takes.
pub fn lines_of(all: &[Value], account: &str, currency: &str, today: &str, from: Option<&str>, keep: &str, seen: &mut Seen) -> Read {
    let told = |one: &Value| one["transaction_amount"]["currency"].as_str().map(str::to_ascii_uppercase).filter(|c| c.len() == 3 && c != "XXX");
    // An account the bank names no currency for (a card): euros when it has any, else its first line's.
    let currency = if currency.is_empty() { all.iter().filter_map(told).find(|c| c == "EUR").or_else(|| all.iter().find_map(told)).unwrap_or_default() } else { currency.to_string() };
    let (mut lines, mut unread) = (Vec::new(), 0);
    for one in all {
        let pending = match one["status"].as_str() {
            Some("BOOK") => false,
            Some("PDNG" | "HOLD") => true,
            // Cancelled, rejected, only scheduled, only said: no money moved.
            Some("CNCL" | "RJCT" | "SCHD" | "INFO") => continue,
            _ => day(one, "booking_date").is_none(),
        };
        // An amount in another currency is not what moved on this account.
        let Some(amount) = amount_of(one).filter(|_| told(one).is_none_or(|c| c == currency)) else {
            unread += 1;
            continue;
        };
        let on = ["booking_date", "value_date", "transaction_date"].iter().find_map(|name| day(one, name));
        let Some(on) = on.or_else(|| pending.then(|| today.to_string())) else {
            unread += 1;
            continue;
        };
        let (label, refs) = words_of(one);
        let other = if amount.starts_with('-') { &one["creditor"]["name"] } else { &one["debtor"]["name"] };
        // Its id comes last, once all are read.
        let line = MoneyLine { id: "-".into(), day: on, amount, label, who: spaced(other.as_str().unwrap_or("")), refs, pending, category: one["merchant_category_code"].as_str().unwrap_or("").to_string() };
        match line.bounded() {
            Some(line) => lines.push(line),
            None => unread += 1,
        }
    }
    // The newest first, so that whole old days go when there are too many.
    lines.sort_by(|a, b| b.day.cmp(&a.day));
    let mut from = from.unwrap_or("").to_string();
    if let Some(first) = lines.get(MOST_MONEY_LINES).map(|line| line.day.clone()) {
        lines.retain(|line| line.day > first);
        from = lines.last().map_or(first, |line| line.day.clone());
    }
    let mut holds: BTreeMap<String, usize> = BTreeMap::new();
    for line in lines.iter_mut().filter(|l| l.pending) {
        let key = format!("{account}/hold/{}/{}", line.day, line.amount);
        let rank = holds.entry(key.clone()).or_default();
        *rank += 1;
        line.id = format!("{key}/{rank}");
    }
    name(&mut lines, account, &from, keep, seen);
    lines.sort_by(|a, b| b.day.cmp(&a.day).then_with(|| a.id.cmp(&b.id)));
    Read { lines, unread, currency }
}

/// Each booked line's id: the one it had, when it was seen before.
fn name(lines: &mut [MoneyLine], account: &str, from: &str, keep: &str, seen: &mut Seen) {
    let mut before: Vec<Option<Line>> = seen.lines().into_iter().map(Some).collect();
    let mut used: BTreeSet<(String, String, usize)> = before.iter().flatten().map(Line::id).collect();
    let mut now: Vec<Option<Line>> = vec![None; lines.len()];
    let words: Vec<String> = lines.iter().map(|l| hash(&format!("{} {}", l.who, l.label))).collect();
    let mut places: BTreeMap<(String, String), Vec<usize>> = BTreeMap::new();
    for (at, old) in before.iter().enumerate() {
        if let Some(old) = old {
            places.entry((old.day.clone(), old.amount.clone())).or_default().push(at);
        }
    }
    // The same day and amount: by the same words first, then in order, its words rewritten.
    for alike in [true, false] {
        for (at, line) in lines.iter().enumerate().filter(|(_, l)| !l.pending) {
            if now[at].is_some() {
                continue;
            }
            let Some(there) = places.get(&(line.day.clone(), line.amount.clone())) else { continue };
            let Some(old) = there.iter().copied().find(|o| before[*o].as_ref().is_some_and(|o| !alike || o.words == words[at])) else { continue };
            now[at] = before[old].take().map(|o| Line { words: words[at].clone(), ..o });
        }
    }
    // One that left its day, and one of its amount never seen, a week apart at most: the
    // same, moved. By the same words first, then the nearest.
    let mut gone: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (at, old) in before.iter().enumerate() {
        if let Some(old) = old.as_ref().filter(|o| o.day.as_str() >= from && o.day >= seen.f) {
            gone.entry(old.amount.clone()).or_default().push(at);
        }
    }
    let mut pairs: Vec<(bool, i64, usize, usize)> = Vec::new();
    for (at, line) in lines.iter().enumerate().filter(|(at, l)| !l.pending && now[*at].is_none() && l.day >= seen.f) {
        for old in gone.get(&line.amount).into_iter().flatten() {
            let Some(was) = &before[*old] else { continue };
            let Some(apart) = number(&line.day).zip(number(&was.day)).map(|(a, b)| (a - b).abs()).filter(|d| *d <= MOVES) else { continue };
            pairs.push((was.words != words[at], apart, *old, at));
        }
    }
    pairs.sort_unstable();
    for (_, _, old, at) in pairs {
        if now[at].is_none() && let Some(was) = before[old].take() {
            now[at] = Some(Line { day: lines[at].day.clone(), words: words[at].clone(), ..was });
        }
    }
    // The others are new: the first rank of their day and amount that no line ever had.
    for (at, line) in lines.iter_mut().enumerate().filter(|(_, l)| !l.pending) {
        let named = now[at].take().unwrap_or_else(|| {
            let mut new = Line { day: line.day.clone(), amount: line.amount.clone(), words: words[at].clone(), first: line.day.clone(), rank: 1 };
            while used.contains(&new.id()) {
                new.rank += 1;
            }
            used.insert(new.id());
            new
        });
        line.id = format!("{account}/{}/{}/{}", named.first, named.amount, named.rank);
        now[at] = Some(named);
    }
    // One gone and not found again stays known too: it may come back.
    let mut kept: Vec<Line> = now.into_iter().chain(before).flatten().filter(|l| l.day.as_str() >= keep || l.first != l.day).collect();
    kept.sort_by(|a, b| (&a.day, &a.amount, a.rank).cmp(&(&b.day, &b.amount, b.rank)));
    *seen = Seen::of(keep.max(from).to_string(), &kept);
}

/// A text's hash, in eight letters (FNV-1a, 32 bits): two payments told apart, never read back.
fn hash(text: &str) -> String {
    format!("{:08x}", text.bytes().fold(0x811c_9dc5_u32, |n, b| (n ^ u32::from(b)).wrapping_mul(0x0100_0193)))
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

    fn read(all: &[Value], seen: &mut Seen) -> Vec<MoneyLine> {
        lines_of(all, "a1", "EUR", "2026-12-16", Some("2026-09-18"), "2026-09-18", seen).lines
    }

    fn ids(all: &[Value], seen: &mut Seen) -> Vec<String> {
        read(all, seen).into_iter().map(|l| l.id).collect()
    }

    /// La Banque Postale's ways, on invented payments: references numbered by
    /// place in the answer, a label rewritten, a twin that comes later. The ids stay.
    #[test]
    fn a_line_keeps_its_id_when_the_bank_renumbers_and_relabels() {
        let before = [one("2026-11-30.1", "2026-11-30", "4.50", "DBIT", &["CB BAKERY"]), one("2026-11-30.2", "2026-11-30", "1500.00", "CRDT", &["VIREMENT POUR M. EXEMPLE"])];
        let after = [one("2026-11-30.1", "2026-11-30", "1500.0", "CRDT", &["VIREMENT"]), one("2026-11-30.2", "2026-11-30", "4.5", "DBIT", &["CB BAKERY"]), one("2026-11-30.3", "2026-11-30", "4.50", "DBIT", &["CB BAKERY"])];
        let mut seen = Seen::default();
        assert_eq!(ids(&before, &mut seen), ["a1/2026-11-30/-4.50/1", "a1/2026-11-30/1500.00/1"]);
        let third = ["a1/2026-11-30/-4.50/1", "a1/2026-11-30/-4.50/2", "a1/2026-11-30/1500.00/1"];
        assert_eq!(ids(&after, &mut seen), third, "the second bread is a line of its own, nothing else is new");
        assert_eq!(ids(&after, &mut Seen::default()), third, "the same for a device that saw nothing before");
    }

    /// A payment booked again on another day is the same, for good; one of its
    /// amount made later on the day it left is another.
    #[test]
    fn a_payment_that_moves_to_another_day_keeps_its_id() {
        let mut seen = Seen::default();
        let shop = |on: &str| one("", on, "23.98", "DBIT", &["CB SHOP"]);
        assert_eq!(ids(&[shop("2026-12-12")], &mut seen), ["a1/2026-12-12/-23.98/1"]);
        assert_eq!(ids(&[shop("2026-12-14")], &mut seen), ["a1/2026-12-12/-23.98/1"]);
        assert_eq!(ids(&[shop("2026-12-14")], &mut seen), ["a1/2026-12-12/-23.98/1"], "and again at the next read");
        assert_eq!(ids(&[shop("2026-12-15")], &mut seen), ["a1/2026-12-12/-23.98/1"], "moved twice");
        assert_eq!(ids(&[shop("2026-12-15"), shop("2026-12-12")], &mut seen), ["a1/2026-12-12/-23.98/1", "a1/2026-12-12/-23.98/2"]);
        // More than a week apart, or beside the first still there: another payment.
        let mut seen = Seen::default();
        ids(&[shop("2026-12-01")], &mut seen);
        assert_eq!(ids(&[shop("2026-12-09")], &mut seen), ["a1/2026-12-09/-23.98/1"]);
        assert_eq!(ids(&[shop("2026-12-09"), shop("2026-12-10")], &mut seen), ["a1/2026-12-10/-23.98/1", "a1/2026-12-09/-23.98/1"]);
        // One that left out a day, the bank's own hole, is known when it comes back.
        ids(&[shop("2026-12-10")], &mut seen);
        assert_eq!(ids(&[shop("2026-12-09"), shop("2026-12-10")], &mut seen), ["a1/2026-12-10/-23.98/1", "a1/2026-12-09/-23.98/1"]);
        // A line that leaves the days asked is no payment that moved.
        let mut seen = Seen::default();
        ids(&[shop("2026-09-19")], &mut seen);
        let later = lines_of(&[shop("2026-09-22")], "a1", "EUR", "2026-12-18", Some("2026-09-20"), "2026-09-20", &mut seen).lines;
        assert_eq!(later[0].id, "a1/2026-09-22/-23.98/1");
    }

    /// Read with nothing remembered, the days a renewal reads again, older than
    /// the memory, give the ids they gave; a payment that moved keeps its own.
    #[test]
    fn what_the_memory_let_go_keeps_its_ids() {
        let shop = |on: &str| one("", on, "23.98", "DBIT", &["CB SHOP"]);
        let mut seen = Seen::default();
        ids(&[shop("2026-10-01"), shop("2026-12-01")], &mut seen);
        assert_eq!(ids(&[shop("2026-10-03"), shop("2026-12-01")], &mut seen)[1], "a1/2026-10-01/-23.98/1");
        let whole = [shop("2026-12-01"), shop("2026-10-03"), shop("2026-03-02")];
        let all = lines_of(&whole, "a1", "EUR", "2027-04-01", None, "2027-01-02", &mut seen).lines;
        assert_eq!(all.iter().map(|l| l.id.as_str()).collect::<Vec<_>>(), ["a1/2026-12-01/-23.98/1", "a1/2026-10-01/-23.98/1", "a1/2026-03-02/-23.98/1"]);
        assert_eq!(seen.t.matches(';').count(), 0, "only the one that moved is still kept: {}", seen.t);
    }

    #[test]
    fn equal_payments_of_one_day_keep_their_own_words() {
        let (bakery, pharmacy) = (one("", "2026-12-15", "20.00", "DBIT", &["BAKERY"]), one("", "2026-12-15", "20.00", "DBIT", &["PHARMACY"]));
        let mut seen = Seen::default();
        read(std::slice::from_ref(&bakery), &mut seen);
        let lines = read(&[pharmacy, bakery], &mut seen);
        assert_eq!(lines.iter().map(|l| (l.id.as_str(), l.label.as_str())).collect::<Vec<_>>(), [("a1/2026-12-15/-20.00/1", "BAKERY"), ("a1/2026-12-15/-20.00/2", "PHARMACY")]);
    }

    #[test]
    fn what_is_remembered_stays_under_its_bound() {
        let all: Vec<Value> = (0..3000).map(|i| one("", &format!("2026-{:02}-{:02}", 10 + i % 2, 1 + i % 28), &format!("{}.01", i + 1), "DBIT", &[])).collect();
        let mut seen = BTreeMap::from([("a1".to_string(), Seen::default()), ("a2".to_string(), Seen::default())]);
        for one in seen.values_mut() {
            read(&all, one);
        }
        within(&mut seen, 50_000);
        let text = serde_json::to_string(&seen).unwrap();
        assert!(text.len() < 50_500 && seen["a1"].lines().len() > 500, "{}", text.len());
        assert!(seen["a1"].lines().iter().all(|l| l.day >= seen["a1"].f) && seen["a1"].f.as_str() > "2026-10-01");
        // A quiet account beside a busy one loses nothing, nor its payment that moves again.
        let shop = |on: &str| one("", on, "5.00", "DBIT", &["CB SHOP"]);
        let mut quiet = Seen::default();
        ids(&[shop("2026-11-07")], &mut quiet);
        ids(&[shop("2026-11-09")], &mut quiet);
        let mut busy = Seen::default();
        read(&all, &mut busy);
        let mut both = BTreeMap::from([("a1".to_string(), quiet), ("a2".to_string(), busy)]);
        within(&mut both, 20_000);
        assert!(both["a2"].f.as_str() > "2026-11-11");
        assert_eq!(ids(&[shop("2026-11-11")], both.get_mut("a1").unwrap()), ["a1/2026-11-07/-5.00/1"]);
        // Moved lines alone: they go too, rather than a reply Sioul would refuse whole.
        let moved: Vec<Line> = (0..3000).map(|i| Line { day: format!("2026-{:02}-{:02}", 10 + i % 2, 1 + i % 28), amount: format!("-{i}.01"), words: hash(""), first: "2026-09-30".into(), rank: 1 }).collect();
        let mut only = BTreeMap::from([("a1".to_string(), Seen::of(String::new(), &moved))]);
        within(&mut only, 50_000);
        assert!(only["a1"].t.len() <= 50_000 && only["a1"].lines().len() > 500);
        let before: BTreeSet<String> = ids(&all, &mut Seen::default()).into_iter().collect();
        assert_eq!(ids(&all, seen.get_mut("a1").unwrap()).into_iter().collect::<BTreeSet<_>>(), before);
    }

    #[test]
    fn another_currency_is_never_read_as_the_accounts() {
        let dollars = |mut v: Value| { v["transaction_amount"]["currency"] = json!("USD"); v };
        let (a, b) = (one("", "2026-12-15", "4.50", "DBIT", &[]), dollars(one("", "2026-12-15", "23.98", "DBIT", &[])));
        for account in ["EUR", ""] {
            let read = lines_of(&[b.clone(), a.clone()], "a1", account, "2026-12-16", None, "", &mut Seen::default());
            assert_eq!((read.lines.len(), read.unread, read.currency.as_str()), (1, 1, "EUR"));
        }
        let read = lines_of(&[b], "a1", "", "2026-12-16", None, "", &mut Seen::default());
        assert_eq!((read.lines.len(), read.unread, read.currency.as_str()), (1, 0, "USD"), "Sioul then says that it does not convert");
    }

    #[test]
    fn a_transfer_keeps_who_and_every_word_of_its_remittance() {
        let mut transfer = one("x", "2026-12-15", "120.00", "CRDT", &["VIREMENT  DE", "FACTURE F-2026-0042", &"z".repeat(250), "REF CLIENT 9"]);
        transfer["debtor"] = json!({ "name": "Client  Exemple" });
        transfer["creditor"] = json!({ "name": "The account's holder" });
        transfer["reference_number"] = json!("RF18539007547034");
        let Read { lines, unread, .. } = lines_of(&[transfer], "a1", "EUR", "2026-12-16", None, "", &mut Seen::default());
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
        let Read { lines, unread, .. } = lines_of(&all, "a1", "EUR", "2026-12-16", None, "", &mut Seen::default());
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
        let lines = lines_of(&all, "a1", "EUR", "2026-12-16", None, "", &mut Seen::default()).lines;
        assert!(lines.len() == MOST_MONEY_LINES && lines.iter().all(|l| l.day == "2026-12-15"));
    }

    #[test]
    fn the_booked_balance_comes_first() {
        let b = |kind: &str, amount: &str| json!({ "name": "B", "balance_type": kind, "balance_amount": { "currency": "EUR", "amount": amount }, "reference_date": "2026-12-15" });
        assert_eq!(balance_of(&json!({ "balances": [b("XPCD", "700"), b("CLBD", "812.4")] }), "2026-12-16"), Some(Balance { day: "2026-12-15".into(), amount: "812.40".into() }));
        assert_eq!(balance_of(&json!({ "balances": [b("INFO", "1")] }), "2026-12-16"), None);
    }
}
