// SPDX-License-Identifier: GPL-3.0-or-later

//! Sets of tasks, handed back by an extension whose manifest says it brings
//! `tasks` (Sioul's `docs/extensions.md`, "What it hands back: tasks"): the
//! work a service hands out (issues, pull requests, a pupil's homework).
//! Sioul writes each set into a task list the person chooses for it, binds
//! an item to a task already there by its mark or by its address (never by
//! its title), and lets the service change only what it wrote: a task the
//! person renamed, dated or closed here keeps what they did.
//!
//! Every text is cleaned and bounded here as Sioul cleans and bounds it
//! ([`Task::bounded`]), so that one long title never costs the whole reply.

use crate::{MOST_TEXT, cleaned, cut};
use serde::Serialize;

/// The most sets of tasks a reply names.
pub const MOST_TASK_SETS: usize = 8;
/// The most items a set of tasks holds.
pub const MOST_ITEMS: usize = 5_000;
/// The most characters an item's text holds once cleaned.
pub const MOST_TASK_TEXT: usize = 8_000;
/// The most labels an item holds.
pub const MOST_LABELS: usize = 32;
/// The most people an item names as assigned.
pub const MOST_ASSIGNED: usize = 16;
/// The most other addresses of one item (`also`).
pub const MOST_ALSO: usize = 4;
/// The most the memo an extension keeps between its runs may weigh,
/// measured as the next call carries it ([`memo_weight`]): past it, Sioul
/// takes nothing of the reply.
pub const MOST_MEMO: usize = 65_536;
/// The most bytes a call may carry: twice the memo's bound, so that a memo
/// at its bound always goes back. (Sioul before 24 November 2026 took 65,536.)
pub const MOST_CALL: usize = 131_072;

/// What a memo weighs in the call that hands it back: its JSON string,
/// escaped, with its quotes (a `"` or a new line weighs 2, a control
/// character 6).
pub fn memo_weight(memo: &str) -> usize {
    serde_json::to_string(memo).map(|text| text.len()).unwrap_or(usize::MAX)
}
/// The most characters of a set's name once cleaned.
pub const MOST_SET_NAME: usize = 256;

/// What the service says of an item now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TaskState {
    Open,
    /// Done there (an issue closed as completed, a pull request merged).
    Done,
    /// Given up there (closed as not planned, a duplicate, a pull request closed unmerged).
    Dropped,
}

/// Why an item is the person's, one word of a closed list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Why {
    Assigned,
    Review,
    Authored,
    Mentioned,
    Other,
}

/// Which part of the person's life an item belongs to: a suggestion, the
/// person's to change (as an agenda's `busy` is).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Area {
    Work,
    Admin,
    Leisure,
}

/// A set of tasks handed back. Sioul writes its items into the task list the
/// person chooses for it in Settings ▸ Extensions (nothing before one is
/// chosen).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Default)]
pub struct TaskSet {
    /// As an agenda's: lower-case letters, digits and `-`, 48 at most;
    /// stable, since the person's choice of list is kept by it.
    pub id: String,
    /// What the set is called, shown to the person beside its list.
    pub name: String,
    /// The items are every open one the set holds now (each search behind it
    /// answered in full): an open task of the set missing from them is let
    /// go. False: absence proves nothing, and nothing is let go.
    pub whole: bool,
    /// Each item once ([`MOST_ITEMS`] at most): an id twice is refused.
    pub items: Vec<Task>,
}

/// An item of a set of tasks. `id`, `title` and `state` are required; every
/// other field is left out of the reply when empty.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Task {
    /// The service's own stable id for the item: Sioul marks the task with a
    /// hash of it. Never shown, never written as it is.
    pub id: String,
    /// The item's title as the service writes it: the task's title while the
    /// person has not renamed it.
    pub title: String,
    /// The service's words for it (a homework's "exercises 3 and 4").
    #[serde(skip_serializing_if = "String::is_empty")]
    pub text: String,
    /// The item's page, `https`: the task's link, and the proof that binds
    /// the item to a task the person already has with that link.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub address: String,
    /// Other addresses of the same item (a page that the service sends to
    /// `address`): each binds as `address` does.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub also: Vec<String>,
    pub state: TaskState,
    /// When it was done or dropped there (RFC 3339).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub closed: Option<String>,
    /// A day (`2026-11-20`) or a moment (RFC 3339).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub due: Option<String>,
    /// Its last change there (RFC 3339).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updated: Option<String>,
    /// Labels, as plain text ([`MOST_LABELS`] at most).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<String>,
    /// The people it is assigned to, as the service names them ([`MOST_ASSIGNED`] at most).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub assigned: Vec<String>,
    /// A hint of project: a repository, a class, a queue.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub context: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub why: Option<Why>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub area: Option<Area>,
}

/// An address kept as it is when it is `https`, with no user name and no
/// space, within its bound; none otherwise (a cut one is another).
pub(crate) fn web_address(text: &str) -> Option<String> {
    let text = cleaned(text, false);
    (crate::url::https_host(&text).is_some() && !text.contains(char::is_whitespace) && text.chars().count() <= MOST_TEXT).then_some(text)
}

/// Whether `YYYY-MM-DD` names a day of the calendar (not the 31st of February).
pub fn real_day(day: &str) -> bool {
    let n = |from: usize, to: usize| day.get(from..to).and_then(|t| t.parse::<i64>().ok());
    let (Some(year), Some(month), Some(date)) = (n(0, 4), n(5, 7), n(8, 10)) else { return false };
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let last = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return false,
    };
    (1..=last).contains(&date)
}

/// A day (`2026-11-20`, when `day` is allowed) or an RFC 3339 instant
/// (`2026-11-20T10:00:00Z`, or with an offset), kept when it reads as one.
pub(crate) fn moment(text: Option<String>, day: bool) -> Option<String> {
    let text = cleaned(text.as_deref()?, false);
    let bytes = text.as_bytes();
    let date = bytes.len() >= 10 && bytes[..10].iter().enumerate().all(|(i, b)| if i == 4 || i == 7 { *b == b'-' } else { b.is_ascii_digit() }) && real_day(&text[..10]);
    let time = |rest: &[u8]| rest.len() >= 9 && rest[0] == b'T' && rest[3] == b':' && rest[6] == b':' && rest[1..].iter().all(|b| b.is_ascii_digit() || matches!(b, b':' | b'.' | b'Z' | b'+' | b'-')) && matches!(rest.last(), Some(b'Z') | Some(b'0'..=b'9')) && (rest.ends_with(b"Z") || rest[9..].iter().any(|b| matches!(b, b'+' | b'-')));
    let fits = (day && bytes.len() == 10) || (bytes.len() > 10 && bytes.len() <= 35 && time(&bytes[10..]));
    (date && fits).then_some(text)
}

impl TaskSet {
    /// The set as Sioul will read it, within its bounds: its name cleaned
    /// and cut to [`MOST_SET_NAME`]; each item [`Task::bounded`], one that
    /// cannot be left out; an item whose id came before left out (an id twice
    /// in one set is nonsense to Sioul); the first [`MOST_ITEMS`] kept. When
    /// an item is left out for its bound, the set cannot say it is whole.
    pub fn bounded(self) -> Self {
        let mut items: Vec<Task> = Vec::new();
        let mut ids = std::collections::BTreeSet::new();
        let mut whole = self.whole;
        for item in self.items {
            match item.bounded() {
                Some(item) if items.len() < MOST_ITEMS && ids.insert(item.id.clone()) => items.push(item),
                Some(item) if ids.contains(&item.id) => {}
                _ => whole = false,
            }
        }
        Self { id: self.id, name: cut(&self.name, MOST_SET_NAME, false), whole, items }
    }
}

impl Task {
    /// An item with its id, title and state alone.
    pub fn new(id: impl Into<String>, title: impl Into<String>, state: TaskState) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            text: String::new(),
            address: String::new(),
            also: Vec::new(),
            state,
            closed: None,
            start: None,
            due: None,
            updated: None,
            labels: Vec::new(),
            assigned: Vec::new(),
            context: String::new(),
            why: None,
            area: None,
        }
    }

    /// The item as Sioul will read it, within its bounds: every text cleaned
    /// as Sioul cleans it; the title, a label, a name and the context cut to
    /// [`MOST_TEXT`], the text to [`MOST_TASK_TEXT`] with its lines kept; an
    /// address that is not `https` or longer than its bound left out (a cut
    /// one is another), as is the same address twice; a date that does not
    /// read left out; the first labels, people and other addresses kept.
    /// None when the id or the title is empty once cleaned, or the id longer
    /// than its bound (a cut id could be another item's).
    pub fn bounded(self) -> Option<Self> {
        let id = cleaned(&self.id, false);
        let title = cut(&self.title, MOST_TEXT, false);
        if id.is_empty() || id.chars().count() > MOST_TEXT || title.is_empty() {
            return None;
        }
        let address = web_address(&self.address).unwrap_or_default();
        let mut also: Vec<String> = Vec::new();
        for other in self.also.iter().filter_map(|a| web_address(a)) {
            if other != address && !also.contains(&other) && also.len() < MOST_ALSO {
                also.push(other);
            }
        }
        let texts = |all: Vec<String>, most: usize| -> Vec<String> {
            let mut out: Vec<String> = Vec::new();
            for one in all.iter().map(|one| cut(one, MOST_TEXT, false)).filter(|one| !one.is_empty()) {
                if !out.contains(&one) && out.len() < most {
                    out.push(one);
                }
            }
            out
        };
        Some(Self {
            id,
            title,
            text: cut(&self.text, MOST_TASK_TEXT, true),
            address,
            also,
            state: self.state,
            closed: moment(self.closed, false),
            start: moment(self.start, true),
            due: moment(self.due, true),
            updated: moment(self.updated, false),
            labels: texts(self.labels, MOST_LABELS),
            assigned: texts(self.assigned, MOST_ASSIGNED),
            context: cut(&self.context, MOST_TEXT, false),
            why: self.why,
            area: self.area,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{RefreshReply, Refreshed};
    use serde_json::json;

    fn item() -> Task {
        Task {
            text: String::new(),
            address: "https://github.com/octo--org/project/issues/12".into(),
            also: vec!["https://github.com/octo--org/project/pull/12".into()],
            updated: Some("2026-11-20T10:00:00Z".into()),
            labels: vec!["bug".into()],
            assigned: vec!["octo--dev".into()],
            context: "octo--org/project".into(),
            why: Some(Why::Assigned),
            area: Some(Area::Work),
            ..Task::new("octo--org/project#12", "Crash when exporting", TaskState::Open)
        }
    }

    #[test]
    fn tasks_cross_as_the_cores_json() {
        let reply = Refreshed { tasks: vec![TaskSet { id: "assigned".into(), name: "Assigned to you".into(), whole: true, items: vec![item()] }], memo: Some("{}".into()), ..Refreshed::default() };
        assert_eq!(
            serde_json::to_value(&reply).unwrap(),
            json!({
                "agendas": [],
                "tasks": [{
                    "id": "assigned",
                    "name": "Assigned to you",
                    "whole": true,
                    "items": [{
                        "id": "octo--org/project#12",
                        "title": "Crash when exporting",
                        "address": "https://github.com/octo--org/project/issues/12",
                        "also": ["https://github.com/octo--org/project/pull/12"],
                        "state": "open",
                        "updated": "2026-11-20T10:00:00Z",
                        "labels": ["bug"],
                        "assigned": ["octo--dev"],
                        "context": "octo--org/project",
                        "why": "assigned",
                        "area": "work"
                    }]
                }],
                "memo": "{}",
                "problem": null
            })
        );
        // A set of contacts the reply names in `let_go` says so; the others say nothing of it.
        let people = crate::ContactSet { id: "people".into(), name: "People".into(), people: vec![crate::Contact { id: "9990001".into(), name: "Octo Dev".into(), profiles: vec!["https://github.com/octo--dev".into()], ..crate::Contact::default() }], ..crate::ContactSet::default() };
        let clients = crate::ContactSet { id: "clients".into(), name: "Clients".into(), people: Vec::new(), ..crate::ContactSet::default() };
        let with = serde_json::to_value(Refreshed { reply: RefreshReply { contacts: vec![people, clients], ..RefreshReply::default() }, let_go: vec!["people".into()], ..Refreshed::default() }).unwrap();
        assert_eq!(with["contacts"][0], json!({ "id": "people", "name": "People", "let_go": true, "people": [{ "id": "9990001", "name": "Octo Dev", "profiles": ["https://github.com/octo--dev"] }] }));
        assert_eq!(with["contacts"][1].get("let_go"), None);
        // No set, no memo: no key, as an extension that brings no tasks says nothing of them.
        let bare = serde_json::to_value(Refreshed::default()).unwrap();
        assert_eq!(bare, json!({ "agendas": [], "problem": null }), "the same keys as a reply of agendas and contacts");
        assert_eq!(serde_json::to_value(Refreshed::problem(crate::ProblemKind::SignIn, "x")).unwrap(), serde_json::to_value(RefreshReply::problem(crate::ProblemKind::SignIn, "x")).unwrap());
        let done = Task { closed: Some("2026-11-21T09:00:00Z".into()), ..Task::new("o/r#1", "Done", TaskState::Done) };
        assert_eq!(serde_json::to_value(&done).unwrap(), json!({ "id": "o/r#1", "title": "Done", "state": "done", "closed": "2026-11-21T09:00:00Z" }));
        assert_eq!(serde_json::to_value(Task::new("o/r#2", "No", TaskState::Dropped)).unwrap()["state"], "dropped");
        // A memo weighs what the call carries: its quotes, and each escape.
        assert_eq!(memo_weight("ab"), 4);
        assert_eq!(memo_weight(r#"{"a":1}"#), 11);
        assert_eq!(memo_weight("a\nb\u{1}"), 12);
    }

    #[test]
    fn a_set_is_bounded_as_sioul_counts() {
        let many: Vec<Task> = (0..MOST_ITEMS + 2).map(|i| Task::new(format!("o/r#{i}"), "T", TaskState::Open)).collect();
        let set = TaskSet { id: "assigned".into(), name: format!("\u{202E}{}", "n".repeat(300)), whole: true, items: many }.bounded();
        assert_eq!((set.items.len(), set.whole, set.name.chars().count()), (MOST_ITEMS, false, MOST_SET_NAME), "past its bound a set is not whole");
        let twice = TaskSet { id: "a".into(), name: "A".into(), whole: true, items: vec![Task::new("o/r#1", "One", TaskState::Open), Task::new("o/r#1", "Again", TaskState::Done), Task::new("o/r#2", "Two", TaskState::Open)] }.bounded();
        assert_eq!((twice.items.iter().map(|t| t.title.as_str()).collect::<Vec<_>>(), twice.whole), (vec!["One", "Two"], true), "an id twice: the first kept");
        let untitled = TaskSet { id: "a".into(), name: "A".into(), whole: true, items: vec![Task::new("o/r#1", " ", TaskState::Open)] }.bounded();
        assert_eq!((untitled.items.len(), untitled.whole), (0, false), "an item that cannot be said: the set is not whole");
    }

    #[test]
    fn a_task_is_bounded_as_sioul_counts() {
        let long = "é".repeat(MOST_TEXT + 40);
        let task = Task {
            title: format!("\u{202E}Crash\u{0007}\nwhen {long}"),
            text: format!("Line one\r\nLine two\n{}", "t".repeat(MOST_TASK_TEXT)),
            address: "  https://github.com/octo--org/project/issues/12\r\n".into(),
            also: vec!["http://github.com/octo--org/project/pull/12".into(), "https://github.com/octo--org/project/issues/12".into(), format!("https://github.com/{}", "x".repeat(MOST_TEXT)), "https://github.com/octo--org/project/pull/12".into(), "https://github.com/octo--org/project/pull/12".into()],
            labels: (0..40).map(|i| format!("label {i}")).chain(["  ".to_string(), "label 0".to_string()]).collect(),
            assigned: (0..20).map(|i| format!("octo--dev-{i}")).collect(),
            updated: Some("yesterday".into()),
            due: Some("2026-11-30".into()),
            closed: Some("2026-11-21T09:00:00+01:00".into()),
            ..item()
        }
        .bounded()
        .unwrap();
        assert!(task.title.starts_with("Crashwhen é") && task.title.chars().count() == MOST_TEXT, "one line, cut: {:?}", task.title.chars().take(12).collect::<String>());
        assert!(task.text.starts_with("Line one\nLine two\nt") && task.text.chars().count() == MOST_TASK_TEXT, "the text keeps its lines, cut");
        assert_eq!(task.address, "https://github.com/octo--org/project/issues/12", "trimmed");
        assert_eq!(task.also, vec!["https://github.com/octo--org/project/pull/12".to_string()], "not http, not the address again, not too long, once");
        assert_eq!((task.labels.len(), task.labels[0].as_str()), (MOST_LABELS, "label 0"));
        assert_eq!(task.assigned.len(), MOST_ASSIGNED);
        assert_eq!((task.updated, task.due.as_deref(), task.closed.as_deref()), (None, Some("2026-11-30"), Some("2026-11-21T09:00:00+01:00")));
        let base = || Task::new("c", "T", TaskState::Open);
        assert_eq!(Task { id: "x".repeat(MOST_TEXT + 1), ..base() }.bounded(), None, "an id too long is never cut");
        assert_eq!(Task { title: "\u{202E}\u{0001} ".into(), ..base() }.bounded(), None, "no title left");
        assert_eq!(Task { address: "javascript:alert(1)".into(), ..base() }.bounded().unwrap().address, "", "an address that is not https is left out");
        assert_eq!(Task { address: "https://github.com/a b".into(), ..base() }.bounded().unwrap().address, "", "nor one with a space");
        // A day where a day may be; an instant (UTC or an offset) everywhere; nothing else.
        let dated = |text: &str| Task { start: Some(text.into()), closed: Some(text.into()), ..base() }.bounded().unwrap();
        assert_eq!((dated("2026-11-30").start.as_deref(), dated("2026-11-30").closed), (Some("2026-11-30"), None));
        for instant in ["2026-11-30T10:00:00Z", "2026-11-30T10:00:00.5+01:00"] {
            assert_eq!((dated(instant).start.as_deref(), dated(instant).closed.as_deref()), (Some(instant), Some(instant)));
        }
        for wrong in ["2026-11-30T10:00:00", "2026-11-30T10:00Z", "30/11/2026", "2026-11-30T10:00:00Zjunk", "2026-02-31T10:00:00Z", "2026-02-29", "2026-13-01"] {
            assert_eq!((dated(wrong).start, dated(wrong).closed), (None, None), "{wrong}");
        }
    }
}
