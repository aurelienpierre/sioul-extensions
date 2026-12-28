// SPDX-License-Identifier: GPL-3.0-or-later

//! The people of your threads, as one set of contacts: who opened, commented
//! on or reviewed the issues and pull requests of the sets brought (each set
//! that has a list on this device, as the call says; all four when it says
//! nothing), in the last twelve months.
//!
//! - **Who**: a person's own account only: never an account GitHub marks as
//!   a bot, a mannequin (an account of an import), an organisation or the
//!   account standing for a deleted one, never the signed-in account. Only
//!   the people of these threads, never a repository's whole crowd, and no
//!   commit's author.
//! - **Read**: an item's comments (`GET /repos/{o}/{r}/issues/{n}/comments`)
//!   only when it changed since its people were last read, and then only
//!   `since` that time (the last twelve months on a first read); a pull
//!   request's reviews (`GET /repos/{o}/{r}/pulls/{n}/reviews`) likewise.
//!   Then each person's public profile (`GET /users/{login}`), at most once a
//!   month (the memo keeps the day). Of a comment or a review, only who wrote
//!   it and when: never a word of it.
//! - **Handed**: each person whose profile was read this run, most recent
//!   activity first: their account's number as the id (a
//!   renamed account stays one person), the profile's name (else the login),
//!   its company, its **public** e-mail address when it shows one (never a
//!   `noreply` address, never a commit's), and the profile's
//!   address. Never an avatar, a biography, a location. Sioul only adds to
//!   cards and never deletes one, so a person not handed this run keeps their
//!   card as it is; the set says `let_go`: a card the person deletes does not
//!   come back.
//! - **2,000 people at most**: the memo knows each person whose
//!   profile was read, by the day it was; a person not known yet is read only
//!   while fewer than 2,000 are, and a person whose profile was last read
//!   more than [`FORGOTTEN_DAYS`] days ago (no activity in your threads for
//!   over a year since) leaves the known, making room. When the memo must
//!   shed what it knows to fit, the bound loosens by that much.
//! - **Bounded requests**: threads use at most half the requests a run has
//!   left, and profiles the rest; what does not fit waits for the next run (an
//!   item's time is written only once its people's profiles are read; a
//!   thread of more than three pages of comments keeps how far it was read,
//!   the time of its last comment read, and goes on from there).
//! - **Counted**: how many people each set's threads hold, as numbers only,
//!   in the extension's log.

use crate::api::{API, Client, Got, MOST_REQUESTS, Stop};
use crate::items::{self, Item, Someone};
use serde_json::Value;
use sioul_extension::{Contact, ContactSet, url};
use std::collections::BTreeMap;

/// The set's id, stable: the person's choice of address book is kept by it.
pub const SET_ID: &str = "people";
const EN: &str = "People of your threads";
const FR: &str = "Les personnes de vos fils de discussion";
/// The most people known.
pub const MOST_PEOPLE: usize = 2_000;
/// The window of activity that counts: twelve months.
const YEAR: i64 = 365 * 86_400;
/// A profile is read again after this many days.
const MONTH_DAYS: i64 = 30;
/// A person whose profile was last read this many days ago is no longer
/// known: twelve months of the window and a month of reading.
pub const FORGOTTEN_DAYS: i64 = 395;
/// The most pages of an item's comments, or of a pull request's reviews, read in one run.
const MOST_PAGES: usize = 3;
const PAGE: usize = 100;

/// A thread: an item handed this run, and the sets it is in (a bit each, in the sets' order).
pub struct Thread<'a> {
    pub item: &'a Item,
    pub sets: u8,
}

/// Someone seen in the threads: their latest activity there, its login then,
/// the sets they were seen in, and in each item their earliest activity (or
/// that they opened it).
struct Noted {
    login: String,
    last: i64,
    sets: u8,
    items: BTreeMap<String, Seen>,
}

/// Someone's earliest comment or review in an item, or that they opened it.
#[derive(Clone, Copy)]
enum Seen {
    Opened,
    At(i64),
}

/// What reading the people came to.
pub struct Outcome {
    pub set: ContactSet,
    /// The items whose people are read now, with until when: now when all
    /// of them were, else the time of the last comment read.
    pub read: Vec<(String, i64)>,
    /// The people whose profile was asked now (read, or no longer there).
    pub asked: Vec<String>,
    /// Numbers for the log.
    pub line: String,
}

impl Outcome {
    /// The set with nobody, when it has no address book: nothing asked.
    pub fn none(french: bool) -> Self {
        Self { set: ContactSet { id: SET_ID.into(), name: (if french { FR } else { EN }).into(), people: Vec::new(), ..ContactSet::default() }, read: Vec::new(), asked: Vec::new(), line: "people: not brought, nothing asked".into() }
    }
}

/// A public e-mail address as a card may hold it; never a `noreply` one (GitHub's `…@users.noreply.github.com`, or any address that says it takes no reply).
fn public_address(text: &str) -> Option<String> {
    let text = text.trim();
    let (local, domain) = text.rsplit_once('@')?;
    let lower = text.to_ascii_lowercase();
    let reads = !local.is_empty() && domain.contains('.') && !domain.starts_with('.') && !domain.ends_with('.') && text.len() <= 254 && !text.chars().any(|c| c.is_whitespace() || c.is_control());
    (reads && !lower.contains("noreply") && !lower.contains("no-reply")).then(|| text.to_string())
}

/// A person of a public profile (`GET /users/{login}`), when it is still the account `id` and a person's.
fn person(profile: &Value, id: u64) -> Option<Contact> {
    if profile["id"].as_u64() != Some(id) || profile["type"].as_str() != Some("User") {
        return None;
    }
    let login = profile["login"].as_str().filter(|login| items::login_reads(login))?;
    let name = profile["name"].as_str().map(items::one_line).filter(|name| !name.is_empty()).unwrap_or_else(|| login.to_string());
    // GitHub writes an organisation's company as "@octo": the name without its sign.
    let org = profile["company"].as_str().map(items::one_line).map(|company| company.trim_start_matches('@').trim().to_string()).unwrap_or_default();
    let emails = profile["email"].as_str().and_then(public_address).into_iter().collect();
    Some(Contact { id: id.to_string(), name, org, emails, profiles: vec![format!("https://github.com/{login}")], ..Contact::default() })
}

/// Who of `list` (comments or reviews) to note, with when: their `key` time within the window.
fn each(list: &[Value], key: &str, mut note: impl FnMut(Someone, i64)) {
    for one in list {
        if let (Some(someone), Some(at)) = (items::someone(&one["user"], one["author_association"].as_str()), one[key].as_str().and_then(items::seconds)) {
            note(someone, at);
        }
    }
}

/// How far a list was read, and the creation time of the last one read in its order (GitHub lists comments by ascending id).
enum Paged {
    Whole,
    /// Three full pages: the list goes on.
    Bounded(Option<i64>),
    /// A page did not come.
    Failed(Option<i64>),
}

/// Every page (three at most) of a list at `base`.
fn pages(client: &mut Client, base: &str, query: &[(&str, &str)], key: &str, mut note: impl FnMut(Someone, i64)) -> Result<Paged, Stop> {
    let mut last = None;
    for page in 1..=MOST_PAGES {
        if !client.may_ask_people() {
            return Ok(Paged::Failed(last));
        }
        let page_text = page.to_string();
        let mut pairs: Vec<(&str, &str)> = query.to_vec();
        pairs.extend([("per_page", "100"), ("page", page_text.as_str())]);
        match client.get(&url::with_query(base, &pairs), false)? {
            Got::Fresh(Value::Array(list)) => {
                each(&list, key, &mut note);
                last = list.last().and_then(|one| one["created_at"].as_str()).and_then(items::seconds).or(last);
                if list.len() < PAGE {
                    return Ok(Paged::Whole);
                }
            }
            // The item is gone: nothing more to read of it.
            Got::Missing => return Ok(Paged::Whole),
            _ => return Ok(Paged::Failed(last)),
        }
    }
    Ok(Paged::Bounded(last))
}

/// The people of `threads`: `read` (each item's last read), `profiles` (each person's last profile day), `me` the account.
pub fn read(client: &mut Client, threads: &[Thread], read: &BTreeMap<String, i64>, profiles: &BTreeMap<String, i64>, me: u64, now: i64, set_ids: &[&str], french: bool) -> Result<Outcome, Stop> {
    let window = now - YEAR;
    let today = now.div_euclid(86_400);
    let mut order: Vec<&Thread> = threads.iter().collect();
    order.sort_by(|a, b| b.item.updated.cmp(&a.item.updated).then(a.item.id.cmp(&b.item.id)));
    let mut noted: BTreeMap<u64, Noted> = BTreeMap::new();
    let note = |noted: &mut BTreeMap<u64, Noted>, someone: Someone, at: i64, opened: bool, thread: &Thread| {
        if someone.id == me || at < window {
            return;
        }
        let seen = noted.entry(someone.id).or_insert_with(|| Noted { login: someone.login.clone(), last: at, sets: 0, items: BTreeMap::new() });
        if at >= seen.last {
            seen.last = at;
            seen.login = someone.login;
        }
        seen.sets |= thread.sets;
        let here = seen.items.entry(thread.item.id.clone()).or_insert(Seen::At(at));
        *here = match (*here, opened) {
            (_, true) | (Seen::Opened, _) => Seen::Opened,
            (Seen::At(before), false) => Seen::At(before.min(at)),
        };
    };
    // The threads, the most recently changed first, with half of what this run has left.
    let threads_until = client.asked + MOST_REQUESTS.saturating_sub(client.asked) / 2;
    let mut whole: Vec<(String, i64)> = Vec::new();
    for thread in order {
        let item = thread.item;
        let changed = items::seconds(&item.updated).unwrap_or(i64::MAX);
        let last = read.get(&item.id).copied();
        if last.is_some_and(|at| at >= changed) {
            continue;
        }
        if changed < window {
            whole.push((item.id.clone(), now));
            continue;
        }
        if client.asked >= threads_until {
            continue;
        }
        if last.is_none()
            && let (Some(author), Some(at)) = (&item.author, items::seconds(&item.created))
        {
            note(&mut noted, author.clone(), at, true, thread);
        }
        let since = sioul_extension::ical::rfc3339(last.unwrap_or(window).max(window));
        let comments = format!("{API}/repos/{}/issues/{}/comments", item.repo, item.number);
        let until = match pages(client, &comments, &[("since", &since)], "updated_at", |someone, at| note(&mut noted, someone, at, false, thread))? {
            // Read in full, and a pull request's reviews too (their first three pages: GitHub lists them oldest first, with no `since`).
            Paged::Whole if item.pull => {
                let reviews = format!("{API}/repos/{}/pulls/{}/reviews", item.repo, item.number);
                match pages(client, &reviews, &[], "submitted_at", |someone, at| note(&mut noted, someone, at, false, thread))? {
                    Paged::Whole | Paged::Bounded(_) => Some(now),
                    Paged::Failed(_) => None,
                }
            }
            Paged::Whole => Some(now),
            // Not all: as far as the last comment read, so that the next run goes on from there.
            Paged::Bounded(at) | Paged::Failed(at) => at.filter(|at| last.is_none_or(|before| *at > before)),
        };
        if let Some(until) = until {
            whole.push((item.id.clone(), until));
        }
    }

    // Their profiles, the most recent first, 2,000 at most, each once a month at most.
    let mut people: Vec<(u64, Noted)> = noted.into_iter().collect();
    people.sort_by(|(a_id, a), (b_id, b)| b.last.cmp(&a.last).then(a_id.cmp(b_id)));
    let past_bound = people.len().saturating_sub(MOST_PEOPLE);
    let mut per_set = vec![0usize; set_ids.len()];
    for (_, seen) in &people {
        for (index, count) in per_set.iter_mut().enumerate() {
            if seen.sets & (1 << index) != 0 {
                *count += 1;
            }
        }
    }
    let in_all = people.len();
    people.truncate(MOST_PEOPLE);
    let mut contacts: Vec<Contact> = Vec::new();
    let mut asked: Vec<String> = Vec::new();
    // For each item, the earliest activity of someone whose profile waits (or that they opened it): the item is read on only up to just before it.
    let mut blocked: BTreeMap<String, Seen> = BTreeMap::new();
    let (mut recent, mut waiting, mut past_bound) = (0usize, 0usize, past_bound);
    let mut known = profiles.values().filter(|day| today - **day <= FORGOTTEN_DAYS).count();
    for (id, seen) in people {
        let day = profiles.get(&id.to_string()).filter(|day| today - **day <= FORGOTTEN_DAYS);
        if day.is_some_and(|day| today - day < MONTH_DAYS) {
            recent += 1;
            continue;
        }
        if day.is_none() {
            if known >= MOST_PEOPLE {
                past_bound += 1;
                continue;
            }
            known += 1;
        }
        let got = if client.may_ask_people() { Some(client.get(&format!("{API}/users/{}", seen.login), false)?) } else { None };
        match got {
            Some(Got::Fresh(profile)) => {
                asked.push(id.to_string());
                if let Some(contact) = person(&profile, id).and_then(Contact::bounded) {
                    contacts.push(contact);
                }
            }
            // Renamed since, or gone: asked again in a month, or when it writes again.
            Some(Got::Missing) => asked.push(id.to_string()),
            _ => {
                waiting += 1;
                for (item, here) in seen.items {
                    let merged = match (blocked.get(&item).copied(), here) {
                        (Some(Seen::Opened), _) | (_, Seen::Opened) => Seen::Opened,
                        (Some(Seen::At(a)), Seen::At(b)) => Seen::At(a.min(b)),
                        (None, here) => here,
                    };
                    blocked.insert(item, merged);
                }
            }
        }
    }
    let read_now: Vec<(String, i64)> = whole
        .into_iter()
        .filter_map(|(id, until)| match blocked.get(&id) {
            None => Some((id, until)),
            // Its opener waits: the next run reads it again from where it was.
            Some(Seen::Opened) => None,
            Some(Seen::At(at)) => {
                let until = until.min(at - 1);
                read.get(&id).is_none_or(|before| until > *before).then_some((id, until))
            }
        })
        .collect();
    let counts: Vec<String> = set_ids.iter().zip(&per_set).map(|(set, count)| format!("{set} {count}")).collect();
    let line = format!(
        "people seen in the threads read: {}, {in_all} in all; {} profile(s) read, {recent} read this month already, {waiting} waiting for the next run, {past_bound} past the bound of {MOST_PEOPLE}",
        counts.join(", "),
        asked.len()
    );
    Ok(Outcome { set: ContactSet { id: SET_ID.into(), name: (if french { FR } else { EN }).into(), people: contacts, ..ContactSet::default() }, read: read_now, asked, line })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_profile_gives_a_name_a_company_a_public_address_and_its_page_nothing_else() {
        let profile = json!({ "login": "octo--reviewer", "id": 9_990_003, "type": "User", "name": "Octo\nReviewer", "company": "@example", "email": "octo--reviewer@example.org", "avatar_url": "https://avatars.githubusercontent.com/u/9990003", "bio": "An invented biography.", "location": "Example City", "blog": "https://example.org" });
        let contact = person(&profile, 9_990_003).unwrap();
        assert_eq!(
            serde_json::to_value(&contact).unwrap(),
            json!({ "id": "9990003", "name": "Octo Reviewer", "emails": ["octo--reviewer@example.org"], "org": "example", "profiles": ["https://github.com/octo--reviewer"] }),
            "never the avatar, the biography, the location or the blog"
        );
        // No name: the login. No public address: none.
        let bare = person(&json!({ "login": "octo--quiet", "id": 7, "type": "User", "name": null, "company": null, "email": null }), 7).unwrap();
        assert_eq!((bare.name.as_str(), bare.emails.len(), bare.org.as_str()), ("octo--quiet", 0, ""));
        // Another account than the one seen, a bot, an organisation: nobody.
        assert_eq!(person(&json!({ "login": "octo--org", "id": 8, "type": "User" }), 7), None);
        assert_eq!(person(&json!({ "login": "octo--ci", "id": 7, "type": "Bot" }), 7), None);
        // A managed account's login, with its `_`.
        assert_eq!(person(&json!({ "login": "octo--dev_octo", "id": 7, "type": "User" }), 7).map(|c| c.profiles), Some(vec!["https://github.com/octo--dev_octo".to_string()]));
        for noreply in ["9990003+octo--reviewer@users.noreply.github.com", "octo--reviewer@users.noreply.github.com", "noreply@example.org", "no-reply@example.org", "NoReply@Example.org"] {
            assert_eq!(public_address(noreply), None, "{noreply}");
        }
        for wrong in ["octo--org", "@example.org", "octo--org@example", "octo--org @example.org", "octo--org@.org"] {
            assert_eq!(public_address(wrong), None, "{wrong}");
        }
        assert_eq!(public_address(" Octo@Example.org ").as_deref(), Some("Octo@Example.org"));
    }
}
