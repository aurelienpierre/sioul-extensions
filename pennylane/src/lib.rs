// SPDX-License-Identifier: GPL-3.0-or-later

//! A Pennylane company's customer invoices and customers, read-only, for
//! Sioul. **Unofficial**: not Pennylane's, not endorsed by it.
//!
//! - **The sign-in** is an API token the person makes in Pennylane (Settings
//!   ▸ Connectivity ▸ Developers, "Read only") and pastes into Sioul's form
//!   (`credentials = ["token", "username"]`). The extension checks it (`GET
//!   /me`): its scopes, where they are said in a form it knows, must read
//!   customer invoices and customers. A token of an accounting firm is tied
//!   to no company: the form's second field, left empty otherwise, takes the
//!   company's number, sent with every request (`X-Company-Id`). Without it,
//!   Pennylane refuses such a token (400): said for what it is, and the number asked for; the
//!   reference names no list of companies, so `GET /companies` is tried then
//!   as a courtesy alone (`choose`). The token and the company are kept in
//!   the device's keyring, never in a file or a log.
//! - **What it reads**, by GET alone: the customers (`/customers`) and the
//!   customer invoices (`/customer_invoices`, their lines beside the list with
//!   `include=invoice_lines`, or by their own path when there are more than it
//!   holds, the days of the payments matched to a paid one),
//!   the whole history, with no day's filter (a practitioner's invoices are
//!   also their list of clients). The first read, and one each four weeks
//!   (how long Pennylane keeps its change logs), is whole, paged over several
//!   refreshes (`more`); the others read only what changed since, from the
//!   change logs (`/changelogs/customers`, `/changelogs/customer_invoices`),
//!   an invoice deleted handed on as gone. A change log that no longer reaches
//!   back so far (422) starts a whole read again.
//! - **Its requests are counted before they are asked** (15 December 2026):
//!   an invoice may cost two more requests (its lines apart, its payments'
//!   days), so a page of invoices is never larger than what is left of the
//!   refresh's requests can complete; the whole read goes on after the last
//!   invoice it completed (`id gt`, sorted by id), never the same page again;
//!   the files Sioul wants again take 30 requests at most, going on after
//!   the last one asked at the next refresh; what the change logs name waits
//!   in the memo and is read as the requests allow. An answer of another
//!   shape stops the read: never taken for whole, so nothing is let go.
//! - **Refusals, by their reach**: a detail refused for one invoice (404,
//!   403, 410, 422 on its lines or payments) is that invoice's alone, kept
//!   without it (each detail for itself) and asked again a day later; a list or a change log refused
//!   for good restarts the whole read once a day at most; a 401 stops all
//!   until a sign-in; a 429, or the service down with `retry-after`, waits.
//! - **What it hands back**: the customers as one set of contacts, the
//!   person's clients (`clients: true`), bound to the person's cards by a
//!   number or an e-mail address; and the invoices as one set, each naming
//!   its customer, its PDF's link fetched by Sioul's host itself (the link
//!   lasts 30 minutes). A draft has no file.
//! - **Its pace**: Pennylane lets a token ask 25 times in 5 seconds; Sioul's
//!   host paces the requests (the manifest's `pace`, one fewer), and a refresh
//!   asks 90 at most. A `429` ends the refresh where it stands, kept in the
//!   memo with the time to wait; nothing is asked before then, and after a
//!   wait of a minute at most the reading goes on at Sioul's next minute.
//!
//! No real company, customer, invoice nor token appears in this code or its
//! tests: Pennylane's API address is the only real string, and it is public.

mod api;
#[cfg(test)]
#[path = "../tests/recorded.rs"]
mod recorded;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sioul_extension::{Call, Choice, ContactSet, Days, Extension, Host, Invoice, InvoiceSet, Problem, ProblemKind, RefreshReply, Refreshed, Request, SignInReply, ical, url};
use std::collections::{BTreeMap, BTreeSet};

/// The extension.
pub struct Pennylane;

sioul_extension::export!(Pennylane);

/// Pennylane's company API, version 2 (the only stable one).
pub const API: &str = "https://app.pennylane.com/api/external/v2";
/// The hosts the manifest names for it: the API's (and the PDF's, once the sandbox shows where its links lead).
pub const HOSTS: [&str; 1] = ["app.pennylane.com"];
/// The methods its manifest entry names (`methods = ["GET"]`): Sioul's host
/// refuses any other before anything is sent, whatever this code asks, so a
/// token that could write is used for reading alone.
pub const METHODS: [&str; 1] = ["GET"];
const AGENT: &str = concat!("Sioul-extension-pennylane/", env!("CARGO_PKG_VERSION"));
/// The most requests a refresh asks (Sioul allows 100 a call).
const MOST_REQUESTS: u32 = 90;
/// The most of them the files Sioul wants again take: the change logs and
/// the whole read keep the rest.
const WANTED_SHARE: u32 = 30;
/// The most ids the change logs may leave to read across refreshes; past
/// it, a whole read instead.
const MOST_LEFT: usize = 1_000;
/// The device's clock may run ahead of Pennylane's: the change logs are read
/// from an hour before a whole read began, never from its very second.
const MARGIN: i64 = 3_600;
/// A day: an invoice whose detail was refused is asked again after it, and a
/// refused list restarts the whole read once in it at most.
const DAY: i64 = 86_400;
/// The most details kept as refused (`Memo::details`): past it,
/// the oldest mark goes, and its detail is asked again when its invoice is.
const MOST_DETAILS: usize = 500;
/// A page of a list, and of a change log.
const PAGE: u32 = 100;
const CHANGES_PAGE: u32 = 1000;
/// The most pages of a whole read in one refresh: what Sioul's interpreter
/// reads well within a call (about a thousand invoices with their lines).
/// A page of invoices is also never larger than the refresh's requests left
/// can complete (`invoice_page`).
const PAGES: u32 = 10;
/// How long Pennylane keeps its change logs: a whole read at least this often.
const RETAINED: i64 = 28 * 86_400;
/// A day less, so that the next whole read comes before the log forgets.
const WHOLE_AGAIN: i64 = RETAINED - 86_400;
/// The most ids a whole read lists across its refreshes, kept in the memo
/// (64 KiB): past it, the read is not said whole, and nothing is let go.
const MOST_LISTED: usize = 4_000;
/// The ids asked at once by a filter `in`.
const AT_ONCE: usize = 100;
/// A wait this short is over when Sioul runs again for `more`, a minute later.
const SOON: i64 = 60;
/// When Pennylane says to wait and does not say how long.
const WAIT: i64 = 60;
/// The sets' ids.
const CUSTOMERS: &str = "customers";
const INVOICES: &str = "invoices";
/// Asked with every list of invoices: those Pennylane made from imported
/// accounting entries too, which it leaves out unless asked. The whole
/// history is said to be read, and a company that came to Pennylane from
/// other software has its older invoices there.
const IMPORTED: &str = "include_invoices_created_from_ledger_entries=true";
/// An invoice's details, as `Memo::details` names them.
const LINES: &str = "lines";
const PAYMENTS: &str = "payments";

// ---------------------------------------------------------------- what is kept

/// The keyring's entry: the token, and the company a firm's token reaches.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Kept {
    /// The API token.
    t: String,
    /// The company's id, for a firm's token; "" for a company's own.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    c: String,
}

/// Where a whole read stands, across refreshes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Whole {
    /// `customers`, then `invoices`.
    stage: String,
    /// The customers' next page's cursor; "" the first.
    #[serde(default)]
    cursor: String,
    /// The invoices: the id of the last one read whole; the next page asks
    /// for those after it (sorted by id). "" none yet.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    after: String,
    /// The first day of the invoices it reads (`date gteq`), for a read an
    /// older version began from 1 January of the year before; "" the whole
    /// history, every read this version begins.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    since: String,
    /// When it began (seconds since 1970): the change logs are read from there next.
    began: i64,
    /// Every invoice's id read so far; empty past `MOST_LISTED` (`overflow`).
    #[serde(default)]
    listed: Vec<String>,
    #[serde(default)]
    overflow: bool,
}

/// What the extension keeps between its refreshes on one device (Sioul's memo).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Memo {
    /// The company it was kept for ("" a company's own token): another one, and it starts again.
    #[serde(default)]
    company: String,
    /// The change logs read up to (RFC 3339 instants); "" before the first whole read ended.
    #[serde(default)]
    customers_at: String,
    #[serde(default)]
    invoices_at: String,
    /// When the last whole read began (seconds since 1970); 0 never.
    #[serde(default)]
    whole_at: i64,
    /// The last whole read ended reading the whole history (an older
    /// version read from 1 January of the year before): false, and a whole
    /// read begins at once.
    #[serde(default)]
    history: bool,
    /// A whole read under way.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    whole: Option<Whole>,
    /// Nothing is asked before then: Pennylane said to wait (seconds since 1970).
    #[serde(default)]
    wait_until: i64,
    /// What the change logs named, still to read: customers' and invoices' ids.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    customers_left: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    invoices_left: Vec<String>,
    /// The last file wanted again that was asked: the next refresh goes on after it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    wanted_after: String,
    /// The details of invoices Pennylane refused (404, 403, 410, 422), as
    /// `<id>/lines` and `<id>/payments`, with when: the invoice kept without
    /// that one, asked again a day later, or when a change log names it.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    details: BTreeMap<String, i64>,
    /// When a refused list last restarted the whole read: once a day at most.
    #[serde(default, skip_serializing_if = "is_zero")]
    restarted_at: i64,
    /// Since when Pennylane refuses a list or a change log: said on the card
    /// until a refresh goes through again. 0: it does not.
    #[serde(default, skip_serializing_if = "is_zero")]
    refused_since: i64,
}

fn is_zero(value: &i64) -> bool {
    *value == 0
}

impl Memo {
    fn read(memo: Option<&str>, company: &str) -> Memo {
        memo.and_then(|m| serde_json::from_str::<Memo>(m).ok()).filter(|m| m.company == company).unwrap_or(Memo { company: company.to_string(), ..Memo::default() })
    }

    /// The marks of an invoice's details forgotten: they are asked again.
    fn ask_details_again(&mut self, id: &str) {
        self.details.retain(|detail, _| invoice_of(detail) != id);
    }
}

/// A detail of an invoice, as `Memo::details` names it.
fn detail_of(id: &str, which: &str) -> String {
    format!("{id}/{which}")
}

/// The invoice of a detail of `Memo::details`.
fn invoice_of(detail: &str) -> &str {
    detail.split('/').next().unwrap_or(detail)
}

// ---------------------------------------------------------------- the requests

/// Why a read stopped.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Stop {
    /// The token was refused (401): sign in again.
    SignIn(String),
    /// A scope missing, or the company out of reach (403).
    Refused(String),
    /// Pennylane asks to wait, this many seconds (429).
    Wait(i64),
    /// The change log no longer reaches back so far (422 on a change log).
    TooOld,
    /// The network, or Pennylane, failed.
    Unreachable(String),
    /// An answer that does not read, or not of the shape a list has.
    Changed(String),
    /// A request Pennylane refuses for good (400, 404…): a whole read
    /// starts again from its beginning rather than asking it again.
    Rejected(String),
    /// This refresh's requests are spent.
    Spent,
}

/// The API, through Sioul's host, within this refresh's requests.
struct Api<'a> {
    host: &'a mut dyn Host,
    token: String,
    company: String,
    asked: u32,
    /// The most requests asked by now: `MOST_REQUESTS`, less while the files wanted take their share.
    most: u32,
}

impl Api<'_> {
    /// The requests left now.
    fn left(&self) -> u32 {
        self.most.saturating_sub(self.asked)
    }

    /// A GET of `path` (with its query), its JSON answer.
    fn get(&mut self, path: &str) -> Result<Value, Stop> {
        if self.asked >= self.most {
            return Err(Stop::Spent);
        }
        self.asked += 1;
        let mut request = Request::get(format!("{API}{path}")).header("Accept", "application/json").header("Authorization", &format!("Bearer {}", self.token)).header("User-Agent", AGENT);
        if !self.company.is_empty() {
            request = request.header("X-Company-Id", &self.company);
        }
        let step = path.split('?').next().unwrap_or(path).to_string();
        let answer = self.host.web(&request).map_err(|refused| Stop::Unreachable(format!("{step}: refused by Sioul: {}", refused.0)))?;
        match answer.status {
            200 => answer.json().ok_or_else(|| Stop::Changed(format!("{step}: an answer that is not JSON"))),
            401 => Err(Stop::SignIn(format!("{step}: 401, the token was refused or has expired"))),
            403 => Err(Stop::Refused(format!("{step}: 403{}", error_of(&answer.body)))),
            422 if step.starts_with("/changelogs/") => Err(Stop::TooOld),
            429 => Err(Stop::Wait(retry_after(&answer).unwrap_or(WAIT))),
            status @ 400..=499 => Err(Stop::Rejected(format!("{step}: {status}{}", error_of(&answer.body)))),
            // The service down for a while: waited for, as long as it says, when it says.
            500..=599 if retry_after(&answer).is_some() => Err(Stop::Wait(retry_after(&answer).unwrap_or(WAIT))),
            status => Err(Stop::Unreachable(format!("{step}: {status}{}", error_of(&answer.body)))),
        }
    }
}

/// How long an answer says to wait (`retry-after`, in seconds), when it says.
fn retry_after(answer: &sioul_extension::Answer) -> Option<i64> {
    answer.header("retry-after").and_then(|s| s.trim().parse::<i64>().ok()).filter(|s| *s > 0)
}

/// Pennylane's own error words, cut to 120 characters: its `message`, which
/// says which scope is missing, else its `error`, a code. They are shown on
/// the card and in the log as Pennylane wrote them; the token is hidden there
/// (`Host::hide`), and no request of this extension carries another secret.
fn error_of(body: &str) -> String {
    let body: Value = serde_json::from_str(body).unwrap_or_default();
    let said = Some(api::text(&body["message"])).filter(|m| !m.is_empty()).unwrap_or_else(|| api::text(&body["error"]));
    let said: String = said.chars().filter(|c| !c.is_control()).take(120).collect();
    if said.is_empty() { String::new() } else { format!(" ({said})") }
}

/// A list's items, and the next page's cursor when there is more. An answer
/// of another shape (no list of `items`, no `has_more`, `has_more` without a
/// `next_cursor`) stops the read (`Stop::Changed`): never taken for the end
/// of a list, so that a whole read is never said whole on it and nothing is
/// let go ("degraded, never destructive").
fn page(value: &Value, step: &str) -> Result<(Vec<Value>, Option<String>), Stop> {
    let shape = |what: &str| Stop::Changed(format!("{step}: an answer of another shape ({what})"));
    let items = value["items"].as_array().ok_or_else(|| shape("no list of items"))?.clone();
    if !value["has_more"].as_bool().ok_or_else(|| shape("no has_more"))? {
        return Ok((items, None));
    }
    let cursor = api::text(&value["next_cursor"]);
    if cursor.is_empty() {
        return Err(shape("more announced without a cursor"));
    }
    Ok((items, Some(cursor)))
}

/// A filter of Pennylane's lists, as its query writes it.
fn filter(field: &str, operator: &str, value: Value) -> String {
    url::encode(&serde_json::json!([{ "field": field, "operator": operator, "value": value }]).to_string())
}

// ---------------------------------------------------------------- the calls

/// The scopes a token must hold to be read: customer invoices and customers.
const NEEDED: [&str; 2] = ["customer_invoices", "customers"];

/// The scopes of `NEEDED` a token lacks, by what `/me` says of it: a bare
/// name (`customers`, as the schema of `/me` has it) or one with its right
/// (`customers:readonly`, `customers:all`, as the scopes' page has it) both
/// read. Said in a form that is neither, or saying nothing of either right
/// nor name known here, nothing is refused: the first request's 403 tells.
fn missing(scopes: &Value) -> Vec<&'static str> {
    let held: Vec<String> = scopes.as_array().map(|all| all.iter().map(api::text).collect()).unwrap_or_default();
    let parts = |scope: &str| scope.split_once(':').map_or((scope.to_string(), String::new()), |(name, right)| (name.to_string(), right.to_string()));
    let known = |scope: &String| {
        let (name, right) = parts(scope);
        !name.is_empty() && name.chars().all(|c| c.is_ascii_lowercase() || c == '_') && matches!(right.as_str(), "" | "readonly" | "all")
    };
    let speaks = held.iter().any(|scope| scope.contains(':') || NEEDED.contains(&scope.as_str()));
    if !speaks || !held.iter().all(known) {
        return Vec::new();
    }
    NEEDED.into_iter().filter(|needed| !held.iter().any(|scope| parts(scope).0 == *needed)).collect()
}

/// What a firm's token without its company's number is told.
const FIRM: &str = "the token seems to be an accounting firm's, which reaches several companies: give the company's number too, in the form's second field";

impl Extension for Pennylane {
    fn sign_in(host: &mut dyn Host, call: &Call) -> SignInReply {
        let typed = call.credentials.as_ref().and_then(|c| c.token.clone()).map(|t| t.trim().to_string()).filter(|t| !t.is_empty());
        // After a choice, the token typed with it, else the one kept when the choice was asked.
        let kept: Option<Kept> = host.secret().ok().flatten().and_then(|s| serde_json::from_str(&s).ok());
        let Some(token) = typed.or_else(|| call.choice.as_ref().and(kept.map(|k| k.t))) else {
            return SignInReply::Problem(Problem::new(ProblemKind::SignIn, "the form: no token was given"));
        };
        host.hide(&[&token]);
        // The company's number, for a firm's token: digits, whatever spaces
        // they are pasted with, as Pennylane's own ids write them (no zero
        // before: `/me`'s would never be the same).
        let number: String = call.credentials.as_ref().and_then(|c| c.username.as_deref()).unwrap_or_default().chars().filter(|c| !c.is_whitespace()).collect();
        if !number.chars().all(|c| c.is_ascii_digit()) {
            return SignInReply::Problem(Problem::new(ProblemKind::Refused, "the form: the company's number is made of digits alone (leave it empty for a company's own token)"));
        }
        let company = call.choice.clone().unwrap_or_else(|| number.trim_start_matches('0').to_string());
        let mut api = Api { host, token: token.clone(), company: company.clone(), asked: 0, most: MOST_REQUESTS };
        let me = match api.get("/me") {
            Ok(me) => me,
            Err(Stop::Rejected(why)) if !company.is_empty() => return SignInReply::Problem(Problem::new(ProblemKind::Refused, format!("{why}: the token does not reach the company of this number"))),
            // A firm's token without a company: 400 (Pennylane's page of the firms' API, « Errors »).
            // A 403 is a permission missing, said as any other (`problem_of`).
            Err(Stop::Rejected(why)) => {
                api.host.log(&format!("sign-in: {why}"));
                Value::Null
            }
            Err(stop) => return SignInReply::Problem(problem_of(&stop)),
        };
        // The scopes, when /me says them: reading customer invoices and customers.
        let lacking = missing(&me["scopes"]);
        if !lacking.is_empty() {
            return SignInReply::Problem(Problem::new(ProblemKind::Refused, format!("/me: the token does not read {} (make it again with them, read only)", lacking.join(" nor "))));
        }
        // A company's own token, given a number all the same: Pennylane passes the number over, and it is not kept.
        let bound = api::id(&me["company"]);
        if !bound.is_empty() && bound != company {
            api.company.clear();
        }
        // A firm's token without its company's number: Pennylane names no list of companies, asked all the same.
        if company.is_empty() && bound.is_empty() {
            match api.get("/companies") {
                Ok(listed) => {
                    let choices: Vec<Choice> = page(&listed, "/companies").map(|p| p.0).unwrap_or_default().iter().filter_map(|c| Some(Choice { id: api::id(c), name: api::text(&c["name"]) }).filter(|c| !c.id.is_empty() && !c.name.is_empty())).collect();
                    match choices.len() {
                        0 => return SignInReply::Problem(Problem::new(ProblemKind::Refused, FIRM)),
                        1 => api.company = choices[0].id.clone(),
                        _ => {
                            let pending = serde_json::to_string(&Kept { t: token, c: String::new() }).unwrap_or_default();
                            if api.host.keep_secret(&pending).is_err() {
                                return SignInReply::Problem(Problem::new(ProblemKind::Refused, "the keyring: the token could not be kept on this device"));
                            }
                            return SignInReply::Choose(choices);
                        }
                    }
                }
                Err(Stop::Refused(_) | Stop::Rejected(_)) => return SignInReply::Problem(Problem::new(ProblemKind::Refused, FIRM)),
                Err(stop) => return SignInReply::Problem(problem_of(&stop)),
            }
        }
        let kept = serde_json::to_string(&Kept { t: token, c: api.company.clone() }).unwrap_or_default();
        match api.host.keep_secret(&kept) {
            Ok(()) => {
                api.host.log("sign-in: the token reads customer invoices and customers; kept on this device");
                SignInReply::SignedIn
            }
            Err(refused) => SignInReply::Problem(Problem::new(ProblemKind::Refused, format!("the keyring: the token could not be kept ({})", refused.0))),
        }
    }

    fn refreshed(host: &mut dyn Host, call: &Call) -> Refreshed {
        let kept: Option<Kept> = match host.secret() {
            Ok(secret) => secret.and_then(|s| serde_json::from_str(&s).ok()),
            Err(refused) => return RefreshReply::problem(ProblemKind::Refused, format!("the keyring did not answer ({})", refused.0)).into(),
        };
        let Some(kept) = kept.filter(|k| !k.t.is_empty()) else { return RefreshReply::problem(ProblemKind::SignIn, "no sign-in is kept on this device").into() };
        host.hide(&[&kept.t]);
        let now = host.now();
        let mut memo = Memo::read(call.memo.as_deref(), &kept.c);
        if memo.wait_until > now {
            host.log(&format!("refresh: Pennylane asked to wait; nothing asked before {}", ical::rfc3339(memo.wait_until)));
            return Refreshed { reply: RefreshReply { more: memo.wait_until - now <= SOON, ..RefreshReply::default() }, memo: None, ..Refreshed::default() };
        }
        memo.wait_until = 0;
        let mut api = Api { host, token: kept.t.clone(), company: kept.c.clone(), asked: 0, most: MOST_REQUESTS };
        let mut read = Read::default();
        let stop = refresh(&mut api, &mut memo, &mut read, &call.wanted_files, now).err();
        let (reply_problem, more) = match &stop {
            // More while a whole read is under way or due, or the change logs left something to read.
            None => (None, memo.whole.is_some() || memo.whole_at == 0 || !memo.customers_left.is_empty() || !memo.invoices_left.is_empty()),
            Some(Stop::Spent) => (None, true),
            Some(Stop::Wait(seconds)) => {
                memo.wait_until = now + seconds;
                api.host.log(&format!("refresh: Pennylane asked to wait {seconds} s; what was read is handed, the rest at a later refresh"));
                // A short wait is over by Sioul's next minute: a first reading cut by it goes on then,
                // not three hours later.
                (None, *seconds <= SOON)
            }
            Some(other) => (Some(problem_of(other)), false),
        };
        api.host.log(&format!("refresh: {} requests; {} customers, {} invoices, {} gone{}", api.asked, read.customers.len(), read.invoices.len(), read.gone.len(), if read.whole { "; a whole read ended" } else { "" }));
        let today = ical::civil(now.div_euclid(86_400));
        let mut reply = RefreshReply { more, problem: reply_problem, ..RefreshReply::default() };
        if !read.customers.is_empty() {
            reply.contacts = vec![ContactSet { id: CUSTOMERS.into(), name: if call.french() { "Clients Pennylane".into() } else { "Pennylane customers".into() }, people: read.customers, clients: true }];
        }
        if !read.invoices.is_empty() || !read.gone.is_empty() || read.whole {
            reply.invoices = Some(InvoiceSet {
                id: INVOICES.into(),
                name: if call.french() { "Factures Pennylane".into() } else { "Pennylane invoices".into() },
                customers: CUSTOMERS.into(),
                // The whole history: no period, every invoice kept is the service's to say gone.
                period: (!read.since.is_empty()).then(|| Days { from: read.since.clone(), until: format!("{:04}-{:02}-{:02}", today.0, today.1, today.2) }),
                whole: read.whole,
                listed: read.listed,
                items: read.invoices,
                gone: read.gone,
            });
        }
        Refreshed { reply, memo: serde_json::to_string(&memo).ok(), ..Refreshed::default() }
    }
}

/// A stop as Sioul says it.
fn problem_of(stop: &Stop) -> Problem {
    match stop {
        Stop::SignIn(why) => Problem::new(ProblemKind::SignIn, why.clone()),
        Stop::Refused(why) => Problem::new(ProblemKind::Refused, format!("{why}: the token may lack a scope (customer invoices, customers, read only), or the company is out of its reach")),
        Stop::Wait(seconds) => Problem::new(ProblemKind::Unreachable, format!("Pennylane asked to wait {seconds} s")),
        Stop::TooOld => Problem::new(ProblemKind::Changed, "a change log that no longer reaches back so far"),
        Stop::Unreachable(why) => Problem::new(ProblemKind::Unreachable, why.clone()),
        Stop::Changed(why) => Problem::new(ProblemKind::Changed, why.clone()),
        Stop::Rejected(why) => Problem::new(ProblemKind::Changed, format!("Pennylane refuses a list ({why}); the invoices kept stay as they are, and the whole read starts again once a day")),
        Stop::Spent => Problem::new(ProblemKind::Unreachable, "this refresh's requests were spent"),
    }
}

/// What a refresh read.
#[derive(Debug, Default)]
struct Read {
    customers: Vec<sioul_extension::Contact>,
    invoices: Vec<Invoice>,
    gone: Vec<String>,
    whole: bool,
    listed: Vec<String>,
    /// The first day a whole read under way reads from ("" the whole history).
    since: String,
}

impl Read {
    fn add_customer(&mut self, value: &Value) {
        if let Some(person) = api::customer(value)
            && !self.customers.iter().any(|c| c.id == person.id)
        {
            self.customers.push(person);
        }
    }

    fn add_invoice(&mut self, invoice: Invoice) {
        if let Some(at) = self.invoices.iter().position(|i| i.id == invoice.id) {
            self.invoices[at] = invoice;
        } else if self.invoices.len() < sioul_extension::MOST_INVOICES {
            self.invoices.push(invoice);
        }
    }
}

/// One refresh: the files Sioul wants first (fresh links, `WANTED_SHARE`
/// requests at most), then a whole read when one is due or under way, else
/// what changed since the last.
fn refresh(api: &mut Api, memo: &mut Memo, read: &mut Read, wanted: &[String], now: i64) -> Result<(), Stop> {
    let result = (|| -> Result<(), Stop> {
        wanted_read(api, memo, read, wanted, now)?;
        let whole_due = memo.whole.is_some() || !memo.history || memo.invoices_at.is_empty() || memo.customers_at.is_empty() || now - memo.whole_at >= WHOLE_AGAIN;
        if whole_due {
            return whole_read(api, memo, read, now);
        }
        match changes(api, memo, read, now) {
            // The change log forgot: a whole read, at once.
            Err(Stop::TooOld) => {
                api.host.log("refresh: a change log no longer reaches back so far; a whole read begins");
                memo.customers_at.clear();
                memo.invoices_at.clear();
                whole_read(api, memo, read, now)
            }
            other => other,
        }
    })();
    match result {
        Err(Stop::Rejected(why)) => Err(refused_list(api, memo, now, &why)),
        // Through: no refusal to say any more.
        Ok(()) => {
            memo.refused_since = 0;
            Ok(())
        }
        Err(Stop::Spent) => {
            memo.refused_since = 0;
            Err(Stop::Spent)
        }
        other => other,
    }
}

/// A list or a change log Pennylane refuses for good (a 4xx but 401, 403,
/// 429): the whole read starts again from its beginning, once a day at
/// most; meanwhile what Sioul keeps stays as it is (nothing is handed as
/// whole), and the card says why and since when.
fn refused_list(api: &mut Api, memo: &mut Memo, now: i64, why: &str) -> Stop {
    if memo.refused_since == 0 {
        memo.refused_since = now;
    }
    if now - memo.restarted_at >= DAY {
        memo.restarted_at = now;
        memo.whole = None;
        memo.whole_at = 0;
        api.host.log("refresh: Pennylane refused a list; the whole read starts again from its beginning at the next refresh");
    } else {
        api.host.log("refresh: Pennylane refused a list again; the whole read starts again a day after it last did");
    }
    Stop::Rejected(format!("{why}; since {}", ical::rfc3339(memo.refused_since)))
}

/// Whether completing `invoice` asks for the days its payments were matched.
fn payments_asked(invoice: &Invoice) -> bool {
    matches!(invoice.state.as_str(), "paid" | "partially_paid") || invoice.paid
}

/// The most invoices a page may hold now: its list's request, then at worst
/// two more each (lines apart, payments' days), within what is left; none
/// when not even one fits.
fn invoice_page(api: &Api) -> u32 {
    let left = api.left();
    if left < 3 { 0 } else { PAGE.min((left - 1) / 2) }
}

/// The larger of two ids, as numbers.
fn later_id(a: &str, b: &str) -> String {
    let n = |id: &str| id.parse::<u64>().unwrap_or(0);
    if n(b) > n(a) { b.to_string() } else { a.to_string() }
}

/// The whole read, paged: every customer, then every invoice Pennylane
/// holds, whatever its day, `PAGES` pages a refresh; said whole once every page is
/// read. The invoices are asked after the last one completed (`id gt`,
/// sorted by id), each page no larger than the requests left can complete:
/// the read moves on at every refresh, whatever the number of paid
/// invoices, and lists no invoice twice. Stopped, it keeps its place; a list
/// refused for good may drop it, once a day at most (`refused_list`).
fn whole_read(api: &mut Api, memo: &mut Memo, read: &mut Read, now: i64) -> Result<(), Stop> {
    let mut whole = match memo.whole.take() {
        Some(whole) => whole,
        // A whole read reads everything again: what the change logs left goes with it.
        None => {
            memo.customers_left.clear();
            memo.invoices_left.clear();
            Whole { stage: CUSTOMERS.into(), began: now, ..Whole::default() }
        }
    };
    read.since = whole.since.clone();
    let mut listed: BTreeSet<String> = whole.listed.iter().cloned().collect();
    let mut pages = 0;
    let result = (|| -> Result<(), Stop> {
        while pages < PAGES {
            pages += 1;
            if whole.stage == CUSTOMERS {
                let cursor = if whole.cursor.is_empty() { String::new() } else { format!("&cursor={}", url::encode(&whole.cursor)) };
                let (items, next) = page(&api.get(&format!("/customers?limit={PAGE}{cursor}"))?, "/customers")?;
                items.iter().for_each(|c| read.add_customer(c));
                match next {
                    Some(next) => whole.cursor = next,
                    None => {
                        whole.stage = INVOICES.into();
                        whole.cursor.clear();
                    }
                }
                continue;
            }
            let limit = invoice_page(api);
            if limit == 0 {
                return Err(Stop::Spent);
            }
            // An older version's read keeps its first day; every other reads the whole history.
            let mut rules: Vec<Value> = if whole.since.is_empty() { Vec::new() } else { vec![serde_json::json!({ "field": "date", "operator": "gteq", "value": whole.since })] };
            if !whole.after.is_empty() {
                let after = whole.after.parse::<u64>().map_err(|_| Stop::Changed(format!("/customer_invoices: an id that is not a number ({})", whole.after.chars().take(20).collect::<String>())))?;
                rules.push(serde_json::json!({ "field": "id", "operator": "gt", "value": after }));
            }
            let filter = if rules.is_empty() { String::new() } else { format!("&filter={}", url::encode(&Value::Array(rules).to_string())) };
            let path = format!("/customer_invoices?limit={limit}&sort=id&include=invoice_lines&{IMPORTED}{filter}");
            let answer = api.get(&path)?;
            let (items, next) = page(&answer, "/customer_invoices")?;
            let items = api::with_lines(items, &answer);
            let before = whole.after.clone();
            for value in &items {
                let Some(invoice) = complete(api, value, &mut memo.details, now)? else { continue };
                whole.after = later_id(&whole.after, &invoice.id);
                if !listed.contains(&invoice.id) {
                    if whole.listed.len() < MOST_LISTED {
                        listed.insert(invoice.id.clone());
                        whole.listed.push(invoice.id.clone());
                    } else {
                        whole.overflow = true;
                    }
                }
                read.add_invoice(invoice);
            }
            if next.is_some() && whole.after == before {
                // More announced, and nothing to go on after: the same page would come again.
                return Err(Stop::Changed("/customer_invoices: more announced, no invoice to go on after".into()));
            }
            if next.is_none() {
                // Every page read: whole, and the change logs from an hour before it began.
                read.whole = !whole.overflow;
                read.listed = if whole.overflow { Vec::new() } else { std::mem::take(&mut whole.listed) };
                let began = ical::rfc3339(whole.began - MARGIN);
                memo.customers_at = began.clone();
                memo.invoices_at = began;
                memo.whole_at = whole.began;
                memo.history = whole.since.is_empty();
                return Ok(());
            }
        }
        Err(Stop::Spent)
    })();
    // Its place kept for the next refresh; a refused list may drop it (`refused_list`).
    if result.is_err() {
        memo.whole = Some(whole);
    }
    result
}

/// An invoice read whole: its lines when its answer did not hold them, the
/// days its payments were matched when it is paid, in part or whole. Its
/// requests are counted first: none is asked unless all of them fit.
///
/// A detail Pennylane refuses for this invoice alone (404, 403, 410, 422)
/// is this invoice's alone: it is kept without that detail, marked in
/// `details`, asked again a day later (or when a change log names it,
/// `changes`); its other detail is read all the same. It restarts nothing and
/// is never gone. A 401, a 429 or the service down stop the refresh as any
/// request does.
fn complete(api: &mut Api, value: &Value, details: &mut BTreeMap<String, i64>, now: i64) -> Result<Option<Invoice>, Stop> {
    let Some(mut invoice) = api::invoice(value) else { return Ok(None) };
    let refused_today = |which: &str| details.get(&detail_of(&invoice.id, which)).is_some_and(|at| now - at < DAY);
    let lines = !api::holds_lines(value) && !refused_today(LINES);
    let payments = payments_asked(&invoice) && !refused_today(PAYMENTS);
    if api.left() < u32::from(lines) + u32::from(payments) {
        return Err(Stop::Spent);
    }
    let mut refused: Vec<(&str, bool)> = Vec::new();
    if lines {
        match lines_apart(api, &invoice.id) {
            Ok(lines) => {
                api::put_lines(&mut invoice, &lines);
                refused.push((LINES, false));
            }
            // Another shape too: this invoice's alone, never lines kept in part as if they were all.
            Err(Stop::Rejected(_) | Stop::Refused(_) | Stop::Changed(_)) => refused.push((LINES, true)),
            Err(stop) => return Err(stop),
        }
    }
    if payments {
        match api.get(&format!("/customer_invoices/{}/matched_transactions?limit={PAGE}", invoice.id)) {
            Ok(answer) => {
                invoice.paid_on = api::paid_days(&answer);
                refused.push((PAYMENTS, false));
            }
            Err(Stop::Rejected(_) | Stop::Refused(_)) => refused.push((PAYMENTS, true)),
            Err(stop) => return Err(stop),
        }
    }
    for (which, refused) in refused {
        let detail = detail_of(&invoice.id, which);
        if refused {
            details.insert(detail, now);
            api.host.log(&format!("refresh: Pennylane refused a detail of one invoice ({which}); it is kept without it, asked again in a day"));
        } else {
            details.remove(&detail);
        }
    }
    while details.len() > MOST_DETAILS {
        let Some(oldest) = details.iter().min_by_key(|(_, at)| **at).map(|(detail, _)| detail.clone()) else { break };
        details.remove(&oldest);
    }
    // Within what Sioul reads: one text too long would have it refuse the whole reply.
    Ok(invoice.bounded())
}

/// An invoice's lines by their own path, a hundred a page, to its last page
/// or to as many as Sioul takes (`MOST_INVOICE_LINES`), as Pennylane writes
/// them.
fn lines_apart(api: &mut Api, id: &str) -> Result<Vec<Value>, Stop> {
    let path = format!("/customer_invoices/{id}/invoice_lines?limit={PAGE}&sort=id");
    let mut all: Vec<Value> = Vec::new();
    let mut cursor = String::new();
    loop {
        let asked = if cursor.is_empty() { path.clone() } else { format!("{path}&cursor={}", url::encode(&cursor)) };
        let (items, next) = page(&api.get(&asked)?, "/customer_invoices/…/invoice_lines")?;
        all.extend(items);
        match next {
            Some(next) if all.len() < sioul_extension::MOST_INVOICE_LINES => cursor = next,
            _ => return Ok(all),
        }
    }
}

/// The invoices of `ids` read again, as many at once as the requests left
/// can complete, in the order of `ids`; how many of them, from the first,
/// were read. An invoice of many lines may cost more than was counted for it:
/// the requests spent part way, those read before it count, so that the next
/// refresh goes on after them. Stops when the requests are spent before any.
fn invoices_of(api: &mut Api, read: &mut Read, ids: &[String], details: &mut BTreeMap<String, i64>, now: i64) -> Result<usize, Stop> {
    let take = (invoice_page(api) as usize).min(AT_ONCE).min(ids.len());
    if take == 0 {
        return Err(Stop::Spent);
    }
    let numbers: Vec<Value> = ids[..take].iter().filter_map(|id| id.parse::<u64>().ok()).map(Value::from).collect();
    if !numbers.is_empty() {
        let path = format!("/customer_invoices?limit={PAGE}&include=invoice_lines&{IMPORTED}&filter={}", filter("id", "in", Value::Array(numbers)));
        let answer = api.get(&path)?;
        let mut found: Vec<(usize, Value)> = api::with_lines(page(&answer, "/customer_invoices")?.0, &answer).into_iter().filter_map(|value| ids[..take].iter().position(|id| *id == api::id(&value)).map(|at| (at, value))).collect();
        found.sort_by_key(|(at, _)| *at);
        for (at, value) in found {
            match complete(api, &value, details, now) {
                Ok(Some(invoice)) => read.add_invoice(invoice),
                Ok(None) => {}
                Err(Stop::Spent) if at > 0 => return Ok(at),
                Err(stop) => return Err(stop),
            }
        }
    }
    Ok(take)
}

/// The files Sioul wants again: their invoices read for fresh links, within
/// `WANTED_SHARE` requests, from after the last one asked at the previous
/// refresh and round again, so that each is asked in turn however many
/// cannot be fetched, and the rest of the refresh keeps its room.
fn wanted_read(api: &mut Api, memo: &mut Memo, read: &mut Read, wanted: &[String], now: i64) -> Result<(), Stop> {
    let mut ids: Vec<u64> = wanted.iter().filter_map(|id| id.parse::<u64>().ok()).collect();
    ids.sort_unstable();
    ids.dedup();
    if ids.is_empty() {
        return Ok(());
    }
    let after = memo.wanted_after.parse::<u64>().unwrap_or(0);
    let from = ids.partition_point(|id| *id <= after);
    ids.rotate_left(from);
    let ids: Vec<String> = ids.iter().map(u64::to_string).collect();
    api.most = (api.asked + WANTED_SHARE).min(MOST_REQUESTS);
    let mut at = 0;
    let result = loop {
        if at >= ids.len() {
            break Ok(());
        }
        match invoices_of(api, read, &ids[at..], &mut memo.details, now) {
            Ok(taken) => {
                at += taken;
                memo.wanted_after = ids[at - 1].clone();
            }
            Err(stop) => break Err(stop),
        }
    };
    api.most = MOST_REQUESTS;
    match result {
        // Its share spent: the others at the next refresh, the rest of this one goes on.
        Err(Stop::Spent) => Ok(()),
        other => other,
    }
}

/// What changed since the last read, from both change logs, read first (a
/// page holds a thousand changes): an invoice deleted handed on as gone at
/// once; the customers and invoices inserted or updated wait in the memo and
/// are read as the requests allow, the logs' places moved at once, and with
/// them the invoices whose detail was refused a day ago or more, a hundred a
/// refresh. Past `MOST_LEFT`, a whole read at the next refresh instead.
fn changes(api: &mut Api, memo: &mut Memo, read: &mut Read, now: i64) -> Result<(), Stop> {
    let since = memo.customers_at.clone();
    let (customers, at) = logged(api, memo, "/changelogs/customers", &since)?;
    for (id, op) in customers {
        if op != "delete" && !memo.customers_left.contains(&id) {
            memo.customers_left.push(id);
        }
    }
    memo.customers_at = at;
    let since = memo.invoices_at.clone();
    let (invoices, at) = logged(api, memo, "/changelogs/customer_invoices", &since)?;
    // Each invoice's last word.
    let mut last: std::collections::BTreeMap<String, String> = std::collections::BTreeMap::new();
    let mut order: Vec<String> = Vec::new();
    for (id, op) in invoices {
        if last.insert(id.clone(), op).is_none() {
            order.push(id);
        }
    }
    for id in order {
        if last.get(&id).map(String::as_str) == Some("delete") {
            if !read.gone.contains(&id) {
                read.gone.push(id.clone());
            }
            memo.invoices_left.retain(|left| *left != id);
            memo.ask_details_again(&id);
        } else {
            // Named by the log: its details asked again, refused before or not.
            memo.ask_details_again(&id);
            if !memo.invoices_left.contains(&id) {
                memo.invoices_left.push(id);
            }
        }
    }
    memo.invoices_at = at;
    if memo.invoices_left.len() > MOST_LEFT || memo.customers_left.len() > MOST_LEFT {
        api.host.log("refresh: more changes than a few refreshes read one by one; a whole read at the next refresh");
        memo.customers_left.clear();
        memo.invoices_left.clear();
        memo.whole_at = 0;
        return Ok(());
    }
    // A detail refused a day ago: asked again with its invoice, marked again if it is still refused.
    let due: BTreeSet<String> = memo.details.iter().filter(|(_, at)| now - **at >= DAY).map(|(detail, _)| invoice_of(detail).to_string()).take(AT_ONCE).collect();
    for id in due {
        memo.ask_details_again(&id);
        if !memo.invoices_left.contains(&id) {
            memo.invoices_left.push(id);
        }
    }
    // The customers named, a hundred a request.
    while !memo.customers_left.is_empty() {
        let take = memo.customers_left.len().min(AT_ONCE);
        let numbers: Vec<Value> = memo.customers_left[..take].iter().filter_map(|id| id.parse::<u64>().ok()).map(Value::from).collect();
        if !numbers.is_empty() {
            for value in page(&api.get(&format!("/customers?limit={PAGE}&filter={}", filter("id", "in", Value::Array(numbers))))?, "/customers")?.0 {
                read.add_customer(&value);
            }
        }
        memo.customers_left.drain(..take);
    }
    // The invoices named, as many at once as the requests left complete.
    while !memo.invoices_left.is_empty() {
        let left = memo.invoices_left.clone();
        let taken = invoices_of(api, read, &left, &mut memo.details, now)?;
        memo.invoices_left.drain(..taken);
    }
    Ok(())
}

/// A change log read whole from `since` (`changed`); one longer than a
/// refresh's requests makes the next refresh a whole read.
fn logged(api: &mut Api, memo: &mut Memo, log: &str, since: &str) -> Result<(Vec<(String, String)>, String), Stop> {
    changed(api, log, since).inspect_err(|stop| {
        if *stop == Stop::Spent {
            api.host.log("refresh: a change log longer than a refresh reads; a whole read at the next refresh");
            memo.whole_at = 0;
        }
    })
}

/// A change log read from `since`: each item's id and operation, oldest
/// first, and the instant it was read up to (its last item's `processed_at`,
/// else `since`); every page of it.
fn changed(api: &mut Api, log: &str, since: &str) -> Result<(Vec<(String, String)>, String), Stop> {
    let mut out = Vec::new();
    let mut at = since.to_string();
    let mut cursor = String::new();
    loop {
        let path = if cursor.is_empty() { format!("{log}?limit={CHANGES_PAGE}&start_date={}", url::encode(since)) } else { format!("{log}?limit={CHANGES_PAGE}&cursor={}", url::encode(&cursor)) };
        let (items, next) = page(&api.get(&path)?, log)?;
        for item in &items {
            let id = api::id(item);
            if !id.is_empty() {
                out.push((id, api::text(&item["operation"])));
            }
            let processed = api::text(&item["processed_at"]);
            if !processed.is_empty() {
                at = processed;
            }
        }
        match next {
            Some(next) => cursor = next,
            None => return Ok((out, at)),
        }
    }
}
