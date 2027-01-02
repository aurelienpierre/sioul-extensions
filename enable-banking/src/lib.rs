// SPDX-License-Identifier: GPL-3.0-or-later

//! A person's own bank accounts, read only, for Sioul, through Enable
//! Banking: a licensed provider of account information (Finland), whose
//! restricted mode is open to individuals for their own accounts. Sioul ships
//! no key: each person registers an application of their own there, links
//! their accounts to it, and gives Sioul its id and its private key.
//!
//! **Signing in**:
//!
//! 1. Sioul's form gives the application's id and its key. The key goes to
//!    Sioul's keyring at once ([`Host::keep_key`]), which signs for the
//!    extension and never hands it back.
//! 2. The person chooses their bank, among those of France.
//! 3. The bank's own page opens: they sign in there and allow the reading,
//!    for as long as the bank allows, 180 days at most. The address it
//!    returns to ([`RETURN`]) is never loaded: Sioul's page stops at it.
//! 4. The code it carries is exchanged for a session, kept in the secret with
//!    the accounts it may read.
//!
//! To renew, both fields stay empty: the application, its key and the bank
//! are those kept.
//!
//! **Each refresh**, every six hours at most unless the person asks (many
//! banks allow four reads a day without them):
//!
//! 1. Each account's balance, then its transactions: **all the bank has**
//!    within the first hour after the person's yes, the only time many banks
//!    give more than 90 days; then always the last 89 days, whole, so that
//!    an account whose card was chosen late, or a computer long off, misses
//!    nothing of them. Sioul leaves out what it knows ([`lines`]).
//! 2. A read cut short hands nothing: a day read in part would give its lines
//!    the ids of others.
//! 3. The renewal, one task due a week before the permission ends, each
//!    device's own: another device's permission ends another day.
//!
//! What a memo keeps, on this device: when the bank was last asked, what went
//! wrong then (said again until the next read), and the lines seen ([`lines::Seen`]).
//!
//! Nothing here can move money: the only permission asked is to read
//! balances and transactions.

mod api;
mod lines;

use api::{Api, Stop};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sioul_extension::{Area, Call, Choice, Days, Extension, Host, MOST_MONEY_SETS, MoneySet, Problem, ProblemKind, Refreshed, SignIn, SignInReply, Task, TaskSet, TaskState, Why, ical, url};
use std::collections::BTreeMap;

/// The extension.
pub struct EnableBanking;

sioul_extension::export!(EnableBanking);

/// Where the bank's page returns: an address of Sioul's own site, the one the
/// person registers in their application and the manifest's `sign_in`.
pub const RETURN: &str = "https://sioul.aurelienpierre.com/bank-return";
/// The banks offered: France's.
const COUNTRY: &str = "FR";

const DAY: i64 = 86_400;
/// The longest permission asked, when the bank allows it.
const LONGEST_CONSENT: i64 = 180 * DAY;
/// Its own rhythm: one read in six hours (Sioul calls every three, a little early or late).
const RHYTHM: i64 = 6 * 3600 - 900;
/// After the bank said its reads are spent, its own rhythm waits this long.
const WAIT: i64 = 6 * 3600;
/// How long after the yes everything is asked (banks give "around one hour").
const WHOLE_FOR: i64 = 55 * 60;
/// The days read otherwise: within the 90 every bank gives.
const BACK_DAYS: i64 = 89;
/// The renewal's task is due this long before the permission ends.
const RENEW_BEFORE: i64 = 7 * DAY;
/// The most the keyring keeps for an extension (docs/extensions.md).
const KEPT_BYTES: usize = 2400;
/// The most the lines seen weigh in the memo, whose bound is 65,536 bytes.
const SEEN_BYTES: usize = 56_000;
/// The longest an account's name is kept.
const NAME: usize = 40;

/// What the keyring holds: the application, the bank, its session, when it
/// began and ends, and the accounts it reads. Never the key.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Kept {
    /// The application's id.
    a: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    bank: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    s: String,
    /// When the person said yes, and when that ends.
    #[serde(default)]
    from: i64,
    #[serde(default)]
    until: i64,
    #[serde(default)]
    accounts: Vec<Account>,
    /// The renewal's task of the permission before this one, now done.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    done: String,
}

/// An account the session reads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Account {
    /// Enable Banking's id of it in this session.
    u: String,
    /// Sioul's id of it, the same in every session ([`account_id`]).
    i: String,
    n: String,
    /// Its currency; empty when the bank gives none.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    c: String,
}

/// What the extension keeps between its runs on one device: when the bank was
/// last asked, until when its own rhythm asks nothing, what went wrong then,
/// and the lines seen of each account.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Memo {
    #[serde(default)]
    l: i64,
    #[serde(default)]
    w: i64,
    /// A word and a detail ([`Memo::problem`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    p: Option<(String, String)>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    seen: BTreeMap<String, lines::Seen>,
}

impl Memo {
    fn problem(&self) -> Option<Problem> {
        let (word, detail) = self.p.as_ref()?;
        let kind = match word.as_str() {
            "refused" => ProblemKind::Refused,
            "changed" => ProblemKind::Changed,
            _ => ProblemKind::Unreachable,
        };
        Some(Problem::new(kind, detail.clone()))
    }

    fn says(&mut self, problem: Option<&Problem>) {
        self.p = problem.map(|p| {
            let word = match p.kind {
                ProblemKind::Refused => "refused",
                ProblemKind::Changed => "changed",
                _ => "unreachable",
            };
            (word.to_string(), p.detail.clone())
        });
    }
}

impl Extension for EnableBanking {
    fn sign_in(host: &mut dyn Host, call: &Call) -> SignInReply {
        signed_in(host, call).unwrap_or_else(SignInReply::Problem)
    }

    fn refreshed(host: &mut dyn Host, call: &Call) -> Refreshed {
        let kept = match kept(host) {
            Ok(Some(kept)) if !kept.s.is_empty() => kept,
            Ok(_) => return Refreshed::problem(ProblemKind::SignIn, "no permission of a bank is kept on this device"),
            Err(problem) => return Refreshed { reply: sioul_extension::RefreshReply { problem: Some(problem), ..Default::default() }, ..Refreshed::default() },
        };
        let now = host.now();
        if now >= kept.until {
            return Refreshed::problem(ProblemKind::SignIn, format!("the bank's permission ended on {}", day_text(kept.until)));
        }
        let mut memo: Memo = call.memo.as_deref().and_then(|m| serde_json::from_str(m).ok()).unwrap_or_default();
        let mut out = Refreshed { tasks: vec![renewals(&kept, call.french())], ..Refreshed::default() };
        // A clock set back never stops the reads for good.
        let due = !(now - RHYTHM..=now).contains(&memo.l) && !(now..=now + WAIT).contains(&memo.w);
        if !due && !call.by_person() {
            // Nothing asked, nothing solved: what went wrong is said again.
            out.reply.problem = memo.problem();
            return out;
        }
        let mut api = match Api::new(host, &kept.a, call.by_person()) {
            Ok(Some(api)) => api,
            Ok(None) => return Refreshed::problem(ProblemKind::SignIn, "the application's key is not kept on this device"),
            Err(why) => return Refreshed::problem(ProblemKind::Refused, format!("Sioul could not sign with the application's key ({why})")),
        };
        memo.seen.retain(|id, _| kept.accounts.iter().any(|a| a.i == *id));
        let (sets, stop) = read(&mut api, &kept, now, &mut memo.seen);
        let heard = api.heard;
        out.money = sets;
        let mut ended = false;
        if let Some((which, stop)) = &stop {
            let kind = match stop {
                Stop::Ended(_) => ProblemKind::SignIn,
                // The application stands when another account was read: this one alone is refused.
                Stop::Application(_) if out.money.is_empty() => ProblemKind::SignIn,
                Stop::Application(_) => ProblemKind::Refused,
                Stop::Busy | Stop::Days | Stop::Down(_) => ProblemKind::Unreachable,
                Stop::Changed(_) => ProblemKind::Changed,
            };
            if kind == ProblemKind::SignIn && out.money.is_empty() {
                // Nothing beside it: Sioul then stops calling until the person signs in again.
                return Refreshed::problem(kind, stop.words());
            }
            ended = kind == ProblemKind::SignIn;
            out.reply.problem = Some(Problem::new(kind, format!("account {which} of {}: {}", kept.accounts.len(), stop.words())));
        }
        // A bank that answered was asked, whatever it said; offline, the next call asks again. A
        // permission that ended between two accounts is asked again at once, to be said alone.
        if heard {
            memo.l = if ended { 0 } else { now };
            memo.w = if matches!(stop, Some((_, Stop::Busy))) { now + WAIT } else { 0 };
            memo.says(out.reply.problem.as_ref().filter(|_| !ended));
            lines::within(&mut memo.seen, SEEN_BYTES);
            out.memo = serde_json::to_string(&memo).ok();
            // The renewal is handed by the call that follows in a minute, which asks the bank
            // nothing: a list of tasks that is gone makes Sioul keep no memo of a reply that has
            // tasks, and the rhythm and the lines seen would go with it.
            out.tasks.clear();
            out.reply.more = true;
        }
        out
    }
}

/// The secret kept, its session hidden from the log.
fn kept(host: &mut dyn Host) -> Result<Option<Kept>, Problem> {
    let text = host.secret().map_err(|why| Problem::new(ProblemKind::Refused, format!("the keyring refused ({})", why.0)))?;
    let Some(text) = text else { return Ok(None) };
    let kept: Kept = serde_json::from_str(&text).map_err(|_| Problem::new(ProblemKind::SignIn, "what this device keeps does not read: sign in again"))?;
    let mut hidden = vec![kept.a.as_str(), kept.s.as_str()];
    hidden.extend(kept.accounts.iter().map(|a| a.u.as_str()));
    host.hide(&hidden);
    Ok(Some(kept))
}

fn keep(host: &mut dyn Host, kept: &Kept) -> Result<(), Problem> {
    let mut kept = kept.clone();
    let mut text = serde_json::to_string(&kept).unwrap_or_default();
    if text.len() > KEPT_BYTES {
        // Many accounts: their names cut short before any is lost.
        for account in &mut kept.accounts {
            account.n = short(&account.n, 12);
        }
        text = serde_json::to_string(&kept).unwrap_or_default();
    }
    host.keep_secret(&text).map_err(|why| Problem::new(ProblemKind::Refused, format!("the sign-in could not be kept on this device ({})", why.0)))
}

// ---------------------------------------------------------------- signing in

fn signed_in(host: &mut dyn Host, call: &Call) -> Result<SignInReply, Problem> {
    if let Some(bank) = call.choice.as_deref().filter(|c| !c.is_empty()) {
        let kept = kept(host)?.filter(|k| !k.a.is_empty()).ok_or_else(|| Problem::new(ProblemKind::SignIn, "no application is kept on this device"))?;
        return consent(host, kept, bank, call);
    }
    let typed = |value: Option<&String>| value.map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
    let fields = call.credentials.as_ref();
    let (id, key) = (typed(fields.and_then(|c| c.username.as_ref())), typed(fields.and_then(|c| c.token.as_ref())));
    // What does not read any more stands for nothing kept: this sign-in replaces it.
    let before = match kept(host) {
        Ok(before) => before,
        Err(problem) if problem.kind == ProblemKind::SignIn => None,
        Err(problem) => return Err(problem),
    };
    let renews = id.is_none() && key.is_none();
    let app = match id {
        Some(id) => application_id(&id).ok_or_else(|| Problem::new(ProblemKind::SignIn, "the application's id is not one: 32 letters and digits in five groups, the name of the key's file"))?,
        None => before.as_ref().map(|k| k.a.clone()).filter(|a| !a.is_empty()).ok_or_else(|| Problem::new(ProblemKind::SignIn, "the application's id was left empty, and none is kept on this device"))?,
    };
    let same = before.as_ref().is_some_and(|k| k.a == app);
    match key {
        Some(key) => {
            let pem = pem(&key).ok_or_else(|| Problem::new(ProblemKind::SignIn, "the private key is not one: paste the whole file, its BEGIN and END lines included"))?;
            host.hide(&[pem.as_str()]);
            // Sioul keeps one key, and signs with the one kept: this one replaces it before it can be tried.
            host.keep_key(&pem).map_err(|why| Problem::new(ProblemKind::SignIn, format!("Sioul does not take this private key ({})", why.0)))?;
        }
        None if !same => return Err(Problem::new(ProblemKind::SignIn, "another application needs its own private key: paste it too")),
        None => {}
    }
    let kept = match before {
        Some(before) if same => before,
        // The other application's permission went with its key.
        before => Kept { a: app, done: before.map(|k| renewal_id(&k)).unwrap_or_default(), ..Kept::default() },
    };
    let mut api = api_of(host, &kept.a, false)?;
    let application = api.get("/application", &[]).map_err(|stop| match stop {
        Stop::Application(why) => Problem::new(ProblemKind::SignIn, format!("Enable Banking refused the application's id or its key ({why}): paste both again, from the same file; the key pasted last is the one kept")),
        other => problem_of(other),
    })?;
    if application["active"] == Value::Bool(false) {
        return Err(Problem::new(ProblemKind::SignIn, "the application is not active yet: on enablebanking.com, press Activate by linking accounts, then sign in here again"));
    }
    let banks = banks(&mut api)?;
    if renews && banks.iter().any(|(name, _)| *name == kept.bank) {
        let bank = kept.bank.clone();
        return consent(host, kept, &bank, call);
    }
    keep(host, &kept)?;
    Ok(SignInReply::Choose(banks.into_iter().map(|(name, _)| Choice { id: name.clone(), name }).collect()))
}

/// The API, its key kept; the problem when it is not.
fn api_of<'a>(host: &'a mut dyn Host, app: &str, present: bool) -> Result<Api<'a>, Problem> {
    match Api::new(host, app, present) {
        Ok(Some(api)) => Ok(api),
        Ok(None) => Err(Problem::new(ProblemKind::SignIn, "no private key is kept on this device: paste it")),
        Err(why) => Err(Problem::new(ProblemKind::Refused, format!("Sioul could not sign with the application's key ({why})"))),
    }
}

fn problem_of(stop: Stop) -> Problem {
    let kind = match &stop {
        Stop::Ended(_) | Stop::Application(_) => ProblemKind::SignIn,
        Stop::Busy | Stop::Days | Stop::Down(_) => ProblemKind::Unreachable,
        Stop::Changed(_) => ProblemKind::Changed,
    };
    Problem::new(kind, stop.words())
}

/// The application's id from what was pasted: itself, or the name of the key's file, which is the id.
fn application_id(text: &str) -> Option<String> {
    let id = text.trim().trim_end_matches(".pem").to_ascii_lowercase();
    let groups: Vec<&str> = id.split('-').collect();
    let shaped = groups.iter().map(|g| g.len()).eq([8, 4, 4, 4, 12]) && groups.iter().all(|g| g.bytes().all(|b| b.is_ascii_hexdigit()));
    shaped.then_some(id)
}

/// A private key as its file writes it, whatever became of its line ends in a
/// field of one line (a space, or nothing): its marks on lines of their own,
/// its letters in lines of 64.
fn pem(text: &str) -> Option<String> {
    let kind = ["RSA PRIVATE KEY", "PRIVATE KEY"].into_iter().find(|kind| text.contains(&format!("-----BEGIN {kind}-----")))?;
    let (begin, end) = (format!("-----BEGIN {kind}-----"), format!("-----END {kind}-----"));
    let body = text.split_once(&begin)?.1.split_once(&end)?.0;
    let letters: String = body.chars().filter(|c| !c.is_whitespace()).collect();
    if letters.is_empty() || !letters.bytes().all(|b| b.is_ascii_alphanumeric() || b"+/=".contains(&b)) {
        return None;
    }
    let lines: Vec<&str> = letters.as_bytes().chunks(64).filter_map(|l| std::str::from_utf8(l).ok()).collect();
    Some(format!("{begin}\n{}\n{end}\n", lines.join("\n")))
}

/// The banks of France for a person, by name, each with the longest
/// permission it gives, in seconds.
fn banks(api: &mut Api) -> Result<Vec<(String, i64)>, Problem> {
    let answer = api.get("/aspsps", &[("country", COUNTRY), ("psu_type", "personal"), ("service", "AIS")]).map_err(problem_of)?;
    let all = answer["aspsps"].as_array().cloned().unwrap_or_default();
    let mut out: Vec<(String, i64)> = Vec::new();
    for bank in &all {
        // Sioul takes a choice's id of 64 characters at most, 200 choices at most.
        let Some(name) = bank["name"].as_str().filter(|n| !n.is_empty() && n.chars().count() <= 64 && n.trim() == *n && !n.chars().any(char::is_control)) else { continue };
        if !out.iter().any(|(known, _)| known == name) {
            out.push((name.to_string(), bank["maximum_consent_validity"].as_i64().filter(|s| *s > 0).unwrap_or(LONGEST_CONSENT)));
        }
    }
    out.sort_by_key(|(name, _)| name.to_lowercase());
    // Named by Enable Banking among France's most used: never lost to the bound.
    if let Some(at) = out.iter().position(|(name, _)| name == "La Banque Postale").filter(|at| *at >= 200) {
        let bank = out.remove(at);
        out.insert(199, bank);
    }
    out.truncate(200);
    if out.is_empty() {
        return Err(Problem::new(ProblemKind::Changed, "aspsps: no bank in the answer"));
    }
    Ok(out)
}

/// The bank's own page, then the session its yes gives, kept with its accounts.
fn consent(host: &mut dyn Host, kept: Kept, bank: &str, call: &Call) -> Result<SignInReply, Problem> {
    let random = host.random(24).map_err(|why| Problem::new(ProblemKind::Refused, format!("no random bytes ({})", why.0)))?;
    let now = host.now();
    let mut api = api_of(host, &kept.a, false)?;
    let longest = banks(&mut api)?.into_iter().find(|(name, _)| name == bank).ok_or_else(|| Problem::new(ProblemKind::Changed, "the bank chosen is no longer in the list"))?.1;
    // A minute less than the most, which Enable Banking counts from its own clock.
    let until = now + longest.min(LONGEST_CONSENT) - 60;
    let body = json!({
        "access": { "valid_until": ical::rfc3339(until), "balances": true, "transactions": true },
        "aspsp": { "name": bank, "country": COUNTRY },
        "state": random,
        "redirect_url": RETURN,
        "psu_type": "personal",
        "language": if call.french() { "fr" } else { "en" },
    });
    let started = api.post("/auth", &body).map_err(problem_of)?;
    let Some(page) = started["url"].as_str().map(str::to_string) else { return Err(Problem::new(ProblemKind::Changed, "auth: an answer without the bank's page")) };
    let returned = match host.sign_in(&page, RETURN) {
        Ok(SignIn::Returned(address)) => address,
        Ok(SignIn::Cancelled) => return Ok(SignInReply::Cancelled),
        Err(why) => {
            let site = url::https_host(&page).unwrap_or_default();
            return Err(Problem::new(ProblemKind::Changed, format!("the bank's page could not be shown ({}, {site})", why.0)));
        }
    };
    if url::query_value(&returned, "state").as_deref() != Some(random.as_str()) {
        return Err(Problem::new(ProblemKind::Refused, "the bank's page returned with another sign-in's mark: start again"));
    }
    if let Some(error) = url::query_value(&returned, "error") {
        if error == "access_denied" {
            return Ok(SignInReply::Cancelled);
        }
        let error: String = error.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_').take(40).collect();
        return Err(Problem::new(ProblemKind::Refused, format!("the bank did not give the permission ({error})")));
    }
    let Some(code) = url::query_value(&returned, "code").filter(|c| !c.is_empty()) else { return Err(Problem::new(ProblemKind::Changed, "the bank's page returned without a code")) };
    host.hide(&[code.as_str()]);
    let mut api = api_of(host, &kept.a, false)?;
    let session = api.post("/sessions", &json!({ "code": code })).map_err(problem_of)?;
    let id = session["session_id"].as_str().unwrap_or("").to_string();
    if id.is_empty() {
        return Err(Problem::new(ProblemKind::Changed, "sessions: an answer without a session"));
    }
    let accounts = accounts_of(&session["accounts"], call.french());
    if accounts.is_empty() {
        return Err(Problem::new(ProblemKind::Refused, "the bank gave no account: on enablebanking.com, link each account to your application, then sign in here again"));
    }
    // The bank may give less than what was asked.
    let until = session["access"]["valid_until"].as_str().and_then(instant).map_or(until, |given| given.min(until));
    let from = host.now();
    let done = renewal_id(&kept);
    keep(host, &Kept { a: kept.a, bank: bank.to_string(), s: id, from, until, accounts, done })?;
    Ok(SignInReply::SignedIn)
}

/// An instant as Enable Banking writes it (`2026-12-28T10:00:00.000000+00:00`), to the second.
fn instant(text: &str) -> Option<i64> {
    let n = |from: usize, to: usize| text.get(from..to)?.parse::<i64>().ok();
    if !sioul_extension::real_day(text.get(..10)?) {
        return None;
    }
    let at = ical::days(n(0, 4)?, n(5, 7)? as u32, n(8, 10)? as u32) * DAY + n(11, 13)? * 3600 + n(14, 16)? * 60 + n(17, 19)?;
    let rest = text.get(19..)?.trim_start_matches(|c: char| c == '.' || c.is_ascii_digit());
    let shift = match rest.chars().next() {
        Some(sign @ ('+' | '-')) => {
            let m = |from: usize| rest.get(from..from + 2)?.parse::<i64>().ok();
            let shift = m(1)? * 3600 + m(4)? * 60;
            if sign == '-' { -shift } else { shift }
        }
        _ => 0,
    };
    Some(at - shift)
}

/// The accounts of a session: each one that can be read, once.
fn accounts_of(all: &Value, french: bool) -> Vec<Account> {
    let mut out: Vec<Account> = Vec::new();
    for one in all.as_array().into_iter().flatten() {
        let (Some(uid), Some(hash)) = (one["uid"].as_str().filter(|u| path_safe(u)), one["identification_hash"].as_str().filter(|h| !h.is_empty())) else { continue };
        let id = account_id(hash);
        if out.iter().any(|a| a.i == id) || out.len() == MOST_MONEY_SETS {
            continue;
        }
        let currency = one["currency"].as_str().map(str::to_ascii_uppercase).filter(|c| c.len() == 3 && c.bytes().all(|b| b.is_ascii_uppercase()) && c != "XXX").unwrap_or_default();
        out.push(Account { u: uid.to_string(), i: id, n: account_name(one, french), c: currency });
    }
    out
}

/// An id that goes into an address as it is.
fn path_safe(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// Sioul's id of an account: made of Enable Banking's `identification_hash`,
/// the same in every session, so that a renewal keeps the card chosen (FNV-1a, 64 bits).
fn account_id(hash: &str) -> String {
    let n = hash.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |n, b| (n ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3));
    format!("a{n:016x}")
}

/// What the person sees beside the card: the bank's name of the account (never
/// its holder's) and its number's last four characters.
fn account_name(one: &Value, french: bool) -> String {
    let told = ["product", "details"].iter().find_map(|k| one[*k].as_str().map(str::trim).filter(|t| !t.is_empty()));
    let kind = match (one["cash_account_type"].as_str(), french) {
        (Some("CARD"), false) => "Card",
        (Some("CARD"), true) => "Carte",
        (Some("SVGS"), false) => "Savings",
        (Some("SVGS"), true) => "Épargne",
        (Some("LOAN"), false) => "Loan",
        (Some("LOAN"), true) => "Prêt",
        (_, false) => "Account",
        (_, true) => "Compte",
    };
    let name = short(told.unwrap_or(kind), NAME);
    let number: Vec<char> = one["account_id"]["iban"].as_str().or_else(|| one["account_id"]["other"]["identification"].as_str()).unwrap_or("").chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    if number.len() < 8 { name } else { format!("{name} …{}", number[number.len() - 4..].iter().collect::<String>()) }
}

fn short(text: &str, most: usize) -> String {
    text.chars().filter(|c| !c.is_control()).take(most).collect::<String>().trim().to_string()
}

// ---------------------------------------------------------------- reading

/// Every account read, and the first thing that went wrong, with which
/// account it was (from 1). One account's trouble never holds back the others',
/// but the permission's end and the day's reads spent stop all.
fn read(api: &mut Api, kept: &Kept, now: i64, seen: &mut BTreeMap<String, lines::Seen>) -> (Vec<MoneySet>, Option<(usize, Stop)>) {
    let today = day_text(now);
    let (mut sets, mut wrong, mut left_out) = (Vec::new(), None, None);
    for (at, account) in kept.accounts.iter().enumerate() {
        let share = api.left() / (kept.accounts.len() - at);
        match account_read(api, kept, account, now, &today, share, seen.entry(account.i.clone()).or_default()) {
            Ok((set, unread)) => {
                sets.push(set);
                if unread > 0 {
                    left_out.get_or_insert((at + 1, Stop::Changed(format!("accounts/transactions: {unread} left out, in another currency or not as expected"))));
                }
            }
            Err(stop) => {
                let all = matches!(stop, Stop::Ended(_) | Stop::Busy);
                // What stops all is what is said, before another account's own trouble.
                if all {
                    wrong = Some((at + 1, stop));
                    break;
                }
                wrong.get_or_insert((at + 1, stop));
            }
        }
    }
    // An account that failed is said before a line left out.
    (sets, wrong.or(left_out))
}

/// One account: its transactions, and how many did not read; then its
/// balance, whose absence never costs the lines. `share` is the requests it may make.
fn account_read(api: &mut Api, kept: &Kept, account: &Account, now: i64, today: &str, share: usize, seen: &mut lines::Seen) -> Result<(MoneySet, usize), Stop> {
    let back = day_text(now - BACK_DAYS * DAY);
    let fresh = (0..WHOLE_FOR).contains(&(now - kept.from));
    let path = format!("/accounts/{}/transactions", account.u);
    // What the others may still ask, and this one's balance.
    let others = api.left().saturating_sub(share) + 1;
    // All the bank has, within the first hour; a third of the requests is left for the plain read, should it not end.
    let whole = if fresh {
        match pages(api, &path, &[("strategy", "longest")], (share - share / 3).saturating_sub(1)) {
            Err(stop @ (Stop::Ended(_) | Stop::Application(_) | Stop::Busy)) => return Err(stop),
            Ok(Some(all)) => Some(all),
            // A bank in trouble with so long a read may still give the last days.
            Ok(None) => {
                api.host.log("more pages than one refresh may read: the last days alone");
                None
            }
            Err(stop) => {
                api.host.log(&format!("the whole history: {}: the last days alone", stop.words()));
                None
            }
        }
    } else {
        None
    };
    let (all, from) = match whole {
        Some(all) => (all, None),
        None => {
            let most = api.left().saturating_sub(others);
            let plain = match pages(api, &path, &[("date_from", &back)], most) {
                // An account younger than that: whatever it has since then.
                Err(Stop::Days) => {
                    let most = api.left().saturating_sub(others);
                    pages(api, &path, &[("date_from", &back), ("strategy", "longest")], most)
                }
                other => other,
            };
            (plain?.ok_or_else(|| Stop::Down("accounts/transactions: more pages than one refresh may read".into()))?, Some(back.clone()))
        }
    };
    let lines::Read { lines, unread, currency } = lines::lines_of(&all, &account.i, &account.c, today, from.as_deref(), &back, seen);
    if unread > 0 {
        api.host.log(&format!("{unread} of {} transactions did not read: left out", all.len()));
        if lines.is_empty() {
            return Err(Stop::Changed("accounts/transactions: none of them reads".into()));
        }
    }
    let balance = match api.get(&format!("/accounts/{}/balances", account.u), &[]) {
        Ok(answer) => lines::balance_of(&answer, today),
        Err(stop) => {
            api.host.log(&format!("no balance: {}", stop.words()));
            None
        }
    };
    let from = from.or_else(|| lines.iter().map(|l| l.day.clone()).min()).unwrap_or_else(|| today.to_string());
    let period = (from.as_str() <= today).then(|| Days { from, until: today.to_string() });
    Ok((MoneySet { id: account.i.clone(), name: account.n.clone(), currency, period, balance, until: day_text(kept.until), lines }, unread))
}

/// Every page of a read, `most` at most: none when it has more, since a read
/// cut short is not to be used. A page may be empty and still have a next. A
/// transaction with a reference that an earlier page gave whole already is that one again.
fn pages(api: &mut Api, path: &str, query: &[(&str, &str)], most: usize) -> Result<Option<Vec<Value>>, Stop> {
    let mut all: Vec<Value> = Vec::new();
    // Where each reference was given: only those of one reference are compared, for a long
    // history compared whole would pass the steps Sioul allows a call.
    let mut given: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    let mut next: Option<String> = None;
    for _ in 0..most.max(1) {
        let mut query = query.to_vec();
        if let Some(key) = &next {
            query.push(("continuation_key", key));
        }
        let mut answer = api.get(path, &query)?;
        match answer["transactions"].take() {
            Value::Array(page) => {
                let before = all.len();
                for one in page {
                    if let Some(reference) = ["entry_reference", "transaction_id"].iter().find_map(|n| one[*n].as_str().filter(|r| !r.is_empty())) {
                        let places = given.entry(reference.to_string()).or_default();
                        if places.iter().any(|at| *at < before && all[*at] == one) {
                            continue;
                        }
                        places.push(all.len());
                    }
                    all.push(one);
                }
            }
            _ => return Err(Stop::Changed("accounts/transactions: an answer without transactions".into())),
        }
        match answer["continuation_key"].as_str().filter(|k| !k.is_empty()) {
            None => return Ok(Some(all)),
            Some(key) if next.as_deref() == Some(key) => return Err(Stop::Changed("accounts/transactions: the same page again".into())),
            Some(key) => next = Some(key.to_string()),
        }
    }
    Ok(None)
}

fn day_text(at: i64) -> String {
    ical::rfc3339(at)[..10].to_string()
}

/// The id of a permission's renewal: its session's, hashed, so that each
/// device's is its own, whatever day both end. None without a permission.
fn renewal_id(kept: &Kept) -> String {
    if kept.s.is_empty() { kept.done.clone() } else { format!("renew-{}", account_id(&kept.s)) }
}

/// The permission's renewal, one task, due a week before it ends; and the one
/// of the permission before it, done. Never said whole: another device's are not here.
fn renewals(kept: &Kept, french: bool) -> TaskSet {
    let (due, end) = (day_text(kept.until - RENEW_BEFORE), day_text(kept.until));
    let (name, title, text) = if french {
        ("Autorisation de la banque", format!("Renouveler l’autorisation de lecture : {}", kept.bank), format!("L’autorisation donnée à la banque finit le {end}. Dans Réglages ▸ Extensions, appuyez sur Se connecter…, laissez les deux champs vides, puis confirmez sur la page de la banque."))
    } else {
        ("Bank permission", format!("Renew the permission to read: {}", kept.bank), format!("The permission given at the bank ends on {end}. In Settings ▸ Extensions, press Sign in…, leave both fields empty, then confirm on the bank's page."))
    };
    let mut task = Task::new(renewal_id(kept), title, TaskState::Open);
    task.text = text;
    task.start = Some(due.clone());
    task.due = Some(due);
    task.why = Some(Why::Other);
    task.area = Some(Area::Admin);
    let mut items = vec![task];
    if !kept.done.is_empty() && kept.done != items[0].id {
        items.push(Task { id: kept.done.clone(), state: TaskState::Done, closed: Some(ical::rfc3339(kept.from)), start: None, due: Some(day_text(kept.from)), ..items[0].clone() });
    }
    TaskSet { id: "permission".to_string(), name: name.to_string(), whole: false, items }
}

#[cfg(test)]
mod tests;
