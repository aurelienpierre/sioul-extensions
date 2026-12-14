// SPDX-License-Identifier: GPL-3.0-or-later

//! What the extension keeps between its runs on one device: Sioul's memo
//! (Sioul's `docs/extensions.md`), never shared, never sent, handed back at
//! the next `refresh`; `null` at any time (a first run, another device,
//! after Remove). It is not a secret: the token stays in the extension's
//! secret.
//!
//! GitHub's search answers carry no validator (no `ETag`), so each refresh
//! reads its searches whole, and the memo keeps none of their words: no
//! title, no label, no name, no address. It holds, in short keys:
//!
//! - `v`, its form (a memo of another form is read as none: a first run);
//! - `a`, the account's number: a memo another account left (Sioul keeps
//!   the memo across a new sign-in) is read as none;
//! - `f`, when every search asked last answered in full (the day the
//!   closures are searched from), `w`, the time before which GitHub asked
//!   not to be called again, and `d`, 1 once a first run's search of what
//!   closed in ninety days was read;
//! - while that search is read over several runs (three pages a search a
//!   run), `s`, when it began (its ninety days are counted from then), and
//!   `k`, where each of its three searches reads on: 0 from the newest, -1
//!   read to its end, else from that instant back (the oldest change read);
//! - `l`, each set's items handed open last time, by GitHub's number, so
//!   that one no longer listed is asked for (closed, it is handed closed);
//! - `i`, one entry for each of those: `[number, "owner/repo", issue number,
//!   pull request 1 or 0, until when its people were read or 0]`;
//! - `p`, the day each person's profile was last read, grouped by day
//!   (`{"20414": [account numbers]}`), 2,000 people at most.
//!
//! **Weighed as the next call carries it** ([`sioul_extension::memo_weight`]:
//! a JSON string, escaped) and kept to [`BUDGET`], well under Sioul's bound,
//! so that the call handing it back always fits, even in a Sioul that took
//! only 65,536 bytes a call. Past it, the oldest entry goes first, a
//! profile's day or a thread's people time, whichever is older (that profile
//! is read again when its person writes again; that thread's comments of
//! the last twelve months read again); then, past all those, the last items
//! of the largest set (an item closed meanwhile is then let go by Sioul as
//! gone rather than handed done).

use serde::{Deserialize, Serialize};
use sioul_extension::memo_weight;
use std::collections::{BTreeMap, BTreeSet};

/// The memo's form.
pub const FORM: u32 = 2;
/// A search of a first run's read of what closed, read to its end (`Memo::k`).
pub const SWEPT: i64 = -1;
/// The searches of that read.
pub const SWEEPS: usize = 3;
/// What the memo may weigh, escaped: three quarters of Sioul's bound (65,536).
pub const BUDGET: usize = 48 * 1024;
/// The most people whose profile's day is kept.
pub const MOST_PEOPLE_KEPT: usize = 2_000;

/// Where a listed item is, and until when its people were read (0: never).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Where {
    /// `owner/repo`.
    pub r: String,
    pub n: u64,
    pub p: bool,
    pub c: i64,
}

/// The memo, as the run uses it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Memo {
    pub a: u64,
    pub f: i64,
    pub w: i64,
    /// A first run's search of what closed was read.
    pub d: bool,
    /// While it is not: when it began, and where each of its searches reads
    /// on ([`SWEPT`] read to its end, 0 from the newest, else from that
    /// instant back).
    pub s: i64,
    pub k: Vec<i64>,
    /// Each set's ids handed open last time.
    pub l: BTreeMap<String, Vec<String>>,
    /// Where each of them is.
    pub i: BTreeMap<String, Where>,
    /// Each person's (account number) profile day.
    pub p: BTreeMap<String, i64>,
}

fn zero(n: &i64) -> bool {
    *n == 0
}

fn none(n: &u8) -> bool {
    *n == 0
}

/// The memo as it is written: numbers where numbers do.
#[derive(Default, Serialize, Deserialize)]
struct Wire {
    #[serde(default)]
    v: u32,
    #[serde(default)]
    a: u64,
    #[serde(default, skip_serializing_if = "zero")]
    f: i64,
    #[serde(default, skip_serializing_if = "zero")]
    w: i64,
    #[serde(default, skip_serializing_if = "none")]
    d: u8,
    #[serde(default, skip_serializing_if = "zero")]
    s: i64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    k: Vec<i64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    l: BTreeMap<String, Vec<u64>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    i: Vec<(u64, String, u64, u8, i64)>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    p: BTreeMap<String, Vec<u64>>,
}

/// What can be shed, oldest first.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Aged {
    Person(String),
    Thread(String),
}

impl Memo {
    /// A memo with nothing kept, for `account`.
    pub fn fresh(account: u64) -> Self {
        Self { a: account, ..Self::default() }
    }

    /// The memo Sioul handed, for `account`: none, one that does not read,
    /// one of another form or another account's, read as a fresh one.
    pub fn read(text: Option<&str>, account: u64) -> Self {
        let Some(wire) = text.and_then(|text| serde_json::from_str::<Wire>(text).ok()).filter(|wire| wire.v == FORM && wire.a == account) else {
            return Self::fresh(account);
        };
        let l = wire.l.into_iter().map(|(set, ids)| (set, ids.iter().map(u64::to_string).collect())).collect();
        let i = wire.i.into_iter().map(|(id, r, n, p, c)| (id.to_string(), Where { r, n, p: p == 1, c })).collect();
        let mut p = BTreeMap::new();
        for (day, people) in wire.p {
            if let Ok(day) = day.parse::<i64>() {
                for person in people {
                    p.insert(person.to_string(), day);
                }
            }
        }
        let d = wire.d == 1;
        // Where the read of what closed goes on, read as any answer is: three places at most, each 0, -1 or an instant.
        let (s, k) = if d || wire.s <= 0 {
            (0, Vec::new())
        } else {
            let mut k: Vec<i64> = wire.k.into_iter().take(SWEEPS).map(|at| if at < SWEPT { 0 } else { at }).collect();
            k.resize(SWEEPS, 0);
            (wire.s, k)
        };
        Self { a: wire.a, f: wire.f, w: wire.w, d, s, k, l, i, p }
    }

    fn wire(&self) -> Wire {
        let number = |id: &String| id.parse::<u64>().ok();
        let l = self.l.iter().map(|(set, ids)| (set.clone(), ids.iter().filter_map(number).collect())).collect();
        let i = self.i.iter().filter_map(|(id, at)| Some((number(id)?, at.r.clone(), at.n, u8::from(at.p), at.c))).collect();
        let mut p: BTreeMap<String, Vec<u64>> = BTreeMap::new();
        for (person, day) in &self.p {
            if let Some(person) = number(person) {
                p.entry(day.to_string()).or_default().push(person);
            }
        }
        Wire { v: FORM, a: self.a, f: self.f, w: self.w, d: u8::from(self.d), s: self.s, k: self.k.clone(), l, i, p }
    }

    /// Only the items a set names; the profiles read most recently, within their bound.
    fn pruned(&mut self) {
        let named: BTreeSet<&String> = self.l.values().flatten().collect();
        let kept = std::mem::take(&mut self.i);
        self.i = kept.into_iter().filter(|(id, _)| named.contains(id)).collect();
        if self.p.len() > MOST_PEOPLE_KEPT {
            let mut by_day: Vec<(i64, String)> = self.p.iter().map(|(id, day)| (*day, id.clone())).collect();
            by_day.sort();
            for (_, id) in by_day.into_iter().take(self.p.len() - MOST_PEOPLE_KEPT) {
                self.p.remove(&id);
            }
        }
    }

    /// The memo as text, weighing [`BUDGET`] at most, having shed the oldest first.
    pub fn text(mut self) -> String {
        self.pruned();
        loop {
            let text = serde_json::to_string(&self.wire()).unwrap_or_default();
            let weight = memo_weight(&text);
            if weight <= BUDGET {
                return text;
            }
            // A little more than the excess, each entry's weight counted as it is written.
            let mut excess = (weight - BUDGET + 64) as i64;
            let mut aged: Vec<(i64, Aged)> = self.p.iter().map(|(id, day)| (day * 86_400, Aged::Person(id.clone()))).collect();
            aged.extend(self.i.iter().filter(|(_, at)| at.c != 0).map(|(id, at)| (at.c, Aged::Thread(id.clone()))));
            if !aged.is_empty() {
                aged.sort();
                for (_, entry) in aged {
                    if excess <= 0 {
                        break;
                    }
                    match entry {
                        Aged::Person(id) => {
                            excess -= id.len() as i64 + 1;
                            self.p.remove(&id);
                        }
                        Aged::Thread(id) => {
                            if let Some(at) = self.i.get_mut(&id) {
                                excess -= at.c.to_string().len() as i64 - 1;
                                at.c = 0;
                            }
                        }
                    }
                }
                continue;
            }
            let Some(largest) = self.l.iter().max_by_key(|(_, ids)| ids.len()).map(|(set, _)| set.clone()) else {
                return serde_json::to_string(&Wire { v: FORM, a: self.a, f: self.f, w: self.w, d: u8::from(self.d), s: self.s, k: self.k.clone(), ..Wire::default() }).unwrap_or_default();
            };
            while excess > 0 {
                let Some(id) = self.l.get_mut(&largest).and_then(Vec::pop) else { break };
                excess -= id.len() as i64 + 1;
                if !self.l.values().flatten().any(|other| *other == id)
                    && let Some(at) = self.i.remove(&id)
                {
                    excess -= (id.len() + at.r.len() + at.n.to_string().len() + 12) as i64;
                }
            }
            self.l.retain(|_, ids| !ids.is_empty());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(n: u64, c: i64) -> Where {
        Where { r: "octo--org/project".into(), n, p: n % 2 == 0, c }
    }

    #[test]
    fn a_memo_is_read_only_for_its_account_and_form() {
        let mut memo = Memo::fresh(7);
        memo.f = 100;
        memo.i.insert("1".into(), at(1, 1_795_341_600));
        memo.l.insert("assigned".into(), vec!["1".into()]);
        memo.p.insert("9990002".into(), 20_779);
        memo.p.insert("9990003".into(), 20_779);
        let text = memo.clone().text();
        assert_eq!(text, r#"{"v":2,"a":7,"f":100,"l":{"assigned":[1]},"i":[[1,"octo--org/project",1,0,1795341600]],"p":{"20779":[9990002,9990003]}}"#, "numbers where numbers do; no title, no name, no word");
        assert_eq!(Memo::read(Some(&text), 7), memo);
        assert_eq!(Memo::read(Some(&text), 8), Memo::fresh(8), "another account's memo is none");
        assert_eq!(Memo::read(Some(&text.replace("\"v\":2", "\"v\":1")), 7), Memo::fresh(7), "another form is none: a first run");
        assert_eq!(Memo::read(Some("not json"), 7), Memo::fresh(7));
        assert_eq!(Memo::read(None, 7), Memo::fresh(7));
    }

    #[test]
    fn a_memo_weighs_what_the_call_carries_and_sheds_the_oldest_first() {
        // Far more than fits: 2,000 people known and 900 items whose people were read.
        let mut memo = Memo::fresh(7);
        for n in 0..2_000i64 {
            memo.p.insert(format!("{}", 9_992_000 + n), 20_000 + n);
        }
        let ids: Vec<String> = (1..=900u64).map(|n| (7_000_000 + n).to_string()).collect();
        for (n, id) in ids.iter().enumerate() {
            memo.i.insert(id.clone(), at(n as u64 + 1, 20_500 * 86_400 + n as i64));
        }
        memo.l.insert("mentioned".into(), ids[..700].to_vec());
        memo.l.insert("assigned".into(), ids[700..].to_vec());
        memo.i.insert("orphan".into(), at(9_999, 1));
        let text = memo.clone().text();
        assert!(memo_weight(&text) <= BUDGET, "{} escaped", memo_weight(&text));
        // The call that hands it back stays under even 65,536 bytes.
        let call = serde_json::json!({ "interface": 1, "call": "refresh", "lang": "fr", "memo": text, "brought": ["assigned", "reviews", "authored", "mentioned", "people"] }).to_string();
        assert!(call.len() <= 65_536, "{}", call.len());
        let shed = Memo::read(Some(&text), 7);
        assert!(!shed.i.contains_key("orphan"), "an item no set names is not kept");
        assert_eq!((shed.l["mentioned"].len(), shed.l["assigned"].len()), (700, 200), "every listed item kept while the times can go");
        // The oldest went first: every profile day kept is younger than every one shed.
        let shed_days: Vec<i64> = memo.p.iter().filter(|(id, _)| !shed.p.contains_key(*id)).map(|(_, day)| *day).collect();
        let kept_days: Vec<i64> = shed.p.values().copied().collect();
        assert!(!shed_days.is_empty(), "some had to go");
        if let (Some(newest_shed), Some(oldest_kept)) = (shed_days.iter().max(), kept_days.iter().min()) {
            assert!(newest_shed <= oldest_kept, "the oldest profile days went first");
        }
        // Within the budget, nothing goes but the people past their bound.
        let mut mixed = Memo::fresh(7);
        mixed.l.insert("assigned".into(), vec!["1".into()]);
        mixed.i.insert("1".into(), at(1, 10));
        for n in 0..6_000i64 {
            mixed.p.insert(format!("{}", 9_992_000 + n), 20_000);
        }
        let read = Memo::read(Some(&mixed.text()), 7);
        assert_eq!(read.i["1"].c, 10);
        assert_eq!(read.p.len(), MOST_PEOPLE_KEPT, "the people within their bound");
        // Even a memo of nothing but a set too large still fits.
        let mut huge = Memo::fresh(7);
        huge.l.insert("mentioned".into(), (0..20_000u64).map(|n| (90_000_000_000 + n).to_string()).collect());
        for id in huge.l["mentioned"].clone() {
            huge.i.insert(id, at(1, 0));
        }
        let text = huge.text();
        assert!(memo_weight(&text) <= BUDGET);
        let read = Memo::read(Some(&text), 7);
        assert!(read.l["mentioned"].len() < 20_000 && read.l["mentioned"].iter().all(|id| read.i.contains_key(id)), "the last of the largest set went, each with its entry");
    }

    #[test]
    fn a_thread_s_old_time_goes_before_a_younger_profile_day() {
        // Just past the budget: one thread's people time of long ago, and many recent profile days.
        let mut memo = Memo::fresh(7);
        let ids: Vec<String> = (1..=1_400u64).map(|n| (7_000_000 + n).to_string()).collect();
        memo.l.insert("assigned".into(), ids.clone());
        for (n, id) in ids.iter().enumerate() {
            memo.i.insert(id.clone(), at(n as u64 + 1, if n == 0 { 86_400 } else { 1_795_341_600 }));
        }
        for n in 0..2_000i64 {
            memo.p.insert(format!("{}", 9_992_000 + n), 20_779);
        }
        let read = Memo::read(Some(&memo.text()), 7);
        assert_eq!(read.i[&ids[0]].c, 0, "the oldest entry went first");
        // The profiles' days (of an older day than the other threads' times) go before any of those times.
        if read.i.values().filter(|at| at.c == 0).count() > 1 {
            assert!(read.p.is_empty(), "a younger thread time went while an older profile day stayed");
        }
        assert!(read.p.len() < 2_000, "some profile days had to go");
    }
}
