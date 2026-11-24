// SPDX-License-Identifier: GPL-3.0-or-later

//! What the extension keeps between its runs on one device: Sioul's memo
//! (Sioul's `docs/extensions.md`), a text of 65,536 bytes at most, never shared, never
//! sent, handed back at the next `refresh`; `null` at any time (a first run,
//! another device, after Remove). It is not a secret: the token stays in the
//! extension's secret.
//!
//! It holds, in short keys so that it fits:
//!
//! - `v`, its form (a memo of another form is read as none);
//! - `a`, the account's number: a memo another account left (Sioul keeps
//!   the memo across a new sign-in) is read as none;
//! - `f`, when every search last answered in full (the day the closures are
//!   searched from), and `w`, the time before which GitHub asked not to be
//!   called again;
//! - `s`, each search's validator (`ETag`) with the ids it answered, so that
//!   a `304 Not Modified` hands the same items again;
//! - `l`, each set's ids handed open last time, so that one no longer listed
//!   is asked for (closed, it is handed closed; gone, it is left out);
//! - `i`, what a task needs of each of those items (its repository, number,
//!   kind, title, last change, labels and people assigned), and its author's
//!   account (number and login) with when it was opened;
//! - `c`, when each item's people were last read (its comments are then
//!   asked only `since` that time), and `p`, the day each person's profile
//!   was last read (once a month at most), 2,000 people at most.
//!
//! When it would pass its bound, it sheds what costs least to lose, in this
//! order: the validators of the largest searches (those are read in full at
//! the next run), the days of the profiles read longest ago (read again,
//! once, when their person writes again), the items' words (each is then
//! read again before it is handed), the times the items' people were read
//! (their comments of the last twelve months read again), then the largest
//! sets' ids (an item closed meanwhile is then let go by Sioul as gone
//! rather than handed done). Never a word of a comment, never a person's
//! name, address or company.

use crate::items::Item;
use serde::{Deserialize, Serialize};
use sioul_extension::{MOST_MEMO, TaskState};
use std::collections::{BTreeMap, BTreeSet};

/// The memo's form.
pub const FORM: u32 = 1;

fn zero(n: &i64) -> bool {
    *n == 0
}

fn no(flag: &bool) -> bool {
    !*flag
}

/// A search's validator and the ids it answered.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cached {
    /// The `ETag` of its first page.
    pub e: String,
    /// The ids of its items, in its order.
    pub k: Vec<String>,
}

/// An open item, as kept.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Kept {
    /// `owner/repo`.
    pub r: String,
    pub n: u64,
    #[serde(default, skip_serializing_if = "no")]
    pub p: bool,
    /// Its title: empty when only where it is was kept.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub t: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub u: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub g: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub s: Vec<String>,
    /// Its author's login and number (none: 0), and when it was opened.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub a: String,
    #[serde(default, skip_serializing_if = "zero_u")]
    pub b: u64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub d: String,
}

fn zero_u(n: &u64) -> bool {
    *n == 0
}

impl Kept {
    pub fn of(item: &Item) -> Self {
        let (a, b) = item.author.as_ref().map(|someone| (someone.login.clone(), someone.id)).unwrap_or_default();
        Self { r: item.repo.clone(), n: item.number, p: item.pull, t: item.title.clone(), u: item.updated.clone(), g: item.labels.clone(), s: item.assigned.clone(), a, b, d: item.created.clone() }
    }

    /// Whether it holds what a task needs (not only where it is).
    pub fn full(&self) -> bool {
        !self.t.is_empty() && !self.u.is_empty()
    }

    /// The open item it was; none when only where it is was kept, or that does not read.
    pub fn item(&self, id: &str) -> Option<Item> {
        let repo = crate::items::repo_of(&format!("https://api.github.com/repos/{}", self.r))?;
        let author = (self.b > 0 && crate::items::login_reads(&self.a)).then(|| crate::items::Someone { id: self.b, login: self.a.clone() });
        (self.full() && self.n > 0).then(|| Item { id: id.to_string(), repo, number: self.n, pull: self.p, title: self.t.clone(), state: TaskState::Open, closed: None, updated: self.u.clone(), labels: self.g.clone(), assigned: self.s.clone(), author, created: self.d.clone() })
    }

    fn bare(&self) -> Self {
        Self { r: self.r.clone(), n: self.n, p: self.p, ..Self::default() }
    }
}

/// The memo.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Memo {
    #[serde(default)]
    pub v: u32,
    #[serde(default)]
    pub a: u64,
    #[serde(default, skip_serializing_if = "zero")]
    pub f: i64,
    #[serde(default, skip_serializing_if = "zero")]
    pub w: i64,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub s: BTreeMap<String, Cached>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub l: BTreeMap<String, Vec<String>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub i: BTreeMap<String, Kept>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub c: BTreeMap<String, i64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub p: BTreeMap<String, i64>,
}

/// The most people whose profile's day is kept.
pub const MOST_PEOPLE_KEPT: usize = 2_000;

impl Memo {
    /// A memo with nothing kept, for `account`.
    pub fn fresh(account: u64) -> Self {
        Self { v: FORM, a: account, ..Self::default() }
    }

    /// The memo Sioul handed, for `account`: none, one that does not read,
    /// one of another form or another account's, read as a fresh one.
    pub fn read(text: Option<&str>, account: u64) -> Self {
        text.and_then(|text| serde_json::from_str::<Memo>(text).ok()).filter(|memo| memo.v == FORM && memo.a == account).unwrap_or_else(|| Self::fresh(account))
    }

    /// The kept item of `id`, when it holds what a task needs.
    pub fn item(&self, id: &str) -> Option<Item> {
        self.i.get(id).and_then(|kept| kept.item(id))
    }

    /// Only the items a search or a set names; the profiles read most recently, within their bound.
    fn pruned(&mut self) {
        let named: BTreeSet<&String> = self.s.values().flat_map(|c| c.k.iter()).chain(self.l.values().flatten()).collect();
        let kept = std::mem::take(&mut self.i);
        self.i = kept.into_iter().filter(|(id, _)| named.contains(id)).collect();
        let read = std::mem::take(&mut self.c);
        self.c = read.into_iter().filter(|(id, _)| named.contains(id)).collect();
        if self.p.len() > MOST_PEOPLE_KEPT {
            self.shed_people(self.p.len() - MOST_PEOPLE_KEPT);
        }
    }

    /// The `count` profiles read longest ago forgotten.
    fn shed_people(&mut self, count: usize) {
        let mut by_day: Vec<(i64, String)> = self.p.iter().map(|(id, day)| (*day, id.clone())).collect();
        by_day.sort();
        for (_, id) in by_day.into_iter().take(count) {
            self.p.remove(&id);
        }
    }

    /// The memo as text, within [`MOST_MEMO`] bytes, having shed what costs least to lose.
    pub fn text(mut self) -> String {
        self.pruned();
        loop {
            let text = serde_json::to_string(&self).unwrap_or_default();
            if text.len() <= MOST_MEMO {
                return text;
            }
            if let Some(largest) = self.s.iter().max_by_key(|(_, c)| c.k.len()).map(|(key, _)| key.clone()) {
                self.s.remove(&largest);
            } else if !self.p.is_empty() {
                self.shed_people(self.p.len().div_ceil(2));
            } else if self.i.values().any(|kept| kept.full()) {
                self.i = self.i.iter().map(|(id, kept)| (id.clone(), kept.bare())).collect();
            } else if !self.c.is_empty() {
                self.c.clear();
            } else if let Some(largest) = self.l.iter().max_by_key(|(_, ids)| ids.len()).map(|(set, _)| set.clone()) {
                self.l.remove(&largest);
            } else {
                return serde_json::to_string(&Self { s: BTreeMap::new(), l: BTreeMap::new(), i: BTreeMap::new(), c: BTreeMap::new(), p: BTreeMap::new(), ..self }).unwrap_or_default();
            }
            self.pruned();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kept(n: u64, title: &str) -> Kept {
        Kept { r: "octo--org/project".into(), n, p: n % 2 == 0, t: title.into(), u: "2026-11-20T10:00:00Z".into(), g: vec!["bug".into()], s: vec!["octo--dev".into()], a: "octo--reporter".into(), b: 9_990_002, d: "2026-11-10T08:00:00Z".into() }
    }

    #[test]
    fn a_memo_is_read_only_for_its_account_and_form() {
        let mut memo = Memo::fresh(7);
        memo.f = 100;
        memo.i.insert("1".into(), kept(1, "One"));
        memo.l.insert("assigned".into(), vec!["1".into()]);
        let text = memo.clone().text();
        assert_eq!(Memo::read(Some(&text), 7), memo);
        assert_eq!(Memo::read(Some(&text), 8), Memo::fresh(8), "another account's memo is none");
        assert_eq!(Memo::read(Some(&text.replace("\"v\":1", "\"v\":2")), 7), Memo::fresh(7), "another form is none");
        assert_eq!(Memo::read(Some("not json"), 7), Memo::fresh(7));
        assert_eq!(Memo::read(None, 7), Memo::fresh(7));
        assert_eq!(memo.item("1").map(|item| (item.title, item.state, item.pull, item.author.map(|a| a.id))), Some(("One".to_string(), TaskState::Open, false, Some(9_990_002))));
        let mut bare = memo.clone();
        bare.i.insert("1".into(), kept(1, "One").bare());
        assert_eq!(bare.item("1"), None, "where it is alone is not enough to hand it");
    }

    #[test]
    fn a_memo_sheds_what_costs_least_to_lose() {
        // Far more than fits: two large searches, sets naming every item, long titles.
        let mut memo = Memo::fresh(7);
        let ids: Vec<String> = (1..=900).map(|n| n.to_string()).collect();
        for (n, id) in ids.iter().enumerate() {
            memo.i.insert(id.clone(), kept(n as u64 + 1, &"t".repeat(200)));
        }
        memo.s.insert("mi".into(), Cached { e: "\"e1\"".into(), k: ids[..600].to_vec() });
        memo.s.insert("ai".into(), Cached { e: "\"e2\"".into(), k: ids[..100].to_vec() });
        memo.l.insert("mentioned".into(), ids[..600].to_vec());
        memo.l.insert("assigned".into(), ids[..100].to_vec());
        memo.i.insert("orphan".into(), kept(9999, "named by nothing"));
        let text = memo.text();
        assert!(text.len() <= MOST_MEMO, "{} bytes", text.len());
        let shed = Memo::read(Some(&text), 7);
        assert!(shed.s.is_empty(), "the validators go first");
        assert!(!shed.i.contains_key("orphan") && !shed.i.contains_key("700"), "items no set names are not kept");
        assert_eq!(shed.l.get("assigned").map(Vec::len), Some(100), "the sets' ids stay while they fit");
        assert!(shed.i.values().all(|kept| !kept.full() && kept.n > 0), "the words went before the ids");
        // The profiles' days go before the items' words, the oldest first; never more than 2,000.
        let mut people = Memo::fresh(7);
        people.l.insert("assigned".into(), vec!["1".into()]);
        people.i.insert("1".into(), kept(1, "One"));
        people.c.insert("1".into(), 100);
        people.c.insert("gone".into(), 100);
        for n in 0..2_500i64 {
            people.p.insert(format!("{}", 9_992_000 + n), 20_000 + n);
        }
        let text = people.text();
        let read = Memo::read(Some(&text), 7);
        assert_eq!(read.p.len(), MOST_PEOPLE_KEPT);
        assert!(read.p.values().all(|day| *day >= 20_500), "the most recent kept");
        assert_eq!(read.c.keys().collect::<Vec<_>>(), ["1"], "only the items a set names");
        // Even a memo of nothing but sets too large still fits.
        let mut huge = Memo::fresh(7);
        huge.l.insert("mentioned".into(), (0..20_000).map(|n| format!("{n:020}")).collect());
        let text = huge.text();
        assert!(text.len() <= MOST_MEMO && Memo::read(Some(&text), 7).l.is_empty());
    }
}
