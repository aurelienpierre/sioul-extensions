// SPDX-License-Identifier: GPL-3.0-or-later

//! The extension against a stand-in of GitHub's REST API, never GitHub
//! itself: an invented account (`octo--dev`, 9990001), invented repositories
//! (`octo--org/project`, `octo--org/tools`, `octo--org/moved`), invented people (`octo-
//! reporter`, `octo--commenter`, `octo--reviewer`, a bot, a mannequin), an
//! invented token. The answers take the shapes of GitHub's own REST
//! documentation ("Search issues and pull requests", "Get an issue", "List
//! issue comments", "List reviews for a pull request", "Get a user", "Get
//! the authenticated user";
//! `tests/recorded/` holds a user and a search page as the documentation
//! writes them). The stand-in reads each search's qualifiers as GitHub does
//! (refusing, as GitHub does a fine-grained token's, a search that could mix
//! issues and pull requests), sorts and pages its answers, gives a search's
//! answer no `ETag` (as GitHub does), says its rate limit in
//! GitHub's headers, and answers only the hosts the repository's manifest
//! names, as Sioul does.

use crate::GitHub;
use serde_json::{Value, json};
use sioul_extension::standin::{StandIn, manifest_entry, manifest_list, manifest_text};
use sioul_extension::url;
use sioul_extension::{Answer, Request};
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;

/// 2026-11-22T10:00:00Z.
const NOW: i64 = 1_795_341_600;
const TOKEN: &str = "invented-access-token-for-tests-only-0000000000000000";
const LOGIN: &str = "octo--dev";
const ACCOUNT: u64 = 9_990_001;
const DAY: i64 = 86_400;

fn recorded(name: &str) -> String {
    std::fs::read_to_string(format!("{}/tests/recorded/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

/// The repository's manifest entry for the github extension.
fn entry() -> String {
    let manifest = std::fs::read_to_string(format!("{}/../manifest.toml", env!("CARGO_MANIFEST_DIR"))).unwrap();
    manifest_entry(&manifest, "github").expect("github in the manifest")
}

/// An account, as GitHub's `user` objects name it.
#[derive(Clone, Debug, PartialEq)]
struct Who {
    id: u64,
    login: String,
    kind: &'static str,
}

fn who(id: u64, login: &str) -> Who {
    Who { id, login: login.into(), kind: "User" }
}

fn me() -> Who {
    who(ACCOUNT, LOGIN)
}

fn reporter() -> Who {
    who(9_990_002, "octo--reporter")
}

fn commenter() -> Who {
    who(9_990_004, "octo--commenter")
}

fn reviewer() -> Who {
    who(9_990_003, "octo--reviewer")
}

fn bot() -> Who {
    Who { id: 9_990_010, login: "octo--helper[bot]".into(), kind: "Bot" }
}

/// The account GitHub shows for a deleted one.
fn ghost() -> Who {
    who(10_137, "ghost")
}

fn mannequin() -> Who {
    Who { id: 9_990_009, login: "octo--import".into(), kind: "Mannequin" }
}

/// A `user` object as GitHub writes one.
fn user_of(who: &Who) -> Value {
    json!({ "login": who.login, "id": who.id, "node_id": "U_kgDOinvented", "avatar_url": format!("https://avatars.githubusercontent.com/u/{}?v=4", who.id), "gravatar_id": "", "url": format!("https://api.github.com/users/{}", who.login), "html_url": format!("https://github.com/{}", who.login), "type": who.kind, "site_admin": false })
}

/// A comment or a review: who, when, and their association.
#[derive(Clone, Debug)]
struct Said {
    who: Who,
    at: i64,
    association: &'static str,
}

fn said(who: Who, ago: i64) -> Said {
    let association = if who.kind == "Mannequin" { "MANNEQUIN" } else { "CONTRIBUTOR" };
    Said { who, at: NOW - ago, association }
}

/// A public profile the stand-in holds.
#[derive(Clone, Debug)]
struct Profile {
    who: Who,
    name: Option<&'static str>,
    company: Option<&'static str>,
    email: Option<&'static str>,
}

impl Profile {
    /// "Get a user", as GitHub's documentation writes it.
    fn json(&self) -> Value {
        let mut v = user_of(&self.who);
        for (key, value) in [("name", json!(self.name)), ("company", json!(self.company)), ("blog", json!("https://example.org")), ("location", json!("Example City")), ("email", json!(self.email)), ("hireable", Value::Null), ("bio", json!("An invented biography.")), ("twitter_username", Value::Null), ("public_repos", json!(2)), ("followers", json!(1)), ("created_at", json!("2020-01-01T00:00:00Z"))] {
            v[key] = value;
        }
        v
    }
}

/// An issue or a pull request as the stand-in holds it, with why it is the account's.
#[derive(Clone, Debug)]
struct Issue {
    id: u64,
    repo: String,
    number: u64,
    pull: bool,
    title: String,
    state: &'static str,
    reason: Option<&'static str>,
    merged: bool,
    updated: i64,
    labels: Vec<String>,
    assignees: Vec<String>,
    assigned: bool,
    review: bool,
    author: bool,
    mention: bool,
    opener: Who,
    comments: Vec<Said>,
    reviews: Vec<Said>,
}

fn issue(id: u64, repo: &str, number: u64, pull: bool) -> Issue {
    Issue {
        id,
        repo: repo.into(),
        number,
        pull,
        title: format!("Invented {} {number}", if pull { "change" } else { "issue" }),
        state: "open",
        reason: None,
        merged: false,
        updated: NOW - 2 * DAY,
        labels: vec!["bug".into()],
        assignees: Vec::new(),
        assigned: false,
        review: false,
        author: false,
        mention: false,
        opener: reporter(),
        comments: Vec::new(),
        reviews: Vec::new(),
    }
}

impl Issue {
    fn assigned(mut self) -> Self {
        self.assigned = true;
        self.assignees = vec![LOGIN.into()];
        self
    }
    fn review(mut self) -> Self {
        self.review = true;
        self
    }
    fn author(mut self) -> Self {
        self.author = true;
        self.opener = me();
        self
    }
    fn commented(mut self, said: Said) -> Self {
        self.comments.push(said);
        self
    }
    fn reviewed(mut self, said: Said) -> Self {
        self.reviews.push(said);
        self
    }
    fn mention(mut self) -> Self {
        self.mention = true;
        self
    }
    /// Closed `ago` seconds ago, with GitHub's reason.
    fn closed(&mut self, reason: Option<&'static str>, merged: bool, ago: i64) {
        self.state = "closed";
        self.reason = reason;
        self.merged = merged;
        self.updated = NOW - ago;
    }

    fn page(&self) -> String {
        format!("https://github.com/{}/{}/{}", self.repo, if self.pull { "pull" } else { "issues" }, self.number)
    }

    /// GitHub's issue object, as its REST documentation writes it.
    fn json(&self) -> Value {
        let api = format!("https://api.github.com/repos/{}/issues/{}", self.repo, self.number);
        let at = sioul_extension::ical::rfc3339;
        let mut v = json!({
            "url": api,
            "repository_url": format!("https://api.github.com/repos/{}", self.repo),
            "labels_url": format!("{api}/labels{{/name}}"),
            "comments_url": format!("{api}/comments"),
            "events_url": format!("{api}/events"),
            "html_url": self.page(),
            "id": self.id,
            "node_id": format!("I_kwDOinvented{}", self.id),
            "number": self.number,
            "title": self.title,
            "user": user_of(&self.opener),
            "labels": self.labels.iter().enumerate().map(|(i, name)| json!({ "id": 9000 + i, "node_id": "LA_kwDOinvented", "url": format!("https://api.github.com/repos/{}/labels/{i}", self.repo), "name": name, "color": "d73a4a", "default": false, "description": null })).collect::<Vec<_>>(),
            "state": self.state,
            "locked": false,
            "assignee": self.assignees.first().map(|login| user_of(&who(ACCOUNT, login))),
            "assignees": self.assignees.iter().map(|login| user_of(&who(ACCOUNT, login))).collect::<Vec<_>>(),
            "milestone": null,
            "comments": 0,
            "created_at": at(self.updated - 10 * DAY),
            "updated_at": at(self.updated),
            "closed_at": if self.state == "closed" { json!(at(self.updated)) } else { Value::Null },
            "author_association": "CONTRIBUTOR",
            "active_lock_reason": null,
            "body": "Invented for tests.",
            "timeline_url": format!("{api}/timeline"),
            "performed_via_github_app": null,
            "state_reason": self.reason,
        });
        if self.pull {
            v["draft"] = json!(false);
            v["pull_request"] = json!({ "url": format!("https://api.github.com/repos/{}/pulls/{}", self.repo, self.number), "html_url": self.page(), "diff_url": format!("{}.diff", self.page()), "patch_url": format!("{}.patch", self.page()), "merged_at": if self.merged { json!(at(self.updated)) } else { Value::Null } });
        }
        v
    }

    /// "List issue comments" (`since`, ascending), as GitHub writes them.
    fn comments_json(&self, since: i64) -> Vec<Value> {
        let api = format!("https://api.github.com/repos/{}/issues", self.repo);
        self.comments
            .iter()
            .enumerate()
            .filter(|(_, c)| c.at >= since)
            .map(|(i, c)| {
                let id = self.id * 100 + i as u64;
                json!({ "url": format!("{api}/comments/{id}"), "html_url": format!("{}#issuecomment-{id}", self.page()), "issue_url": format!("{api}/{}", self.number), "id": id, "node_id": "IC_kwDOinvented", "user": user_of(&c.who), "created_at": sioul_extension::ical::rfc3339(c.at), "updated_at": sioul_extension::ical::rfc3339(c.at), "author_association": c.association, "body": "Invented words of a comment.", "performed_via_github_app": null })
            })
            .collect()
    }

    /// "List reviews for a pull request", as GitHub writes them.
    fn reviews_json(&self) -> Vec<Value> {
        self.reviews
            .iter()
            .enumerate()
            .map(|(i, r)| json!({ "id": self.id * 100 + i as u64, "node_id": "PRR_kwDOinvented", "user": user_of(&r.who), "body": "Invented words of a review.", "state": "APPROVED", "html_url": format!("{}#pullrequestreview-{i}", self.page()), "pull_request_url": format!("https://api.github.com/repos/{}/pulls/{}", self.repo, self.number), "author_association": r.association, "submitted_at": sioul_extension::ical::rfc3339(r.at), "commit_id": "0000000000000000000000000000000000000000" }))
            .collect()
    }

    /// Whether a search's qualifiers find it, as GitHub reads them.
    fn found_by(&self, query: &str) -> bool {
        query.split(' ').all(|word| match word {
            "is:open" => self.state == "open",
            "is:closed" => self.state == "closed",
            "is:issue" => !self.pull,
            "is:pr" => self.pull,
            "assignee:@me" => self.assigned,
            "user-review-requested:@me" => self.review,
            "author:@me" => self.author,
            "mentions:@me" => self.mention,
            "involves:@me" => self.assigned || self.author || self.mention,
            "archived:false" => true,
            w if w.starts_with("updated:>=") => {
                let day = &w["updated:>=".len()..];
                let (y, m, d) = (day[0..4].parse().unwrap(), day[5..7].parse().unwrap(), day[8..10].parse().unwrap());
                self.updated >= sioul_extension::ical::days(y, m, d) * DAY
            }
            // A range, both ends counted: a day, then a time as GitHub documents it (`+00:00`).
            w if w.starts_with("updated:") && w.contains("..") => {
                let (from, to) = w["updated:".len()..].split_once("..").unwrap();
                let (y, m, d) = (from[0..4].parse().unwrap(), from[5..7].parse().unwrap(), from[8..10].parse().unwrap());
                let to = crate::items::seconds(&to.replace("+00:00", "Z")).unwrap_or_else(|| panic!("a time GitHub's search reads: {to}"));
                self.updated >= sioul_extension::ical::days(y, m, d) * DAY && self.updated <= to
            }
            other => panic!("a qualifier the stand-in does not know: {other}"),
        })
    }
}

/// What GitHub holds and how it answers, as each test sets it.
#[derive(Default)]
struct Hub {
    issues: Vec<Issue>,
    profiles: Vec<Profile>,
    /// Issues transferred: from (repo, number) to (repo, number).
    moved: Vec<((String, u64), (String, u64))>,
    /// Issues deleted: GET answers 404.
    deleted: Vec<(String, u64)>,
    /// From this request on (counted by the hub, from 1), GitHub refuses: the primary limit spent.
    limit_from: Option<usize>,
    /// From this request on, a secondary limit with `retry-after`.
    retry_from: Option<usize>,
    /// Searches whose words hold this answer with `incomplete_results: true`.
    incomplete: Vec<&'static str>,
    /// Searches whose words hold this answer a `total_count` past GitHub's 1,000.
    beyond: Vec<&'static str>,
    /// Requests answered.
    count: usize,
}

impl Hub {
    fn headers(&self, status: u16, body: &str, etag: bool) -> Answer {
        let mut answer = Answer::new(status, body);
        answer.headers = vec![("x-ratelimit-limit".into(), "5000".into()), ("x-ratelimit-remaining".into(), (5000 - self.count).to_string()), ("x-ratelimit-reset".into(), (NOW + 1800).to_string())];
        if etag {
            let hash = body.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3));
            answer.headers.push(("etag".into(), format!("W/\"{hash:016x}\"")));
        }
        answer
    }

    fn answer(&mut self, request: &Request) -> Answer {
        self.count += 1;
        assert_eq!(request.method, "GET", "the extension only reads: {}", request.url);
        assert_eq!(request.body, None);
        let header = |name: &str| request.headers.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.clone());
        assert_eq!(header("Accept").as_deref(), Some("application/vnd.github+json"));
        assert_eq!(header("X-GitHub-Api-Version").as_deref(), Some("2022-11-28"));
        assert_eq!(header("User-Agent").as_deref(), Some("Sioul-extension-github/0.1.0"), "the extension names itself, nothing of the device");
        if self.limit_from.is_some_and(|from| self.count >= from) {
            let mut refused = Answer::new(403, r#"{"message":"API rate limit exceeded for user ID 9990001.","documentation_url":"https://docs.github.com/rest/overview/rate-limits-for-the-rest-api"}"#);
            refused.headers = vec![("x-ratelimit-limit".into(), "5000".into()), ("x-ratelimit-remaining".into(), "0".into()), ("x-ratelimit-reset".into(), (NOW + 1800).to_string())];
            return refused;
        }
        if self.retry_from.is_some_and(|from| self.count >= from) {
            let mut refused = Answer::new(403, r#"{"message":"You have exceeded a secondary rate limit. Please wait a few minutes before you try again."}"#);
            refused.headers = vec![("retry-after".into(), "120".into())];
            return refused;
        }
        if header("Authorization") != Some(format!("Bearer {TOKEN}")) {
            return self.headers(401, r#"{"message":"Bad credentials","documentation_url":"https://docs.github.com/rest","status":"401"}"#, false);
        }
        let validator = header("If-None-Match");
        let fresh = |hub: &Hub, body: String| {
            let answer = hub.headers(200, &body, true);
            if validator.is_some() && answer.header("etag").map(str::to_string) == validator { hub.headers(304, "", true) } else { answer }
        };
        let after_host = request.url.strip_prefix("https://api.github.com").expect("api.github.com only");
        let path = after_host.split('?').next().unwrap();
        if path == "/user" {
            return fresh(self, recorded("user.json"));
        }
        if path == "/search/issues" {
            let query = url::query_value(&request.url, "q").unwrap();
            if !(query.contains("is:issue") ^ query.contains("is:pr")) {
                return self.headers(422, r#"{"message":"Validation Failed","errors":[{"message":"Query must include 'is:issue' or 'is:pull-request'","resource":"Search","field":"q","code":"invalid"}]}"#, false);
            }
            let asked = |name: &str| url::query_value(&request.url, name);
            assert_eq!((asked("sort").as_deref(), asked("order").as_deref(), asked("per_page").as_deref()), (Some("updated"), Some("desc"), Some("100")));
            let page: usize = asked("page").unwrap().parse().unwrap();
            let mut all: Vec<&Issue> = self.issues.iter().filter(|i| i.found_by(&query)).collect();
            all.sort_by(|a, b| b.updated.cmp(&a.updated).then(b.id.cmp(&a.id)));
            let total = if self.beyond.iter().any(|w| query.contains(w)) { 1_200 } else { all.len() };
            let items: Vec<Value> = all
                .iter()
                .skip((page - 1) * 100)
                .take(100)
                .map(|i| {
                    let mut v = i.json();
                    v["score"] = json!(1.0);
                    v
                })
                .collect();
            let incomplete = self.incomplete.iter().any(|w| query.contains(w));
            // GitHub's search answers carry no validator.
            let mut answer = self.headers(200, &json!({ "total_count": total, "incomplete_results": incomplete, "items": items }).to_string(), false);
            answer.headers.push(("cache-control".into(), "no-cache".into()));
            return answer;
        }
        let parts: Vec<&str> = path.trim_start_matches('/').split('/').collect();
        let page_of = |list: Vec<Value>| -> String {
            let page: usize = url::query_value(&request.url, "page").map(|p| p.parse().unwrap()).unwrap_or(1);
            assert_eq!(url::query_value(&request.url, "per_page").as_deref(), Some("100"));
            Value::Array(list.into_iter().skip((page - 1) * 100).take(100).collect()).to_string()
        };
        match parts.as_slice() {
            ["users", login] => {
                return match self.profiles.iter().find(|p| p.who.login == *login) {
                    Some(profile) => fresh(self, profile.json().to_string()),
                    None => self.headers(404, r#"{"message":"Not Found","status":"404"}"#, false),
                };
            }
            ["repos", owner, name, "issues", n, "comments"] => {
                let since = url::query_value(&request.url, "since").expect("comments are read since a time");
                let since = crate::items::seconds(&since).expect("since as GitHub writes a time");
                let list = self.issues.iter().find(|i| i.repo == format!("{owner}/{name}") && i.number.to_string() == *n).map(|i| i.comments_json(since)).unwrap_or_default();
                return fresh(self, page_of(list));
            }
            ["repos", owner, name, "pulls", n, "reviews"] => {
                let list = self.issues.iter().find(|i| i.pull && i.repo == format!("{owner}/{name}") && i.number.to_string() == *n).map(Issue::reviews_json).unwrap_or_default();
                return fresh(self, page_of(list));
            }
            _ => {}
        }
        let (repo, number) = match parts.as_slice() {
            ["repos", owner, name, "issues", n] => (format!("{owner}/{name}"), n.parse::<u64>().unwrap()),
            ["repositories", "900000009001", "issues", n] => {
                let number = n.parse::<u64>().unwrap();
                (self.moved.iter().find(|(_, (_, to))| *to == number).unwrap().1.0.clone(), number)
            }
            _ => panic!("not a request GitHub's stand-in knows: {}", request.url),
        };
        if let Some((_, (_, to))) = self.moved.iter().find(|((r, n), _)| *r == repo && *n == number) {
            let mut moved = self.headers(301, r#"{"message":"Moved Permanently","documentation_url":"https://docs.github.com/rest/issues/issues#get-an-issue"}"#, false);
            moved.headers.push(("location".into(), format!("https://api.github.com/repositories/900000009001/issues/{to}")));
            return moved;
        }
        if self.deleted.contains(&(repo.clone(), number)) {
            return self.headers(404, r#"{"message":"Not Found","documentation_url":"https://docs.github.com/rest/issues/issues#get-an-issue","status":"404"}"#, false);
        }
        match self.issues.iter().find(|i| i.repo == repo && i.number == number) {
            Some(issue) => fresh(self, issue.json().to_string()),
            None => self.headers(404, r#"{"message":"Not Found","status":"404"}"#, false),
        }
    }
}

/// A stand-in of Sioul on a stand-in of GitHub.
fn stand_in(hub: &Rc<RefCell<Hub>>) -> StandIn {
    let mut host = StandIn::new(NOW);
    host.hosts = manifest_list(&entry(), "hosts");
    let shared = Rc::clone(hub);
    host.web = Box::new(move |request| shared.borrow_mut().answer(request));
    host
}

/// Signed in as the invented account, as `sign-in` keeps it.
fn signed_in(host: &mut StandIn) {
    host.secret = Some(json!({ "t": TOKEN, "l": LOGIN, "i": ACCOUNT }).to_string());
}

/// The usual account: an issue and a pull request assigned, a review asked,
/// an issue opened and mentioning, an issue both assigned and mentioning;
/// opened by `octo--reporter` (but the one opened by the account), commented
/// on by `octo--commenter`, a bot, a mannequin, the account itself and
/// `octo--reporter`, reviewed by `octo--reviewer`.
fn usual() -> Rc<RefCell<Hub>> {
    let hub = Hub {
        issues: vec![
            issue(7_000_012, "octo--org/project", 12, false).assigned().commented(said(commenter(), 3 * DAY)).commented(said(bot(), 2 * DAY)).commented(said(me(), 2 * DAY)),
            issue(7_000_013, "octo--org/project", 13, true).assigned(),
            issue(7_000_020, "octo--org/tools", 20, true).review().reviewed(said(reviewer(), 2 * DAY)).commented(said(mannequin(), 5 * DAY)),
            issue(7_000_030, "octo--org/tools", 30, false).author().mention().commented(said(reporter(), 4 * DAY)),
            issue(7_000_040, "octo--org/project", 40, false).assigned().mention().commented(said(ghost(), DAY)),
        ],
        profiles: vec![
            Profile { who: reporter(), name: Some("Octo Reporter"), company: Some("@example"), email: Some("octo--reporter@example.org") },
            Profile { who: commenter(), name: None, company: None, email: None },
            Profile { who: reviewer(), name: Some("Octo Reviewer"), company: None, email: Some("9990003+octo--reviewer@users.noreply.github.com") },
            Profile { who: bot(), name: None, company: None, email: None },
            Profile { who: mannequin(), name: Some("An imported account"), company: None, email: None },
            Profile { who: me(), name: Some("Octo Dev"), company: Some("Example"), email: Some("octo--dev@example.org") },
        ],
        ..Hub::default()
    };
    Rc::new(RefCell::new(hub))
}

/// The requests about tasks: none about people (comments, reviews, profiles).
fn about_tasks(host: &StandIn) -> Vec<&Request> {
    host.asked.iter().filter(|r| !r.url.contains("/comments") && !r.url.contains("/reviews") && !r.url.contains("/users/")).collect()
}

/// The items asked for by their number.
fn by_number(host: &StandIn) -> Vec<&str> {
    about_tasks(host).into_iter().map(|r| r.url.as_str()).filter(|u| u.contains("/repos/") || u.contains("/repositories/")).collect()
}

/// The people of the reply, by id.
fn people(reply: &Value) -> Vec<String> {
    reply["contacts"][0]["people"].as_array().unwrap_or_else(|| panic!("no people: {reply}")).iter().map(|p| p["id"].as_str().unwrap().to_string()).collect()
}

fn profiles_asked(host: &StandIn) -> Vec<&str> {
    host.asked.iter().map(|r| r.url.as_str()).filter(|u| u.contains("/users/")).collect()
}

/// A set of the reply, by id.
fn set<'a>(reply: &'a Value, id: &str) -> &'a Value {
    reply["tasks"].as_array().unwrap_or_else(|| panic!("no tasks: {reply}")).iter().find(|s| s["id"] == id).unwrap_or_else(|| panic!("no set {id}: {reply}"))
}

/// The ids of a set's items.
fn ids(reply: &Value, set_id: &str) -> Vec<String> {
    set(reply, set_id)["items"].as_array().unwrap().iter().map(|i| i["id"].as_str().unwrap().to_string()).collect()
}

/// One item of a set.
fn item<'a>(reply: &'a Value, set_id: &str, id: &str) -> &'a Value {
    set(reply, set_id)["items"].as_array().unwrap().iter().find(|i| i["id"] == id).unwrap_or_else(|| panic!("{id} not in {set_id}: {reply}"))
}

fn searches(host: &StandIn) -> usize {
    host.asked.iter().filter(|r| r.url.contains("/search/issues")).count()
}

fn memo(host: &StandIn) -> Value {
    serde_json::from_str(host.memo.as_ref().expect("a memo")).unwrap()
}

// ---------------------------------------------------------------- the sign-in

#[test]
fn the_sign_in_checks_the_token_and_keeps_it_with_the_account_never_in_the_log() {
    let hub = usual();
    let mut host = stand_in(&hub);
    let reply = host.sign_in_with::<GitHub>("en", None, &[("token", &format!("  {TOKEN}\n"))]);
    assert_eq!(reply, json!({ "signed_in": true }), "{:?}", host.log);
    let kept: Value = serde_json::from_str(host.secret.as_ref().unwrap()).unwrap();
    assert_eq!(kept, json!({ "t": TOKEN, "l": LOGIN, "i": ACCOUNT }), "the token, trimmed, with the account's login and number; nothing else of the profile");
    assert!(host.secret.as_ref().unwrap().len() <= 2400);
    assert_eq!(host.asked.iter().map(|r| r.url.as_str()).collect::<Vec<_>>(), ["https://api.github.com/user"], "one request");
    assert!(host.hidden.iter().any(|h| h == TOKEN), "the token is hidden");
    assert!(!host.log_shows(TOKEN) && !host.log.iter().any(|l| l.contains("invented-access-token")), "{:?}", host.log);
}

#[test]
fn a_refused_token_is_a_sign_in_problem_and_its_words_never_hold_it() {
    let hub = usual();
    let mut host = stand_in(&hub);
    let wrong = "invented-access-token-refused-in-tests-00000000000000";
    let reply = host.sign_in_with::<GitHub>("en", None, &[("token", wrong)]);
    assert_eq!(reply["problem"]["kind"], "sign-in", "{reply}");
    assert!(!reply.to_string().contains(wrong), "{reply}");
    assert_eq!(host.secret, None, "nothing kept");
    assert!(!host.log.iter().any(|l| l.contains(wrong)), "{:?}", host.log);
    // Nothing pasted, or what cannot be a token: refused before any request.
    for nothing in [vec![], vec![("token", "   ")], vec![("token", "invented token with a space")], vec![("token", "invented-token-\u{e9}")]] {
        let mut host = stand_in(&hub);
        let reply = host.sign_in_with::<GitHub>("en", None, &nothing);
        assert_eq!((reply["problem"]["kind"].as_str(), host.asked.len()), (Some("sign-in"), 0), "{nothing:?}");
    }
    // A token refused at a refresh: a sign-in problem, no task, the memo left as it is, the token marked.
    let mut host = stand_in(&hub);
    host.secret = Some(json!({ "t": wrong, "l": LOGIN, "i": ACCOUNT }).to_string());
    host.memo = Some("kept".into());
    let reply = host.refresh::<GitHub>("en");
    assert_eq!((reply["problem"]["kind"].as_str(), reply.get("tasks"), reply.get("memo")), (Some("sign-in"), None, None), "{reply}");
    assert_eq!(host.memo.as_deref(), Some("kept"));
    assert!(!host.log.iter().any(|l| l.contains(wrong)) && !reply.to_string().contains(wrong));
    assert_eq!(serde_json::from_str::<Value>(host.secret.as_ref().unwrap()).unwrap(), json!({ "t": wrong, "l": LOGIN, "i": ACCOUNT, "x": true }));
    // Never sent again: the next refresh asks nothing, and says sign-in again.
    host.asked.clear();
    let again = host.refresh::<GitHub>("en");
    assert_eq!((again["problem"]["kind"].as_str(), host.asked.len()), (Some("sign-in"), 0));
    // A new sign-in writes a new token, unmarked; refreshes ask again.
    host.sign_in_with::<GitHub>("en", None, &[("token", TOKEN)]);
    assert_eq!(serde_json::from_str::<Value>(host.secret.as_ref().unwrap()).unwrap().get("x"), None);
    assert_eq!(host.refresh::<GitHub>("en")["problem"], Value::Null);
    // No sign-in kept.
    let mut host = stand_in(&hub);
    assert_eq!(host.refresh::<GitHub>("en")["problem"]["kind"], "sign-in");
}

#[test]
fn a_managed_account_s_login_signs_in() {
    // An enterprise's managed account: its login ends with `_` and the enterprise's code.
    let mut host = StandIn::new(NOW);
    host.hosts = manifest_list(&entry(), "hosts");
    host.web = Box::new(|_| Answer::new(200, recorded("user.json").replace("\"login\": \"octo--dev\"", "\"login\": \"octo--dev_octo\"")));
    assert_eq!(host.sign_in_with::<GitHub>("en", None, &[("token", TOKEN)]), json!({ "signed_in": true }), "{:?}", host.log);
    let kept: Value = serde_json::from_str(host.secret.as_ref().unwrap()).unwrap();
    assert_eq!(kept["l"], "octo--dev_octo");
}

// ---------------------------------------------------------------- the four sets

#[test]
fn a_first_run_hands_four_sets_strongest_first_each_item_with_its_addresses() {
    let hub = usual();
    let mut host = stand_in(&hub);
    signed_in(&mut host);
    let reply = host.refresh::<GitHub>("en");
    assert_eq!(reply["problem"], Value::Null, "{:?}", host.log);
    let sets: Vec<(&str, &str, bool)> = reply["tasks"].as_array().unwrap().iter().map(|s| (s["id"].as_str().unwrap(), s["name"].as_str().unwrap(), s["whole"].as_bool().unwrap())).collect();
    assert_eq!(sets, [("assigned", "Assigned to you", true), ("reviews", "Reviews asked of you", true), ("authored", "Opened by you", true), ("mentioned", "Mentioning you", true)]);
    assert_eq!(ids(&reply, "assigned"), ["7000040", "7000012", "7000013"], "issues then pull requests, each by GitHub's own number");
    assert_eq!(ids(&reply, "reviews"), ["7000020"]);
    assert_eq!(ids(&reply, "authored"), ["7000030"]);
    assert_eq!(ids(&reply, "mentioned"), ["7000040", "7000030"]);
    // The issue both assigned and mentioning is the same item in both sets, with its strongest reason.
    assert_eq!(item(&reply, "mentioned", "7000040"), item(&reply, "assigned", "7000040"));
    assert_eq!(item(&reply, "mentioned", "7000040")["why"], "assigned");
    assert_eq!(item(&reply, "mentioned", "7000030")["why"], "authored");
    assert_eq!(
        item(&reply, "assigned", "7000012"),
        &json!({
            "id": "7000012",
            "title": "Invented issue 12",
            "address": "https://github.com/octo--org/project/issues/12",
            "also": ["https://github.com/octo--org/project/pull/12"],
            "state": "open",
            "updated": "2026-11-20T10:00:00Z",
            "labels": ["bug"],
            "assigned": ["octo--dev"],
            "context": "octo--org/project",
            "why": "assigned",
            "area": "work"
        })
    );
    let pull = item(&reply, "reviews", "7000020");
    assert_eq!((pull["address"].as_str(), pull["also"][0].as_str(), pull["why"].as_str()), (Some("https://github.com/octo--org/tools/pull/20"), Some("https://github.com/octo--org/tools/issues/20"), Some("review")));
    // Seven searches, and a first run's three of what closed; each item's address is GitHub's own html_url.
    assert_eq!((about_tasks(&host).len(), searches(&host)), (10, 10), "{:?}", host.asked.iter().map(|r| &r.url).collect::<Vec<_>>());
    for i in &hub.borrow().issues {
        assert!(reply["tasks"].to_string().contains(&format!("\"address\":\"{}\"", i.json()["html_url"].as_str().unwrap())), "{}", i.page());
    }
    // In French, the sets' names in French; their ids the same.
    let mut host = stand_in(&hub);
    signed_in(&mut host);
    let reply = host.refresh::<GitHub>("fr");
    let names: Vec<(&str, &str)> = reply["tasks"].as_array().unwrap().iter().map(|s| (s["id"].as_str().unwrap(), s["name"].as_str().unwrap())).collect();
    assert_eq!(names, [("assigned", "Qui vous sont confiés"), ("reviews", "Relectures demandées"), ("authored", "Ouverts par vous"), ("mentioned", "Qui vous mentionnent")]);
}

#[test]
fn a_recorded_search_page_reads_as_github_writes_it() {
    let page: Value = serde_json::from_str(&recorded("search-issues.json")).unwrap();
    let item = crate::items::read(&page["items"][0]).unwrap();
    assert_eq!((item.id.as_str(), item.repo.as_str(), item.number, item.pull, item.title.as_str()), ("7000012", "octo--org/project", 12, false, "Crash when exporting"));
    assert_eq!((item.labels.clone(), item.assigned.clone(), item.updated.as_str()), (vec!["bug".to_string()], vec!["octo--dev".to_string()], "2026-11-20T10:00:00Z"));
    assert_eq!(item.address(), page["items"][0]["html_url"].as_str().unwrap(), "the address is GitHub's html_url");
}

#[test]
fn a_second_run_reads_the_seven_searches_whole_and_asks_nothing_more() {
    let hub = usual();
    let mut host = stand_in(&hub);
    signed_in(&mut host);
    let first = host.refresh::<GitHub>("en");
    let kept = host.memo.clone().expect("a memo");
    assert!(sioul_extension::memo_weight(&kept) <= crate::memo::BUDGET);
    for never in [TOKEN, "Invented for tests", "Invented issue", "bug", "octo--reporter", "Octo Reporter"] {
        assert!(!kept.contains(never), "the memo keeps no word: {never}");
    }
    host.asked.clear();
    let second = host.refresh::<GitHub>("en");
    assert_eq!(second["tasks"], first["tasks"], "the same sets, the same items");
    assert_eq!(host.asked.len(), 7, "the seven searches, each read whole (GitHub gives them no validator), nothing else");
    assert!(host.asked.iter().all(|r| !r.headers.iter().any(|(n, _)| n == "If-None-Match")));
    assert!(host.log.iter().any(|l| l.contains("7 request(s), 7 of them searches")), "nothing asked of the people either: {:?}", host.log);
    // A memo another account left is none: everything is asked afresh, nothing of it handed.
    host.memo = Some(kept.replace(&format!("\"a\":{ACCOUNT}"), "\"a\":1"));
    host.asked.clear();
    let third = host.refresh::<GitHub>("en");
    assert!(host.asked.iter().all(|r| !r.headers.iter().any(|(n, _)| n == "If-None-Match")));
    assert_eq!(third["tasks"], first["tasks"]);
    assert_eq!(memo(&host)["a"], json!(ACCOUNT));
}

// ---------------------------------------------------------------- what left a set

/// Runs once, changes GitHub as `change` says, and runs again: the stand-in and the second reply.
fn after(hub: &Rc<RefCell<Hub>>, change: impl FnOnce(&mut Hub)) -> (StandIn, Value) {
    let mut host = stand_in(hub);
    signed_in(&mut host);
    let first = host.refresh::<GitHub>("en");
    assert_eq!(first["problem"], Value::Null, "{first}");
    change(&mut hub.borrow_mut());
    host.asked.clear();
    host.log.clear();
    let reply = host.refresh::<GitHub>("en");
    (host, reply)
}

fn issue_mut(hub: &mut Hub, id: u64) -> &mut Issue {
    hub.issues.iter_mut().find(|i| i.id == id).unwrap()
}

#[test]
fn an_issue_closed_as_completed_is_handed_done_once_found_by_the_closures_search() {
    let hub = usual();
    let (mut host, reply) = after(&hub, |hub| issue_mut(hub, 7_000_012).closed(Some("completed"), false, 600));
    let done = item(&reply, "assigned", "7000012");
    assert_eq!((done["state"].as_str(), done["closed"].as_str()), (Some("done"), Some("2026-11-22T09:50:00Z")));
    assert_eq!(set(&reply, "assigned")["whole"], true);
    let closures: Vec<String> = host.asked.iter().filter(|r| r.url.contains("is%3Aclosed")).map(|r| url::query_value(&r.url, "q").unwrap()).collect();
    assert_eq!(closures, ["is:closed is:issue involves:@me archived:false updated:>=2026-11-21"], "one search, of issues, since the day before the last full read");
    assert!(by_number(&host).is_empty(), "nothing asked by number");
    // Handed once: the next run says nothing more of it.
    let again = host.refresh::<GitHub>("en");
    assert!(!ids(&again, "assigned").contains(&"7000012".to_string()));
    assert_eq!(set(&again, "assigned")["whole"], true);
}

#[test]
fn closed_as_not_planned_a_duplicate_or_unmerged_is_dropped_merged_is_done() {
    for (id, reason, merged, word) in [(7_000_012, Some("not_planned"), false, "dropped"), (7_000_012, Some("duplicate"), false, "dropped"), (7_000_013, None, true, "done"), (7_000_013, None, false, "dropped")] {
        let hub = usual();
        let (_, reply) = after(&hub, |hub| issue_mut(hub, id).closed(reason, merged, 600));
        assert_eq!(item(&reply, "assigned", &id.to_string())["state"], word, "{reason:?} merged {merged}");
    }
}

#[test]
fn a_review_no_longer_listed_is_asked_for_by_number_found_closed_then_another_found_gone() {
    // A pull request whose review was asked, merged since: the closures' search (involves:) does not find it, its number does.
    let hub = usual();
    let (host, reply) = after(&hub, |hub| {
        let pr = issue_mut(hub, 7_000_020);
        pr.closed(None, true, 7_200);
        pr.review = false;
    });
    assert_eq!(item(&reply, "reviews", "7000020")["state"], "done");
    assert!(host.asked.iter().any(|r| r.url == "https://api.github.com/repos/octo--org/tools/issues/20"), "asked by its number");
    assert_eq!(set(&reply, "reviews")["whole"], true);
    // Another, deleted: 404, left out of a whole set, so that Sioul lets its task go.
    let hub = usual();
    let (_, reply) = after(&hub, |hub| {
        hub.issues.retain(|i| i.id != 7_000_020);
        hub.deleted.push(("octo--org/tools".into(), 20));
    });
    assert_eq!((ids(&reply, "reviews").len(), set(&reply, "reviews")["whole"].as_bool()), (0, Some(true)));
}

#[test]
fn an_item_still_open_but_no_longer_listed_waits_an_hour_then_is_let_go() {
    // The review given ten minutes ago: GitHub's search may lag, so it is handed as it is.
    let hub = usual();
    let (mut host, reply) = after(&hub, |hub| {
        let pr = issue_mut(hub, 7_000_020);
        pr.review = false;
        pr.updated = NOW - 600;
    });
    assert_eq!(item(&reply, "reviews", "7000020")["state"], "open");
    // An hour later, still open and still not listed: left out, the set whole.
    host.now = NOW + 2 * 3600;
    let later = host.refresh::<GitHub>("en");
    assert_eq!((ids(&later, "reviews").len(), set(&later, "reviews")["whole"].as_bool()), (0, Some(true)));
    // Unassigned but still mentioning: no longer in the first set, still in the last, nothing asked by number.
    let hub = usual();
    let (host, reply) = after(&hub, |hub| {
        let i = issue_mut(hub, 7_000_040);
        i.assigned = false;
        i.assignees.clear();
    });
    assert!(!ids(&reply, "assigned").contains(&"7000040".to_string()));
    assert_eq!(item(&reply, "mentioned", "7000040")["why"], "mentioned");
    assert!(by_number(&host).is_empty() && !host.asked.iter().any(|r| r.url.contains("is%3Aclosed")));
}

#[test]
fn a_transferred_issue_is_followed_and_keeps_its_old_addresses_to_bind_by() {
    // Transferred to octo--org/moved as #5: still assigned, found by the search at its new place.
    let hub = usual();
    let (host, reply) = after(&hub, |hub| {
        let old = issue_mut(hub, 7_000_012);
        old.repo = "octo--org/moved".into();
        old.number = 5;
        old.id = 7_000_105;
        old.updated = NOW - 300;
        hub.moved.push((("octo--org/project".into(), 12), ("octo--org/moved".into(), 5)));
    });
    let moved = item(&reply, "assigned", "7000105");
    assert_eq!(moved["address"], "https://github.com/octo--org/moved/issues/5");
    assert_eq!(moved["also"], json!(["https://github.com/octo--org/moved/pull/5", "https://github.com/octo--org/project/issues/12", "https://github.com/octo--org/project/pull/12"]), "the old addresses bind the task already there");
    assert!(!ids(&reply, "assigned").contains(&"7000012".to_string()));
    assert_eq!(by_number(&host), ["https://api.github.com/repos/octo--org/project/issues/12", "https://api.github.com/repositories/900000009001/issues/5"], "the redirect followed once");
    // Transferred and merged there meanwhile: handed done, with the old addresses.
    let hub = usual();
    let (_, reply) = after(&hub, |hub| {
        let old = issue_mut(hub, 7_000_013);
        old.repo = "octo--org/moved".into();
        old.number = 6;
        old.id = 7_000_106;
        old.closed(None, true, 4_000);
        hub.moved.push((("octo--org/project".into(), 13), ("octo--org/moved".into(), 6)));
    });
    let closed = item(&reply, "assigned", "7000106");
    assert_eq!((closed["state"].as_str(), closed["also"][1].as_str()), (Some("done"), Some("https://github.com/octo--org/project/issues/13")));
}

// ---------------------------------------------------------------- what is not whole

#[test]
fn a_search_answered_incomplete_or_past_github_s_thousand_leaves_its_set_not_whole() {
    let hub = usual();
    hub.borrow_mut().incomplete.push("user-review-requested");
    hub.borrow_mut().beyond.push("is:issue mentions:@me");
    let mut host = stand_in(&hub);
    signed_in(&mut host);
    let reply = host.refresh::<GitHub>("en");
    let whole: Vec<bool> = reply["tasks"].as_array().unwrap().iter().map(|s| s["whole"].as_bool().unwrap()).collect();
    assert_eq!(whole, [true, false, true, false], "each set whole only when each of its searches answered in full");
    assert_eq!(ids(&reply, "reviews"), ["7000020"], "what came is still handed");
    // A review no longer listed while its search is incomplete: nothing asked of it; it stays to be asked once read in full.
    issue_mut(&mut hub.borrow_mut(), 7_000_020).review = false;
    host.asked.clear();
    let again = host.refresh::<GitHub>("en");
    assert_eq!(set(&again, "reviews")["whole"], false);
    assert!(by_number(&host).is_empty());
    assert_eq!(memo(&host)["l"]["reviews"], json!([7_000_020]), "carried until its set is read in full");
    assert_eq!(memo(&host)["f"], json!(null), "no full read yet: no closures' day");
}

#[test]
fn a_second_page_is_read_and_a_search_github_answers_422_leaves_its_set_not_whole() {
    let hub = Rc::new(RefCell::new(Hub { issues: (1..=150).map(|n| issue(8_000_000 + n, "octo--org/project", n, false).assigned()).collect(), ..Hub::default() }));
    let mut host = stand_in(&hub);
    signed_in(&mut host);
    let reply = host.refresh::<GitHub>("en");
    assert_eq!((ids(&reply, "assigned").len(), set(&reply, "assigned")["whole"].as_bool()), (150, Some(true)));
    assert_eq!(host.asked.iter().filter(|r| r.url.contains("assignee") && r.url.contains("is%3Aissue")).count(), 2, "two pages");
    assert!(sioul_extension::memo_weight(host.memo.as_ref().unwrap()) <= crate::memo::BUDGET);
    // GitHub refusing a search's words (422): its set is not whole, and the extension says it needs an update.
    let mut refused = Answer::new(422, r#"{"message":"Validation Failed","errors":[{"message":"The listed users cannot be searched."}]}"#);
    refused.headers = vec![("x-ratelimit-remaining".into(), "29".into())];
    let hub = usual();
    let mut host = stand_in(&hub);
    signed_in(&mut host);
    let shared = Rc::clone(&hub);
    host.web = Box::new(move |request| {
        if request.url.contains("mentions") {
            refused.clone()
        } else if request.url.contains("author") {
            Answer::new(503, "")
        } else {
            shared.borrow_mut().answer(request)
        }
    });
    let reply = host.refresh::<GitHub>("en");
    assert_eq!(reply["problem"]["kind"], "changed", "a refused search's words: an update is needed");
    let whole: Vec<bool> = reply["tasks"].as_array().unwrap().iter().map(|s| s["whole"].as_bool().unwrap()).collect();
    assert_eq!(whole, [true, true, false, false]);
    // Each search not read leaves its line in the log: the refused ones and the one GitHub could not answer.
    let lines: Vec<&String> = host.log.iter().filter(|l| l.contains("a search not read")).collect();
    assert_eq!(lines.len(), 4, "{:?}", host.log);
    assert!(lines.iter().any(|l| l.contains("503")) && lines.iter().any(|l| l.contains("422")));
}

// ---------------------------------------------------------------- GitHub's limits

#[test]
fn a_rate_limit_mid_run_stops_the_asking_keeps_what_was_read_and_asks_nothing_before_the_reset() {
    let hub = usual();
    let mut host = stand_in(&hub);
    signed_in(&mut host);
    let first = host.refresh::<GitHub>("en");
    let before = memo(&host);
    // The fourth request of the next run is refused: the primary limit spent.
    {
        let mut hub = hub.borrow_mut();
        let count = hub.count;
        hub.limit_from = Some(count + 4);
    }
    host.asked.clear();
    let reply = host.refresh::<GitHub>("en");
    assert_eq!(host.asked.len(), 4, "nothing asked after the refusal");
    assert_eq!(reply["problem"]["kind"], "unreachable", "two sets could not be read: said");
    let sets: Vec<(&str, usize, bool)> = reply["tasks"].as_array().unwrap().iter().map(|s| (s["id"].as_str().unwrap(), s["items"].as_array().unwrap().len(), s["whole"].as_bool().unwrap())).collect();
    assert_eq!(sets, [("assigned", 3, true), ("reviews", 1, true), ("authored", 0, false), ("mentioned", 0, false)], "what was read is handed; nothing let go of what was not");
    assert_eq!(memo(&host)["w"], json!(NOW + 1800), "no request before x-ratelimit-reset");
    assert_eq!((memo(&host)["l"].clone(), memo(&host)["i"].clone()), (before["l"].clone(), before["i"].clone()), "the sets not read keep what they listed, to be asked for once read");
    // Before the reset: not a single request.
    host.asked.clear();
    host.now = NOW + 1700;
    let waiting = host.refresh::<GitHub>("en");
    assert_eq!((waiting["problem"]["kind"].as_str(), host.asked.len()), (Some("unreachable"), 0));
    // After it, GitHub answering again: the same sets as before the limit.
    hub.borrow_mut().limit_from = None;
    host.now = NOW + 1900;
    let back = host.refresh::<GitHub>("en");
    assert_eq!((back["problem"].clone(), back["tasks"].clone()), (Value::Null, first["tasks"].clone()));
    assert!(!host.asked.is_empty());
    assert_eq!(memo(&host).get("w"), None);
}

#[test]
fn a_secondary_limit_s_retry_after_is_obeyed() {
    let hub = usual();
    hub.borrow_mut().retry_from = Some(2);
    let mut host = stand_in(&hub);
    signed_in(&mut host);
    let reply = host.refresh::<GitHub>("en");
    assert_eq!((reply["problem"]["kind"].as_str(), host.asked.len()), (Some("unreachable"), 2));
    assert_eq!(memo(&host)["w"], json!(NOW + 120));
    assert!(host.log.iter().any(|l| l.contains("rate limit")), "{:?}", host.log);
    assert_eq!((ids(&reply, "assigned"), set(&reply, "assigned")["whole"].as_bool()), (vec!["7000040".to_string(), "7000012".to_string()], Some(false)), "the issues read are handed, the set not whole");
}

#[test]
fn a_good_answer_that_was_the_last_allowed_is_kept_then_nothing_more_is_asked() {
    // The third search of a run answers in full, saying it was the last request allowed (the thirtieth search of a minute).
    let limited = |first_run: bool| {
        let hub = usual();
        let mut host = stand_in(&hub);
        signed_in(&mut host);
        if !first_run {
            // A device that already read what closed in the ninety days.
            host.memo = Some(json!({ "v": crate::memo::FORM, "a": ACCOUNT, "d": 1 }).to_string());
        }
        let shared = Rc::clone(&hub);
        host.web = Box::new(move |request| {
            let mut answer = shared.borrow_mut().answer(request);
            if request.url.contains("user-review-requested") {
                answer.headers.retain(|(name, _)| !name.starts_with("x-ratelimit"));
                answer.headers.extend([("x-ratelimit-remaining".to_string(), "0".to_string()), ("x-ratelimit-reset".to_string(), (NOW + 40).to_string()), ("x-ratelimit-resource".to_string(), "search".to_string())]);
            }
            answer
        });
        let reply = host.refresh::<GitHub>("en");
        (host, reply)
    };
    let (host, reply) = limited(false);
    assert_eq!(host.asked.len(), 3);
    assert_eq!((ids(&reply, "reviews"), set(&reply, "reviews")["whole"].as_bool()), (vec!["7000020".to_string()], Some(true)), "the answer that said so is kept");
    assert_eq!(memo(&host)["w"], json!(NOW + 40));
    assert_eq!(reply["problem"]["kind"], "unreachable");
    // A first run whose search of what closed could not be asked: what came is kept, but no set is whole
    // until that search is read (the GitHub review of 3 December 2026, M2), which the memo leaves to the next run.
    let (host, reply) = limited(true);
    assert_eq!(host.asked.len(), 3);
    assert_eq!((ids(&reply, "reviews"), set(&reply, "reviews")["whole"].as_bool()), (vec!["7000020".to_string()], Some(false)));
    assert_eq!((memo(&host)["d"].as_u64(), memo(&host)["k"].clone()), (None, json!([0, 0, 0])), "what closed: read from the newest at the next run");
}

#[test]
fn a_slow_line_stops_asking_in_time_and_people_after_two_minutes() {
    // Ten seconds a request: the searches and the first run's closures take 100 seconds; people may then be asked for 20.
    let hub = usual();
    let mut host = stand_in(&hub);
    signed_in(&mut host);
    host.tick = 10;
    let reply = host.refresh::<GitHub>("en");
    assert_eq!(searches(&host), 10);
    assert!(reply["tasks"].as_array().unwrap().iter().all(|s| s["whole"] == true));
    let about_people = host.asked.len() - about_tasks(&host).len();
    assert_eq!(about_people, 2, "two requests about people, then two minutes had passed");
    // Thirty seconds a request: no task request starts after three and a half minutes.
    let hub = usual();
    let mut host = stand_in(&hub);
    signed_in(&mut host);
    host.tick = 30;
    let reply = host.refresh::<GitHub>("en");
    assert_eq!(host.asked.len(), 7, "seven searches in 210 seconds, then nothing");
    assert_eq!(reply["problem"], Value::Null);
    assert!(host.log.iter().any(|l| l.contains("people seen")), "{:?}", host.log);
    // The first run's search of what closed did not fit: the next run makes it.
    host.tick = 0;
    host.asked.clear();
    host.refresh::<GitHub>("en");
    assert_eq!(host.asked.iter().filter(|r| r.url.contains("is%3Aclosed")).count(), 3);
    host.asked.clear();
    host.refresh::<GitHub>("en");
    assert_eq!(host.asked.iter().filter(|r| r.url.contains("is%3Aclosed")).count(), 0, "once read, never again");
}

#[test]
fn many_items_leaving_at_once_are_asked_for_twenty_a_run() {
    // Thirty reviews given two hours ago, none closed: the closures' search finds none; twenty asked by number, ten held for the next run.
    let hub = Rc::new(RefCell::new(Hub { issues: (1..=30).map(|n| issue(9_000_000 + n, "octo--org/tools", n, true).review()).collect(), ..Hub::default() }));
    let (mut host, reply) = after(&hub, |hub| {
        for pr in hub.issues.iter_mut() {
            pr.review = false;
            pr.updated = NOW - 7_200;
        }
    });
    assert_eq!(by_number(&host).len(), 20, "twenty a run");
    assert_eq!(ids(&reply, "reviews").len(), 0, "the twenty asked, open for two hours, are let go; the ten not asked cannot be said");
    assert_eq!(set(&reply, "reviews")["whole"], false, "ten held: nothing let go this run");
    assert!(host.asked.len() <= 95 && searches(&host) <= 30);
    host.asked.clear();
    let next = host.refresh::<GitHub>("en");
    assert_eq!((ids(&next, "reviews").len(), set(&next, "reviews")["whole"].as_bool()), (0, Some(true)), "the next run asks for the rest");
    assert_eq!(by_number(&host).len(), 10);
}

// ---------------------------------------------------------------- what an item may carry

#[test]
fn a_hostile_title_and_an_item_past_a_bound_are_bounded_never_the_whole_reply() {
    let hub = usual();
    {
        let mut hub = hub.borrow_mut();
        let i = issue_mut(&mut hub, 7_000_012);
        i.title = format!("\u{202E}Crash\u{0007}\r\nwhen\texporting {}", "é".repeat(300));
        i.labels = (0..40).map(|n| format!("label {n}")).collect();
        i.assignees = (0..20).map(|n| format!("octo--dev-{n}")).collect();
        issue_mut(&mut hub, 7_000_013).title = " \u{0001}\n ".into();
    }
    let mut host = stand_in(&hub);
    signed_in(&mut host);
    let reply = host.refresh::<GitHub>("en");
    let hostile = item(&reply, "assigned", "7000012");
    let title = hostile["title"].as_str().unwrap();
    assert!(title.starts_with("Crash when exporting éé") && title.chars().count() == 256, "{title}");
    assert!(!title.chars().any(|c| c.is_control() || c == '\u{202E}'));
    assert_eq!((hostile["labels"].as_array().unwrap().len(), hostile["assigned"].as_array().unwrap().len()), (32, 16));
    // A title with nothing left: the item cannot be said, and its set cannot say it is whole.
    assert!(!ids(&reply, "assigned").contains(&"7000013".to_string()));
    assert_eq!(set(&reply, "assigned")["whole"], false);
    assert_eq!(set(&reply, "reviews")["whole"], true);
}

// ---------------------------------------------------------------- the manifest

#[test]
fn every_request_goes_to_the_one_host_the_manifest_names_and_the_manifest_says_what_it_does() {
    let hub = usual();
    let mut host = stand_in(&hub);
    host.sign_in_with::<GitHub>("en", None, &[("token", TOKEN)]);
    host.refresh::<GitHub>("en");
    let entry = entry();
    assert_eq!(manifest_list(&entry, "hosts"), ["api.github.com"]);
    let hosts: BTreeSet<String> = host.asked.iter().map(|r| url::https_host(&r.url).unwrap()).collect();
    assert_eq!(hosts.into_iter().collect::<Vec<_>>(), ["api.github.com"]);
    assert!(host.asked.iter().all(|r| r.method == "GET"), "reads only");
    assert_eq!(manifest_list(&entry, "brings"), ["tasks", "contacts"], "the manifest says it brings what the reply carries");
    assert_eq!(manifest_list(&entry, "woken_by"), ["notifications@github.com"]);
    assert_eq!(manifest_list(&entry, "credentials"), ["token"]);
    let make = manifest_text(&entry, "make_token").unwrap();
    assert_eq!(make, "https://github.com/settings/personal-access-tokens/new?name=Sioul&description=Read+issues+and+pull+requests&expires_in=366&issues=read&pull_requests=read&metadata=read", "the page Sioul's own connector opened");
    let rights: Vec<(String, String)> = make.split_once('?').unwrap().1.split('&').filter_map(|pair| pair.split_once('=')).filter(|(name, _)| !["name", "description", "expires_in"].contains(name)).map(|(n, v)| (n.to_string(), v.to_string())).collect();
    assert_eq!(rights, [("issues", "read"), ("pull_requests", "read"), ("metadata", "read")].map(|(n, v)| (n.to_string(), v.to_string())), "no right beyond the three read rights");
    assert_eq!(manifest_text(&entry, "version").as_deref(), Some(env!("CARGO_PKG_VERSION")));
    assert!(manifest_text(&entry, "file").unwrap().ends_with(&format!("github-{0}/github-{0}.wasm", env!("CARGO_PKG_VERSION"))));
}

// ---------------------------------------------------------------- the people of the threads

#[test]
fn the_people_of_the_threads_come_as_one_set_let_go_bots_mannequins_and_oneself_aside() {
    let hub = usual();
    let mut host = stand_in(&hub);
    signed_in(&mut host);
    let reply = host.refresh::<GitHub>("en");
    assert_eq!(reply["problem"], Value::Null, "{:?}", host.log);
    let set = &reply["contacts"][0];
    assert_eq!((set["id"].as_str(), set["name"].as_str(), set["let_go"].as_bool()), (Some("people"), Some("People of your threads"), Some(true)));
    assert_eq!(reply["contacts"].as_array().unwrap().len(), 1);
    // The most recent first: the reviewer (two days ago), the commenter (three), the reporter (four).
    assert_eq!(people(&reply), ["9990003", "9990004", "9990002"], "each by the account's number; no bot, no mannequin, not the account itself");
    assert_eq!(
        set["people"][2],
        json!({ "id": "9990002", "name": "Octo Reporter", "emails": ["octo--reporter@example.org"], "org": "example", "profiles": ["https://github.com/octo--reporter"] }),
        "the name, the company, the public address and the profile's address: nothing else"
    );
    assert_eq!(set["people"][1], json!({ "id": "9990004", "name": "octo--commenter", "profiles": ["https://github.com/octo--commenter"] }), "no name: the login; no public address: none");
    assert_eq!(set["people"][0].get("emails"), None, "never a noreply address");
    let text = reply.to_string();
    for never in ["Invented words", "biography", "Example City", "avatars.githubusercontent", "octo--helper", "octo--import", "octo--dev@example.org", "ghost", "10137"] {
        assert!(!text.contains(never), "{never} in the reply");
    }
    // Each person's profile asked once; never the bot's, the mannequin's or the account's own.
    let mut asked = profiles_asked(&host);
    asked.sort();
    assert_eq!(asked, ["https://api.github.com/users/octo--commenter", "https://api.github.com/users/octo--reporter", "https://api.github.com/users/octo--reviewer"]);
    // Comments of the last twelve months; reviews of the pull requests only.
    let comments: Vec<&Request> = host.asked.iter().filter(|r| r.url.contains("/comments")).collect();
    assert_eq!(comments.len(), 5, "one read of each item's comments");
    assert!(comments.iter().all(|r| url::query_value(&r.url, "since").as_deref() == Some("2025-11-22T10:00:00Z")), "since twelve months ago on a first read");
    assert_eq!(host.asked.iter().filter(|r| r.url.contains("/reviews")).count(), 2);
    // Numbers in the log, never a name.
    let line = host.log.iter().find(|l| l.contains("people seen")).unwrap();
    assert!(line.contains("assigned 2, reviews 2, authored 1, mentioned 1, 3 in all; 3 profile(s) read"), "{line}");
    assert!(!host.log.iter().any(|l| l.contains("octo--reporter") || l.contains("Octo Reporter")), "{:?}", host.log);
    // In French, the set's name in French.
    let mut host = stand_in(&hub);
    signed_in(&mut host);
    assert_eq!(host.refresh::<GitHub>("fr")["contacts"][0]["name"], "Les personnes de vos fils de discussion");
}

#[test]
fn comments_are_read_since_the_last_read_and_profiles_once_a_month() {
    let hub = usual();
    let mut host = stand_in(&hub);
    signed_in(&mut host);
    host.refresh::<GitHub>("en");
    // An hour later the reporter comments on #12: its comments are read since the first read, the profile not again.
    {
        let mut hub = hub.borrow_mut();
        let i = issue_mut(&mut hub, 7_000_012);
        i.comments.push(Said { who: reporter(), at: NOW + 3_600, association: "CONTRIBUTOR" });
        i.updated = NOW + 3_600;
    }
    host.now = NOW + 2 * 3_600;
    host.asked.clear();
    let reply = host.refresh::<GitHub>("en");
    let comments: Vec<&Request> = host.asked.iter().filter(|r| r.url.contains("/comments")).collect();
    assert_eq!(comments.len(), 1, "only the item that changed");
    assert_eq!(url::query_value(&comments[0].url, "since").as_deref(), Some("2026-11-22T10:00:00Z"), "since its people were last read");
    assert!(profiles_asked(&host).is_empty(), "a profile read this month is not read again");
    assert_eq!(people(&reply), Vec::<String>::new(), "nobody handed again: their cards stay as they are");
    // A month and more later, a new comment: the profile is read again, and the person handed.
    {
        let mut hub = hub.borrow_mut();
        let i = issue_mut(&mut hub, 7_000_012);
        i.comments.push(Said { who: reporter(), at: NOW + 31 * DAY, association: "CONTRIBUTOR" });
        i.updated = NOW + 31 * DAY;
    }
    host.now = NOW + 31 * DAY + 3_600;
    host.asked.clear();
    let later = host.refresh::<GitHub>("en");
    assert_eq!(profiles_asked(&host), ["https://api.github.com/users/octo--reporter"]);
    assert_eq!(people(&later), ["9990002"]);
}

#[test]
fn a_renamed_login_stays_one_person_with_its_new_profile() {
    let hub = usual();
    let mut host = stand_in(&hub);
    signed_in(&mut host);
    host.refresh::<GitHub>("en");
    // Five weeks later the commenter, renamed (same account), comments again.
    {
        let mut hub = hub.borrow_mut();
        let renamed = who(9_990_004, "octo--renamed");
        hub.profiles.iter_mut().find(|p| p.who.id == 9_990_004).unwrap().who = renamed.clone();
        let i = issue_mut(&mut hub, 7_000_040);
        i.comments.push(Said { who: renamed, at: NOW + 35 * DAY, association: "CONTRIBUTOR" });
        i.updated = NOW + 35 * DAY;
    }
    host.now = NOW + 35 * DAY + 60;
    let reply = host.refresh::<GitHub>("en");
    assert_eq!(reply["contacts"][0]["people"], json!([{ "id": "9990004", "name": "octo--renamed", "profiles": ["https://github.com/octo--renamed"] }]), "the same id: the same card, its new profile added by Sioul");
    assert_eq!(profiles_asked(&host).last(), Some(&"https://api.github.com/users/octo--renamed"));
}

#[test]
fn activity_older_than_twelve_months_and_people_past_the_bound_get_no_card() {
    // Someone who wrote in a thread fourteen months ago only.
    let hub = usual();
    {
        let mut hub = hub.borrow_mut();
        let old = who(9_990_005, "octo--long-ago");
        hub.profiles.push(Profile { who: old.clone(), name: Some("Long Ago"), company: None, email: None });
        issue_mut(&mut hub, 7_000_040).comments.push(said(old, 425 * DAY));
    }
    let mut host = stand_in(&hub);
    signed_in(&mut host);
    let reply = host.refresh::<GitHub>("en");
    assert!(!people(&reply).contains(&"9990005".to_string()));
    assert!(!profiles_asked(&host).iter().any(|u| u.ends_with("octo--long-ago")));
    // 2,000 people known already (the memo says so): a newcomer is not read, and counted past the bound.
    let mut memo = memo(&host);
    let today = (NOW / DAY).to_string();
    for n in 0..2_000u64 {
        memo["p"][&today].as_array_mut().unwrap().push(json!(9_992_000 + n));
    }
    host.memo = Some(memo.to_string());
    {
        let mut hub = hub.borrow_mut();
        let newcomer = who(9_990_006, "octo--newcomer");
        hub.profiles.push(Profile { who: newcomer.clone(), name: None, company: None, email: None });
        let i = issue_mut(&mut hub, 7_000_013);
        i.comments.push(said(newcomer, 0));
        i.updated = NOW + 60;
    }
    host.now = NOW + 120;
    host.asked.clear();
    let reply = host.refresh::<GitHub>("en");
    assert_eq!(people(&reply), Vec::<String>::new());
    assert!(profiles_asked(&host).is_empty());
    assert!(host.log.iter().any(|l| l.contains("1 past the bound of 2000")), "{:?}", host.log);
}

#[test]
fn many_threads_are_read_over_several_runs_each_profile_asked_once() {
    // Sixty assigned issues, each commented on by a different person: more than one run's requests.
    let mut hub = Hub::default();
    for n in 1..=60u64 {
        let person = who(9_991_000 + n, &format!("octo--person-{n}"));
        hub.profiles.push(Profile { who: person.clone(), name: None, company: None, email: None });
        let mut i = issue(5_000_000 + n, "octo--org/project", n, false).assigned().commented(said(person, DAY));
        i.opener = me();
        hub.issues.push(i);
    }
    let hub = Rc::new(RefCell::new(hub));
    let mut host = stand_in(&hub);
    signed_in(&mut host);
    let mut handed: Vec<String> = Vec::new();
    let mut asked: Vec<String> = Vec::new();
    for run in 0..4 {
        host.asked.clear();
        host.now = NOW + run * 3_600;
        let reply = host.refresh::<GitHub>("en");
        assert!(host.asked.len() <= 95, "within a call's bound");
        if run == 0 {
            assert!(people(&reply).len() < 60 && !people(&reply).is_empty(), "the first run reads what its requests allow: {}", people(&reply).len());
        }
        handed.extend(people(&reply));
        asked.extend(profiles_asked(&host).into_iter().map(str::to_string));
    }
    let unique: BTreeSet<&String> = asked.iter().collect();
    assert_eq!((handed.len(), asked.len(), unique.len()), (60, 60, 60), "everyone, each profile once");
    host.asked.clear();
    host.refresh::<GitHub>("en");
    assert!(host.asked.iter().all(|r| r.url.contains("/search/")), "then only the searches");
}

// ---------------------------------------------------------------- what is brought

#[test]
fn only_the_sets_brought_are_asked_every_set_is_still_handed() {
    // "assigned" has a list and "people" a book: two searches, people only from the assigned threads.
    let hub = usual();
    let mut host = stand_in(&hub);
    signed_in(&mut host);
    host.brought = Some(vec!["assigned".into(), "people".into()]);
    let reply = host.refresh::<GitHub>("en");
    let open: Vec<String> = host.asked.iter().filter(|r| r.url.contains("/search/") && r.url.contains("is%3Aopen")).map(|r| url::query_value(&r.url, "q").unwrap()).collect();
    assert_eq!(open, ["is:open is:issue assignee:@me archived:false", "is:open is:pr assignee:@me archived:false"]);
    assert!(!host.asked.iter().any(|r| r.url.contains("user-review-requested")), "not even a first run's search of closed reviews");
    let sets: Vec<(&str, usize, bool)> = reply["tasks"].as_array().unwrap().iter().map(|s| (s["id"].as_str().unwrap(), s["items"].as_array().unwrap().len(), s["whole"].as_bool().unwrap())).collect();
    assert_eq!(sets, [("assigned", 3, true), ("reviews", 0, false), ("authored", 0, false), ("mentioned", 0, false)], "every set handed, its line shown; nothing let go of those not brought");
    assert_eq!(people(&reply), ["9990004", "9990002"], "the commenter and the reporter of the assigned threads, not the reviewer of a review");
    assert!(!host.asked.iter().any(|r| r.url.contains("/tools/")), "nothing asked of the threads of sets not brought");
    let memo = memo(&host);
    assert_eq!(memo["l"].as_object().unwrap().keys().collect::<Vec<_>>(), ["assigned"]);
    // No address book for the people: not one request about them, the set still handed, empty.
    host.brought = Some(vec!["assigned".into()]);
    host.asked.clear();
    let reply = host.refresh::<GitHub>("en");
    assert_eq!(host.asked.len(), 2, "the two searches; no first run's closures, no people");
    assert_eq!((reply["contacts"][0]["id"].as_str(), people(&reply).len()), (Some("people"), 0));
    // Nothing brought at all: nothing asked, nothing said.
    host.brought = Some(Vec::new());
    host.asked.clear();
    let reply = host.refresh::<GitHub>("en");
    assert_eq!((host.asked.len(), reply["problem"].clone()), (0, Value::Null));
    assert_eq!(reply["tasks"].as_array().unwrap().len(), 4);
}

#[test]
fn a_thread_of_many_comments_is_read_on_from_where_the_last_run_stopped() {
    // 350 comments on one assigned issue, by five people: three pages a run.
    let hub = usual();
    {
        let mut hub = hub.borrow_mut();
        for n in 0..5u64 {
            hub.profiles.push(Profile { who: who(9_993_000 + n, &format!("octo--writer-{n}")), name: None, company: None, email: None });
        }
        for n in 0..350i64 {
            let person = who(9_993_000 + (n % 5) as u64, &format!("octo--writer-{}", n % 5));
            issue_mut(&mut hub, 7_000_012).comments.push(Said { who: person, at: NOW - 20 * DAY + n * 60, association: "CONTRIBUTOR" });
        }
        issue_mut(&mut hub, 7_000_012).updated = NOW - DAY;
    }
    let mut host = stand_in(&hub);
    signed_in(&mut host);
    host.refresh::<GitHub>("en");
    let pages: Vec<String> = host.asked.iter().filter(|r| r.url.contains("/issues/12/comments")).map(|r| r.url.clone()).collect();
    assert_eq!(pages.len(), 3, "three pages a run");
    let until = memo(&host)["i"].as_array().unwrap().iter().find(|e| e[0] == 7_000_012).unwrap()[4].as_i64().unwrap();
    // The issue's three earlier comments come first in GitHub's order (ascending ids): the 300th read is the 297th writer's.
    assert_eq!(until, NOW - 20 * DAY + 296 * 60, "as far as the last comment read");
    // The next run goes on from there, not from twelve months back.
    host.asked.clear();
    host.now = NOW + 3_600;
    host.refresh::<GitHub>("en");
    let next: Vec<&Request> = host.asked.iter().filter(|r| r.url.contains("/issues/12/comments")).collect();
    assert_eq!(url::query_value(&next[0].url, "since").as_deref(), Some(sioul_extension::ical::rfc3339(until).as_str()));
    assert_eq!(next.len(), 1, "what is left, on one page");
}

#[test]
fn a_thread_goes_on_to_just_before_the_first_comment_of_someone_still_waiting() {
    // A hundred and twenty new people on one issue: their profiles cannot all be read in one run.
    let hub = usual();
    {
        let mut hub = hub.borrow_mut();
        for n in 0..120i64 {
            let person = who(9_994_000 + n as u64, &format!("octo--waiting-{n}"));
            hub.profiles.push(Profile { who: person.clone(), name: None, company: None, email: None });
            issue_mut(&mut hub, 7_000_012).comments.push(Said { who: person, at: NOW - 10 * DAY + n * 60, association: "CONTRIBUTOR" });
        }
        issue_mut(&mut hub, 7_000_012).updated = NOW - DAY;
    }
    let mut host = stand_in(&hub);
    signed_in(&mut host);
    let mut handed: BTreeSet<String> = BTreeSet::new();
    let mut sinces: Vec<String> = Vec::new();
    for run in 0..4 {
        host.asked.clear();
        host.now = NOW + run * 3_600;
        let reply = host.refresh::<GitHub>("en");
        handed.extend(people(&reply));
        // The first page's `since`, each run that read the thread.
        sinces.extend(host.asked.iter().find(|r| r.url.contains("/issues/12/comments")).map(|r| url::query_value(&r.url, "since").unwrap()));
    }
    assert_eq!(handed.iter().filter(|id| id.starts_with("9994")).count(), 120, "everyone, over the runs");
    assert_eq!(sinces, ["2025-11-22T10:00:00Z", "2026-11-12T09:59:59Z"], "twelve months back, then from just before the first comment of someone who waited; then nothing more to read");
}

#[test]
fn a_first_run_hands_what_closed_in_ninety_days_so_that_no_task_of_a_completed_issue_is_let_go() {
    // The move from Sioul's own connector: no memo. Meanwhile #12 was completed, #13 merged, a review's #20 closed
    // unmerged; #50, assigned once, closed four months ago; #60 closed but never the account's.
    let hub = usual();
    {
        let mut hub = hub.borrow_mut();
        issue_mut(&mut hub, 7_000_012).closed(Some("completed"), false, 3 * DAY);
        issue_mut(&mut hub, 7_000_013).closed(None, true, 4 * DAY);
        issue_mut(&mut hub, 7_000_020).closed(None, false, 5 * DAY);
        let mut old = issue(7_000_050, "octo--org/project", 50, false).assigned();
        old.closed(Some("completed"), false, 120 * DAY);
        hub.issues.push(old);
        let mut other = issue(7_000_060, "octo--org/project", 60, false);
        other.closed(Some("completed"), false, DAY);
        hub.issues.push(other);
    }
    let mut host = stand_in(&hub);
    signed_in(&mut host);
    let reply = host.refresh::<GitHub>("en");
    let closures: Vec<String> = host.asked.iter().filter(|r| r.url.contains("is%3Aclosed")).map(|r| url::query_value(&r.url, "q").unwrap()).collect();
    assert_eq!(closures, ["is:closed is:issue involves:@me archived:false updated:>=2026-08-24", "is:closed is:pr involves:@me archived:false updated:>=2026-08-24", "is:closed is:pr user-review-requested:@me archived:false updated:>=2026-08-24"]);
    for set_id in ["assigned", "reviews", "authored", "mentioned"] {
        let done = item(&reply, set_id, "7000012");
        assert_eq!((done["state"].as_str(), done["why"].as_str(), done["also"][0].as_str()), (Some("done"), Some("assigned"), Some("https://github.com/octo--org/project/pull/12")), "in every set brought, with its addresses");
        assert_eq!(item(&reply, set_id, "7000013")["state"], "done");
        assert_eq!((item(&reply, set_id, "7000020")["state"].as_str(), item(&reply, set_id, "7000020")["why"].as_str()), (Some("dropped"), Some("review")));
        assert!(!ids(&reply, set_id).contains(&"7000050".to_string()), "closed more than ninety days ago");
        assert!(!ids(&reply, set_id).contains(&"7000060".to_string()), "never the account's");
    }
    // Their threads are not read for people.
    assert!(!host.asked.iter().any(|r| r.url.contains("/issues/12/comments") || r.url.contains("/pulls/20/reviews")));
    // A second run does not search ninety days back again, and hands them no more.
    host.asked.clear();
    let again = host.refresh::<GitHub>("en");
    assert!(!host.asked.iter().any(|r| r.url.contains("is%3Aclosed")));
    assert!(!ids(&again, "assigned").contains(&"7000012".to_string()));
}

/// A first run whose search of what closed is cut at its pages hands no set
/// whole, and the next runs read on from where it stopped until all of it is
/// read: an issue completed beyond those pages is told it closed, never let
/// go as gone (the GitHub review of 3 December 2026, M2: with every set whole,
/// Sioul let a task of Sioul's own connector go as cancelled).
#[test]
fn a_first_run_cut_at_its_pages_hands_no_set_whole_and_reads_on_until_all_that_closed_is_told() {
    let hub = usual();
    {
        let mut hub = hub.borrow_mut();
        // 350 issues of the account closed in the last ninety days, the newest ten days ago, one a minute before that.
        for n in 0..350u64 {
            let mut closed = issue(7_100_000 + n, "octo--org/tools", 1_000 + n, false).assigned();
            closed.closed(Some("completed"), false, 10 * DAY + n as i64 * 60);
            hub.issues.push(closed);
        }
        // #12, which Sioul's own connector last said open, completed eighty days ago: past the first run's pages.
        issue_mut(&mut hub, 7_000_012).closed(Some("completed"), false, 80 * DAY);
    }
    let mut host = stand_in(&hub);
    signed_in(&mut host);
    let reply = host.refresh::<GitHub>("en");
    assert_eq!(reply["problem"], Value::Null, "{:?}", host.log);
    let closures: Vec<String> = host.asked.iter().filter(|r| r.url.contains("is%3Aclosed")).map(|r| url::query_value(&r.url, "q").unwrap()).collect();
    assert_eq!(closures.iter().filter(|q| q.contains("is:issue")).count(), 3, "three pages of issues: {closures:?}");
    for set_id in ["assigned", "reviews", "authored", "mentioned"] {
        assert_eq!(set(&reply, set_id)["whole"], false, "{set_id}: not whole while what closed is not all read");
        assert!(!ids(&reply, set_id).contains(&"7000012".to_string()), "#12 is past the first run's pages");
    }
    assert_eq!(ids(&reply, "assigned").iter().filter(|id| id.starts_with("71")).count(), 300);
    assert!(host.log.iter().any(|l| l.contains("read on at the next run")), "{:?}", host.log);
    let kept = memo(&host);
    assert_eq!((kept["d"].as_u64(), kept["s"].as_i64()), (None, Some(NOW)), "{kept}");
    // The oldest change read: the 300th issue's, from which the next run reads on.
    let oldest = NOW - 10 * DAY - 299 * 60;
    assert_eq!(kept["k"], json!([oldest, -1, -1]), "issues read on from there; pull requests and reviews read to their end");

    // The next run reads on, an hour later, the ninety days still counted from the first.
    host.now = NOW + 3600;
    host.asked.clear();
    host.log.clear();
    let next = host.refresh::<GitHub>("en");
    let closures: Vec<String> = host.asked.iter().filter(|r| r.url.contains("is%3Aclosed")).map(|r| url::query_value(&r.url, "q").unwrap()).collect();
    assert_eq!(closures, [format!("is:closed is:issue involves:@me archived:false updated:2026-08-24..{}", crate::up_to(oldest))], "only the issues, on from where it stopped");
    for set_id in ["assigned", "reviews", "authored", "mentioned"] {
        let done = item(&next, set_id, "7000012");
        assert_eq!((done["state"].as_str(), done["why"].as_str()), (Some("done"), Some("assigned")), "{set_id}: told it closed");
        assert_eq!(set(&next, set_id)["whole"], true, "{set_id}: whole once all that closed is read");
    }
    assert_eq!(ids(&next, "assigned").iter().filter(|id| id.starts_with("71")).count(), 51, "the 50 left, and the one at the cut read again");
    let kept = memo(&host);
    assert_eq!((kept["d"].as_u64(), kept.get("s"), kept.get("k")), (Some(1), None, None), "{kept}");
    // Then nothing of it is asked again.
    host.asked.clear();
    let again = host.refresh::<GitHub>("en");
    assert!(!host.asked.iter().any(|r| r.url.contains("is%3Aclosed")));
    assert_eq!(set(&again, "assigned")["whole"], true);
}

// ---------------------------------------------------------------- let go only on evidence

#[test]
fn an_item_is_let_go_only_on_evidence() {
    // Asked by number, GitHub refuses (403: an organisation's policy): held, the set not whole.
    let hub = usual();
    let mut host = stand_in(&hub);
    signed_in(&mut host);
    host.refresh::<GitHub>("en");
    issue_mut(&mut hub.borrow_mut(), 7_000_020).review = false;
    let shared = Rc::clone(&hub);
    host.web = Box::new(move |request| {
        if request.url.ends_with("/issues/20") {
            Answer::new(403, r#"{"message":"Although you appear to have the correct authorization credentials, the organization has enabled an IP allow list."}"#)
        } else {
            shared.borrow_mut().answer(request)
        }
    });
    let reply = host.refresh::<GitHub>("en");
    assert_eq!((ids(&reply, "reviews").len(), set(&reply, "reviews")["whole"].as_bool()), (0, Some(false)), "held: nothing let go");
    assert_eq!(memo(&host)["l"]["reviews"], json!([7_000_020]), "asked again next run");
    // Unassigned two hours ago while the mentions' search fails: open, unlisted, but not every search read: held as it is.
    let hub = usual();
    let mut host = stand_in(&hub);
    signed_in(&mut host);
    host.refresh::<GitHub>("en");
    {
        let mut hub = hub.borrow_mut();
        let i = issue_mut(&mut hub, 7_000_012);
        i.assigned = false;
        i.assignees.clear();
        i.updated = NOW - 7_200;
    }
    let shared = Rc::clone(&hub);
    host.web = Box::new(move |request| if request.url.contains("mentions") { Answer::new(502, "") } else { shared.borrow_mut().answer(request) });
    let reply = host.refresh::<GitHub>("en");
    let held = item(&reply, "assigned", "7000012");
    assert_eq!((held["state"].as_str(), set(&reply, "assigned")["whole"].as_bool()), (Some("open"), Some(true)), "handed as it is now: not let go");
    // The same with every search read in full: let go.
    let shared = Rc::clone(&hub);
    host.web = Box::new(move |request| shared.borrow_mut().answer(request));
    let reply = host.refresh::<GitHub>("en");
    assert!(!ids(&reply, "assigned").contains(&"7000012".to_string()));
    assert_eq!(set(&reply, "assigned")["whole"], true);
    // A 304 nobody asked for is no answer: its set is not whole.
    let hub = usual();
    let mut host = stand_in(&hub);
    signed_in(&mut host);
    let shared = Rc::clone(&hub);
    host.web = Box::new(move |request| if request.url.contains("assignee") { Answer::new(304, "") } else { shared.borrow_mut().answer(request) });
    let reply = host.refresh::<GitHub>("en");
    assert_eq!((ids(&reply, "assigned").len(), set(&reply, "assigned")["whole"].as_bool()), (0, Some(false)));
    assert!(host.log.iter().any(|l| l.contains("a search not read") && l.contains("304")), "{:?}", host.log);
}

#[test]
fn a_redirect_to_another_host_is_never_followed() {
    let hub = usual();
    let mut host = stand_in(&hub);
    signed_in(&mut host);
    host.refresh::<GitHub>("en");
    issue_mut(&mut hub.borrow_mut(), 7_000_013).assigned = false;
    let shared = Rc::clone(&hub);
    host.web = Box::new(move |request| {
        if request.url.ends_with("/issues/13") {
            let mut moved = Answer::new(301, "");
            moved.headers = vec![("location".into(), "https://example.org/repos/octo--org/project/issues/13".into())];
            moved
        } else {
            shared.borrow_mut().answer(request)
        }
    });
    host.asked.clear();
    let reply = host.refresh::<GitHub>("en");
    assert!(host.asked.iter().all(|r| r.url.starts_with("https://api.github.com/")), "{:?}", host.asked.iter().map(|r| &r.url).collect::<Vec<_>>());
    assert_eq!(set(&reply, "assigned")["whole"], false, "held: not let go on a redirect it would not follow");
}
