// SPDX-License-Identifier: GPL-3.0-or-later

//! The accounts an extension hands back (`brings = ["money"]`; Sioul's
//! `docs/extensions.md`, "What it hands back: money"): one set per account,
//! its lines taken in by Sioul as an export of the bank would be.

use crate::{MOST_TEXT, cut, decimal};
use serde::Serialize;

/// The most accounts a reply hands, lines an account holds, and references a
/// line carries. Past one, Sioul refuses the whole reply.
pub const MOST_MONEY_SETS: usize = 16;
pub const MOST_MONEY_LINES: usize = 10_000;
pub const MOST_REFS: usize = 8;

/// An account's balance and its day.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Default)]
pub struct Balance {
    pub day: String,
    /// A signed decimal ([`decimal`]).
    pub amount: String,
}

/// An account read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Default)]
pub struct MoneySet {
    /// As an agenda's: lower-case letters, digits and `-`, 48 at most;
    /// stable, since the person's choice of card is kept by it. Never the account's number.
    pub id: String,
    /// Shown beside the card its lines go to.
    pub name: String,
    /// Three letters; empty: left out, the budgets' own.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub currency: String,
    /// The days read, both included.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub period: Option<crate::Days>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub balance: Option<Balance>,
    /// The last day the service may read it (a bank's consent).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub until: String,
    pub lines: Vec<MoneyLine>,
}

/// A line of an account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Default)]
pub struct MoneyLine {
    /// Stable, once per set: the same line has the same id at every refresh and on every device.
    pub id: String,
    /// The day it was booked, `2026-12-14`.
    pub day: String,
    /// What moved on the account, signed ([`decimal`]).
    pub amount: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub label: String,
    /// The creditor or the debtor.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub who: String,
    /// What the label could not hold, for the matching of payments.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub refs: Vec<String>,
    /// Not final yet (a card hold): left out of the JSON when false, `"state": "pending"` else.
    #[serde(rename = "state", serialize_with = "pending", skip_serializing_if = "std::ops::Not::not")]
    pub pending: bool,
    /// A card payment's merchant category code (four digits, ISO 18245).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub category: String,
}

fn pending<S: serde::Serializer>(_: &bool, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str("pending")
}

impl MoneyLine {
    /// The line within Sioul's bounds: its texts cleaned and cut, its
    /// references bounded, a category that is not four digits left out. None
    /// when its id, its day or its amount is not one Sioul takes, so that one
    /// line never costs the whole reply.
    pub fn bounded(self) -> Option<Self> {
        let id = cut(&self.id, MOST_TEXT + 1, false);
        if id.is_empty() || id.chars().count() > MOST_TEXT || self.day.len() != 10 || !crate::real_day(&self.day) || !decimal(&self.amount) {
            return None;
        }
        let mut refs: Vec<String> = Vec::new();
        for one in &self.refs {
            let one = cut(one, MOST_TEXT, false);
            if !one.is_empty() && !refs.contains(&one) && refs.len() < MOST_REFS {
                refs.push(one);
            }
        }
        let category = Some(self.category).filter(|c| c.len() == 4 && c.bytes().all(|b| b.is_ascii_digit())).unwrap_or_default();
        Some(Self { id, label: cut(&self.label, MOST_TEXT, false), who: cut(&self.who, MOST_TEXT, false), refs, category, ..self })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Refreshed, real_day};
    use serde_json::json;

    /// Money crosses as Sioul's core reads it: an empty field left out, `state` only when pending.
    #[test]
    fn money_crosses_as_the_cores_json() {
        let line = |id: &str| MoneyLine { id: id.into(), day: "2026-12-14".into(), amount: "-23.98".into(), ..MoneyLine::default() };
        let set = MoneySet {
            id: "current".into(),
            name: "Current account".into(),
            currency: "EUR".into(),
            period: Some(crate::Days { from: "2026-12-01".into(), until: "2026-12-28".into() }),
            balance: Some(Balance { day: "2026-12-28".into(), amount: "812.40".into() }),
            until: "2027-06-26".into(),
            lines: vec![MoneyLine { label: "CB SHOP".into(), who: "Shop".into(), category: "5411".into(), refs: vec!["R-1".into()], ..line("a") }, MoneyLine { pending: true, ..line("b") }],
        };
        let reply = serde_json::to_value(Refreshed { money: vec![set], ..Refreshed::default() }).unwrap();
        assert_eq!(
            reply["money"],
            json!([{ "id": "current", "name": "Current account", "currency": "EUR", "period": { "from": "2026-12-01", "until": "2026-12-28" },
                "balance": { "day": "2026-12-28", "amount": "812.40" }, "until": "2027-06-26",
                "lines": [{ "id": "a", "day": "2026-12-14", "amount": "-23.98", "label": "CB SHOP", "who": "Shop", "refs": ["R-1"], "category": "5411" },
                    { "id": "b", "day": "2026-12-14", "amount": "-23.98", "state": "pending" }] }])
        );
        assert_eq!(serde_json::to_value(Refreshed::default()).unwrap().get("money"), None);
    }

    #[test]
    fn a_line_is_bounded_as_sioul_counts() {
        let line = MoneyLine { id: "a".into(), day: "2026-12-14".into(), amount: "1.00".into(), label: "x".repeat(300), refs: vec!["r".into(); 3], category: "12".into(), ..MoneyLine::default() };
        let kept = line.clone().bounded().unwrap();
        assert_eq!((kept.label.len(), kept.refs.len(), kept.category.as_str()), (MOST_TEXT, 1, ""));
        assert!(real_day("2026-12-14"));
        for wrong in [MoneyLine { id: String::new(), ..line.clone() }, MoneyLine { id: "i".repeat(MOST_TEXT + 1), ..line.clone() }, MoneyLine { day: "2026-13-01".into(), ..line.clone() }, MoneyLine { amount: "1,00".into(), ..line }] {
            assert_eq!(wrong.bounded(), None);
        }
    }
}
