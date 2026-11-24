// SPDX-License-Identifier: GPL-3.0-or-later

//! An issue or a pull request as GitHub's REST API writes it (a search's
//! item, or "Get an issue": the same issue object), read into what a task
//! needs, and made a [`Task`].
//!
//! - **Its id** is GitHub's own number for the issue (`id`), which a renamed
//!   repository or owner does not change; the task's mark is a hash of it.
//! - **Its address** is its page, `https://github.com/<owner>/<repo>/issues/<n>`
//!   or `…/pull/<n>` (as `html_url` says it), and `also` the other form: GitHub
//!   sends one to the other, and a task made by hand, or by Sioul's own
//!   connector before the move, may hold either.
//! - **Its state**: open → `open`; closed as completed, with
//!   no reason, or a pull request merged → `done`; closed as not planned, as
//!   a duplicate, or a pull request closed unmerged → `dropped`.
//! - **Its title** on one line: a line break or a tab is a space.
//! - **Its author**, as an account (number and login) for the people of
//!   the thread ([`crate::people`]), with when it was opened; never a name,
//!   never its body.

use serde_json::Value;
use sioul_extension::{Area, Task, TaskState, Why};

/// An issue or a pull request, as a task needs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// GitHub's number for the issue, as text.
    pub id: String,
    /// `owner/repo`.
    pub repo: String,
    pub number: u64,
    pub pull: bool,
    pub title: String,
    pub state: TaskState,
    /// When it was closed (RFC 3339), for one done or dropped.
    pub closed: Option<String>,
    /// Its last change (RFC 3339, UTC).
    pub updated: String,
    pub labels: Vec<String>,
    /// The logins it is assigned to.
    pub assigned: Vec<String>,
    /// Who opened it, when it may get a card.
    pub author: Option<Someone>,
    /// When it was opened (RFC 3339), or empty.
    pub created: String,
}

/// Someone a thread names who may get a card: a person's own account
/// (`"type": "User"`), never an account GitHub marks as a bot (`Bot`, a
/// login ending `[bot]`), never a mannequin (an account of an import,
/// `MANNEQUIN`), never an organisation, never the account GitHub puts in the
/// place of a deleted one ("ghost").
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Someone {
    /// GitHub's number for the account, which a rename does not change.
    pub id: u64,
    pub login: String,
}

/// A login as GitHub makes one: letters, digits and `-`, and `_` before a
/// managed account's enterprise code (`mona-cat_octo`); 64 at most.
pub fn login_reads(login: &str) -> bool {
    !login.is_empty() && login.len() <= 64 && login.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// The account GitHub shows in the place of a deleted one ("Deleted user").
const GHOST: u64 = 10_137;

/// The person of a `user` object, `association` its `author_association`.
pub fn someone(user: &Value, association: Option<&str>) -> Option<Someone> {
    if association == Some("MANNEQUIN") || user["type"].as_str() != Some("User") {
        return None;
    }
    let login = user["login"].as_str().filter(|login| login_reads(login) && *login != "ghost")?;
    Some(Someone { id: user["id"].as_u64().filter(|id| *id > 0 && *id != GHOST)?, login: login.to_string() })
}

/// A name of an owner or a repository as GitHub allows one (letters, digits,
/// `-`, `_`, `.`), never `.` nor `..`: it goes into a path of a request.
fn name(part: &str) -> bool {
    !part.is_empty() && part.len() <= 100 && part != "." && part != ".." && part.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// `owner/repo` from a repository's API address (`https://api.github.com/repos/owner/repo`).
pub fn repo_of(address: &str) -> Option<String> {
    let path = address.strip_prefix("https://api.github.com/repos/")?;
    let (owner, repo) = path.split_once('/')?;
    (name(owner) && name(repo)).then(|| format!("{owner}/{repo}"))
}

/// A title on one line: a line break, a tab or another control character is a space, runs of spaces one.
pub fn one_line(text: &str) -> String {
    text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect::<String>().split(' ').filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ")
}

/// Seconds since 1970 of an RFC 3339 instant as GitHub writes them (`2026-11-20T10:00:00Z`).
pub fn seconds(at: &str) -> Option<i64> {
    let b = at.as_bytes();
    if b.len() != 20 || b[4] != b'-' || b[7] != b'-' || b[10] != b'T' || b[13] != b':' || b[16] != b':' || b[19] != b'Z' {
        return None;
    }
    let n = |from: usize, to: usize| at.get(from..to)?.parse::<i64>().ok();
    let (year, month, day, hour, minute, second) = (n(0, 4)?, n(5, 7)?, n(8, 10)?, n(11, 13)?, n(14, 16)?, n(17, 19)?);
    if !sioul_extension::real_day(&at[..10]) || hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    Some(sioul_extension::ical::days(year, month as u32, day as u32) * 86_400 + hour * 3600 + minute * 60 + second)
}

/// The item of GitHub's issue object; none when a field it needs is missing or wrong.
pub fn read(issue: &Value) -> Option<Item> {
    let id = issue["id"].as_u64()?;
    let number = issue["number"].as_u64().filter(|n| *n > 0)?;
    let repo = repo_of(issue["repository_url"].as_str()?)?;
    let title = one_line(issue["title"].as_str()?);
    let pull = issue["pull_request"].is_object();
    let updated = issue["updated_at"].as_str().filter(|at| seconds(at).is_some())?.to_string();
    let state = match issue["state"].as_str()? {
        "open" => TaskState::Open,
        "closed" if pull => {
            if issue["pull_request"]["merged_at"].as_str().is_some() {
                TaskState::Done
            } else {
                TaskState::Dropped
            }
        }
        "closed" => match issue["state_reason"].as_str() {
            Some("not_planned" | "duplicate") => TaskState::Dropped,
            _ => TaskState::Done,
        },
        _ => return None,
    };
    let closed = (state != TaskState::Open).then(|| issue["closed_at"].as_str().filter(|at| seconds(at).is_some()).map(str::to_string)).flatten();
    let texts = |list: &Value, key: &str| -> Vec<String> { list.as_array().map(|all| all.iter().filter_map(|one| one[key].as_str()).map(one_line).filter(|t| !t.is_empty()).collect()).unwrap_or_default() };
    let author = someone(&issue["user"], issue["author_association"].as_str());
    let created = issue["created_at"].as_str().filter(|at| seconds(at).is_some()).unwrap_or("").to_string();
    Some(Item { id: id.to_string(), repo, number, pull, title, state, closed, updated, labels: texts(&issue["labels"], "name"), assigned: texts(&issue["assignees"], "login"), author, created })
}

/// An issue's page, or a pull request's.
pub fn page(repo: &str, number: u64, pull: bool) -> String {
    format!("https://github.com/{repo}/{}/{number}", if pull { "pull" } else { "issues" })
}

/// Why it is the person's, strongest first: the order of the sets.
pub fn strength(why: Why) -> u8 {
    match why {
        Why::Assigned => 0,
        Why::Review => 1,
        Why::Authored => 2,
        Why::Mentioned => 3,
        Why::Other => 4,
    }
}

impl Item {
    /// Its page.
    pub fn address(&self) -> String {
        page(&self.repo, self.number, self.pull)
    }

    /// Its page in the other form (`/pull/` for an issue's, `/issues/` for a pull request's).
    pub fn other_address(&self) -> String {
        page(&self.repo, self.number, !self.pull)
    }

    /// The task, `why` it is the person's; `before`, the addresses it had
    /// before it moved (an issue transferred), which bind as its own do.
    pub fn task(&self, why: Why, before: &[String]) -> Task {
        let mut also = vec![self.other_address()];
        for old in before {
            if !also.contains(old) && *old != self.address() {
                also.push(old.clone());
            }
        }
        Task {
            address: self.address(),
            also,
            closed: self.closed.clone(),
            updated: Some(self.updated.clone()),
            labels: self.labels.clone(),
            assigned: self.assigned.clone(),
            context: self.repo.clone(),
            why: Some(why),
            area: Some(Area::Work),
            ..Task::new(self.id.clone(), self.title.clone(), self.state)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn issue(state: &str, reason: Option<&str>, pull: Option<Value>) -> Value {
        let mut issue = json!({ "id": 1001, "number": 12, "repository_url": "https://api.github.com/repos/octo--org/project", "html_url": "https://github.com/octo--org/project/issues/12", "title": "Crash", "state": state, "state_reason": reason, "closed_at": if state == "closed" { json!("2026-11-21T09:00:00Z") } else { Value::Null }, "updated_at": "2026-11-21T09:00:00Z", "labels": [{ "name": "bug" }], "assignees": [{ "login": "octo--dev" }] });
        if let Some(pull) = pull {
            issue["pull_request"] = pull;
        }
        issue
    }

    #[test]
    fn github_s_states_become_three_words() {
        let state = |v: &Value| read(v).unwrap().state;
        assert_eq!(state(&issue("open", None, None)), TaskState::Open);
        assert_eq!(state(&issue("open", Some("reopened"), None)), TaskState::Open);
        assert_eq!(state(&issue("closed", Some("completed"), None)), TaskState::Done);
        assert_eq!(state(&issue("closed", None, None)), TaskState::Done, "an old issue closed with no reason");
        assert_eq!(state(&issue("closed", Some("not_planned"), None)), TaskState::Dropped);
        assert_eq!(state(&issue("closed", Some("duplicate"), None)), TaskState::Dropped);
        assert_eq!(state(&issue("closed", None, Some(json!({ "merged_at": "2026-11-21T09:00:00Z" })))), TaskState::Done, "merged");
        assert_eq!(state(&issue("closed", None, Some(json!({ "merged_at": null })))), TaskState::Dropped, "closed unmerged");
        assert_eq!(read(&issue("closed", Some("completed"), None)).unwrap().closed.as_deref(), Some("2026-11-21T09:00:00Z"));
        assert_eq!(read(&issue("open", None, None)).unwrap().closed, None);
        assert_eq!(read(&issue("locked", None, None)), None, "a state of no known word");
    }

    #[test]
    fn an_item_reads_safely() {
        let item = read(&issue("open", None, Some(json!({ "merged_at": null })))).unwrap();
        assert_eq!((item.id.as_str(), item.repo.as_str(), item.number, item.pull), ("1001", "octo--org/project", 12, true));
        assert_eq!((item.address(), item.other_address()), ("https://github.com/octo--org/project/pull/12".to_string(), "https://github.com/octo--org/project/issues/12".to_string()));
        for wrong in ["https://api.github.com/repos/octo--org", "https://api.github.com/repos/octo--org/../x", "https://api.github.com/repos/../project", "https://api.github.com/repos/octo--org/pro ject", "https://example.org/repos/octo--org/project", "https://api.github.com/repos/octo--org/project/extra"] {
            let mut v = issue("open", None, None);
            v["repository_url"] = json!(wrong);
            assert_eq!(read(&v), None, "{wrong}");
        }
        assert_eq!(one_line("\u{0007}Crash\r\nwhen\texporting  "), "Crash when exporting");
        // The author: a person's account only.
        let user = |login: &str, kind: &str| json!({ "login": login, "id": 42, "type": kind });
        assert_eq!(someone(&user("octo--dev", "User"), Some("OWNER")), Some(Someone { id: 42, login: "octo--dev".into() }));
        assert_eq!(someone(&user("octo--helper[bot]", "Bot"), Some("NONE")), None, "a bot");
        assert_eq!(someone(&user("octo--helper[bot]", "User"), None), None, "a login of a bot");
        assert_eq!(someone(&user("old-account", "User"), Some("MANNEQUIN")), None, "a mannequin");
        assert_eq!(someone(&user("old-account", "Mannequin"), None), None);
        assert_eq!(someone(&user("octo--org", "Organization"), None), None);
        assert_eq!(someone(&json!({ "login": "octo--dev", "id": 0, "type": "User" }), None), None);
        assert_eq!(someone(&json!({ "login": "ghost", "id": 10_137, "type": "User" }), None), None, "a deleted account");
        assert_eq!(someone(&user("mona-cat_octo", "User"), None).map(|s| s.login), Some("mona-cat_octo".into()), "a managed account's login");
        assert_eq!(someone(&user("octo--dev/x", "User"), None), None);
        assert_eq!(seconds("2026-11-22T10:00:00Z"), Some(1_795_341_600));
        assert_eq!((seconds("2026-11-22T10:00:00+01:00"), seconds("2026-13-22T10:00:00Z"), seconds("")), (None, None, None));
        assert_eq!((seconds("2026-02-31T10:00:00Z"), seconds("2028-02-29T10:00:00Z").is_some()), (None, true), "a day of the calendar only");
        let task = item.task(Why::Review, &["https://github.com/octo--org/old/issues/3".into(), "https://github.com/octo--org/project/pull/12".into()]);
        assert_eq!(task.also, vec!["https://github.com/octo--org/project/issues/12".to_string(), "https://github.com/octo--org/old/issues/3".to_string()], "the other form, then the old ones, never its own address");
        assert_eq!((task.context.as_str(), task.why, task.area), ("octo--org/project", Some(Why::Review), Some(Area::Work)));
    }
}
