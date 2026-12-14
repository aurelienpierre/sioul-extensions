// SPDX-License-Identifier: GPL-3.0-or-later

//! A Pennylane company's customer invoices and customers, read-only, for
//! Sioul. **Unofficial**: not Pennylane's, not endorsed by it.
//!
//! - **The sign-in** is an API token the person makes in Pennylane (Settings
//!   ▸ Connectivity ▸ Developers, "Read only") and pastes into Sioul's form
//!   (`credentials = ["token"]`). The extension checks it (`GET /me`): its
//!   scopes must read customer invoices and customers. A token of an
//!   accounting firm reaches several companies: the extension asks which one
//!   (`choose`, from `GET /companies`), and sends that company's id with
//!   every request (`X-Company-Id`). The token and the company are kept in
//!   the device's keyring, never in a file or a log.
//! - **What it reads**, by GET alone: the customers (`/customers`) and the
//!   customer invoices (`/customer_invoices`, their lines with
//!   `include=invoice_lines`, the days of the payments matched to a paid one),
//!   from 1 January of last year. The first read, and one each four weeks
//!   (how long Pennylane keeps its change logs), is whole, paged over several
//!   refreshes (`more`); the others read only what changed since, from the
//!   change logs (`/changelogs/customers`, `/changelogs/customer_invoices`),
//!   an invoice deleted handed on as gone. A change log that no longer reaches
//!   back so far (422) starts a whole read again.
//! - **What it hands back**: the customers as one set of contacts, the
//!   person's clients (`clients: true`), bound to the person's cards by a
//!   number or an e-mail address; and the invoices as one set, each naming
//!   its customer, its PDF's link fetched by Sioul's host itself (the link
//!   lasts 30 minutes). A draft has no file.
//! - **Its pace**: Pennylane lets a token ask 25 times in 5 seconds; Sioul's
//!   host paces the requests (the manifest's `pace`), and a refresh asks 90
//!   at most. A `429` ends the refresh where it stands, kept in the memo with
//!   the time to wait; nothing is asked before then.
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
use std::collections::BTreeSet;

/// The extension.
pub struct Pennylane;

sioul_extension::export!(Pennylane);

/// Pennylane's company API, version 2 (the only stable one).
pub const API: &str = "https://app.pennylane.com/api/external/v2";
/// The hosts the manifest names for it: the API's (and the PDF's, once the sandbox shows where its links lead).
pub const HOSTS: [&str; 1] = ["app.pennylane.com"];
const AGENT: &str = concat!("Sioul-extension-pennylane/", env!("CARGO_PKG_VERSION"));
/// The most requests a refresh asks (Sioul allows 100 a call).
const MOST_REQUESTS: u32 = 90;
/// A page of a list, and of a change log.
const PAGE: u32 = 100;
const CHANGES_PAGE: u32 = 1000;
/// The most pages of a whole read in one refresh: what Sioul's interpreter
/// reads well within a call (about a thousand invoices with their lines).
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
/// When Pennylane says to wait and does not say how long.
const WAIT: i64 = 60;
/// The sets' ids.
const CUSTOMERS: &str = "customers";
const INVOICES: &str = "invoices";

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
    /// The next page's cursor; "" the first.
    #[serde(default)]
    cursor: String,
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
    /// A whole read under way.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    whole: Option<Whole>,
    /// Nothing is asked before then: Pennylane said to wait (seconds since 1970).
    #[serde(default)]
    wait_until: i64,
}

impl Memo {
    fn read(memo: Option<&str>, company: &str) -> Memo {
        memo.and_then(|m| serde_json::from_str::<Memo>(m).ok()).filter(|m| m.company == company).unwrap_or(Memo { company: company.to_string(), ..Memo::default() })
    }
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
    /// An answer that does not read.
    Changed(String),
    /// This refresh's requests are spent.
    Spent,
}

/// The API, through Sioul's host, within this refresh's requests.
struct Api<'a> {
    host: &'a mut dyn Host,
    token: String,
    company: String,
    asked: u32,
}

impl Api<'_> {
    /// A GET of `path` (with its query), its JSON answer.
    fn get(&mut self, path: &str) -> Result<Value, Stop> {
        if self.asked >= MOST_REQUESTS {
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
            429 => Err(Stop::Wait(answer.header("retry-after").and_then(|s| s.trim().parse::<i64>().ok()).filter(|s| *s > 0).unwrap_or(WAIT))),
            status => Err(Stop::Unreachable(format!("{step}: {status}{}", error_of(&answer.body)))),
        }
    }
}

/// Pennylane's own error words, short, never a value: its `error` or `message`.
fn error_of(body: &str) -> String {
    let said = serde_json::from_str::<Value>(body).ok().map(|v| api::text(&v["error"])).filter(|e| !e.is_empty()).or_else(|| serde_json::from_str::<Value>(body).ok().map(|v| api::text(&v["message"]))).unwrap_or_default();
    let said: String = said.chars().filter(|c| !c.is_control()).take(120).collect();
    if said.is_empty() { String::new() } else { format!(" ({said})") }
}

/// A list's items, whether there is more, and the next page's cursor.
fn page(value: &Value) -> (Vec<Value>, bool, String) {
    let items = value["items"].as_array().cloned().unwrap_or_default();
    let cursor = api::text(&value["next_cursor"]);
    let more = value["has_more"].as_bool().unwrap_or(!cursor.is_empty()) && !cursor.is_empty();
    (items, more, cursor)
}

/// A filter of Pennylane's lists, as its query writes it.
fn filter(field: &str, operator: &str, value: Value) -> String {
    url::encode(&serde_json::json!([{ "field": field, "operator": operator, "value": value }]).to_string())
}

// ---------------------------------------------------------------- the calls

/// The scopes a token must hold to be read: customer invoices and customers.
const NEEDED: [&str; 2] = ["customer_invoices", "customers"];

impl Extension for Pennylane {
    fn sign_in(host: &mut dyn Host, call: &Call) -> SignInReply {
        let typed = call.credentials.as_ref().and_then(|c| c.token.clone()).map(|t| t.trim().to_string()).filter(|t| !t.is_empty());
        // After a choice, the token typed with it, else the one kept when the choice was asked.
        let kept: Option<Kept> = host.secret().ok().flatten().and_then(|s| serde_json::from_str(&s).ok());
        let Some(token) = typed.or_else(|| call.choice.as_ref().and(kept.map(|k| k.t))) else {
            return SignInReply::Problem(Problem::new(ProblemKind::SignIn, "the form: no token was given"));
        };
        host.hide(&[&token]);
        let mut api = Api { host, token: token.clone(), company: call.choice.clone().unwrap_or_default(), asked: 0 };
        let me = match api.get("/me") {
            Ok(me) => me,
            Err(stop) => return SignInReply::Problem(problem_of(&stop)),
        };
        // The scopes, when /me says them: reading customer invoices and customers.
        if let Some(scopes) = me["scopes"].as_array() {
            let held: Vec<String> = scopes.iter().map(api::text).collect();
            let missing: Vec<&str> = NEEDED.iter().copied().filter(|n| !held.iter().any(|h| h == &format!("{n}:readonly") || h == &format!("{n}:all"))).collect();
            if !missing.is_empty() {
                return SignInReply::Problem(Problem::new(ProblemKind::Refused, format!("/me: the token does not read {} (make it again with them, read only)", missing.join(" nor "))));
            }
        }
        // A firm's token reaches several companies: which one, asked once.
        if call.choice.is_none() && me["company"].is_null() {
            match api.get("/companies") {
                Ok(listed) => {
                    let choices: Vec<Choice> = page(&listed).0.iter().filter_map(|c| Some(Choice { id: api::id(c), name: api::text(&c["name"]) }).filter(|c| !c.id.is_empty() && !c.name.is_empty())).collect();
                    match choices.len() {
                        0 => {}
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
                // A company's own token reaches no list of companies: it is the company's.
                Err(Stop::Refused(_)) | Err(Stop::Unreachable(_)) => {}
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
            return Refreshed { reply: RefreshReply::default(), memo: None };
        }
        memo.wait_until = 0;
        let mut api = Api { host, token: kept.t.clone(), company: kept.c.clone(), asked: 0 };
        let mut read = Read::default();
        let stop = refresh(&mut api, &mut memo, &mut read, &call.wanted_files, now).err();
        let (reply_problem, more) = match &stop {
            None => (None, memo.whole.is_some()),
            Some(Stop::Spent) => (None, true),
            Some(Stop::Wait(seconds)) => {
                memo.wait_until = now + seconds;
                api.host.log(&format!("refresh: Pennylane asked to wait {seconds} s; what was read is handed, the rest at a later refresh"));
                (None, false)
            }
            Some(other) => (Some(problem_of(other)), false),
        };
        api.host.log(&format!("refresh: {} requests; {} customers, {} invoices, {} gone{}", api.asked, read.customers.len(), read.invoices.len(), read.gone.len(), if read.whole { "; a whole read ended" } else { "" }));
        let today = ical::civil(now.div_euclid(86_400));
        let from = format!("{}-01-01", today.0 - 1);
        let mut reply = RefreshReply { more, problem: reply_problem, ..RefreshReply::default() };
        if !read.customers.is_empty() {
            reply.contacts = vec![ContactSet { id: CUSTOMERS.into(), name: if call.french() { "Clients Pennylane".into() } else { "Pennylane customers".into() }, people: read.customers, clients: true }];
        }
        if !read.invoices.is_empty() || !read.gone.is_empty() || read.whole {
            reply.invoices = Some(InvoiceSet {
                id: INVOICES.into(),
                name: if call.french() { "Factures Pennylane".into() } else { "Pennylane invoices".into() },
                customers: CUSTOMERS.into(),
                period: Some(Days { from, until: format!("{:04}-{:02}-{:02}", today.0, today.1, today.2) }),
                whole: read.whole,
                listed: read.listed,
                items: read.invoices,
                gone: read.gone,
            });
        }
        Refreshed { reply, memo: serde_json::to_string(&memo).ok() }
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

/// One refresh: the files Sioul wants first (fresh links), then a whole read
/// when one is due or under way, else what changed since the last.
fn refresh(api: &mut Api, memo: &mut Memo, read: &mut Read, wanted: &[String], now: i64) -> Result<(), Stop> {
    let since_window = format!("{}-01-01", ical::civil(now.div_euclid(86_400)).0 - 1);
    if !wanted.is_empty() {
        let ids: Vec<String> = wanted.iter().filter(|id| id.bytes().all(|b| b.is_ascii_digit())).take(AT_ONCE).cloned().collect();
        if !ids.is_empty() {
            invoices_by_ids(api, read, &ids)?;
        }
    }
    let whole_due = memo.whole.is_some() || memo.invoices_at.is_empty() || memo.customers_at.is_empty() || now - memo.whole_at >= WHOLE_AGAIN;
    if whole_due {
        return whole_read(api, memo, read, &since_window, now);
    }
    match changes(api, memo, read) {
        // The change log forgot: a whole read, at once.
        Err(Stop::TooOld) => {
            api.host.log("refresh: a change log no longer reaches back so far; a whole read begins");
            memo.customers_at.clear();
            memo.invoices_at.clear();
            whole_read(api, memo, read, &since_window, now)
        }
        other => other,
    }
}

/// The whole read, paged: every customer, then every invoice since the
/// window's start, `PAGES` pages a refresh; said whole once every page is read.
fn whole_read(api: &mut Api, memo: &mut Memo, read: &mut Read, since: &str, now: i64) -> Result<(), Stop> {
    let mut whole = memo.whole.take().unwrap_or(Whole { stage: CUSTOMERS.into(), began: now, ..Whole::default() });
    let mut pages = 0;
    let result = (|| -> Result<(), Stop> {
        while pages < PAGES {
            pages += 1;
            let cursor = if whole.cursor.is_empty() { String::new() } else { format!("&cursor={}", url::encode(&whole.cursor)) };
            if whole.stage == CUSTOMERS {
                let (items, more, next) = page(&api.get(&format!("/customers?limit={PAGE}{cursor}"))?);
                items.iter().for_each(|c| read.add_customer(c));
                if more {
                    whole.cursor = next;
                } else {
                    whole.stage = INVOICES.into();
                    whole.cursor.clear();
                }
                continue;
            }
            let path = format!("/customer_invoices?limit={PAGE}&sort=id&include=invoice_lines&filter={}{cursor}", filter("date", "gteq", Value::String(since.to_string())));
            let (items, more, next) = page(&api.get(&path)?);
            for value in &items {
                let Some(invoice) = complete(api, value)? else { continue };
                if whole.listed.len() < MOST_LISTED {
                    whole.listed.push(invoice.id.clone());
                } else {
                    whole.overflow = true;
                }
                read.add_invoice(invoice);
            }
            if !more {
                // Every page read: whole, and the change logs from when it began.
                read.whole = !whole.overflow;
                read.listed = if whole.overflow { Vec::new() } else { std::mem::take(&mut whole.listed) };
                let began = ical::rfc3339(whole.began);
                memo.customers_at = began.clone();
                memo.invoices_at = began;
                memo.whole_at = whole.began;
                return Ok(());
            }
            whole.cursor = next;
        }
        Err(Stop::Spent)
    })();
    if result.is_err() {
        memo.whole = Some(whole);
    }
    result
}

/// An invoice read whole: its lines when its answer did not hold them, the
/// days its payments were matched when it is paid, in part or whole.
fn complete(api: &mut Api, value: &Value) -> Result<Option<Invoice>, Stop> {
    let Some(mut invoice) = api::invoice(value) else { return Ok(None) };
    if !api::holds_lines(value) {
        invoice.lines = api::lines_page(&api.get(&format!("/customer_invoices/{}/invoice_lines?limit={PAGE}", invoice.id))?);
    }
    if matches!(invoice.state.as_str(), "paid" | "partially_paid") || invoice.paid {
        invoice.paid_on = api::paid_days(&api.get(&format!("/customer_invoices/{}/matched_transactions?limit={PAGE}", invoice.id))?);
    }
    Ok(Some(invoice))
}

/// The invoices of `ids`, read again (fresh links for the files Sioul wants), a hundred at once.
fn invoices_by_ids(api: &mut Api, read: &mut Read, ids: &[String]) -> Result<(), Stop> {
    for chunk in ids.chunks(AT_ONCE) {
        let numbers: Vec<Value> = chunk.iter().filter_map(|id| id.parse::<u64>().ok()).map(Value::from).collect();
        let path = format!("/customer_invoices?limit={PAGE}&include=invoice_lines&filter={}", filter("id", "in", Value::Array(numbers)));
        for value in page(&api.get(&path)?).0 {
            if let Some(invoice) = complete(api, &value)? {
                read.add_invoice(invoice);
            }
        }
    }
    Ok(())
}

/// What changed since the last read, from both change logs: the customers
/// inserted or updated read again, then the invoices; an invoice deleted
/// handed on as gone. Each log's place moves only as far as it was read.
fn changes(api: &mut Api, memo: &mut Memo, read: &mut Read) -> Result<(), Stop> {
    let (customers, at) = changed(api, "/changelogs/customers", &memo.customers_at)?;
    let ids: Vec<String> = customers.iter().filter(|(_, op)| op != "delete").map(|(id, _)| id.clone()).collect();
    for chunk in ids.chunks(AT_ONCE) {
        let numbers: Vec<Value> = chunk.iter().filter_map(|id| id.parse::<u64>().ok()).map(Value::from).collect();
        for value in page(&api.get(&format!("/customers?limit={PAGE}&filter={}", filter("id", "in", Value::Array(numbers))))?).0 {
            read.add_customer(&value);
        }
    }
    memo.customers_at = at;
    let (invoices, at) = changed(api, "/changelogs/customer_invoices", &memo.invoices_at)?;
    let mut seen = BTreeSet::new();
    for (id, op) in invoices.iter().rev() {
        if !seen.insert(id.clone()) {
            continue;
        }
        if op == "delete" && !read.gone.contains(id) {
            read.gone.push(id.clone());
        }
    }
    let ids: Vec<String> = invoices.iter().filter(|(id, op)| op != "delete" && !read.gone.contains(id)).map(|(id, _)| id.clone()).fold(Vec::new(), |mut all, id| {
        if !all.contains(&id) {
            all.push(id);
        }
        all
    });
    invoices_by_ids(api, read, &ids)?;
    memo.invoices_at = at;
    Ok(())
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
        let (items, more, next) = page(&api.get(&path)?);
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
        if !more {
            return Ok((out, at));
        }
        cursor = next;
    }
}
