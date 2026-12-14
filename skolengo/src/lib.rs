// SPDX-License-Identifier: GPL-3.0-or-later

//! A pupil's timetable from a school platform built on Skolengo, for Sioul.
//! **Unofficial**: not the vendor's, not endorsed by it.
//!
//! A port to Rust of what the community clients do, from their source:
//! scolengo-api (Maël Gangloff, GPL-3.0-or-later, commit 4241a20, cited as
//! "TS") and ha-skolengo (infernalK, MIT, commit 20dd40f, cited as "HA").
//!
//! - **The sign-in** is the mobile application's own: OpenID Connect, by
//!   authorization code, on the platform's sign-in service, with the
//!   application's client and its return address `skoapp-prod://…`, which
//!   Sioul watches for in a browser of its own (TS `index.ts:24-26`, `:44-51`;
//!   HA `const.py:11-13`, `api.py:337-357`, `api.py:997-1026`).
//! - **The renewal**: the refresh token posted to the token address with the
//!   client's identifier and secret, the new refresh token kept when one
//!   comes (HA `api.py:1031-1057`); on a 401 the access token is renewed
//!   once and the request asked again (TS `index.ts:1094-1108`).
//! - **The pupils of an account** (`users-info`, HA `api.py:1119-1132`): a
//!   parent's children, or the pupil whose account it is
//!   (HA `config_flow.py:288-300`).
//! - **A pupil's agenda**, fifteen days a request (wider ranges are cut
//!   without a word), a range answering 500 halved until the bad day is
//!   alone, then that day skipped (HA `api.py:1147-1207`). The whole school
//!   year, as HA reads it by default (HA `coordinator.py:296-315`,
//!   `const.py:38-60`): a week back to four ahead at each refresh, and once
//!   a day the year from 1 September to its last class day (§ "The whole
//!   year" below).
//! - **The school's holidays**, from the Ministry of Education's open data
//!   ([`holidays`]): Skolengo gives none.
//!
//! Each event of the timetable (a lesson, or whatever else the school records
//! there) becomes an event: its subject or title, its teachers, its room; a
//! cancelled one (`canceled`, the only state field: HA
//! `coordinator.py:676-698`) a cancelled event, which Sioul keeps in the
//! calendar, said cancelled and free. One agenda per pupil, and one of
//! holidays per académie.
//!
//! ## The whole year
//!
//! - **The near weeks at each refresh** (every three hours while Sioul runs):
//!   a week back to four ahead, three requests a pupil.
//! - **The far weeks once a day** on each device: the school year from 1
//!   September to the day before its summer holidays (the Ministry's, else 10
//!   July), the near weeks aside, some twenty requests a pupil, read
//!   [`FAR_PER_CALL`] ranges a refresh until done (a whole year in one call
//!   came near Sioul's computation bound for two pupils). When that read last
//!   began, and what is left of it, are kept in Sioul's memo of this device; a Sioul that keeps no
//!   memo (before 3 December 2026, 0.1.0 among them) reads the near weeks
//!   alone, as Skolengo 0.1.0 did, rather than the whole year at each refresh.
//! - **Within Sioul's bounds**: 100 requests a call, of which this extension
//!   asks [`MOST_ASKS`] at most, the near weeks of every pupil first; the days
//!   it could not ask are said unread, and what Sioul had there stays; the
//!   year's ranges not asked wait for the next refresh.
//! - **Days that answer 500** (the summer after the last period, HA
//!   `coordinator.py:303-309`), alone or once the halvings are spent, are
//!   kept in the memo and left unasked by the near weeks' refreshes, said
//!   unread; the day's whole read asks them again.
//! - **A server that asks to wait** (429 or 503) is asked nothing more in
//!   this call; its `Retry-After` (else a quarter of an hour) is kept in the
//!   memo, and no refresh before it asks the gateway anything.

pub mod holidays;
mod jsonapi;
pub mod platforms;
#[cfg(test)]
#[path = "../tests/recorded.rs"]
mod recorded;

use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sioul_extension::ical::{Calendar, Event};
use sioul_extension::{Agenda, Answer, Call, Choice, Extension, Host, Period, Problem, ProblemKind, RefreshReply, Refreshed, Refused, Request, SignIn, SignInReply, url};
use std::collections::BTreeMap;

/// The extension.
pub struct Skolengo;

sioul_extension::export!(Skolengo);

/// The data gateway of every platform (TS `index.ts:23`; HA `const.py:15`).
pub const API: &str = "https://api.skolengo.com/api/v1/bff-sko-app";
/// The mobile application's client, as every community client signs in
/// (TS `index.ts:24`, in base64 there; JV `SkolengoConstants.java:41`).
pub const CLIENT_ID: &str = "SkoApp.Prod.0d349217-9a4e-41ec-9af9-df9e69e09494";
/// Its secret (TS `index.ts:25`, in base64; JV `SkolengoConstants.java:42`).
pub const CLIENT_SECRET: &str = "7cb4d9a8-2580-4041-9ae8-d5803869183f";
/// Its return address after the sign-in (TS `index.ts:26`; HA `const.py:13`).
pub const RETURN: &str = "skoapp-prod://sign-in-callback";

const PRODUCT: &str = concat!("skolengo ", env!("CARGO_PKG_VERSION"));
const AGENT: &str = concat!("Sioul-extension-skolengo/", env!("CARGO_PKG_VERSION"));
/// Days a request of `/agendas` asks (HA `api.py:1147-1157`).
const CHUNK: i64 = 15;
/// The near weeks, read at each refresh: a week back, four ahead.
const BEFORE: i64 = 7;
const AHEAD: i64 = 28;
/// The far weeks of the year are read again once this much has passed
/// (seconds): about once a day, at the first refresh past 21 hours.
const WHOLE_EVERY: i64 = 21 * 3600;
/// The far weeks' ranges read in one call at most, the rest at the next
/// refreshes: Sioul gives a call 4 billion steps of computation, and a whole
/// year of two pupils (44 ranges of a full timetable with its homework) took
/// some 3 billion in its interpreter (review of 6 December 2026); 16 ranges
/// and the near weeks of five pupils take about half of that.
pub const FAR_PER_CALL: usize = 16;
/// The requests this extension makes in one call at most: Sioul allows 100,
/// a few kept for a renewal and the holidays.
pub const MOST_ASKS: usize = 90;
/// The year's last class day when the Ministry names none (a school outside
/// France, the dataset unreachable): 10 July, "early July".
const LAST_DAY_UNSAID: (i8, i8) = (7, 10);
/// A school's holidays are asked again after this long (seconds): kept for the
/// year, read again each month for the Ministry's corrections.
const HOLIDAYS_EVERY: i64 = 30 * 86_400;
/// The wait when a server asks for one without saying how long (seconds).
const WAIT_UNSAID: i64 = 15 * 60;
/// The longest wait taken as a server says it (seconds).
const WAIT_LONGEST: i64 = 24 * 3600;
/// The memo's shape: raised with a reading of the older one if it changes.
const MEMO_VERSION: u32 = 1;
/// Ranges halved at most per pupil when they answer 500: two bad days found in
/// the window, a whole outage given up after some twenty requests (HA spends
/// forty on a whole school year, `api.py:1176`).
const HALVINGS: u32 = 8;
/// The zone of a school that says none.
const ZONE: &str = "Europe/Paris";

impl Extension for Skolengo {
    fn sign_in(host: &mut dyn Host, call: &Call) -> SignInReply {
        let Some(platform) = call.choice.as_deref().and_then(platforms::by_code) else {
            return SignInReply::Choose(platforms::PLATFORMS.iter().map(|p| Choice { id: p.code.to_string(), name: p.name.to_string() }).collect());
        };
        match sign_in_at(host, platform) {
            Ok(reply) => reply,
            Err(fault) => {
                host.log(&format!("sign-in on {}: {}", platform.code, fault.detail()));
                SignInReply::Problem(fault.problem())
            }
        }
    }

    fn refreshed(host: &mut dyn Host, call: &Call) -> Refreshed {
        let kept = match host.secret() {
            Ok(Some(text)) => match serde_json::from_str::<Kept>(&text) {
                Ok(kept) => kept,
                Err(_) => return Refreshed::from(RefreshReply::problem(ProblemKind::SignIn, "the sign-in kept does not read")),
            },
            Ok(None) => return Refreshed::from(RefreshReply::problem(ProblemKind::SignIn, "no sign-in kept")),
            Err(refused) => return Refreshed::from(RefreshReply { problem: Some(Fault::from(refused).problem()), ..RefreshReply::default() }),
        };
        let now = host.now();
        let memo = Memo::read(call.memo.as_deref(), &kept.sub);
        // The gateway asked to wait: nothing asked before that time, the memo left as it is.
        if memo.wait > now {
            host.log(&format!("the gateway asked to wait {} s more; nothing asked", memo.wait - now));
            return Refreshed::from(RefreshReply::problem(ProblemKind::Unreachable, "the gateway asked to wait"));
        }
        let mut session = Session { host, kept, renewed: false, asked: 0, spent: false, waited: None, memo, now };
        let reply = match session.refresh(call.french(), call.keeps_memo) {
            Ok(reply) => reply,
            Err(fault) => {
                session.host.log(&format!("refresh: {}", fault.detail()));
                RefreshReply { problem: Some(fault.problem()), ..RefreshReply::default() }
            }
        };
        session.memo.wait = session.waited.unwrap_or(0);
        session.host.log(&format!("refresh: {} request(s)", session.asked));
        Refreshed { reply, memo: Some(session.memo.text()), ..Refreshed::default() }
    }
}

// ---------------------------------------------------------------- what went wrong

/// What went wrong, before it is a problem said to Sioul.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Fault {
    SignIn(String),
    Unreachable(String),
    Refused(String),
    Changed(String),
    /// A status the caller may look at (500 on a range of days).
    Status(u16, String),
    /// The gateway asked to wait (429, 503): nothing more is asked of it in this call.
    Wait(String),
    /// The requests of this call are spent ([`MOST_ASKS`]).
    Spent,
}

impl Fault {
    fn detail(&self) -> String {
        match self {
            Self::SignIn(d) | Self::Unreachable(d) | Self::Refused(d) | Self::Changed(d) => d.clone(),
            Self::Status(status, d) => format!("{d}: {status}"),
            Self::Wait(d) => format!("{d}: the server asked to wait"),
            Self::Spent => format!("the {MOST_ASKS} requests of a call are spent"),
        }
    }

    fn problem(&self) -> Problem {
        let kind = match self {
            Self::SignIn(_) => ProblemKind::SignIn,
            Self::Unreachable(_) | Self::Wait(_) | Self::Spent => ProblemKind::Unreachable,
            Self::Refused(_) => ProblemKind::Refused,
            Self::Changed(_) => ProblemKind::Changed,
            Self::Status(401, _) => ProblemKind::SignIn,
            Self::Status(403, _) => ProblemKind::Refused,
            Self::Status(s, _) if *s >= 500 => ProblemKind::Unreachable,
            Self::Status(_, _) => ProblemKind::Changed,
        };
        Problem::new(kind, self.detail())
    }
}

/// Sioul's refusal of an ask: a host or an address it would not reach means
/// the service moved (an update is needed); the network or a limit, that it
/// could not be reached now.
impl From<Refused> for Fault {
    fn from(refused: Refused) -> Self {
        let detail = format!("Sioul refused: {}", refused.0);
        match refused.0.as_str() {
            "network" | "time" | "keyring" | "count" => Self::Unreachable(detail),
            _ => Self::Changed(detail),
        }
    }
}

/// The service's refusal, from the error codes it sends (TS `models/Errors/SkolengoError.ts:1`).
fn refusal_in(body: &str) -> Option<&'static str> {
    ["BLOCKED_ACCOUNT", "SKO_APP_NOT_SUBSCRIBED", "SUSPENDED_ACCOUNT"].into_iter().find(|code| body.contains(code))
}

// ---------------------------------------------------------------- the sign-in

/// What is kept in the keyring: the platform, its token address, the
/// refresh token, the user, and the access token while it fits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Kept {
    platform: String,
    token_endpoint: String,
    refresh: String,
    sub: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    access: Option<String>,
    #[serde(default)]
    expires: i64,
}

/// The most the keyring keeps for an extension (docs/extensions.md).
const KEPT_BYTES: usize = 2400;

/// The sign-in kept, the access token left out when it would not fit.
fn keep(host: &mut dyn Host, kept: &Kept) -> Result<(), Fault> {
    let mut text = serde_json::to_string(kept).unwrap_or_default();
    if text.len() > KEPT_BYTES {
        let lean = Kept { access: None, expires: 0, ..kept.clone() };
        text = serde_json::to_string(&lean).unwrap_or_default();
    }
    if text.len() > KEPT_BYTES {
        return Err(Fault::Changed("the renewal token is longer than the keyring keeps".into()));
    }
    host.keep_secret(&text).map_err(Fault::from)
}

/// The user's identifier, the `sub` claim of an id token (read, not verified: TS `index.ts:557`, HA `api.py:129-137`).
fn subject(id_token: &str) -> Option<String> {
    let payload = id_token.split('.').nth(1)?;
    let claims: Value = serde_json::from_slice(&url::base64url(payload)?).ok()?;
    claims["sub"].as_str().filter(|s| !s.is_empty()).map(str::to_string)
}

/// The tokens of an answer of the token address, each hidden from the log.
fn tokens(host: &mut dyn Host, body: &Value) -> Result<(String, Option<String>, Option<String>, i64), Fault> {
    let access = body["access_token"].as_str().filter(|t| !t.is_empty()).ok_or_else(|| Fault::Changed("no access token in the answer".into()))?.to_string();
    let refresh = body["refresh_token"].as_str().filter(|t| !t.is_empty()).map(str::to_string);
    let id = body["id_token"].as_str().filter(|t| !t.is_empty()).map(str::to_string);
    let hidden: Vec<&str> = [Some(access.as_str()), refresh.as_deref(), id.as_deref()].into_iter().flatten().collect();
    host.hide(&hidden);
    // Bounded (E4): a huge value would overflow `now + lasts`, a negative one renew at every refresh.
    let lasts = body["expires_in"].as_i64().or_else(|| body["expires_in"].as_str().and_then(|s| s.parse().ok())).unwrap_or(3600).clamp(60, 86_400);
    Ok((access, refresh, id, lasts))
}

fn sign_in_at(host: &mut dyn Host, platform: &platforms::Platform) -> Result<SignInReply, Fault> {
    // The platform's discovery document (TS `index.ts:218-229`; HA `api.py:337-349`).
    let answer = host.web(&Request::get(platform.discovery).header("Accept", "application/json").header("User-Agent", AGENT))?;
    if answer.status != 200 {
        return Err(Fault::Status(answer.status, "the discovery document".into()));
    }
    let discovery = answer.json().ok_or_else(|| Fault::Changed("the discovery document does not read".into()))?;
    let authorize = discovery["authorization_endpoint"].as_str().filter(|a| url::https_host(a).is_some());
    let token = discovery["token_endpoint"].as_str().filter(|a| url::https_host(a).is_some());
    let (Some(authorize), Some(token)) = (authorize, token) else {
        return Err(Fault::Changed("the discovery document names no https sign-in or token address".into()));
    };
    // The scopes HA asks, those the platform lists, else openid (HA `api.py:347-357`).
    let listed: Vec<&str> = discovery["scopes_supported"].as_array().map(|all| all.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
    let mut scopes: Vec<&str> = ["openid", "profile", "email", "offline_access"].into_iter().filter(|s| listed.contains(s)).collect();
    if !scopes.contains(&"openid") {
        scopes = vec!["openid"];
    }
    // What ties the address returned to this sign-in: 256 random bits, never the time (E1).
    // Neither community client this is ported from sends PKCE: none is sent here either.
    let state = host.random(32)?;
    let scope = scopes.join(" ");
    let open = url::with_query(authorize, &[("response_type", "code"), ("client_id", CLIENT_ID), ("redirect_uri", RETURN), ("scope", &scope), ("state", &state)]);
    let returned = match host.sign_in(&open, RETURN)? {
        SignIn::Cancelled => return Ok(SignInReply::Cancelled),
        SignIn::Returned(returned) => returned,
    };
    if let Some(error) = url::query_value(&returned, "error") {
        return Err(Fault::SignIn(format!("the platform returned an error: {error}")));
    }
    if url::query_value(&returned, "state").as_deref() != Some(state.as_str()) {
        return Err(Fault::SignIn("the sign-in returned another state than the one sent".into()));
    }
    let code = url::query_value(&returned, "code").filter(|c| !c.is_empty()).ok_or_else(|| Fault::SignIn("the sign-in returned no code".into()))?;
    host.hide(&[&code]);
    // The code for tokens (HA `api.py:997-1026`).
    let form = [("grant_type", "authorization_code"), ("code", code.as_str()), ("redirect_uri", RETURN), ("client_id", CLIENT_ID), ("client_secret", CLIENT_SECRET)];
    let answer = host.web(&Request::post_form(token, &form).header("Accept", "application/json").header("User-Agent", AGENT))?;
    match answer.status {
        200 => {}
        400 | 401 => return Err(Fault::SignIn(format!("the code was refused: {}", answer.status))),
        status => return Err(Fault::Status(status, "the code's exchange".into())),
    }
    let body = answer.json().ok_or_else(|| Fault::Changed("the tokens do not read".into()))?;
    let (access, refresh, id, lasts) = tokens(host, &body)?;
    let refresh = refresh.ok_or_else(|| Fault::Changed("the platform gave no renewal token".into()))?;
    let sub = id.as_deref().and_then(subject).ok_or_else(|| Fault::Changed("the id token names no user".into()))?;
    let now = host.now();
    keep(host, &Kept { platform: platform.code.to_string(), token_endpoint: token.to_string(), refresh, sub, access: Some(access), expires: now + lasts })?;
    host.log(&format!("signed in on {}", platform.code));
    Ok(SignInReply::SignedIn)
}

// ---------------------------------------------------------------- a session

/// A signed-in session: the kept sign-in, renewed at most once a call; the
/// requests made, a wait the gateway asked, and the memo of this device.
struct Session<'h> {
    host: &'h mut dyn Host,
    kept: Kept,
    renewed: bool,
    /// Requests made in this call ([`MOST_ASKS`] at most).
    asked: usize,
    /// A request was refused for the call's requests being spent.
    spent: bool,
    /// The gateway asked to wait until then (seconds since 1970): nothing more is asked of it.
    waited: Option<i64>,
    memo: Memo,
    now: i64,
}

/// A pupil: its identifier, first name, school, zone and académie.
struct Pupil {
    id: String,
    first_name: String,
    school: Option<String>,
    zone: TimeZone,
    /// The school's académie, from its postcode ([`holidays::academy`]); none outside France.
    academy: Option<&'static str>,
}

/// What this device keeps between refreshes (Sioul's memo): when the whole
/// year was last read, a wait the gateway asked, and each académie's
/// holidays. Not a secret; another account's memo is read as none.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Memo {
    #[serde(default)]
    v: u32,
    /// A hash of the account's user: a memo left by another account is not this one's.
    #[serde(default)]
    account: String,
    /// When the last read of the far weeks began (seconds since 1970); 0: never.
    #[serde(default)]
    whole: i64,
    /// The far weeks' ranges still to read in that read, in order (a hash of
    /// the pupil's id, first day, last day): [`FAR_PER_CALL`] a refresh.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    far: Vec<(String, String, String)>,
    /// Nothing asked of the gateway before then (seconds since 1970).
    #[serde(default)]
    wait: i64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    holidays: Vec<KeptHolidays>,
    /// Days that answered 500 at the last read, by pupil (a hash of its id,
    /// first day, last day): the near weeks' refreshes leave them unasked
    /// until the next whole read.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    failing: Vec<(String, String, String)>,
}

/// One académie's holidays for one school year, as last read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct KeptHolidays {
    academy: String,
    year: i16,
    read: i64,
    /// Each holiday: its first free day, the day classes resume, its name.
    days: Vec<(String, String, String)>,
}

impl KeptHolidays {
    fn holidays(&self) -> Vec<holidays::Holiday> {
        self.days.iter().filter_map(|(first, resume, name)| Some(holidays::Holiday { first: first.parse().ok()?, resume: resume.parse().ok()?, name: name.clone() })).collect()
    }
}

impl Memo {
    /// The memo Sioul handed back, for this account; none, another account's or one that does not read: a new one.
    fn read(text: Option<&str>, sub: &str) -> Self {
        let account = account_hash(sub);
        match text.and_then(|t| serde_json::from_str::<Memo>(t).ok()) {
            Some(memo) if memo.v == MEMO_VERSION && memo.account == account => memo,
            _ => Memo { v: MEMO_VERSION, account, ..Memo::default() },
        }
    }

    fn text(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }
}

/// A hash of the account's user, for the memo (FNV-1a, 64 bits): not the id itself.
fn account_hash(sub: &str) -> String {
    let hash = sub.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3));
    format!("{hash:016x}")
}

/// What one pupil's refresh read: the lessons, the ranges asked and those
/// left unread, how many days were read, the halvings left, the days found
/// answering 500, and how many days known to answer 500 were left unasked.
struct Reading {
    lessons: BTreeMap<String, Value>,
    planned: Vec<(Date, Date)>,
    unread: Vec<(Date, Date)>,
    read: usize,
    halvings: u32,
    failed: Option<Fault>,
    failing: Vec<(Date, Date)>,
    skipped: usize,
}

impl Reading {
    fn new() -> Self {
        Self { lessons: BTreeMap::new(), planned: Vec::new(), unread: Vec::new(), read: 0, halvings: HALVINGS, failed: None, failing: Vec::new(), skipped: 0 }
    }
}

/// The days of `range` outside every range of `known`, and those inside, each in order.
fn split_known(range: (Date, Date), known: &[(Date, Date)]) -> Result<(Vec<(Date, Date)>, Vec<(Date, Date)>), Fault> {
    let mut inside: Vec<(Date, Date)> = known.iter().map(|&(a, b)| (a.max(range.0), b.min(range.1))).filter(|(a, b)| a <= b).collect();
    inside.sort();
    let mut merged: Vec<(Date, Date)> = Vec::new();
    for (a, b) in inside {
        match merged.last_mut() {
            Some(last) if a <= add_days(last.1, 1)? => last.1 = last.1.max(b),
            _ => merged.push((a, b)),
        }
    }
    Ok((gaps(range.0, range.1, &merged)?, merged))
}

/// The ranges of `CHUNK` days from `first` to `last`.
fn chunks(first: Date, last: Date) -> Result<Vec<(Date, Date)>, Fault> {
    let mut out = Vec::new();
    let mut start = first;
    while start <= last {
        let end = std::cmp::min(add_days(start, CHUNK - 1)?, last);
        out.push((start, end));
        start = add_days(end, 1)?;
    }
    Ok(out)
}

/// The days of the year (`year`) outside the near weeks (`near`): before
/// them, after them, or both.
fn far_ranges(year: (Date, Date), near: (Date, Date)) -> Result<Vec<(Date, Date)>, Fault> {
    let mut out = Vec::new();
    let before_end = std::cmp::min(year.1, add_days(near.0, -1)?);
    if year.0 <= before_end {
        out.push((year.0, before_end));
    }
    let after_start = std::cmp::max(year.0, add_days(near.1, 1)?);
    if after_start <= year.1 {
        out.push((after_start, year.1));
    }
    Ok(out)
}

/// A server's `Retry-After` (seconds, or an HTTP date) as the time to wait
/// until, bounded; none said: a quarter of an hour.
fn wait_until(answer: &Answer, now: i64) -> i64 {
    let said = answer.header("Retry-After").map(str::trim).and_then(|value| {
        value.parse::<i64>().ok().map(|seconds| now + seconds).or_else(|| jiff::fmt::rfc2822::parse(value).ok().map(|at| at.timestamp().as_second()))
    });
    said.unwrap_or(now + WAIT_UNSAID).clamp(now + 1, now + WAIT_LONGEST)
}

impl Session<'_> {
    /// One request, counted against the call's: past [`MOST_ASKS`], none.
    fn ask(&mut self, request: &Request) -> Result<Answer, Fault> {
        if self.asked >= MOST_ASKS {
            self.spent = true;
            return Err(Fault::Spent);
        }
        self.asked += 1;
        Ok(self.host.web(request)?)
    }

    /// The access token, renewed when it is missing or ends within a minute.
    fn access(&mut self) -> Result<String, Fault> {
        let now = self.host.now();
        match &self.kept.access {
            Some(access) if self.kept.expires - 60 > now => {
                let access = access.clone();
                self.host.hide(&[&access, &self.kept.refresh]);
                Ok(access)
            }
            _ => {
                self.renew()?;
                self.kept.access.clone().ok_or_else(|| Fault::SignIn("no access token".into()))
            }
        }
    }

    /// A new access token from the refresh token (HA `api.py:1031-1057`): a
    /// refusal is the end of the sign-in; a new refresh token is kept.
    fn renew(&mut self) -> Result<(), Fault> {
        self.renewed = true;
        self.host.hide(&[&self.kept.refresh]);
        let form = [("grant_type", "refresh_token"), ("refresh_token", self.kept.refresh.as_str()), ("client_id", CLIENT_ID), ("client_secret", CLIENT_SECRET)];
        let answer = self.ask(&Request::post_form(&self.kept.token_endpoint, &form).header("Accept", "application/json").header("User-Agent", AGENT))?;
        match answer.status {
            200 => {}
            400 | 401 => return Err(Fault::SignIn(format!("the renewal was refused: {}", answer.status))),
            status => return Err(Fault::Status(status, "the renewal".into())),
        }
        let body = answer.json().ok_or_else(|| Fault::Changed("the renewed tokens do not read".into()))?;
        let (access, refresh, _, lasts) = tokens(self.host, &body)?;
        self.kept.access = Some(access);
        self.kept.expires = self.host.now() + lasts;
        if let Some(refresh) = refresh {
            self.kept.refresh = refresh;
        }
        keep(self.host, &self.kept)?;
        self.host.log("the sign-in renewed");
        Ok(())
    }

    /// A signed request to the gateway (`path` and its query), with the
    /// platform's headers (TS `index.ts:1094-1098`; HA `api.py:1071-1080`);
    /// on a 401 the token renewed once and the request asked again. Its JSON
    /// when it answers 200; its status otherwise. Once the gateway asked to
    /// wait (429, 503), nothing more is asked of it.
    fn get(&mut self, path: &str, school: Option<&str>) -> Result<Value, Fault> {
        let mut renewed_here = false;
        loop {
            if self.waited.is_some() {
                return Err(Fault::Wait(short(path).to_string()));
            }
            let access = self.access()?;
            let mut request = Request::get(format!("{API}{path}"))
                .header("Authorization", &format!("Bearer {access}"))
                .header("X-Skolengo-Date-Format", "utc")
                .header("X-Skolengo-Ems-Code", &self.kept.platform)
                .header("Accept", "application/json")
                .header("User-Agent", AGENT);
            if let Some(school) = school {
                request = request.header("X-Skolengo-School-Id", school);
            }
            let answer = self.ask(&request)?;
            match answer.status {
                200 => return answer.json().ok_or_else(|| Fault::Changed(format!("{} does not read", short(path)))),
                401 if !renewed_here && !self.renewed => {
                    renewed_here = true;
                    self.kept.access = None;
                }
                401 => return Err(Fault::SignIn(format!("{} refused the renewed sign-in", short(path)))),
                403 if refusal_in(&answer.body).is_some() => return Err(Fault::Refused(format!("{}: {}", short(path), refusal_in(&answer.body).unwrap_or("")))),
                429 | 503 => {
                    let until = wait_until(&answer, self.now);
                    self.waited = Some(until);
                    self.host.log(&format!("{} answered {}: nothing more asked of the gateway for {} s", short(path), answer.status, until - self.now));
                    return Err(Fault::Wait(format!("{}: {}", short(path), answer.status)));
                }
                status => return Err(Fault::Status(status, short(path).to_string())),
            }
        }
    }

    /// The pupils' agendas and their schools' holidays; the whole year only
    /// when Sioul keeps a memo (`keeps_memo`), which spaces it out to once a day.
    fn refresh(&mut self, french: bool, keeps_memo: bool) -> Result<RefreshReply, Fault> {
        let pupils = self.pupils()?;
        let now = Timestamp::from_second(self.now).map_err(|_| Fault::Changed("the time does not read".into()))?;
        // A new read of the far weeks begins once a day, when the last one is done.
        let due = self.memo.far.is_empty() && (self.memo.whole == 0 || self.now - self.memo.whole >= WHOLE_EVERY || self.memo.whole > self.now);
        let whole = due && keeps_memo;
        // Each académie's holidays for its pupils' school year, read first: they bound the year.
        let mut by_academy: BTreeMap<&'static str, Vec<holidays::Holiday>> = BTreeMap::new();
        for pupil in &pupils {
            if let Some(academy) = pupil.academy {
                if !by_academy.contains_key(academy) {
                    let year = holidays::school_year(now.to_zoned(pupil.zone.clone()).date());
                    let found = self.holidays(academy, year);
                    by_academy.insert(academy, found);
                }
            }
        }
        // A school outside France, without a postcode, or one the table does not know: said, never guessed.
        let unknown = pupils.iter().filter(|p| p.academy.is_none()).count();
        if unknown > 0 {
            self.host.log(&format!("{unknown} pupil(s) at a school without a French académie found from its postcode: no holidays for them"));
        }
        self.memo.holidays.retain(|kept| by_academy.contains_key(kept.academy.as_str()));
        let mut near_plans: Vec<Vec<(Date, Date)>> = Vec::new();
        let mut far_list: Vec<(String, String, String)> = Vec::new();
        let mut readings: Vec<Reading> = pupils.iter().map(|_| Reading::new()).collect();
        let hashes: Vec<String> = pupils.iter().map(|p| account_hash(&p.id)).collect();
        for (i, pupil) in pupils.iter().enumerate() {
            let today = now.to_zoned(pupil.zone.clone()).date();
            let near = (add_days(today, -BEFORE)?, add_days(today, AHEAD)?);
            // Between two whole reads, the days that answered 500 at the last are not asked again.
            let known: Vec<(Date, Date)> = if whole { Vec::new() } else { self.failing_of(&hashes[i]) };
            let (to_ask, left) = split_known(near, &known)?;
            for &(a, b) in &left {
                readings[i].planned.push((a, b));
                readings[i].unread.push((a, b));
                readings[i].skipped += days_between(a, b);
            }
            let far: Vec<(Date, Date)> = if whole {
                let year = holidays::school_year(today);
                let first = Date::new(year, 9, 1).map_err(|_| Fault::Changed("a date out of range".into()))?;
                let unsaid = Date::new(year + 1, LAST_DAY_UNSAID.0, LAST_DAY_UNSAID.1).map_err(|_| Fault::Changed("a date out of range".into()))?;
                let last = pupil.academy.and_then(|a| by_academy.get(a)).and_then(|h| holidays::last_class_day(h)).filter(|day| *day > first).unwrap_or(unsaid);
                far_ranges((first, last), near)?.into_iter().map(|(a, b)| chunks(a, b)).collect::<Result<Vec<_>, _>>()?.concat()
            } else {
                Vec::new()
            };
            if whole {
                far_list.extend(far.into_iter().map(|(a, b)| (hashes[i].clone(), a.to_string(), b.to_string())));
            }
            near_plans.push(to_ask.into_iter().map(|(a, b)| chunks(a, b)).collect::<Result<Vec<_>, _>>()?.concat());
        }
        if whole {
            self.memo.whole = self.now;
            self.memo.far = far_list;
        }
        // The far weeks still to read, of pupils still there, a piece at a time (none for a Sioul that keeps no memo).
        self.memo.far.retain(|(hash, _, _)| hashes.contains(hash));
        let piece: Vec<(usize, Date, Date)> = if keeps_memo {
            self.memo.far.iter().take(FAR_PER_CALL).filter_map(|(hash, a, b)| Some((hashes.iter().position(|h| h == hash)?, a.parse().ok()?, b.parse().ok()?))).collect()
        } else {
            Vec::new()
        };
        let left = self.memo.far.len().saturating_sub(piece.len());
        let said = if !keeps_memo {
            "the near weeks (this Sioul keeps no memo: the whole year needs a Sioul of 3 December 2026 or later)".to_string()
        } else if piece.is_empty() {
            "the near weeks".to_string()
        } else {
            format!("the near weeks and {} range(s) of the year{}, {left} left", piece.len(), if whole { " (its read begins)" } else { "" })
        };
        self.host.log(&format!("refresh: {} pupil(s), {said}", pupils.len()));
        // The near weeks of every pupil first, then the piece of far weeks: a call's requests spent leave its days unread.
        for (i, pupil) in pupils.iter().enumerate() {
            for &(start, end) in &near_plans[i] {
                self.plan_range(pupil, start, end, &mut readings[i])?;
            }
        }
        // A range of the piece is done once asked (read, or its failing days found); one not asked
        // (the gateway asked to wait, the call's requests spent) waits for the next refresh.
        let mut done = 0usize;
        for &(i, start, end) in &piece {
            let before = (self.waited.is_some(), self.spent);
            self.plan_range(&pupils[i], start, end, &mut readings[i])?;
            if before != (false, false) || self.waited.is_some() || self.spent {
                break;
            }
            done += 1;
        }
        self.memo.far.drain(..done);
        let spent = self.spent;
        // The days found answering 500: a whole read replaces what was known, a near one adds to it.
        let mut failing: Vec<(String, String, String)> = Vec::new();
        for (hash, reading) in hashes.iter().zip(&readings) {
            let mut days = if whole { Vec::new() } else { self.failing_of(hash) };
            days.extend(reading.failing.iter().copied());
            let all = days.iter().map(|d| d.0).min().zip(days.iter().map(|d| d.1).max());
            if let Some(all) = all {
                failing.extend(split_known(all, &days)?.1.into_iter().map(|(a, b)| (hash.clone(), a.to_string(), b.to_string())));
            }
        }
        self.memo.failing = failing;
        let mut reply = RefreshReply::default();
        for (pupil, reading) in pupils.iter().zip(readings) {
            match self.agenda(pupil, reading, french) {
                // Two pupils whose ids differ by case or punctuation alone (E4): the second's agenda takes a hash of its own.
                Ok(mut agenda) => {
                    if reply.agendas.iter().any(|a| a.id == agenda.id) {
                        agenda.id = hashed_id(&agenda.id, &pupil.id);
                    }
                    reply.agendas.push(agenda);
                }
                Err(fault) => {
                    self.host.log(&format!("a pupil's agenda: {}", fault.detail()));
                    reply.problem.get_or_insert(fault.problem());
                }
            }
        }
        if spent {
            self.host.log(&format!("the {MOST_ASKS} requests of a call are spent: the days not asked keep what they had, the year's go on at the next refresh"));
        }
        if self.waited.is_some() {
            reply.problem.get_or_insert(Problem::new(ProblemKind::Unreachable, "the gateway asked to wait: the days not asked keep what they had"));
        }
        for (academy, found) in &by_academy {
            if let Some(agenda) = holiday_agenda(academy, found, french) {
                reply.agendas.push(agenda);
            }
        }
        Ok(reply)
    }

    /// One range of a pupil's plan: asked unless the pupil's reading stopped
    /// (then said unread); the end of the sign-in ends the refresh, another
    /// fault stops that pupil's reading alone.
    fn plan_range(&mut self, pupil: &Pupil, start: Date, end: Date, reading: &mut Reading) -> Result<(), Fault> {
        reading.planned.push((start, end));
        if reading.failed.is_some() {
            reading.unread.push((start, end));
            return Ok(());
        }
        if let Err(fault) = self.range(pupil, start, end, reading) {
            if matches!(fault.problem().kind, ProblemKind::SignIn) {
                return Err(fault);
            }
            reading.failed = Some(fault);
        }
        Ok(())
    }

    /// The days known to answer 500 for the pupil whose id hashes to `hash`.
    fn failing_of(&self, hash: &str) -> Vec<(Date, Date)> {
        self.memo.failing.iter().filter(|(h, _, _)| h == hash).filter_map(|(_, a, b)| Some((a.parse().ok()?, b.parse().ok()?))).collect()
    }

    /// An académie's holidays for the school year beginning in `year`: kept
    /// in the memo for [`HOLIDAYS_EVERY`], else asked of the Ministry's open
    /// data; when it does not answer, the last read, else none.
    fn holidays(&mut self, academy: &'static str, year: i16) -> Vec<holidays::Holiday> {
        let kept = self.memo.holidays.iter().position(|k| k.academy == academy && k.year == year);
        if let Some(at) = kept {
            let kept = &self.memo.holidays[at];
            if self.now - kept.read < HOLIDAYS_EVERY && kept.read <= self.now {
                return kept.holidays();
            }
        }
        let asked = self.ask(&holidays::request(academy, year, AGENT));
        let read = match asked {
            Ok(answer) if answer.status == 200 => holidays::read(&answer.body),
            Ok(answer) => Err(format!("answered {}", answer.status)),
            Err(fault) => Err(fault.detail()),
        };
        match read {
            Ok(found) => {
                self.host.log(&format!("holidays of {academy}, {}: {} read", holidays::year_label(year), found.len()));
                let days = found.iter().map(|h| (h.first.to_string(), h.resume.to_string(), h.name.clone())).collect();
                let fresh = KeptHolidays { academy: academy.to_string(), year, read: self.now, days };
                match kept {
                    Some(at) => self.memo.holidays[at] = fresh,
                    None => self.memo.holidays.push(fresh),
                }
                found
            }
            Err(why) => {
                self.host.log(&format!("holidays of {academy}, {}: {why}; the last read kept", holidays::year_label(year)));
                kept.map(|at| self.memo.holidays[at].holidays()).unwrap_or_default()
            }
        }
    }

    /// The account's pupils: a parent's children, else the account's own pupil.
    fn pupils(&mut self) -> Result<Vec<Pupil>, Fault> {
        // Only the fields the agenda needs are asked of each pupil (HA `api.py:1119-1132` asks more).
        let path = format!(
            "/users-info/{}?{}",
            url::encode(&self.kept.sub),
            url::form(&[("include", "school,students,students.school,schools,prioritySchool"), ("fields[student]", "firstName,lastName,school")])
        );
        let user = jsonapi::flatten(&self.get(&path, None)?);
        if !user.is_object() {
            return Err(Fault::Changed("users-info names nobody".into()));
        }
        let students: Vec<&Value> = user["students"].as_array().map(|s| s.iter().collect()).unwrap_or_default();
        let pupils: Vec<&Value> = if students.is_empty() { vec![&user] } else { students };
        Ok(pupils
            .into_iter()
            .filter_map(|p| {
                let id = p["id"].as_str().filter(|i| !i.is_empty())?.to_string();
                let school = if p["school"].is_object() { &p["school"] } else { &user["school"] };
                let zone = school["timeZone"].as_str().and_then(|z| jiff::tz::db().get(z).ok()).or_else(|| jiff::tz::db().get(ZONE).ok()).unwrap_or(TimeZone::UTC);
                let first_name = p["firstName"].as_str().or_else(|| p["lastName"].as_str()).unwrap_or("").trim().to_string();
                let academy = school["zipCode"].as_str().and_then(|zip| holidays::academy(zip, school["country"].as_str()));
                Some(Pupil { id, first_name, school: school["id"].as_str().map(str::to_string), zone, academy })
            })
            .collect())
    }

    /// A pupil's agenda from what was read: the days asked, first to last,
    /// the days not read said unread. None read at all: a fault.
    fn agenda(&mut self, pupil: &Pupil, reading: Reading, french: bool) -> Result<Agenda, Fault> {
        let (Some(first), Some(last)) = (reading.planned.iter().map(|r| r.0).min(), reading.planned.iter().map(|r| r.1).max()) else {
            return Err(Fault::Changed("no day asked".into()));
        };
        // Nothing read: a fault, unless every day was one known to answer 500 (the summer), left unread.
        if reading.read == 0 && (reading.skipped == 0 || reading.failed.is_some()) {
            return Err(reading.failed.unwrap_or_else(|| Fault::Unreachable(format!("no day from {first} to {last} could be read"))));
        }
        if let Some(fault) = &reading.failed {
            self.host.log(&format!("a pupil's agenda stopped: {}; the days not asked keep what they had", fault.detail()));
        }
        let mut events: Vec<Event> = reading.lessons.values().filter_map(event).collect();
        events.sort_by(|a, b| (a.start, &a.uid).cmp(&(b.start, &b.uid)));
        let name = match (french, pupil.first_name.is_empty()) {
            (true, false) => format!("Emploi du temps\u{202f}: {}", pupil.first_name),
            (true, true) => "Emploi du temps".to_string(),
            (false, false) => format!("Timetable: {}", pupil.first_name),
            (false, true) => "Timetable".to_string(),
        };
        let calendar = Calendar { product: PRODUCT.into(), name: name.clone(), events }.text();
        // Unread: the days the server failed on, those not asked (a fault, the call's requests
        // spent, a wait), and any day between the near weeks and the year that was not planned.
        let mut unread = reading.unread;
        unread.extend(gaps(first, last, &reading.planned)?);
        let unread = unread_periods(unread, &pupil.zone)?;
        // The days asked, first to last, in the pupil's school's zone: Sioul removes an event of
        // them it no longer finds, the unread days aside.
        let period = day_period(first, &pupil.zone).zip(day_period(last, &pupil.zone)).map(|(first, last)| Period { from: first.from, until: last.until });
        // A pupil's lessons are the child's own time, not the reader's: not busy by default.
        Ok(Agenda { id: agenda_id(&pupil.id), name, calendar, period, unread, busy: false })
    }

    /// One request of `/agendas` from `start` to `end` (TS `index.ts:557-587`;
    /// HA `api.py:1134-1142`); a range answering 500 halved until the bad
    /// day is alone, then that day said unread (HA `api.py:1176-1207`). A
    /// range not asked (the gateway asked to wait, the call's requests spent)
    /// is said unread.
    fn range(&mut self, pupil: &Pupil, start: Date, end: Date, reading: &mut Reading) -> Result<(), Fault> {
        let query = url::form(&[
            ("filter[student.id]", pupil.id.as_str()),
            ("filter[date][GE]", &start.to_string()),
            ("filter[date][LE]", &end.to_string()),
            ("include", "lessons,lessons.subject,lessons.teachers,homeworkAssignments,homeworkAssignments.subject"),
        ]);
        match self.get(&format!("/agendas?{query}"), pupil.school.as_deref()) {
            Ok(document) => {
                for day in jsonapi::flatten(&document).as_array().into_iter().flatten() {
                    for lesson in day["lessons"].as_array().into_iter().flatten() {
                        if let Some(id) = lesson["id"].as_str() {
                            reading.lessons.insert(id.to_string(), lesson.clone());
                        }
                    }
                }
                reading.read += days_between(start, end);
                Ok(())
            }
            Err(Fault::Wait(_) | Fault::Spent) => {
                reading.unread.push((start, end));
                Ok(())
            }
            Err(Fault::Status(500, _)) if start == end => {
                self.host.log(&format!("agendas: 500 for {start} alone; that day keeps what it had"));
                reading.unread.push((start, start));
                reading.failing.push((start, start));
                Ok(())
            }
            Err(Fault::Status(500, _)) if reading.halvings == 0 => {
                self.host.log(&format!("agendas: 500 for {start}..{end}, no halving left; those days keep what they had"));
                reading.unread.push((start, end));
                reading.failing.push((start, end));
                Ok(())
            }
            Err(Fault::Status(500, _)) => {
                reading.halvings -= 1;
                let middle = add_days(start, (end - start).get_days() as i64 / 2)?;
                self.host.log(&format!("agendas: 500 for {start}..{end}; halved"));
                self.range(pupil, start, middle, reading)?;
                self.range(pupil, add_days(middle, 1)?, end, reading)
            }
            Err(fault) => {
                reading.unread.push((start, end));
                Err(fault)
            }
        }
    }
}

/// The days from `first` to `last` that no range of `asked` covers.
fn gaps(first: Date, last: Date, asked: &[(Date, Date)]) -> Result<Vec<(Date, Date)>, Fault> {
    let mut sorted = asked.to_vec();
    sorted.sort();
    let mut out = Vec::new();
    let mut next = first;
    for (start, end) in sorted {
        if start > next {
            out.push((next, add_days(start, -1)?));
        }
        if end >= next {
            next = add_days(end, 1)?;
        }
    }
    if next <= last {
        out.push((next, last));
    }
    Ok(out)
}

/// Unread ranges of days as periods of the school's zone, 31 days each at
/// most (Sioul's bound), in order, each day once.
fn unread_periods(mut ranges: Vec<(Date, Date)>, zone: &TimeZone) -> Result<Vec<Period>, Fault> {
    ranges.sort();
    let mut merged: Vec<(Date, Date)> = Vec::new();
    for (start, end) in ranges {
        match merged.last_mut() {
            Some(last) if start <= add_days(last.1, 1)? => last.1 = std::cmp::max(last.1, end),
            _ => merged.push((start, end)),
        }
    }
    let mut out = Vec::new();
    for (start, end) in merged {
        let mut from = start;
        while from <= end {
            let until = std::cmp::min(add_days(from, 30)?, end);
            if let Some(period) = day_period(from, zone).zip(day_period(until, zone)).map(|(a, b)| Period { from: a.from, until: b.until }) {
                out.push(period);
            }
            from = add_days(until, 1)?;
        }
    }
    Ok(out)
}

/// An académie's holidays as an agenda of their own: whole days, free time,
/// each with the category of school holidays; none when there are none (an
/// empty answer never empties what Sioul holds).
fn holiday_agenda(academy: &str, found: &[holidays::Holiday], french: bool) -> Option<Agenda> {
    let first = found.iter().map(|h| h.first).min()?;
    let last = found.iter().map(|h| h.resume).max()?.yesterday().ok()?;
    let paris = jiff::tz::db().get(ZONE).unwrap_or(TimeZone::UTC);
    let category = if french { "Vacances scolaires" } else { "School holidays" };
    let description = if french { format!("Calendrier scolaire du ministère de l'Éducation nationale\u{a0}: {academy}") } else { format!("The French Ministry of Education's school calendar: {academy}") };
    let midnight = |day: Date| day.to_zoned(TimeZone::UTC).ok().map(|at| at.timestamp().as_second());
    let events: Vec<Event> = found
        .iter()
        .filter_map(|h| {
            let hash = h.name.bytes().fold(0x811c_9dc5u32, |acc, b| (acc ^ u32::from(b)).wrapping_mul(0x0100_0193));
            Some(Event {
                uid: format!("holiday-{}-{hash:08x}@skolengo", h.first),
                start: midnight(h.first)?,
                end: midnight(h.resume)?,
                summary: if french { h.name.clone() } else { holidays::english(&h.name).to_string() },
                location: None,
                description: Some(description.clone()),
                cancelled: false,
                transparent: true,
                all_day: true,
                categories: vec![category.to_string()],
                person: None,
            })
        })
        .collect();
    let name = if french { format!("Vacances scolaires\u{202f}: {academy}") } else { format!("School holidays: {academy}") };
    let calendar = Calendar { product: PRODUCT.into(), name: name.clone(), events }.text();
    let period = day_period(first, &paris).zip(day_period(last, &paris)).map(|(a, b)| Period { from: a.from, until: b.until });
    Some(Agenda { id: holiday_agenda_id(academy), name, calendar, period, unread: Vec::new(), busy: false })
}

/// The id of an académie's holidays: `holidays-` and its name in plain lower-case letters.
fn holiday_agenda_id(academy: &str) -> String {
    let plain: String = academy
        .to_lowercase()
        .chars()
        .map(|c| match c {
            'à' | 'â' | 'ä' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'î' | 'ï' => 'i',
            'ô' | 'ö' => 'o',
            'ù' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            c if c.is_ascii_alphanumeric() => c,
            _ => '-',
        })
        .collect();
    format!("holidays-{}", agenda_id(&plain))
}

/// A short name of a path for the log: no query, no identifier.
fn short(path: &str) -> &str {
    let path = path.split('?').next().unwrap_or(path);
    let first = path.trim_start_matches('/').split('/').next().unwrap_or("");
    match first {
        "users-info" => "users-info",
        "agendas" => "agendas",
        _ => "a request",
    }
}

fn add_days(day: Date, n: i64) -> Result<Date, Fault> {
    day.checked_add(jiff::Span::new().days(n)).map_err(|_| Fault::Changed("a date out of range".into()))
}

fn days_between(start: Date, end: Date) -> usize {
    usize::try_from((end - start).get_days()).unwrap_or(0) + 1
}

/// A day of the school's zone as a period in UTC, from its start to the next day's.
fn day_period(day: Date, zone: &TimeZone) -> Option<Period> {
    let from = day.to_zoned(zone.clone()).ok()?.start_of_day().ok()?.timestamp().as_second();
    let until = day.tomorrow().ok()?.to_zoned(zone.clone()).ok()?.start_of_day().ok()?.timestamp().as_second();
    Some(Period::between(from, until))
}

/// An agenda's id from a pupil's: lower case, `-` for anything else, 48 at
/// most; a hash ends a longer one, and makes one of a pupil's id without a
/// letter or a digit (never an id beginning with `-`, which Sioul refuses: E4).
fn agenda_id(pupil: &str) -> String {
    let mut id: String = pupil.to_ascii_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    while id.contains("--") {
        id = id.replace("--", "-");
    }
    let id = id.trim_matches('-').to_string();
    if !id.is_empty() && id.len() <= 48 {
        return id;
    }
    hashed_id(&id, pupil)
}

/// `id` cut to 39 characters, then a hash of the pupil's own id: `pupil-<hash>` when nothing is left.
fn hashed_id(id: &str, pupil: &str) -> String {
    let hash = pupil.bytes().fold(0x811c_9dc5u32, |h, b| (h ^ u32::from(b)).wrapping_mul(0x0100_0193));
    let head = id[..id.len().min(39)].trim_matches('-');
    format!("{}-{hash:08x}", if head.is_empty() { "pupil" } else { head })
}

/// A time of the gateway: RFC 3339, or a civil time without zone, read as UTC (HA `timetable.py:21-28`).
fn instant(text: &str) -> Option<i64> {
    if let Ok(at) = text.parse::<Timestamp>() {
        return Some(at.as_second());
    }
    let civil: jiff::civil::DateTime = text.parse().ok()?;
    Some(civil.to_zoned(TimeZone::UTC).ok()?.timestamp().as_second())
}

/// A lesson as an event: its subject, its teachers, its room; cancelled when it says so.
fn event(lesson: &Value) -> Option<Event> {
    let id = lesson["id"].as_str()?;
    let start = instant(lesson["startDateTime"].as_str()?)?;
    let end = lesson["endDateTime"].as_str().and_then(instant).unwrap_or(start);
    let text = |v: &Value| v.as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
    let summary = text(&lesson["subject"]["label"]).or_else(|| text(&lesson["title"])).unwrap_or_else(|| "?".to_string());
    let location = match (text(&lesson["location"]), text(&lesson["locationComplement"])) {
        (Some(room), Some(more)) => Some(format!("{room} {more}")),
        (room, more) => room.or(more),
    };
    let teachers: Vec<String> = lesson["teachers"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|t| [text(&t["title"]), text(&t["firstName"]), text(&t["lastName"])].into_iter().flatten().collect::<Vec<_>>().join(" "))
        .filter(|t| !t.is_empty())
        .collect();
    Some(Event {
        uid: format!("{id}@skolengo"),
        start,
        end,
        summary,
        location,
        description: (!teachers.is_empty()).then(|| teachers.join(", ")),
        cancelled: lesson["canceled"] == true,
        // A pupil's lesson is not the time of the person who reads it (a parent).
        transparent: true,
        all_day: false,
        categories: Vec::new(),
        person: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_names_and_times_read() {
        assert_eq!(agenda_id("ESKO-P-0a1b2c3d-0000-4000-8000-000000000001"), "esko-p-0a1b2c3d-0000-4000-8000-000000000001");
        let long = agenda_id(&"X".repeat(80));
        assert!(long.len() <= 48 && long.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'), "{long}");
        assert_ne!(agenda_id(&format!("{}A", "X".repeat(80))), long);
        // E4: no letter, no digit; two ids alike but for case or punctuation.
        let bare = agenda_id("--__--");
        assert!(bare.starts_with("pupil-") && !bare.ends_with('-'), "{bare}");
        assert_eq!(agenda_id("P-1"), agenda_id("p_1"));
        assert_ne!(hashed_id(&agenda_id("p_1"), "p_1"), agenda_id("P-1"));
        assert_eq!(instant("2026-11-19T08:00:00Z"), Some(1_795_075_200));
        assert_eq!(instant("2026-11-19T09:00:00+01:00"), Some(1_795_075_200));
        assert_eq!(instant("2026-11-19T08:00:00"), Some(1_795_075_200), "no zone: UTC");
        assert_eq!(subject("e30.eyJzdWIiOiJVU0VSLTEifQ.c2ln").as_deref(), Some("USER-1"));
        assert_eq!(subject("not a token"), None);
        let paris = jiff::tz::db().get("Europe/Paris").unwrap();
        let period = day_period(Date::new(2026, 11, 20).unwrap(), &paris).unwrap();
        assert_eq!((period.from.as_str(), period.until.as_str()), ("2026-11-19T23:00:00Z", "2026-11-20T23:00:00Z"));
        assert_eq!(short("/users-info/ESKO-U-1?include=x"), "users-info");
    }
}
