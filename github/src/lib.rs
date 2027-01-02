// SPDX-License-Identifier: GPL-3.0-or-later

//! The GitHub issues and pull requests that are yours, as tasks, for Sioul.
//! Read only: every request is a `GET`, nothing is ever written to GitHub.
//!
//! **Signing in** is a fine-grained personal access token the person makes
//! on github.com (Issues read, Pull requests read, Metadata read: the
//! manifest's `make_token` opens that page with those rights filled in) and
//! pastes into Sioul's form. The `sign-in` call checks it with `GET /user`
//! and keeps it with the account's login and number in the extension's
//! secret; it never reaches the log nor a problem's words.
//!
//! **Each refresh** (Sioul's `docs/extensions.md`, the tasks a refresh hands back):
//!
//! 1. **Seven searches** (`GET /search/issues`), issues and pull requests
//!    always apart (GitHub refuses a fine-grained token's search that could
//!    mix them), each `is:open … archived:false`, sorted by their last change,
//!    100 a page: assigned to you (two), your review asked (one, pull
//!    requests), opened by you (two), mentioning you (two); only those of the
//!    sets brought (the call's `brought`). GitHub's search answers carry no
//!    validator: each is read whole.
//! 2. **Four sets**, in this order, strongest first: `assigned`, `reviews`,
//!    `authored`, `mentioned`; an item in several is the same item in each,
//!    with its strongest reason. A set is `whole` only when each of its
//!    searches answered in full (no page refused, `incomplete_results`
//!    false, within GitHub's 1,000 and this call's bounds).
//! 3. **What left a whole set** (an item the memo says it handed open last
//!    time, no longer found by any search): first one search of what closed
//!    since the last full read (`is:closed … involves:@me updated:>=`), then
//!    each one still unknown asked for by its number (twenty a run at most,
//!    the rest at the next): closed, it is handed closed (done or dropped);
//!    still open but changed less than an hour ago, it is handed as it is
//!    (the search may lag). It is left out, and Sioul lets its task go, only
//!    on evidence: GitHub no longer shows it (404, 410), or it is open and
//!    in none of the searches while every search asked answered in full.
//!    Anything else holds it: a refusal (403: an organisation's policy may
//!    refuse a token for a while), a search of another set not read, a
//!    failure, the run's bounds. A transferred issue (301) is followed once,
//!    to GitHub's API only, and handed with its old addresses to bind by.
//!    A first run (no memo: the move from Sioul's own connector, a new
//!    device, a memo lost or of another form) cannot know what left: it
//!    searches what closed in the last ninety days (involving you, and pull
//!    requests whose review was asked of you) and hands it closed in every
//!    set brought, so that a task already made of it learns it closed rather
//!    than being let go as gone; Sioul makes no task of a closed item. Three
//!    pages a search a run: what is past them is read at the next runs, on
//!    from the oldest change read, and until all of it is read (or while
//!    one of its searches could not be asked: GitHub's limit, a failure) no
//!    set is handed whole, so that nothing is let go before it could be told
//!    it closed.
//! 4. **The people of these threads** ([`people`]): who opened, commented on
//!    or reviewed them in the last twelve months, as one set of contacts.
//! 5. **GitHub's limits**: the requests one after the other; after
//!    `x-ratelimit-remaining: 0`, `retry-after` or a refusal that names the
//!    rate limit, nothing more is asked; what was read is handed (a set not
//!    read in full is not whole), the memo says when GitHub may be asked
//!    again (no request before then), and the problem `unreachable` is said
//!    when a search could not be read. No request about tasks after three
//!    and a half minutes of a call, none about people after two.

mod api;
mod items;
mod memo;
mod people;
#[cfg(test)]
#[path = "../tests/recorded.rs"]
mod recorded;

use api::{API, Client, Got, Stop};
use items::Item;
use memo::{Memo, SWEEPS, SWEPT, Where};
use serde::{Deserialize, Serialize};
use sioul_extension::{Call, Extension, Host, Problem, ProblemKind, RefreshReply, Refreshed, SignInReply, TaskSet, TaskState, Why, url};
use std::collections::{BTreeMap, BTreeSet};

/// The extension.
pub struct GitHub;

sioul_extension::export!(GitHub);

/// The most the keyring keeps for an extension (docs/extensions.md).
const KEPT_BYTES: usize = 2400;
/// An item still open, no longer listed, that changed less than this long
/// ago is handed as it is: GitHub's search may not see the change yet.
const SETTLED: i64 = 3600;
/// The most items asked for by their number in one run.
const MOST_CHECKS: usize = 20;
/// How far back a first run looks for what closed, and in how many pages a search.
const FIRST_DAYS: i64 = 90;
const FIRST_PAGES: usize = 3;
/// A search's page, and the most pages GitHub gives (1,000 items).
const PAGE: usize = 100;
const MOST_PAGES: usize = 10;

/// The searches, by a short key the memo keeps: issues and pull requests apart.
const SEARCHES: [(&str, &str); 7] = [
    ("ai", "is:open is:issue assignee:@me archived:false"),
    ("ap", "is:open is:pr assignee:@me archived:false"),
    ("rp", "is:open is:pr user-review-requested:@me archived:false"),
    ("oi", "is:open is:issue author:@me archived:false"),
    ("op", "is:open is:pr author:@me archived:false"),
    ("mi", "is:open is:issue mentions:@me archived:false"),
    ("mp", "is:open is:pr mentions:@me archived:false"),
];

/// A set: its id (fixed: Sioul keeps the person's choice of list by it), its names, its reason, its searches.
struct Set {
    id: &'static str,
    en: &'static str,
    fr: &'static str,
    why: Why,
    searches: &'static [&'static str],
}

/// The four sets, strongest first: Sioul writes an item found in several
/// into the first that has a list.
const SETS: [Set; 4] = [
    Set { id: "assigned", en: "Assigned to you", fr: "Qui vous sont confiés", why: Why::Assigned, searches: &["ai", "ap"] },
    Set { id: "reviews", en: "Reviews asked of you", fr: "Relectures demandées", why: Why::Review, searches: &["rp"] },
    Set { id: "authored", en: "Opened by you", fr: "Ouverts par vous", why: Why::Authored, searches: &["oi", "op"] },
    Set { id: "mentioned", en: "Mentioning you", fr: "Qui vous mentionnent", why: Why::Mentioned, searches: &["mi", "mp"] },
];

/// What the keyring holds: the token, the account's login and number, and
/// whether GitHub refused the token (then it is never sent again: only a
/// new sign-in writes a new one).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Account {
    t: String,
    l: String,
    i: u64,
    #[serde(default, skip_serializing_if = "refused_not")]
    x: bool,
}

fn refused_not(refused: &bool) -> bool {
    !*refused
}

impl Extension for GitHub {
    fn sign_in(host: &mut dyn Host, call: &Call) -> SignInReply {
        let token = call.credentials.as_ref().and_then(|c| c.token.as_deref()).map(str::trim).filter(|t| !t.is_empty()).map(str::to_string);
        let Some(token) = token else {
            return SignInReply::Problem(Problem::new(ProblemKind::SignIn, "no access token was given"));
        };
        // Sioul hides it already; hidden here too, before anything else.
        host.hide(&[&token]);
        // A token is printable ASCII, no space: anything else would not cross as a header.
        if token.len() > 1_024 || !token.chars().all(|c| c.is_ascii_graphic()) {
            host.log("sign-in: what was pasted does not read as an access token");
            return SignInReply::Problem(Problem::new(ProblemKind::SignIn, "what was pasted does not read as an access token"));
        }
        let mut client = Client::new(host, token.clone());
        let got = client.get(&format!("{API}/user"), false);
        let fault = match got {
            Ok(Got::Fresh(user)) => {
                let login = user["login"].as_str().filter(|login| items::login_reads(login));
                match (login, user["id"].as_u64()) {
                    (Some(login), Some(id)) => {
                        let kept = serde_json::to_string(&Account { t: token, l: login.to_string(), i: id, x: false }).unwrap_or_default();
                        if kept.len() > KEPT_BYTES {
                            Fault::SignIn("the access token is longer than the keyring keeps".into())
                        } else {
                            match host.keep_secret(&kept) {
                                Ok(()) => {
                                    host.log("signed in to GitHub");
                                    return SignInReply::SignedIn;
                                }
                                Err(refused) => Fault::from_refused(&refused.0),
                            }
                        }
                    }
                    _ => Fault::Changed("GitHub's account does not read".into()),
                }
            }
            Ok(other) => Fault::of(other, "the account"),
            Err(stop) => Fault::Stopped(stop),
        };
        host.log(&format!("sign-in: {}", fault.detail()));
        SignInReply::Problem(fault.problem())
    }

    fn refreshed(host: &mut dyn Host, call: &Call) -> Refreshed {
        let account = match host.secret() {
            Ok(Some(text)) => match serde_json::from_str::<Account>(&text) {
                Ok(account) if !account.t.is_empty() => account,
                _ => return Refreshed::problem(ProblemKind::SignIn, "the sign-in kept does not read"),
            },
            Ok(None) => return Refreshed::problem(ProblemKind::SignIn, "no sign-in kept"),
            Err(refused) => return Refreshed { reply: RefreshReply { problem: Some(Fault::from_refused(&refused.0).problem()), ..RefreshReply::default() }, ..Refreshed::default() },
        };
        host.hide(&[&account.t]);
        if account.x {
            host.log("refresh: GitHub refused this access token: nothing asked until a new sign-in");
            return Refreshed::problem(ProblemKind::SignIn, "GitHub refused the access token");
        }
        let now = host.now();
        let old = Memo::read(call.memo.as_deref(), account.i);
        if old.w > now && old.w <= now + api::LONGEST_WAIT {
            host.log(&format!("refresh: GitHub asked to wait until {}: nothing asked", sioul_extension::ical::rfc3339(old.w)));
            return Refreshed::problem(ProblemKind::Unreachable, "GitHub asked to wait");
        }
        let mut client = Client::new(host, account.t.clone());
        match read(&mut client, &old, now, call, &account.l) {
            Ok(refreshed) => refreshed,
            Err(stop) => {
                let fault = Fault::Stopped(stop);
                client.host.log(&format!("refresh: stopped after {} request(s), nothing handed: {}", client.asked, fault.detail()));
                // The memo as it came, saying when GitHub may be asked again; nothing else of this run.
                let memo = match stop {
                    Stop::Limited(until) => Some(Memo { w: until, ..old }.text()),
                    Stop::Token => {
                        // Never sent again: the next refresh asks nothing until a new sign-in.
                        let marked = serde_json::to_string(&Account { x: true, ..account.clone() }).unwrap_or_default();
                        if let Err(refused) = client.host.keep_secret(&marked) {
                            client.host.log(&format!("refresh: the refusal could not be noted: Sioul refused: {}", refused.0));
                        }
                        None
                    }
                };
                Refreshed { reply: RefreshReply { problem: Some(fault.problem()), ..RefreshReply::default() }, tasks: Vec::new(), memo, let_go: Vec::new(), readings: Vec::new(), money: Vec::new() }
            }
        }
    }
}

// ---------------------------------------------------------------- the searches

/// What a search came to.
enum Searched {
    /// Its items, whether they are all it holds, and whether pages were left
    /// past those read (its bound of pages, GitHub's 1,000, a later page that
    /// did not come): `whole` is false then too, and for an answer GitHub
    /// says incomplete or an item that does not read, which `cut` is not.
    Fresh { items: Vec<Item>, whole: bool, cut: bool },
    /// Not read: a problem worth saying, when the person can mend it or the extension needs an update.
    Failed(Option<Fault>),
}

/// A search's address, for one page.
fn search_address(query: &str, page: usize) -> String {
    url::with_query(&format!("{API}/search/issues"), &[("q", query), ("sort", "updated"), ("order", "desc"), ("per_page", &PAGE.to_string()), ("page", &page.to_string())])
}

/// Every page of a search (`pages` at most). GitHub's search answers carry no validator: each is read whole.
fn search(client: &mut Client, query: &str, pages: usize) -> Result<Searched, Stop> {
    let mut items = Vec::new();
    let mut whole = true;
    let mut cut = false;
    for page in 1..=pages {
        if !client.may_ask(true) {
            // Not even asked (the run's bounds, its time, GitHub's limit): not read.
            if page == 1 {
                return Ok(Searched::Failed(None));
            }
            whole = false;
            cut = true;
            break;
        }
        let got = client.get(&search_address(query, page), true)?;
        match got {
            Got::Fresh(body) => {
                let Some(list) = body["items"].as_array() else {
                    if page == 1 {
                        return Ok(Searched::Failed(Some(Fault::Changed("a search's answer holds no items".into()))));
                    }
                    whole = false;
                    cut = true;
                    break;
                };
                if body["incomplete_results"].as_bool() != Some(false) {
                    whole = false;
                }
                for one in list {
                    match items::read(one) {
                        Some(item) => items.push(item),
                        None => whole = false,
                    }
                }
                let total = body["total_count"].as_u64().unwrap_or(u64::MAX);
                if total > (MOST_PAGES * PAGE) as u64 {
                    whole = false;
                    cut = true;
                }
                if list.len() < PAGE || (page * PAGE) as u64 >= total {
                    break;
                }
                if page == pages {
                    whole = false;
                    cut = true;
                }
            }
            other if page == 1 => {
                let fault = match &other {
                    Got::Failed(422, said) => Some(Fault::Changed(format!("GitHub refused a search: {said}"))),
                    Got::Failed(403, said) => Some(Fault::Refused(format!("GitHub refused a search: {said}"))),
                    _ => None,
                };
                // Every search not read says why in the log, whatever is said to the person.
                let why = match &other {
                    Got::Failed(status, said) => format!("GitHub answered {status} {said}"),
                    Got::Unanswered(why) => format!("Sioul refused: {why}"),
                    Got::Unchanged => "an answer 304, which nothing asked for".into(),
                    Got::Moved(_) => "a redirect".into(),
                    Got::Missing => "GitHub answered 404".into(),
                    Got::Limited => "GitHub's rate limit".into(),
                    Got::Fresh(..) => "an answer that does not read".into(),
                };
                client.host.log(&format!("refresh: a search not read ({query}): {}", why.trim()));
                return Ok(Searched::Failed(fault));
            }
            // A later page that did not come: what came is not all.
            _ => {
                whole = false;
                cut = true;
                break;
            }
        }
    }
    Ok(Searched::Fresh { items, whole, cut })
}

// ---------------------------------------------------------------- what left a set

/// What became of an item no longer listed.
enum Fate {
    /// Handed as it is now: closed, or open and changed a moment ago; with
    /// the addresses it had before it moved.
    Handed(Item, Vec<String>),
    /// Held: it could not be asked for this run, nor said (the memo keeps no
    /// words): its set does not say it is whole, so nothing is let go.
    AsKept,
    /// Left out: Sioul lets its task go.
    Gone,
    /// It moved, and is listed under its new id: its old addresses go with it.
    Moved(String, Vec<String>),
}

/// An item asked for by its number (one redirect followed); `all_read`, whether every search asked answered in full.
fn check(client: &mut Client, kept: &Where, listed: &BTreeSet<String>, now: i64, all_read: bool) -> Result<Fate, Stop> {
    // The memo is the device's, read as any answer is: a repository's name goes into a path only once it reads as one.
    if items::repo_of(&format!("{API}/repos/{}", kept.r)).is_none() || kept.n == 0 {
        return Ok(Fate::Gone);
    }
    let before = vec![items::page(&kept.r, kept.n, false), items::page(&kept.r, kept.n, true)];
    let mut got = client.get(&format!("{API}/repos/{}/issues/{}", kept.r, kept.n), false)?;
    let mut moved = false;
    if let Got::Moved(to) = got.clone() {
        if !client.may_ask(false) {
            return Ok(Fate::AsKept);
        }
        moved = true;
        got = client.get(&to, false)?;
    }
    Ok(match got {
        Got::Fresh(body) => match items::read(&body) {
            None => Fate::AsKept,
            Some(item) => {
                let before = if moved { before } else { Vec::new() };
                if item.state != TaskState::Open {
                    Fate::Handed(item, before)
                } else if listed.contains(&item.id) {
                    Fate::Moved(item.id, before)
                } else if all_read && items::seconds(&item.updated).is_some_and(|at| now - at >= SETTLED) {
                    // Open, in none of the searches, every one of them read in full, and settled for an hour.
                    Fate::Gone
                } else {
                    // Changed a moment ago (the search may lag), or a search not read: held, as it is now.
                    Fate::Handed(item, before)
                }
            }
        },
        // No longer shown to this token: deleted, or transferred out of its reach.
        Got::Missing => Fate::Gone,
        // A refusal (an organisation's policy, for a while), a failure: held.
        _ => Fate::AsKept,
    })
}

// ---------------------------------------------------------------- the run

/// Counts for the log: never a name, a title nor a repository.
#[derive(Default)]
struct Counts {
    checked: usize,
    closed: usize,
    gone: usize,
    held: usize,
}

fn read(client: &mut Client, old: &Memo, now: i64, call: &Call, login: &str) -> Result<Refreshed, Stop> {
    let french = call.french();
    // 1. The searches of the sets brought, strongest first.
    let mut data: BTreeMap<String, Item> = BTreeMap::new();
    let mut found: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    let mut complete: BTreeSet<&str> = BTreeSet::new();
    let mut said: Option<Fault> = None;
    let (mut asked, mut answered) = (0usize, 0usize);
    for (key, query) in SEARCHES {
        // Only what Sioul writes is asked of GitHub.
        if !SETS.iter().any(|set| set.searches.contains(&key) && call.brings(set.id)) {
            continue;
        }
        asked += 1;
        match search(client, query, MOST_PAGES)? {
            Searched::Fresh { items, whole, .. } => {
                answered += 1;
                let ids: Vec<String> = items.iter().map(|item| item.id.clone()).collect();
                for item in items {
                    data.insert(item.id.clone(), item);
                }
                if whole {
                    complete.insert(key);
                }
                found.insert(key, ids);
            }
            Searched::Failed(fault) => {
                found.insert(key, Vec::new());
                said = said.or(fault);
            }
        }
    }
    if asked > 0 && answered == 0 && said.is_none() {
        said = Some(Fault::Unreachable("no search answered".into()));
    }
    let set_found = |set: &Set| -> Vec<String> {
        let mut ids: Vec<String> = Vec::new();
        for id in set.searches.iter().flat_map(|key| found.get(key).into_iter().flatten()) {
            if !ids.contains(id) {
                ids.push(id.clone());
            }
        }
        ids
    };
    let set_complete = |set: &Set| set.searches.iter().all(|key| complete.contains(key));
    let listed: BTreeSet<String> = found.values().flatten().cloned().collect();

    // 2. What left a whole set: each id once, with the sets it was handed open in last time.
    let mut missing: BTreeMap<String, Vec<&'static str>> = BTreeMap::new();
    for set in SETS.iter().filter(|set| set_complete(set)) {
        for id in old.l.get(set.id).into_iter().flatten().filter(|id| !listed.contains(*id)) {
            missing.entry(id.clone()).or_default().push(set.id);
        }
    }
    let mut fates: BTreeMap<String, Fate> = BTreeMap::new();
    let mut counts = Counts::default();
    // 2a. What closed since the last full read: one search per kind that left (one page).
    if !missing.is_empty() && old.f > 0 {
        let since = &sioul_extension::ical::rfc3339(old.f - 86_400)[..10];
        for (pull, kind) in [(false, "issue"), (true, "pr")] {
            if !missing.keys().any(|id| old.i.get(id).is_some_and(|kept| kept.p == pull)) {
                continue;
            }
            let query = format!("is:closed is:{kind} involves:@me archived:false updated:>={since}");
            if let Searched::Fresh { items, .. } = search(client, &query, 1)? {
                for item in items.into_iter().filter(|item| item.state != TaskState::Open && missing.contains_key(&item.id)) {
                    fates.insert(item.id.clone(), Fate::Handed(item, Vec::new()));
                }
            }
        }
    }
    // 2b. The others, by their number, twenty at most; the rest as kept, for the next run.
    for id in missing.keys() {
        if fates.contains_key(id) {
            continue;
        }
        let Some(kept) = old.i.get(id) else {
            fates.insert(id.clone(), Fate::Gone);
            continue;
        };
        if counts.checked >= MOST_CHECKS || !client.may_ask(false) {
            fates.insert(id.clone(), Fate::AsKept);
            continue;
        }
        counts.checked += 1;
        fates.insert(id.clone(), check(client, kept, &listed, now, asked > 0 && complete.len() == asked)?);
    }

    // 2c. A first run: what closed in the last ninety days, closed, in every set brought, with why it was yours.
    // Three pages a search a run; what is past them is read at the next runs, on from the oldest
    // change read (the memo's `k`), the ninety days counted from when the read began (`s`). Until
    // it is all read, no set is handed whole: a task of an issue completed beyond those pages would
    // otherwise be let go as gone rather than told it closed (the GitHub review of 3 December 2026, M2).
    let mut first: BTreeMap<String, (Item, Why)> = BTreeMap::new();
    let (mut swept, mut began, mut cursors) = (old.d, old.s, old.k.clone());
    if !old.d && asked > 0 {
        if began <= 0 {
            began = now;
            cursors.clear();
        }
        cursors.resize(SWEEPS, 0);
        let since = &sioul_extension::ical::rfc3339(began - FIRST_DAYS * 86_400)[..10];
        let wanted = [true, true, call.brings("reviews")];
        let queries = [("is:closed is:issue involves:@me archived:false", false), ("is:closed is:pr involves:@me archived:false", false), ("is:closed is:pr user-review-requested:@me archived:false", true)];
        for (index, (base, review)) in queries.into_iter().enumerate() {
            if !wanted[index] || cursors[index] == SWEPT {
                continue;
            }
            let query = if cursors[index] > 0 { format!("{base} updated:{since}..{}", up_to(cursors[index])) } else { format!("{base} updated:>={since}") };
            // Not read (GitHub's limit, a failure): asked again at the next run, no set whole meanwhile.
            let Searched::Fresh { items, cut, .. } = search(client, &query, FIRST_PAGES)? else { continue };
            let oldest = items.iter().filter_map(|item| items::seconds(&item.updated)).min();
            cursors[index] = next_cursor(cursors[index], !cut, oldest);
            for item in items.into_iter().filter(|item| item.state != TaskState::Open && !data.contains_key(&item.id)) {
                let why = if item.assigned.iter().any(|one| one.eq_ignore_ascii_case(login)) {
                    Why::Assigned
                } else if review {
                    Why::Review
                } else if item.author.as_ref().is_some_and(|author| author.id == old.a) {
                    Why::Authored
                } else {
                    Why::Mentioned
                };
                let entry = first.entry(item.id.clone()).or_insert((item, why));
                if items::strength(why) < items::strength(entry.1) {
                    entry.1 = why;
                }
            }
        }
        swept = wanted.iter().zip(&cursors).all(|(wanted, cursor)| !wanted || *cursor == SWEPT);
    }

    // 3. The sets: what each found, and what left it handed as it is now.
    let mut also: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut members: Vec<(Vec<String>, bool)> = Vec::new();
    let mut handed: BTreeMap<String, Item> = BTreeMap::new();
    for set in &SETS {
        let mut ids = set_found(set);
        // Not whole while a first run's read of what closed is not all read.
        let mut whole = set_complete(set) && swept;
        for (_, fate) in fates.iter().filter(|(id, _)| missing.get(*id).is_some_and(|sets| sets.contains(&set.id))) {
            match fate {
                Fate::Handed(item, before) => {
                    if !ids.contains(&item.id) {
                        ids.push(item.id.clone());
                    }
                    if !before.is_empty() {
                        also.entry(item.id.clone()).or_default().extend(before.iter().cloned());
                    }
                    handed.insert(item.id.clone(), item.clone());
                }
                // Held, not said: the set cannot say it is whole.
                Fate::AsKept => whole = false,
                Fate::Moved(new, before) => {
                    also.entry(new.clone()).or_default().extend(before.iter().cloned());
                }
                Fate::Gone => {}
            }
        }
        if call.brings(set.id) {
            for (id, (item, _)) in &first {
                if !ids.contains(id) {
                    ids.push(id.clone());
                }
                handed.entry(id.clone()).or_insert_with(|| item.clone());
            }
        }
        members.push((ids, whole));
    }
    for fate in fates.values() {
        match fate {
            Fate::Handed(item, _) if item.state != TaskState::Open => counts.closed += 1,
            Fate::Handed(..) | Fate::AsKept => counts.held += 1,
            Fate::Gone => counts.gone += 1,
            Fate::Moved(..) => {}
        }
    }
    // Each item's strongest reason, across every set it is in.
    let mut why: BTreeMap<&String, Why> = BTreeMap::new();
    for (set, (ids, _)) in SETS.iter().zip(&members) {
        for id in ids {
            let strongest = why.entry(id).or_insert(set.why);
            if items::strength(set.why) < items::strength(*strongest) {
                *strongest = set.why;
            }
        }
    }
    // What a first run found closed is in every set brought: its reason is its own.
    for (id, (_, own)) in &first {
        why.insert(id, *own);
    }
    let item_of = |id: &String| handed.get(id).or_else(|| data.get(id));
    let mut tasks = Vec::new();
    let mut lines = Vec::new();
    for (set, (ids, whole)) in SETS.iter().zip(&members) {
        let items = ids.iter().filter_map(|id| item_of(id).map(|item| item.task(why[id], also.get(id).map(Vec::as_slice).unwrap_or(&[])))).collect();
        let bounded = TaskSet { id: set.id.into(), name: (if french { set.fr } else { set.en }).into(), whole: *whole, items }.bounded();
        lines.push(format!("{} {}{}", set.id, bounded.items.len(), if bounded.whole { "" } else { " (not whole)" }));
        tasks.push(bounded);
    }

    // 4. The people of these threads.
    let mut sets_of: BTreeMap<&String, u8> = BTreeMap::new();
    for (index, (ids, _)) in members.iter().enumerate() {
        for id in ids {
            *sets_of.entry(id).or_default() |= 1 << index;
        }
    }
    // Not the threads a first run found closed: those only tell their tasks they closed.
    let threads: Vec<people::Thread> = sets_of.iter().filter(|(id, _)| !first.contains_key(**id)).filter_map(|(id, sets)| item_of(id).map(|item| people::Thread { item, sets: *sets })).collect();
    let set_ids: Vec<&str> = SETS.iter().map(|set| set.id).collect();
    let people_read: BTreeMap<String, i64> = old.i.iter().filter(|(_, at)| at.c != 0).map(|(id, at)| (id.clone(), at.c)).collect();
    let people = if call.brings(people::SET_ID) { people::read(client, &threads, &people_read, &old.p, old.a, now, &set_ids, french)? } else { people::Outcome::none(french) };

    // 5. The memo: each set's ids handed open, where each is, and when its people and each profile were read.
    let (s, k) = if swept { (0, Vec::new()) } else { (began, cursors) };
    let mut memo = Memo { f: if asked > 0 && complete.len() == asked { now } else { old.f }, w: 0, d: swept, s, k, p: old.p.clone(), ..Memo::fresh(old.a) };
    for id in &people.asked {
        memo.p.insert(id.clone(), now.div_euclid(86_400));
    }
    memo.p.retain(|_, day| now.div_euclid(86_400) - *day <= people::FORGOTTEN_DAYS);
    for (set, (ids, _)) in SETS.iter().zip(&members).filter(|(set, _)| call.brings(set.id)) {
        let open: Vec<String> = if set_complete(set) {
            let mut open: Vec<String> = ids.iter().filter(|id| item_of(id).is_some_and(|item| item.state == TaskState::Open)).cloned().collect();
            // Held without its words: still to be asked for at the next run.
            for (id, _) in fates.iter().filter(|(id, fate)| matches!(fate, Fate::AsKept) && missing.get(*id).is_some_and(|sets| sets.contains(&set.id))) {
                if !open.contains(id) {
                    open.push(id.clone());
                }
            }
            open
        } else {
            // Not read in full: what it held last stays to be asked for once it is.
            let mut carried: Vec<String> = ids.iter().filter(|id| item_of(id).is_some_and(|item| item.state == TaskState::Open)).cloned().collect();
            for id in old.l.get(set.id).into_iter().flatten() {
                if !carried.contains(id) {
                    carried.push(id.clone());
                }
            }
            carried
        };
        if !open.is_empty() {
            memo.l.insert(set.id.to_string(), open);
        }
    }
    // Where each listed item is, and until when its people were read (this run's progress, else the last).
    let progress: BTreeMap<&String, i64> = people.read.iter().map(|(id, until)| (id, *until)).collect();
    let named: BTreeSet<String> = memo.l.values().flatten().cloned().collect();
    for id in named {
        let before = old.i.get(&id).map(|at| at.c).unwrap_or(0);
        let c = progress.get(&id).copied().unwrap_or(before).max(before);
        match item_of(&id) {
            Some(item) => {
                memo.i.insert(id, Where { r: item.repo.clone(), n: item.number, p: item.pull, c });
            }
            None => {
                if let Some(at) = old.i.get(&id) {
                    memo.i.insert(id, Where { c, ..at.clone() });
                }
            }
        }
    }

    client.host.log(&format!(
        "refresh: {}; {} closed in the last {FIRST_DAYS} days (a first run{}); {} left a set: {} closed, {} gone, {} held for the next run ({} asked by number); {} request(s), {} of them searches",
        lines.join(", "),
        first.len(),
        if swept { "" } else { ", read on at the next run: no set whole until then" },
        fates.len(),
        counts.closed,
        counts.gone,
        counts.held,
        counts.checked,
        client.asked,
        client.searched
    ));
    if let Some(until) = client.limited {
        memo.w = until;
        // Said when a search of the sets brought could not be read; otherwise the log is enough.
        if complete.len() < asked {
            said = said.or(Some(Fault::Stopped(Stop::Limited(until))));
        }
        client.host.log(&format!("refresh: GitHub's rate limit met after {} request(s): nothing asked before {}", client.asked, sioul_extension::ical::rfc3339(until)));
    }
    client.host.log(&format!("refresh: {}", people.line));
    if let Some(fault) = &said {
        client.host.log(&format!("refresh: {}", fault.detail()));
    }
    Ok(Refreshed { reply: RefreshReply { contacts: vec![people.set], problem: said.map(|fault| fault.problem()), ..RefreshReply::default() }, tasks, memo: Some(memo.text()), let_go: vec![people::SET_ID.into()], readings: Vec::new(), money: Vec::new() })
}

/// An instant as a search's `updated:` range ends with it: GitHub's documented
/// form, `YYYY-MM-DDTHH:MM:SS+00:00`.
fn up_to(at: i64) -> String {
    let mut text = sioul_extension::ical::rfc3339(at);
    text.pop();
    text + "+00:00"
}

/// Where a search of a first run's read of what closed reads on at the next
/// run, after one run of it: [`SWEPT`] once it `ended` (no page left past
/// those read; an answer GitHub says incomplete counts as read, as it did
/// before, so that a search GitHub keeps answering so never holds the sets
/// for ever); else from the oldest change it read (that instant again, its
/// range's end counts it), or a second before where it began when it read
/// nothing older (it always goes on); where it was when it read nothing.
fn next_cursor(cursor: i64, ended: bool, oldest: Option<i64>) -> i64 {
    match (ended, oldest) {
        (true, _) => SWEPT,
        (false, Some(oldest)) if cursor <= 0 || oldest < cursor => oldest,
        (false, Some(_)) => cursor - 1,
        (false, None) => cursor,
    }
}

// ---------------------------------------------------------------- what went wrong

/// What went wrong, before it is a problem said to Sioul. Its words never hold the token.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Fault {
    SignIn(String),
    Unreachable(String),
    Refused(String),
    Changed(String),
    Stopped(Stop),
}

impl Fault {
    /// A request's outcome that is not what was wanted, about `what`.
    fn of(got: Got, what: &str) -> Self {
        match got {
            Got::Failed(403, said) => Self::Refused(format!("GitHub refused {what}: {said}")),
            Got::Failed(status, _) if status >= 500 => Self::Unreachable(format!("GitHub answered {status} for {what}")),
            Got::Failed(status, said) => Self::Changed(format!("GitHub answered {status} for {what}: {said}")),
            Got::Unanswered(why) => Self::from_refused(&why),
            Got::Limited => Self::Unreachable(format!("GitHub's rate limit refused {what}")),
            _ => Self::Changed(format!("an unexpected answer for {what}")),
        }
    }

    /// Sioul's refusal of an ask: the network or a limit means GitHub could not be reached now; anything else, that the extension needs an update.
    fn from_refused(why: &str) -> Self {
        let detail = format!("Sioul refused: {why}");
        match why {
            "network" | "time" | "keyring" | "count" => Self::Unreachable(detail),
            _ => Self::Changed(detail),
        }
    }

    fn detail(&self) -> String {
        match self {
            Self::SignIn(d) | Self::Unreachable(d) | Self::Refused(d) | Self::Changed(d) => d.clone(),
            Self::Stopped(Stop::Token) => "GitHub refused the access token".into(),
            Self::Stopped(Stop::Limited(until)) => format!("GitHub's rate limit: nothing asked before {}", sioul_extension::ical::rfc3339(*until)),
        }
    }

    fn problem(&self) -> Problem {
        let kind = match self {
            Self::SignIn(_) | Self::Stopped(Stop::Token) => ProblemKind::SignIn,
            Self::Unreachable(_) | Self::Stopped(Stop::Limited(_)) => ProblemKind::Unreachable,
            Self::Refused(_) => ProblemKind::Refused,
            Self::Changed(_) => ProblemKind::Changed,
        };
        Problem::new(kind, self.detail())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_search_says_issues_or_pull_requests_and_leaves_archives_aside() {
        for (_, query) in SEARCHES {
            assert!(query.contains("is:issue") ^ query.contains("is:pr"), "{query}");
            assert!(query.starts_with("is:open ") && query.ends_with(" archived:false"), "{query}");
        }
        let keys: Vec<&str> = SETS.iter().flat_map(|set| set.searches.iter().copied()).collect();
        assert_eq!(keys, SEARCHES.iter().map(|(key, _)| *key).collect::<Vec<_>>(), "each search behind one set, in the sets' order");
        assert_eq!(SETS.iter().map(|set| set.id).collect::<Vec<_>>(), ["assigned", "reviews", "authored", "mentioned"], "the sets' fixed ids, strongest first");
        assert_eq!(search_address("is:open is:pr assignee:@me archived:false", 2), "https://api.github.com/search/issues?q=is%3Aopen+is%3Apr+assignee%3A%40me+archived%3Afalse&sort=updated&order=desc&per_page=100&page=2");
    }

    /// A first run's read of what closed goes on where it stopped, always
    /// further back, and ends once a search is read to its end (the GitHub
    /// review of 3 December 2026, M2).
    #[test]
    fn a_read_of_what_closed_goes_on_from_its_oldest_change_and_always_moves() {
        assert_eq!(next_cursor(0, true, Some(500)), SWEPT, "read to its end");
        assert_eq!(next_cursor(900, true, None), SWEPT);
        assert_eq!(next_cursor(0, false, Some(500)), 500, "cut at its pages: on from the oldest change read");
        assert_eq!(next_cursor(900, false, Some(500)), 500);
        assert_eq!(next_cursor(500, false, Some(500)), 499, "nothing older read: a second before, never the same place again");
        assert_eq!(next_cursor(900, false, None), 900, "nothing read: the same place at the next run");
        assert_eq!(next_cursor(0, false, None), 0);
        assert_eq!(up_to(1_795_341_600), "2026-11-22T10:00:00+00:00", "GitHub's documented form of a time in a search");
        assert_eq!(search_address(&format!("is:closed is:issue updated:2026-08-24..{}", up_to(1_795_341_600)), 1), "https://api.github.com/search/issues?q=is%3Aclosed+is%3Aissue+updated%3A2026-08-24..2026-11-22T10%3A00%3A00%2B00%3A00&sort=updated&order=desc&per_page=100&page=1", "the offset's + encoded, never read as a space");
    }
}
