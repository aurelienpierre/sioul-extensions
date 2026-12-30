// SPDX-License-Identifier: GPL-3.0-or-later

//! What every extension of Sioul shares, so that an extension's own code is
//! its logic alone.
//!
//! Sioul's interface is written down in Sioul's repository,
//! `docs/extensions.md`; this crate speaks its version 1 ([`INTERFACE`]):
//!
//! - **the calls** Sioul makes ([`Extension::sign_in`],
//!   [`Extension::refresh`]) and their replies ([`SignInReply`],
//!   [`RefreshReply`], an [`Agenda`], a [`ContactSet`] of [`Contact`]s, a
//!   [`Problem`]; [`Refreshed`] for an extension that also hands back a
//!   [`TaskSet`] of [`Task`]s, or keeps a memo between its runs);
//! - **what an extension may ask** Sioul, through a [`Host`]: a web request
//!   ([`Request`], [`Answer`]), its own secret, a sign-in, the time, random
//!   bytes, a line in its log, values to hide from that log;
//! - **an iCalendar writer** ([`ical`]) for the agenda it hands back, each
//!   event with its own categories and the person it is with, when it has them;
//! - **the plumbing**: JSON through the module's memory ([`export!`] makes the
//!   three exports Sioul runs), on `wasm32` only. On a computer the same code
//!   runs against a stand-in host ([`standin`]), for tests on recorded answers.

pub mod ical;
#[cfg(not(target_arch = "wasm32"))]
pub mod standin;
pub mod tasks;
pub mod url;
#[cfg(target_arch = "wasm32")]
#[doc(hidden)]
pub mod wasm;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
pub use tasks::{Area, MOST_CALL, MOST_ITEMS, MOST_MEMO, MOST_TASK_SETS, Task, TaskSet, TaskState, Why, memo_weight, real_day};

/// The version of Sioul's interface this crate speaks.
pub const INTERFACE: i32 = 1;

// ---------------------------------------------------------------- what an extension asks

/// Sioul's refusal of an ask, in one word (`host`, `scheme`, `size`, `time`…: docs/extensions.md).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused(pub String);

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "refused by Sioul: {}", self.0)
    }
}

/// A web request, made by Sioul for the extension: `https`, to a host its
/// manifest names, no redirect followed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    /// `GET` or `POST`.
    pub method: &'static str,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<String>,
}

impl Request {
    pub fn get(url: impl Into<String>) -> Self {
        Self { method: "GET", url: url.into(), headers: Vec::new(), body: None }
    }

    /// A form posted (`application/x-www-form-urlencoded`).
    pub fn post_form(url: impl Into<String>, pairs: &[(&str, &str)]) -> Self {
        Self { method: "POST", url: url.into(), headers: vec![("Content-Type".into(), "application/x-www-form-urlencoded".into())], body: Some(url::form(pairs)) }
    }

    /// A JSON body posted (`application/json`).
    pub fn post_json(url: impl Into<String>, body: &Value) -> Self {
        Self { method: "POST", url: url.into(), headers: vec![("Content-Type".into(), "application/json".into())], body: Some(body.to_string()) }
    }

    pub fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_string(), value.to_string()));
        self
    }

    fn to_json(&self) -> Value {
        let mut ask = json!({ "method": self.method, "url": self.url, "headers": self.headers.iter().map(|(n, v)| [n, v]).collect::<Vec<_>>() });
        if let Some(body) = &self.body {
            ask["body"] = Value::String(body.clone());
        }
        ask
    }
}

/// What a web request answered: its status whatever it is, its headers
/// (names in lower case), its body as text.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Answer {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

impl Answer {
    /// An answer with a status and a body, for stand-ins.
    pub fn new(status: u16, body: impl Into<String>) -> Self {
        Self { status, headers: Vec::new(), body: body.into() }
    }

    /// A header's value, its name in any case.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }

    /// The body as JSON.
    pub fn json(&self) -> Option<Value> {
        serde_json::from_str(&self.body).ok()
    }

    fn from_json(answer: &Value) -> Result<Self, Refused> {
        refusal(answer)?;
        let status = answer["status"].as_u64().and_then(|s| u16::try_from(s).ok()).ok_or_else(|| Refused("form".into()))?;
        let headers = answer["headers"]
            .as_array()
            .map(|all| all.iter().filter_map(|h| Some((h.get(0)?.as_str()?.to_string(), h.get(1)?.as_str()?.to_string()))).collect())
            .unwrap_or_default();
        Ok(Self { status, headers, body: answer["body"].as_str().unwrap_or("").to_string() })
    }
}

/// What a sign-in page came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignIn {
    /// The whole address the service returned to, which began with what was watched for.
    Returned(String),
    /// The person closed the page.
    Cancelled,
}

/// What an extension may ask Sioul for. On `wasm32` it is Sioul itself
/// ([`wasm::Sioul`]); on a computer, a stand-in ([`standin::StandIn`]).
pub trait Host {
    /// A web request (`https`, to a host the manifest names).
    fn web(&mut self, request: &Request) -> Result<Answer, Refused>;
    /// The extension's own secret, as last kept.
    fn secret(&mut self) -> Result<Option<String>, Refused>;
    /// Keeps the secret (2400 bytes at most), in place of the last.
    fn keep_secret(&mut self, secret: &str) -> Result<(), Refused>;
    /// Forgets the secret.
    fn forget_secret(&mut self) -> Result<(), Refused>;
    /// Shows `open`, and gives back the address the service returned to
    /// once it begins with `watch`; only during a sign-in call.
    fn sign_in(&mut self, open: &str, watch: &str) -> Result<SignIn, Refused>;
    /// The time now, in seconds since 1970 (UTC).
    fn now(&mut self) -> i64;
    /// `bytes` random bytes (1 to 64) from Sioul's system, in URL-safe
    /// base64 without padding: a sign-in's `state`, a PKCE verifier. A
    /// module built for `wasm32-unknown-unknown` has no randomness of its own.
    fn random(&mut self, bytes: usize) -> Result<String, Refused>;
    /// A line in the extension's own log, kept on the device.
    fn log(&mut self, line: &str);
    /// Values that must never reach the log (a token, a code).
    fn hide(&mut self, values: &[&str]);
}

/// The answer's refusal, if Sioul refused.
fn refusal(answer: &Value) -> Result<(), Refused> {
    match answer.get("refused") {
        Some(why) => Err(Refused(why.as_str().unwrap_or("form").to_string())),
        None => Ok(()),
    }
}

// ---------------------------------------------------------------- the calls and their replies

/// A call of Sioul's.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Call {
    pub interface: i32,
    pub call: String,
    /// The language Sioul speaks now (`en`, `fr`), for the names given.
    #[serde(default)]
    pub lang: String,
    /// On a `sign-in` call: the id the person chose among those offered.
    #[serde(default)]
    pub choice: Option<String>,
    /// On a `sign-in` call for a credentials extension: the fields the person
    /// typed into Sioul's own form, by their fixed kind (login-core-design.md).
    /// Sioul hides every value from the log and keeps none once the call ends;
    /// the extension keeps only what it chooses through [`Host::keep_secret`]
    /// (a refresh token), never the password.
    #[serde(default)]
    pub credentials: Option<Credentials>,
    /// On a `refresh` call: the memo the extension handed back with its last
    /// reply on this device ([`Refreshed::memo`]), as it was; none on a
    /// first run, after Remove, when it handed none back, or from a Sioul
    /// before 3 December 2026, which keeps no memo: an extension assumes none
    /// at any time.
    #[serde(default)]
    pub memo: Option<String>,
    /// Whether the call carried the key `memo` at all, `null` included: a
    /// Sioul that keeps a memo (3 December 2026 and later) always sends it; one
    /// before sends none, and never hands a memo back, so that what an
    /// extension spaces out with its memo would come at every refresh there.
    #[serde(skip)]
    pub keeps_memo: bool,
    /// On a `refresh` call: the ids of the extension's sets of tasks and
    /// sets of contacts that have a list or an address book on this device,
    /// what Sioul writes; none (an older Sioul): all of them. The extension
    /// asks its service only for those, and still hands every set.
    #[serde(default)]
    pub brought: Option<Vec<String>>,
    /// On a `refresh` call: the service's ids of the invoices whose files
    /// Sioul could not fetch or keep at an earlier refresh (200 at most), so
    /// that the extension hands fresh addresses for them; empty when there are
    /// none, and from a Sioul before 14 December 2026, which sends no such key.
    #[serde(default)]
    pub wanted_files: Vec<String>,
}

impl Call {
    /// Whether the set `id` is brought: named in `brought`, or every set when the call names none.
    pub fn brings(&self, id: &str) -> bool {
        self.brought.as_ref().is_none_or(|ids| ids.iter().any(|one| one == id))
    }

    /// Whether Sioul speaks French now.
    pub fn french(&self) -> bool {
        self.lang == "fr"
    }
}

/// The credential values a `sign-in` call may carry, each under its fixed
/// kind (login-core-design.md's closed set: `email`, `username`, `password`,
/// `server`, `one-time-code`, `web-address`, `token`). Only the kinds the
/// signed manifest declares are ever filled.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Default)]
pub struct Credentials {
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub username: Option<String>,
    #[serde(default)]
    pub password: Option<String>,
    #[serde(default)]
    pub server: Option<String>,
    #[serde(default, rename = "one-time-code")]
    pub one_time_code: Option<String>,
    /// A web address the person pastes (a calendar's keyed export link): not
    /// masked in Sioul's form, hidden from the log like every value.
    #[serde(default, rename = "web-address")]
    pub web_address: Option<String>,
    /// An access token the person pastes (a service's personal access
    /// token): masked in Sioul's form as a password is, hidden from the log.
    /// A manifest that asks for it may name `make_token`, the service's page
    /// that makes one, which Sioul's form opens in the system's browser.
    #[serde(default)]
    pub token: Option<String>,
}

/// One thing the person may choose before a sign-in (a platform, a school).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Choice {
    pub id: String,
    pub name: String,
}

/// What a problem is, for Sioul to say it in its own words.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProblemKind {
    /// The sign-in has ended or was refused: the person signs in again.
    SignIn,
    /// The service did not answer.
    Unreachable,
    /// The service refused (an account blocked, a school not subscribed).
    Refused,
    /// The service's answers no longer read as expected.
    Changed,
}

/// A problem, its detail for the log only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Problem {
    pub kind: ProblemKind,
    pub detail: String,
}

impl Problem {
    pub fn new(kind: ProblemKind, detail: impl Into<String>) -> Self {
        Self { kind, detail: detail.into() }
    }
}

/// The reply to a `sign-in` call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignInReply {
    SignedIn,
    /// The person chooses first; Sioul calls `sign-in` again with the choice.
    Choose(Vec<Choice>),
    Cancelled,
    Problem(Problem),
}

impl SignInReply {
    pub fn to_json(&self) -> Value {
        match self {
            Self::SignedIn => json!({ "signed_in": true }),
            Self::Choose(choices) => json!({ "choose": choices }),
            Self::Cancelled => json!({ "cancelled": true }),
            Self::Problem(problem) => json!({ "problem": problem }),
        }
    }
}

/// A period: the one an agenda read, or one it could not read (what Sioul had there stays).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Period {
    /// RFC 3339, UTC (`2026-11-20T00:00:00Z`).
    pub from: String,
    pub until: String,
}

impl Period {
    /// From and until, in seconds since 1970.
    pub fn between(from: i64, until: i64) -> Self {
        Self { from: ical::rfc3339(from), until: ical::rfc3339(until) }
    }
}

/// An agenda handed back. Sioul writes its events into a calendar of the
/// person's own, each marked as this extension's: one not yet there is
/// added, one changed written again, and one of `period` that the agenda no
/// longer holds removed, except on the `unread` days.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Agenda {
    /// Lower-case letters, digits and `-`, 48 at most; stable.
    pub id: String,
    pub name: String,
    /// iCalendar text, events only ([`ical::Calendar::text`]): each with a
    /// UID of its own, the same at every refresh. Sioul writes the
    /// extension's name as each event's first category; an event's own
    /// categories ([`ical::Event::categories`], a salon's services) come after
    /// it. An event may name the person of a set of contacts it is with
    /// ([`ical::Event::person`]): Sioul ties it to that person's card.
    pub calendar: String,
    /// The period this answer read, its unread days aside: what Sioul holds
    /// of this agenda there and no longer finds in it is removed. None:
    /// nothing is removed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub period: Option<Period>,
    pub unread: Vec<Period>,
    /// The extension's suggestion that these are the current user's **own**
    /// busy time (so the door may write `TRANSP:OPAQUE`), not another
    /// person's (busy-core-design.md). It is a default for the person's
    /// per-agenda choice, never the final word: the door writes the
    /// transparency from that choice. Planity's appointments: true; a child's
    /// Skolengo lessons: false.
    pub busy: bool,
}

/// The most sets of contacts a reply names. Past any of these bounds, counted
/// before anything is written, Sioul refuses the whole reply.
pub const MOST_SETS: usize = 8;
/// The most people a set of contacts holds.
pub const MOST_PEOPLE: usize = 20_000;
/// The most characters a person's text holds once cleaned: an id, a name, a
/// number, an address, an organisation.
pub const MOST_TEXT: usize = 256;
/// The most characters a person's note holds once cleaned.
pub const MOST_NOTE: usize = 2_000;
/// The most numbers, and the most e-mail addresses, a person holds.
pub const MOST_VALUES: usize = 8;
/// The most categories of its own an event holds, each [`MOST_TEXT`]
/// characters at most once cleaned: past either, Sioul refuses the whole reply
/// ([`ical::Event::categories`] keeps within them).
pub const MOST_CATEGORIES: usize = 16;
/// The most addresses of public pages (`profiles`) a person holds.
pub const MOST_PROFILES: usize = 4;

/// A set of contacts handed back (a business's clients). Sioul writes its
/// people into the address book the person chooses for it in Settings ▸
/// Extensions (nothing before one is chosen), each bound to a card of theirs
/// by a number or an e-mail address, never by a name alone; it only adds to
/// a card, and never deletes one: someone gone from the set keeps their card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Default)]
pub struct ContactSet {
    /// As an agenda's: lower-case letters, digits and `-`, 48 at most;
    /// stable, since the person's choice of address book is kept by it.
    pub id: String,
    /// What the set is called, shown to the person beside its address book.
    pub name: String,
    /// Each person once ([`MOST_PEOPLE`] at most): an id twice is refused.
    pub people: Vec<Contact>,
    /// The people of this set are the clients of the person signed in (a
    /// business's customers): Sioul makes them clients unless the person takes
    /// the set back. Left out of the JSON when false.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub clients: bool,
}

/// A person of a set of contacts. Only `id` and `name` are required; every
/// other field is left out of the reply when empty. Each text is cleaned by
/// Sioul (control characters and the marks that turn a line around taken
/// out, on one line but the note) and bounded ([`MOST_TEXT`], [`MOST_NOTE`],
/// [`MOST_VALUES`]): [`Contact::bounded`] does the same before the reply, so
/// that one long text never costs the whole reply.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Default)]
pub struct Contact {
    /// The service's own stable id for the person: Sioul marks their card
    /// with a hash of it, so that the same card is found again at each
    /// refresh. Never shown, never written as it is.
    pub id: String,
    /// The name as the service writes it ("Marie Exemple", "EXEMPLE Marie"):
    /// the card's name, which follows the service while the person has not
    /// renamed the card.
    pub name: String,
    /// The given and family names, only when the service keeps them apart:
    /// the card's structured name. Sioul never guesses them from `name`.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub given: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub family: String,
    /// Phone numbers: proof that binds the person to a card already there
    /// (equal once both are keyed), and added to their card when it lacks them.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub phones: Vec<String>,
    /// E-mail addresses: proof as the numbers are (equal whatever their
    /// case), and added to the card when it lacks them.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub emails: Vec<String>,
    /// An organisation: written only on a card that has none.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub org: String,
    /// A note, the one text that may hold several lines: written only on a
    /// card that has none.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub note: String,
    /// The addresses of the person's public pages (a profile on the
    /// service), `https`, [`MOST_PROFILES`] at most: each written as a `URL`
    /// on a card Sioul makes, added to a bound card that lacks it, and proof
    /// that binds the person to a card holding it (after a number and an
    /// e-mail address, and only a card no other person of the extension holds).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub profiles: Vec<String>,
    /// Postal addresses, the billing one first ([`MOST_ADDRESSES`] at most):
    /// they fill a client's billing address where the person wrote none.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub addresses: Vec<PostalAddress>,
    /// Identifiers ([`MOST_IDS`] at most): a SIREN, a VAT number, filling a
    /// client's billing identity where it is empty.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub ids: Vec<PersonId>,
}

/// The most postal addresses, lines of an address and identifiers a person holds.
pub const MOST_ADDRESSES: usize = 4;
pub const MOST_ADDRESS_LINES: usize = 4;
pub const MOST_IDS: usize = 8;

/// A postal address of a person: its lines, postcode, city, and country
/// (ISO 3166-1 alpha-2), each left out of the JSON when empty.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Default)]
pub struct PostalAddress {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub lines: Vec<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub postcode: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub city: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub country: String,
}

/// An identifier of a person or a business: its kind (`siren`, `siret`,
/// `vat`, `registration`, `other`) and its value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Default)]
pub struct PersonId {
    pub kind: String,
    pub value: String,
}

/// The most invoices a reply hands, lines an invoice holds, payment days, and
/// ids a set lists or says gone. Past one, Sioul refuses the whole reply.
pub const MOST_INVOICES: usize = 2_000;
pub const MOST_INVOICE_LINES: usize = 200;
pub const MOST_PAID_ON: usize = 32;
pub const MOST_LISTED: usize = 20_000;
/// The most characters of the address of an invoice's file.
pub const MOST_FILE_ADDRESS: usize = 2_048;

/// The invoices a refresh hands back (one set): Sioul keeps them as
/// external invoices, read only, in Budgets ▸ Invoices, never numbered nor
/// counted by it (Sioul's `docs/extensions.md`, "What it hands back: invoices").
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Default)]
pub struct InvoiceSet {
    /// As an agenda's: lower-case letters, digits and `-`, 48 at most; stable.
    pub id: String,
    pub name: String,
    /// The id of the set of contacts its customers are people of.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub customers: String,
    /// The days read, from and until (both included), `2026-12-14`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub period: Option<Days>,
    /// Every invoice the service holds in `period` is in `items` or `listed`.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub whole: bool,
    /// With `whole`, when a read paged over several refreshes: every id the service holds in `period`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub listed: Vec<String>,
    pub items: Vec<Invoice>,
    /// The ids the service says it deleted.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub gone: Vec<String>,
}

/// Days read, both included (`YYYY-MM-DD`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Default)]
pub struct Days {
    pub from: String,
    pub until: String,
}

/// An invoice issued at a service. Every amount is a decimal string as the
/// service writes it (`-`, digits, a `.` and at most six digits), never a
/// float; every day `YYYY-MM-DD`; an empty field is left out of the JSON.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Default)]
pub struct Invoice {
    /// The service's own stable id.
    pub id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub number: String,
    /// `invoice` or `credit-note`.
    pub kind: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub draft: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub state: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub date: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub due: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub service_from: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub service_to: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub currency: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub total: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub before_tax: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub tax: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub left: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub paid: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub paid_on: Vec<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub label: String,
    /// The id of the customer, a person of the set `InvoiceSet::customers`.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub customer: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub customer_name: String,
    /// The id of the invoice a credit note answers.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub credits: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub external_reference: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub purchase_order: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub e_invoicing: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub factur_x: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub lines: Vec<InvoiceLine>,
    /// Where Sioul's host fetches its PDF: `https`, on a host the manifest names.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<InvoiceFile>,
    /// Its last change at the service, RFC 3339.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub updated: String,
}

/// A line of an invoice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Default)]
pub struct InvoiceLine {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub label: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub quantity: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub unit: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub unit_price: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub vat: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub amount: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub discount: String,
}

/// An invoice's file: where Sioul's host fetches it, and its name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Default)]
pub struct InvoiceFile {
    pub url: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub name: String,
}

/// Whether `text` is an amount as Sioul reads one: an optional `-`, 1 to 15
/// digits, and an optional `.` with 1 to 6 digits.
pub fn decimal(text: &str) -> bool {
    let digits = text.strip_prefix('-').unwrap_or(text);
    let (whole, part) = digits.split_once('.').map_or((digits, None), |(w, p)| (w, Some(p)));
    let all = |t: &str| !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit());
    all(whole) && whole.len() <= 15 && part.is_none_or(|p| all(p) && p.len() <= 6)
}

/// A mark that turns a line around (U+202E and its kin), which Sioul takes out.
fn direction(c: char) -> bool {
    matches!(c, '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

/// A text as Sioul cleans a person's: no control character (a new line kept
/// when `lines`), no mark that turns a line around, trimmed.
fn cleaned(text: &str, lines: bool) -> String {
    let kept: String = text.chars().filter(|c| !(c.is_control() && !(lines && *c == '\n')) && !direction(*c)).collect();
    kept.trim().to_string()
}

/// A shown text, cleaned and cut to `most` characters.
fn cut(text: &str, most: usize, lines: bool) -> String {
    let text = cleaned(text, lines);
    if text.chars().count() <= most {
        return text;
    }
    text.chars().take(most).collect::<String>().trim_end().to_string()
}

impl Contact {
    /// The person as Sioul will read them, within its bounds: every text
    /// cleaned as Sioul cleans it; a shown text (the name, the given and
    /// family names, the organisation, the note) cut to its bound; a number
    /// or an address longer than [`MOST_TEXT`] left out (a cut one is
    /// another), as is an empty one, the first [`MOST_VALUES`] of each kept.
    /// A profile's address that is not `https`, holds a space or passes
    /// [`MOST_TEXT`] is left out, as is one twice; the first [`MOST_PROFILES`] kept.
    /// None when the id or the name is empty once cleaned, or the id longer
    /// than its bound (a cut id could be another person's).
    pub fn bounded(self) -> Option<Self> {
        let id = cleaned(&self.id, false);
        let name = cut(&self.name, MOST_TEXT, false);
        if id.is_empty() || id.chars().count() > MOST_TEXT || name.is_empty() {
            return None;
        }
        let values = |all: Vec<String>| -> Vec<String> { all.iter().map(|one| cleaned(one, false)).filter(|one| !one.is_empty() && one.chars().count() <= MOST_TEXT).take(MOST_VALUES).collect() };
        Some(Self {
            id,
            name,
            given: cut(&self.given, MOST_TEXT, false),
            family: cut(&self.family, MOST_TEXT, false),
            phones: values(self.phones),
            emails: values(self.emails),
            org: cut(&self.org, MOST_TEXT, false),
            note: cut(&self.note, MOST_NOTE, true),
            profiles: {
                let mut kept: Vec<String> = Vec::new();
                for page in self.profiles.iter().filter_map(|page| tasks::web_address(page)) {
                    if !kept.contains(&page) && kept.len() < MOST_PROFILES {
                        kept.push(page);
                    }
                }
                kept
            },
            addresses: self
                .addresses
                .into_iter()
                .map(|a| PostalAddress {
                    lines: a.lines.iter().map(|l| cut(l, MOST_TEXT, false)).filter(|l| !l.is_empty()).take(MOST_ADDRESS_LINES).collect(),
                    postcode: cut(&a.postcode, MOST_TEXT, false),
                    city: cut(&a.city, MOST_TEXT, false),
                    country: Some(cleaned(&a.country, false).to_ascii_uppercase()).filter(|c| c.len() == 2 && c.bytes().all(|b| b.is_ascii_uppercase())).unwrap_or_default(),
                })
                .filter(|a| *a != PostalAddress::default())
                .take(MOST_ADDRESSES)
                .collect(),
            ids: self.ids.into_iter().map(|i| PersonId { kind: cleaned(&i.kind, false), value: cleaned(&i.value, false) }).filter(|i| !i.value.is_empty() && i.value.chars().count() <= MOST_TEXT).take(MOST_IDS).collect(),
        })
    }
}

impl Invoice {
    /// The invoice as Sioul will read it, within its bounds, one field that
    /// would not read never making the whole reply refused: every text
    /// cleaned; a shown one cut to [`MOST_TEXT`] (a line's description to
    /// [`MOST_NOTE`]); an id of another thing (the customer, the invoice
    /// credited) too long left out, as a cut one is another; an amount that
    /// is no [`decimal`], a day that is not one, a currency that is not three
    /// letters, a last change that is no instant left out; the first
    /// [`MOST_INVOICE_LINES`] lines and [`MOST_PAID_ON`] payments' days kept;
    /// a file whose address is not `https`, holds a space or passes
    /// [`MOST_FILE_ADDRESS`] left out. None when the id is empty, or longer
    /// than its bound.
    pub fn bounded(self) -> Option<Self> {
        let text = |text: &str| cut(text, MOST_TEXT, false);
        let named = |id: &str| Some(cleaned(id, false)).filter(|id| id.chars().count() <= MOST_TEXT).unwrap_or_default();
        let amount = |amount: String| if decimal(&amount) { amount } else { String::new() };
        let day = |day: String| tasks::moment(Some(day), true).filter(|day| day.len() == 10).unwrap_or_default();
        let id = named(&self.id);
        if id.is_empty() {
            return None;
        }
        let address = |url: &str| Some(cleaned(url, false)).filter(|url| url::https_host(url).is_some() && !url.contains(char::is_whitespace) && url.chars().count() <= MOST_FILE_ADDRESS);
        Some(Self {
            id,
            number: text(&self.number),
            state: text(&self.state),
            date: day(self.date),
            due: day(self.due),
            service_from: day(self.service_from),
            service_to: day(self.service_to),
            currency: Some(cleaned(&self.currency, false).to_ascii_uppercase()).filter(|c| c.len() == 3 && c.bytes().all(|b| b.is_ascii_uppercase())).unwrap_or_default(),
            total: amount(self.total),
            before_tax: amount(self.before_tax),
            tax: amount(self.tax),
            left: amount(self.left),
            paid_on: self.paid_on.into_iter().map(day).filter(|day| !day.is_empty()).take(MOST_PAID_ON).collect(),
            label: text(&self.label),
            customer: named(&self.customer),
            customer_name: text(&self.customer_name),
            credits: named(&self.credits),
            external_reference: text(&self.external_reference),
            purchase_order: text(&self.purchase_order),
            e_invoicing: text(&self.e_invoicing),
            lines: self
                .lines
                .into_iter()
                .take(MOST_INVOICE_LINES)
                .map(|line| InvoiceLine {
                    label: text(&line.label),
                    description: cut(&line.description, MOST_NOTE, true),
                    quantity: amount(line.quantity),
                    unit: text(&line.unit),
                    unit_price: amount(line.unit_price),
                    vat: text(&line.vat),
                    amount: amount(line.amount),
                    discount: amount(line.discount),
                })
                .collect(),
            file: self.file.and_then(|file| Some(InvoiceFile { url: address(&file.url)?, name: text(&file.name) })),
            updated: tasks::moment(Some(self.updated), false).unwrap_or_default(),
            kind: self.kind,
            draft: self.draft,
            paid: self.paid,
            factur_x: self.factur_x,
        })
    }
}

/// The reply to a `refresh` call: the agendas, the sets of contacts (left
/// out of the JSON when there are none, as an extension that brings none
/// says nothing of them), and a problem if there was one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Default)]
pub struct RefreshReply {
    pub agendas: Vec<Agenda>,
    /// Only for an extension whose manifest says it brings `contacts`;
    /// [`MOST_SETS`] at most.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub contacts: Vec<ContactSet>,
    /// Only for an extension whose manifest says it brings `invoices`: one set.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub invoices: Option<InvoiceSet>,
    /// More to hand now: Sioul calls `refresh` again a minute later, twenty times in a row at most.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub more: bool,
    pub problem: Option<Problem>,
}

impl RefreshReply {
    pub fn problem(kind: ProblemKind, detail: impl Into<String>) -> Self {
        Self { problem: Some(Problem::new(kind, detail)), ..Self::default() }
    }
}

/// The whole reply to a `refresh` call, for an extension that also hands
/// back sets of tasks, keeps a memo, or hands sets of contacts whose people
/// do not come back once deleted: a [`RefreshReply`]'s keys, and beside them
/// `tasks` and `memo` (each left out of the JSON when there is none), and
/// `let_go: true` on each set of contacts [`Refreshed::let_go`] names.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Refreshed {
    pub reply: RefreshReply,
    /// Only for an extension whose manifest says it brings `tasks`;
    /// [`MOST_TASK_SETS`] at most.
    pub tasks: Vec<TaskSet>,
    /// What the extension keeps between its runs on this device (what it
    /// listed last, the day of its last full read): Sioul keeps it on this
    /// device only, never shares, sends nor logs it, and hands it back in the
    /// next `refresh` call ([`Call::memo`]). A text replaces the one kept,
    /// `""` forgets it, none leaves it as it is (a reply with only a problem
    /// loses nothing). [`MOST_MEMO`] at most, weighed escaped ([`memo_weight`]):
    /// past that, Sioul takes nothing of the reply. Not a secret: a token
    /// stays in the secret.
    pub memo: Option<String>,
    /// The ids of the sets of contacts (in `reply.contacts`) made of people
    /// the person did not choose (strangers' public activity): a card of such
    /// a set that the person deletes does not come back. Sioul's other sets
    /// (a business's clients) say nothing of it, and a deleted card comes
    /// back while the service still has its person.
    pub let_go: Vec<String>,
    /// Only for an extension whose manifest says it brings `readings`: the
    /// readings of the body's charge, one a day ([`MOST_READINGS`] at most,
    /// each day once). Left out of the JSON when there are none.
    pub readings: Vec<Reading>,
}

/// The most days of readings a reply holds (Sioul's `reply::MOST_READINGS`).
pub const MOST_READINGS: usize = 62;

/// One day's reading of the body's charge (Sioul's docs/extensions.md, "What
/// it hands back: readings"): each charge a whole number from 0 to 100 (Sioul
/// drops any other), the times as RFC 3339 instants. Brand-free: Sioul keeps
/// the extension's id as its source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Default)]
pub struct Reading {
    /// The day the morning belongs to, `2026-12-28`.
    pub day: String,
    /// The morning's highest charge: the value Sioul weighs the day by.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub morning: Option<u8>,
    /// What the night charged.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub charged: Option<u8>,
    /// What the day drained, as far as it was read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub drained: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lowest: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub highest: Option<u8>,
    /// The night before was worn, with no gap longer than an hour: only then
    /// does the morning weigh on the day.
    pub covered: bool,
    /// When it was read (RFC 3339, UTC).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub read: String,
    /// When the watch last gave its service its data (RFC 3339, UTC).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub synced: String,
}

impl From<RefreshReply> for Refreshed {
    /// A reply that says nothing of the memo.
    fn from(reply: RefreshReply) -> Self {
        Self { reply, ..Self::default() }
    }
}

impl Serialize for Refreshed {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::Error;
        let mut reply = serde_json::to_value(&self.reply).map_err(S::Error::custom)?;
        if let Some(sets) = reply.get_mut("contacts").and_then(Value::as_array_mut) {
            for set in sets.iter_mut().filter(|set| set["id"].as_str().is_some_and(|id| self.let_go.iter().any(|named| named == id))) {
                set["let_go"] = Value::Bool(true);
            }
        }
        if !self.tasks.is_empty() {
            reply["tasks"] = serde_json::to_value(&self.tasks).map_err(S::Error::custom)?;
        }
        if let Some(memo) = &self.memo {
            reply["memo"] = Value::String(memo.clone());
        }
        if !self.readings.is_empty() {
            reply["readings"] = serde_json::to_value(&self.readings).map_err(S::Error::custom)?;
        }
        reply.serialize(serializer)
    }
}

impl Refreshed {
    pub fn problem(kind: ProblemKind, detail: impl Into<String>) -> Self {
        Self { reply: RefreshReply::problem(kind, detail), ..Self::default() }
    }
}

/// An extension: what it does for each call. Its file exports it with [`export!`].
pub trait Extension {
    /// The person pressed Sign in…
    fn sign_in(host: &mut dyn Host, call: &Call) -> SignInReply;
    /// Sioul wants the extension's data now: its agendas and contacts. By
    /// default none (an extension that brings tasks answers
    /// [`Extension::refreshed`] instead).
    fn refresh(_host: &mut dyn Host, _call: &Call) -> RefreshReply {
        RefreshReply::default()
    }
    /// The whole reply to `refresh`, what Sioul is handed: by default
    /// [`Extension::refresh`]'s, with no tasks and nothing said of the memo.
    /// An extension that brings tasks, or keeps a memo, answers this.
    fn refreshed(host: &mut dyn Host, call: &Call) -> Refreshed {
        Refreshed { reply: Self::refresh(host, call), ..Refreshed::default() }
    }
}

/// One call, as JSON text in and out: what the module's export runs, and
/// what tests run on a computer. A call of another interface or of an
/// unknown name is answered with a problem.
pub fn run<E: Extension>(host: &mut dyn Host, call: &[u8]) -> String {
    let text = call;
    let read = serde_json::from_slice::<Call>(text).map(|mut call| {
        call.keeps_memo = serde_json::from_slice::<Value>(text).ok().is_some_and(|all| all.get("memo").is_some());
        call
    });
    let reply = match read {
        Err(e) => json!({ "problem": Problem::new(ProblemKind::Changed, format!("a call that does not read: {e}")) }),
        Ok(call) if call.interface != INTERFACE => json!({ "problem": Problem::new(ProblemKind::Changed, format!("interface {} asked, {INTERFACE} spoken", call.interface)) }),
        Ok(call) => match call.call.as_str() {
            "sign-in" => E::sign_in(host, &call).to_json(),
            "refresh" => serde_json::to_value(E::refreshed(host, &call)).unwrap_or(Value::Null),
            other => json!({ "problem": Problem::new(ProblemKind::Changed, format!("an unknown call: {other}")) }),
        },
    };
    reply.to_string()
}

/// The three exports Sioul runs (`sioul_interface`, `sioul_alloc`,
/// `sioul_call`), for the extension `$extension`; on `wasm32` only.
#[macro_export]
macro_rules! export {
    ($extension:ty) => {
        #[cfg(target_arch = "wasm32")]
        #[unsafe(no_mangle)]
        pub extern "C" fn sioul_interface() -> i32 {
            $crate::INTERFACE
        }

        #[cfg(target_arch = "wasm32")]
        #[unsafe(no_mangle)]
        pub extern "C" fn sioul_alloc(len: i32) -> i32 {
            $crate::wasm::alloc(len)
        }

        #[cfg(target_arch = "wasm32")]
        #[unsafe(no_mangle)]
        pub extern "C" fn sioul_call(ptr: i32, len: i32) -> i32 {
            $crate::wasm::call::<$extension>(ptr, len)
        }
    };
}

// ---------------------------------------------------------------- asks as JSON, both sides

/// The JSON of each ask, and the reading of each answer: the same on
/// `wasm32` (Sioul's imports) and in the stand-in, so that the tests cross
/// the same forms the module does.
#[doc(hidden)]
pub mod forms {
    use super::*;

    pub fn web(request: &Request) -> Value {
        request.to_json()
    }

    pub fn web_answer(answer: &Value) -> Result<Answer, Refused> {
        Answer::from_json(answer)
    }

    pub fn secret_answer(answer: &Value) -> Result<Option<String>, Refused> {
        refusal(answer)?;
        Ok(answer["secret"].as_str().map(str::to_string))
    }

    pub fn done(answer: &Value) -> Result<(), Refused> {
        refusal(answer)
    }

    pub fn sign_in_answer(answer: &Value) -> Result<SignIn, Refused> {
        refusal(answer)?;
        match answer["returned"].as_str() {
            Some(returned) => Ok(SignIn::Returned(returned.to_string())),
            None => Ok(SignIn::Cancelled),
        }
    }

    pub fn now_answer(answer: &Value) -> i64 {
        answer["unix"].as_i64().unwrap_or(0)
    }

    pub fn random_answer(answer: &Value) -> Result<String, Refused> {
        refusal(answer)?;
        answer["random"].as_str().filter(|r| !r.is_empty()).map(str::to_string).ok_or_else(|| Refused("form".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Echo;

    impl Extension for Echo {
        fn sign_in(_: &mut dyn Host, call: &Call) -> SignInReply {
            match call.choice.as_deref() {
                None => SignInReply::Choose(vec![Choice { id: "a".into(), name: "A".into() }]),
                Some(_) => SignInReply::SignedIn,
            }
        }

        fn refresh(host: &mut dyn Host, _: &Call) -> RefreshReply {
            let now = host.now();
            RefreshReply { agendas: vec![Agenda { id: "one".into(), name: "One".into(), calendar: String::new(), period: Some(Period::between(now - 86_400, now + 86_400)), unread: vec![Period::between(now, now + 86_400)], busy: false }], ..RefreshReply::default() }
        }
    }

    /// An extension that keeps a memo: the one handed back, one more mark.
    struct Memo;

    impl Extension for Memo {
        fn sign_in(_: &mut dyn Host, _: &Call) -> SignInReply {
            SignInReply::SignedIn
        }

        fn refreshed(_: &mut dyn Host, call: &Call) -> Refreshed {
            Refreshed { memo: Some(format!("{}+", call.memo.as_deref().unwrap_or(""))), ..Refreshed::default() }
        }
    }

    /// Says in its problem whether Sioul keeps a memo.
    struct Keeps;

    impl Extension for Keeps {
        fn sign_in(_: &mut dyn Host, _: &Call) -> SignInReply {
            SignInReply::SignedIn
        }

        fn refresh(_: &mut dyn Host, call: &Call) -> RefreshReply {
            RefreshReply::problem(ProblemKind::Changed, if call.keeps_memo { "kept" } else { "none" })
        }
    }

    #[test]
    fn a_memo_crosses_both_ways() {
        let mut host = standin::StandIn::new(1_795_046_400);
        let reply: Value = serde_json::from_str(&run::<Memo>(&mut host, br#"{"interface":1,"call":"refresh"}"#)).unwrap();
        assert_eq!((reply["memo"].as_str(), &reply["agendas"]), (Some("+"), &json!([])), "none from a Sioul that keeps none");
        let reply: Value = serde_json::from_str(&run::<Memo>(&mut host, br#"{"interface":1,"call":"refresh","memo":"a \"b\""}"#)).unwrap();
        assert_eq!(reply["memo"], "a \"b\"+");
        // Whether Sioul keeps a memo at all: the key sent, null included, or not.
        let keeps = |text: &[u8]| run::<Keeps>(&mut standin::StandIn::new(1_795_046_400), text).contains("kept");
        assert!(keeps(br#"{"interface":1,"call":"refresh","memo":null}"#) && keeps(br#"{"interface":1,"call":"refresh","memo":"x"}"#));
        assert!(!keeps(br#"{"interface":1,"call":"refresh"}"#), "a Sioul before 3 December 2026");
        assert_eq!(memo_weight("a \"b\""), 9, "escaped, with its quotes");
    }

    #[test]
    fn calls_and_replies_cross_as_json() {
        let mut host = standin::StandIn::new(1_795_046_400);
        let reply: Value = serde_json::from_str(&run::<Echo>(&mut host, br#"{"interface":1,"call":"sign-in","lang":"fr","choice":null}"#)).unwrap();
        assert_eq!(reply, json!({ "choose": [{ "id": "a", "name": "A" }] }));
        let reply: Value = serde_json::from_str(&run::<Echo>(&mut host, br#"{"interface":1,"call":"sign-in","choice":"a"}"#)).unwrap();
        assert_eq!(reply, json!({ "signed_in": true }));
        let reply: Value = serde_json::from_str(&run::<Echo>(&mut host, br#"{"interface":1,"call":"refresh","lang":"en"}"#)).unwrap();
        assert_eq!(reply["agendas"][0]["unread"][0], json!({ "from": "2026-11-19T00:00:00Z", "until": "2026-11-20T00:00:00Z" }));
        assert_eq!(reply["agendas"][0]["period"], json!({ "from": "2026-11-18T00:00:00Z", "until": "2026-11-20T00:00:00Z" }));
        assert_eq!(reply["agendas"][0]["busy"], json!(false), "the agenda carries its busy suggestion");
        assert_eq!(reply["problem"], Value::Null);
        assert_eq!(reply.get("contacts"), None, "an extension that brings no contacts says nothing of them");
        assert_eq!(reply.get("memo"), None, "an extension that keeps no memo says nothing of it");
        for wrong in [&br#"{"interface":2,"call":"refresh"}"#[..], br#"{"interface":1,"call":"dance"}"#, b"not json"] {
            let reply: Value = serde_json::from_str(&run::<Echo>(&mut host, wrong)).unwrap();
            assert_eq!(reply["problem"]["kind"], "changed", "{}", String::from_utf8_lossy(wrong));
        }
    }

    #[test]
    fn contacts_cross_as_the_cores_json() {
        // The core's own example (Sioul's docs/extensions.md, "The calls", `refresh`), field for field;
        // a person with an id and a name alone carries no other key.
        let marie = Contact {
            id: "client-41".into(),
            name: "Marie Exemple".into(),
            given: "Marie".into(),
            family: "Exemple".into(),
            phones: vec!["+33 1 23 45 67 89".into()],
            emails: vec!["marie@example.org".into()],
            org: "Exemple SARL".into(),
            note: "Prefers mornings.".into(),
            profiles: Vec::new(),
            addresses: Vec::new(),
            ids: Vec::new(),
        };
        let jean = Contact { id: "client-42".into(), name: "Jean Exemple".into(), ..Contact::default() };
        let reply = RefreshReply { contacts: vec![ContactSet { id: "clients".into(), name: "Clients".into(), people: vec![marie, jean], ..ContactSet::default() }], ..RefreshReply::default() };
        assert_eq!(
            serde_json::to_value(&reply).unwrap(),
            json!({
                "agendas": [],
                "contacts": [
                    {
                        "id": "clients",
                        "name": "Clients",
                        "people": [
                            {
                                "id": "client-41",
                                "name": "Marie Exemple",
                                "given": "Marie",
                                "family": "Exemple",
                                "phones": ["+33 1 23 45 67 89"],
                                "emails": ["marie@example.org"],
                                "org": "Exemple SARL",
                                "note": "Prefers mornings."
                            },
                            { "id": "client-42", "name": "Jean Exemple" }
                        ]
                    }
                ],
                "problem": null
            })
        );
        // A set with nobody yet is still a set; no set at all is no key.
        let empty = RefreshReply { contacts: vec![ContactSet { id: "clients".into(), name: "Clients".into(), people: Vec::new(), ..ContactSet::default() }], ..RefreshReply::default() };
        assert_eq!(serde_json::to_value(&empty).unwrap()["contacts"], json!([{ "id": "clients", "name": "Clients", "people": [] }]));
        assert_eq!(serde_json::to_value(RefreshReply::default()).unwrap(), json!({ "agendas": [], "problem": null }));
        assert_eq!(serde_json::to_value(RefreshReply::problem(ProblemKind::SignIn, "x")).unwrap().get("contacts"), None);
    }

    #[test]
    fn an_invoice_is_bounded_as_sioul_counts() {
        let long = "é".repeat(MOST_TEXT + 40);
        let line = InvoiceLine { label: long.clone(), description: format!("One\r\nTwo\n{}", "d".repeat(MOST_NOTE)), quantity: "2".into(), unit: long.clone(), unit_price: "1e5".into(), vat: long.clone(), amount: "83.33".into(), discount: "a tenth".into() };
        let read = Invoice {
            id: " 7 ".into(),
            number: long.clone(),
            kind: "invoice".into(),
            state: long.clone(),
            date: "2026-11-20".into(),
            due: "2026-02-31".into(),
            service_from: "2026-11-20T10:00:00Z".into(),
            currency: "euros".into(),
            total: "120.00".into(),
            tax: "20,00".into(),
            paid_on: (0..40).map(|_| "2026-11-25".to_string()).chain(["soon".to_string()]).collect(),
            customer: "9".repeat(MOST_TEXT + 1),
            customer_name: long.clone(),
            external_reference: long,
            lines: vec![line; MOST_INVOICE_LINES + 1],
            file: Some(InvoiceFile { url: format!("https://example.org/{}", "a".repeat(MOST_FILE_ADDRESS)), name: "x.pdf".into() }),
            updated: "yesterday".into(),
            ..Invoice::default()
        }
        .bounded()
        .unwrap();
        assert_eq!(read.id, "7");
        for text in [&read.number, &read.state, &read.customer_name, &read.external_reference, &read.lines[0].label, &read.lines[0].unit, &read.lines[0].vat] {
            assert_eq!(text.chars().count(), MOST_TEXT, "a shown text is cut");
        }
        assert_eq!((read.date.as_str(), read.due.as_str(), read.service_from.as_str()), ("2026-11-20", "", ""), "a day or nothing");
        assert_eq!((read.total.as_str(), read.tax.as_str(), read.currency.as_str(), read.updated.as_str()), ("120.00", "", "", ""));
        assert_eq!((read.paid_on.len(), read.lines.len()), (MOST_PAID_ON, MOST_INVOICE_LINES));
        assert_eq!(read.customer, "", "a cut id is another's");
        assert!(read.lines[0].description.starts_with("One\nTwo\nd") && read.lines[0].description.chars().count() == MOST_NOTE);
        assert_eq!((read.lines[0].quantity.as_str(), read.lines[0].unit_price.as_str(), read.lines[0].amount.as_str(), read.lines[0].discount.as_str()), ("2", "", "83.33", ""));
        assert_eq!(read.file, None, "an address too long is left out, never cut into another");
        let base = || Invoice { id: "7".into(), ..Invoice::default() };
        assert_eq!(base().bounded(), Some(base()));
        let file = |url: &str| Invoice { file: Some(InvoiceFile { url: url.into(), name: String::new() }), ..base() }.bounded().and_then(|i| i.file).map(|f| f.url);
        assert_eq!(file("https://example.org/a.pdf"), Some("https://example.org/a.pdf".to_string()));
        assert_eq!((file("http://example.org/a.pdf"), file("https://example.org/a b.pdf")), (None, None));
        assert_eq!(Invoice { updated: "2026-11-20T10:00:00Z".into(), ..base() }.bounded().map(|i| i.updated), Some("2026-11-20T10:00:00Z".to_string()));
        assert_eq!(Invoice { id: "7".repeat(MOST_TEXT + 1), ..Invoice::default() }.bounded(), None);
        assert_eq!(Invoice::default().bounded(), None);
    }

    #[test]
    fn a_contact_is_bounded_as_sioul_counts() {
        let long = "é".repeat(MOST_TEXT + 40);
        let person = Contact {
            id: " C-1\u{202E} ".into(),
            name: format!("\u{2066}Marie\u{0007} {long}"),
            given: long.clone(),
            family: "Exemple\n".into(),
            phones: (0..10).map(|i| format!("+3312345678{i}")).chain(["   ".to_string(), "9".repeat(MOST_TEXT + 1)]).collect(),
            emails: vec!["m".repeat(MOST_TEXT + 1), "marie@example.org\r\n".into()],
            org: String::new(),
            note: format!("Line one\r\nLine two\n{}", "n".repeat(MOST_NOTE)),
            profiles: vec!["https://github.com/octo--dev".into(), "http://github.com/octo--dev".into(), "https://github.com/octo--dev".into(), "https://github.com/a b".into(), "https://example.org/1".into(), "https://example.org/2".into(), "https://example.org/3".into(), "https://example.org/4".into()],
            addresses: vec![PostalAddress { lines: vec!["1 rue de l\u{2019}Exemple\u{7}".into(), String::new()], postcode: "75001".into(), city: "Paris".into(), country: "fr".into() }, PostalAddress::default()],
            ids: vec![PersonId { kind: "siren".into(), value: " 123456789 ".into() }, PersonId { kind: "vat".into(), value: String::new() }],
        }
        .bounded()
        .unwrap();
        assert_eq!(person.profiles, ["https://github.com/octo--dev", "https://example.org/1", "https://example.org/2", "https://example.org/3"], "https only, no space, once, four at most");
        assert_eq!(person.id, "C-1", "cleaned, trimmed, never cut");
        assert!(person.name.starts_with("Marie é") && person.name.chars().count() == MOST_TEXT, "a long name is cut: {}", person.name.chars().count());
        assert_eq!(person.given.chars().count(), MOST_TEXT);
        assert_eq!(person.family, "Exemple", "one line");
        assert_eq!(person.phones.len(), MOST_VALUES, "the first eight numbers");
        assert_eq!(person.phones[0], "+33123456780");
        assert_eq!(person.emails, vec!["marie@example.org".to_string()], "an address too long is left out, never cut into another");
        assert!(person.note.starts_with("Line one\nLine two\nn") && person.note.chars().count() == MOST_NOTE, "the note keeps its lines, cut");
        assert_eq!(person.addresses, vec![PostalAddress { lines: vec!["1 rue de l\u{2019}Exemple".into()], postcode: "75001".into(), city: "Paris".into(), country: "FR".into() }], "cleaned, the country in capitals, an empty one left out");
        assert_eq!(person.ids, vec![PersonId { kind: "siren".into(), value: "123456789".into() }], "an id without a value left out");
        let base = || Contact { id: "c".into(), name: "N".into(), ..Contact::default() };
        assert_eq!(Contact { id: "x".repeat(MOST_TEXT + 1), ..base() }.bounded(), None, "an id too long is never cut");
        assert_eq!(Contact { id: "x".repeat(MOST_TEXT), ..base() }.bounded().map(|c| c.id.len()), Some(MOST_TEXT));
        assert_eq!(Contact { name: "\u{202E}\u{0001} ".into(), ..base() }.bounded(), None, "no name left");
        assert_eq!(Contact { id: "\t".into(), ..base() }.bounded(), None, "no id left");
    }

    #[test]
    fn answers_and_refusals_read() {
        let answer = forms::web_answer(&json!({ "status": 500, "headers": [["content-type", "text/plain"]], "body": "no" })).unwrap();
        assert_eq!((answer.status, answer.header("Content-Type"), answer.body.as_str()), (500, Some("text/plain"), "no"));
        assert_eq!(forms::web_answer(&json!({ "refused": "host" })), Err(Refused("host".into())));
        assert_eq!(forms::sign_in_answer(&json!({ "cancelled": true })), Ok(SignIn::Cancelled));
        assert_eq!(forms::secret_answer(&json!({ "secret": null })), Ok(None));
        assert_eq!(forms::random_answer(&json!({ "random": "AbC_-9" })).as_deref(), Ok("AbC_-9"));
        assert_eq!(forms::random_answer(&json!({ "refused": "form" })), Err(Refused("form".into())));
        let form = Request::post_form("https://example.org/token", &[("grant_type", "refresh_token"), ("refresh_token", "RT-a b&c")]);
        assert_eq!(form.body.as_deref(), Some("grant_type=refresh_token&refresh_token=RT-a+b%26c"));
    }

    #[test]
    fn a_call_may_carry_credentials() {
        // A credentials sign-in call carries the fields by their fixed kind; a
        // call without them reads None (login-core-design.md).
        let call: Call = serde_json::from_str(r#"{"interface":1,"call":"sign-in","lang":"fr","choice":null,"credentials":{"email":"a@b.org","password":"pw"}}"#).unwrap();
        let credentials = call.credentials.expect("credentials");
        assert_eq!((credentials.email.as_deref(), credentials.password.as_deref()), (Some("a@b.org"), Some("pw")));
        assert_eq!((credentials.username, credentials.one_time_code), (None, None));
        let bare: Call = serde_json::from_str(r#"{"interface":1,"call":"sign-in"}"#).unwrap();
        assert_eq!(bare.credentials, None);
        let coded: Call = serde_json::from_str(r#"{"interface":1,"call":"sign-in","credentials":{"one-time-code":"123456"}}"#).unwrap();
        assert_eq!(coded.credentials.unwrap().one_time_code.as_deref(), Some("123456"));
        // The web-address kind reads under its kebab key, beside the others.
        let linked: Call = serde_json::from_str(r#"{"interface":1,"call":"sign-in","credentials":{"email":"a@b.org","password":"pw","web-address":"https://example.org/feed?key=k"}}"#).unwrap();
        let credentials = linked.credentials.unwrap();
        assert_eq!(credentials.web_address.as_deref(), Some("https://example.org/feed?key=k"));
        assert_eq!(credentials.email.as_deref(), Some("a@b.org"));
        let unlinked: Call = serde_json::from_str(r#"{"interface":1,"call":"sign-in","credentials":{"web_address":"x"}}"#).unwrap();
        assert_eq!(unlinked.credentials.unwrap().web_address, None, "only the kebab key is the contract");
        // A token alone, as the move from Sioul's own connector hands it too.
        let token: Call = serde_json::from_str(r#"{"interface":1,"call":"sign-in","lang":"en","choice":null,"credentials":{"token":"invented-token"}}"#).unwrap();
        assert_eq!((token.credentials.unwrap().token.as_deref(), token.memo), (Some("invented-token"), None), "a sign-in never carries the memo");
    }

    #[test]
    fn a_refresh_carries_the_memo_and_sioul_keeps_it_as_said() {
        // The call's memo: a text, null on a first run, absent from an older Sioul.
        let call: Call = serde_json::from_str(r#"{"interface":1,"call":"refresh","lang":"en","memo":"{\"v\":1}"}"#).unwrap();
        assert_eq!(call.memo.as_deref(), Some(r#"{"v":1}"#));
        for first in [r#"{"interface":1,"call":"refresh","lang":"en","memo":null}"#, r#"{"interface":1,"call":"refresh"}"#] {
            assert_eq!(serde_json::from_str::<Call>(first).unwrap().memo, None);
        }

        /// Hands back what the call carried, as the memo said to hand back next.
        struct Memo;
        impl Extension for Memo {
            fn sign_in(_: &mut dyn Host, _: &Call) -> SignInReply {
                SignInReply::SignedIn
            }
            fn refreshed(_: &mut dyn Host, call: &Call) -> Refreshed {
                let memo = match call.memo.as_deref() {
                    None => Some("1".to_string()),
                    Some("1") => None,
                    Some(_) => Some(String::new()),
                };
                Refreshed { memo, ..Refreshed::default() }
            }
        }
        let mut host = standin::StandIn::new(1_795_046_400);
        host.refresh::<Memo>("en");
        assert_eq!(host.memo.as_deref(), Some("1"), "a text is kept");
        host.refresh::<Memo>("en");
        assert_eq!(host.memo.as_deref(), Some("1"), "no memo in the reply: the one kept stays");
        host.memo = Some("2".into());
        host.refresh::<Memo>("en");
        assert_eq!(host.memo, None, "an empty memo forgets it");
        // The sets brought: those named, or all when the call names none.
        let named: Call = serde_json::from_str(r#"{"interface":1,"call":"refresh","brought":["assigned","people"]}"#).unwrap();
        assert!(named.brings("assigned") && named.brings("people") && !named.brings("reviews"));
        let none: Call = serde_json::from_str(r#"{"interface":1,"call":"refresh","brought":[]}"#).unwrap();
        assert!(!none.brings("assigned"));
        let older: Call = serde_json::from_str(r#"{"interface":1,"call":"refresh"}"#).unwrap();
        assert!(older.brings("assigned") && older.brings("anything"));
    }

    /// Invoices cross as Sioul's core reads them (`docs/extensions.md`, "What it hands back: invoices"):
    /// one set, every empty field left out, `more` only when true.
    #[test]
    fn invoices_cross_as_the_cores_json() {
        let invoice = Invoice {
            id: "inv-1001".into(),
            number: "F-2026-0042".into(),
            kind: "invoice".into(),
            state: "late".into(),
            date: "2026-11-20".into(),
            total: "120.00".into(),
            customer: "cust-7".into(),
            lines: vec![InvoiceLine { label: "Massage".into(), unit_price: "41.666667".into(), vat: "FR_200".into(), ..InvoiceLine::default() }],
            file: Some(InvoiceFile { url: "https://app.example.org/f.pdf".into(), name: String::new() }),
            ..Invoice::default()
        };
        let reply = RefreshReply { invoices: Some(InvoiceSet { id: "invoices".into(), name: "Invoices".into(), customers: "customers".into(), period: Some(Days { from: "2025-01-01".into(), until: "2026-12-14".into() }), whole: true, items: vec![invoice], ..InvoiceSet::default() }), more: true, ..RefreshReply::default() };
        assert_eq!(
            serde_json::to_value(&reply).unwrap(),
            json!({
                "agendas": [],
                "invoices": {
                    "id": "invoices", "name": "Invoices", "customers": "customers",
                    "period": { "from": "2025-01-01", "until": "2026-12-14" }, "whole": true,
                    "items": [{ "id": "inv-1001", "number": "F-2026-0042", "kind": "invoice", "state": "late", "date": "2026-11-20", "total": "120.00", "customer": "cust-7",
                        "lines": [{ "label": "Massage", "unit_price": "41.666667", "vat": "FR_200" }], "file": { "url": "https://app.example.org/f.pdf" } }]
                },
                "more": true,
                "problem": null
            })
        );
        assert_eq!(serde_json::to_value(RefreshReply::default()).unwrap(), json!({ "agendas": [], "problem": null }), "no invoices, no more: no key");
        let clients = ContactSet { id: "customers".into(), name: "Customers".into(), clients: true, ..ContactSet::default() };
        assert_eq!(serde_json::to_value(&clients).unwrap()["clients"], json!(true));
        for good in ["0", "120.00", "-12.5", "0.083333"] {
            assert!(decimal(good), "{good}");
        }
        for bad in ["", "1,5", "1e3", "1.2345678", " 1"] {
            assert!(!decimal(bad), "{bad}");
        }
    }

    /// A refresh call may carry the files Sioul wants again, a sign-in call a token.
    #[test]
    fn a_call_may_carry_wanted_files_and_a_token() {
        let call: Call = serde_json::from_str(r#"{"interface":1,"call":"refresh","wanted_files":["inv-1","inv-2"]}"#).unwrap();
        assert_eq!(call.wanted_files, vec!["inv-1".to_string(), "inv-2".to_string()]);
        assert!(serde_json::from_str::<Call>(r#"{"interface":1,"call":"refresh"}"#).unwrap().wanted_files.is_empty(), "a Sioul before them sends none");
        let signing: Call = serde_json::from_str(r#"{"interface":1,"call":"sign-in","credentials":{"token":"tok-invented"}}"#).unwrap();
        assert_eq!(signing.credentials.unwrap().token.as_deref(), Some("tok-invented"));
    }
}
