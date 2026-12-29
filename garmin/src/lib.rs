// SPDX-License-Identifier: GPL-3.0-or-later

//! A Garmin watch's body battery, one reading a day, for Sioul. Read only,
//! through Garmin's **Personal API**, the official way in Garmin opened on
//! 21 October 2026 for a person's own data: a key the person makes on
//! Garmin Connect's web settings (`make_token`) and pastes into Sioul's own
//! form. Sioul never sees the Garmin password.
//!
//! **Signing in** checks the key by exchanging it for an access token
//! (`POST /personalapitoken-service/personal-api/personal-api-key/token`,
//! `Authorization: ApiKey …`), and keeps the key, the token, the token's end
//! and the day the key was given in the extension's secret (the system's
//! keyring). No key or token ever reaches the log, a problem's words or the
//! reply.
//!
//! **Each refresh**:
//!
//! 1. The token, exchanged again only once it has ended (Garmin's tokens
//!    last 24 hours and have no refresh token): at most one exchange a day.
//! 2. **One request**, the daily body battery reports
//!    (`GET /wellness-service/wellness/bodyBattery/reports/daily`), for the
//!    last 28 days on the first run on a device, then from two days back:
//!    each day's series of `[instant, level]`, 48 pairs of points asked a day
//!    ([`CHUNKS`]), and its charged and drained.
//!    The end day is the day after today in UTC, so that a person ahead of
//!    UTC gets their morning; a refusal of that day (400) asks again up to
//!    today.
//! 3. **One reading a day** ([`reading_of`]): the morning's highest charge,
//!    what the night charged, what the day drained, its lowest and highest,
//!    whether the night before was covered (the six hours before the
//!    morning's high read with no gap longer than an hour, four hours of
//!    them at least), when it was read, and the series' last point as when
//!    the watch last gave Garmin its data. A level out of 0 to 100 (Garmin's
//!    negative codes for "not measured") is left out.
//! 4. **The key's renewal**, one task in a set of its own (`key`): the key
//!    lasts the year the person chose when making it (Garmin says a week
//!    before it ends, by e-mail); the task is due a week before a year after
//!    the key was given, its address Garmin's page that makes a new one.
//! 5. **Garmin's limits**: a refusal for too many requests (429) asks
//!    nothing more for six hours (the memo says until when); a token Garmin
//!    refuses is exchanged once again, then the sign-in is said ended.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sioul_extension::{Area, Call, Extension, Host, Problem, ProblemKind, Reading, Refreshed, Request, SignInReply, Task, TaskSet, TaskState, Why};

/// The extension.
pub struct Garmin;

sioul_extension::export!(Garmin);

/// Garmin's Personal API.
const API: &str = "https://personal.connectapi.garmin.com";
/// Where a key is exchanged for an access token.
const TOKEN_PATH: &str = "/personalapitoken-service/personal-api/personal-api-key/token";
/// The daily body battery reports.
const REPORTS_PATH: &str = "/wellness-service/wellness/bodyBattery/reports/daily";
/// Garmin Connect's page that makes a Personal API key (the manifest's `make_token`).
const MAKE_KEY: &str = "https://connect.garmin.com/app/settings/personalApiToken";
/// How the extension names itself to Garmin.
const AGENT: &str = "Sioul-extension-garmin/0.1.2";

const DAY: i64 = 86_400;
/// A token's life when Garmin does not say it.
const TOKEN_LIFE: i64 = DAY;
/// The pairs of points (the lowest and the highest) asked of each day, one
/// each half hour: two points in a row are then less than `LONGEST_GAP`
/// apart while the watch is worn. Unsaid, Garmin hands one pair or so for the
/// whole day, on which no night ever reads as covered.
const CHUNKS: i64 = 48;
/// The days read on a device's first run.
const FIRST_DAYS: i64 = 28;
/// The days read back on the other runs.
const BACK_DAYS: i64 = 2;
/// After a refusal for too many requests, nothing is asked for this long.
const WAIT: i64 = 6 * 3600;
/// The key's renewal is due this long after it was given: a week before a year.
const RENEW_AFTER: i64 = 358 * DAY;
/// The most the keyring keeps for an extension (docs/extensions.md).
const KEPT_BYTES: usize = 2400;
/// The night is covered when the morning's high has this long of readings
/// before it, of the six hours looked at, with no gap longer than an hour.
const NIGHT_LOOKED: i64 = 6 * 3600;
const NIGHT_LEAST: i64 = 4 * 3600;
const LONGEST_GAP: i64 = 3600;

/// What the keyring holds: the key, the token and its end, the moment the
/// key was given. The token is left out when the whole would not fit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Kept {
    k: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    t: String,
    #[serde(default)]
    u: i64,
    g: i64,
}

/// What the extension keeps between its runs on one device: that a first
/// read was made, and until when nothing is asked (after a 429). The first
/// read is kept as `h`: 0.1.1 kept it as `f` after a read without `CHUNKS`,
/// whose nights were all said uncovered, so its days are read once again.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Memo {
    #[serde(default, rename = "h")]
    f: bool,
    #[serde(default, skip_serializing_if = "is_zero")]
    w: i64,
}

fn is_zero(n: &i64) -> bool {
    *n == 0
}

/// Why a request to Garmin ended.
enum Stop {
    /// The key or the token refused (401, 403).
    Refused(u16),
    /// Too many requests (429).
    Busy,
    /// Garmin did not answer as expected: no answer, Sioul's refusal, another status.
    Unreachable(String),
}

impl Extension for Garmin {
    fn sign_in(host: &mut dyn Host, call: &Call) -> SignInReply {
        let Some(key) = call.credentials.as_ref().and_then(|c| c.token.as_deref()).map(str::trim).filter(|k| !k.is_empty()) else {
            return SignInReply::Problem(Problem::new(ProblemKind::SignIn, "no key was typed"));
        };
        host.hide(&[key]);
        let now = host.now();
        match exchange(host, key, now) {
            Ok((token, until)) => {
                let kept = Kept { k: key.to_string(), t: token, u: until, g: now };
                match keep(host, &kept) {
                    Ok(()) => SignInReply::SignedIn,
                    Err(why) => SignInReply::Problem(Problem::new(ProblemKind::Refused, format!("the key could not be kept on this device: {why}"))),
                }
            }
            Err(Stop::Refused(status)) => SignInReply::Problem(Problem::new(ProblemKind::SignIn, format!("Garmin refused the key ({status}): it may have ended or been deleted"))),
            Err(Stop::Busy) => SignInReply::Problem(Problem::new(ProblemKind::Unreachable, "Garmin asks to wait (429)")),
            Err(Stop::Unreachable(why)) => SignInReply::Problem(Problem::new(ProblemKind::Unreachable, why)),
        }
    }

    fn refreshed(host: &mut dyn Host, call: &Call) -> Refreshed {
        let mut kept = match host.secret() {
            Ok(Some(text)) => match serde_json::from_str::<Kept>(&text) {
                Ok(kept) => kept,
                Err(_) => return Refreshed::problem(ProblemKind::SignIn, "the key kept on this device does not read: sign in again"),
            },
            Ok(None) => return Refreshed::problem(ProblemKind::SignIn, "no key is kept on this device"),
            Err(why) => return Refreshed::problem(ProblemKind::Refused, format!("the keyring refused ({})", why.0)),
        };
        host.hide(&[kept.k.as_str(), kept.t.as_str()]);
        let now = host.now();
        let memo: Memo = call.memo.as_deref().and_then(|m| serde_json::from_str(m).ok()).unwrap_or_default();
        let renewal = renewal(&kept, call.french());
        let mut out = Refreshed { tasks: vec![renewal], ..Refreshed::default() };
        if memo.w > now {
            // Garmin asked to wait: nothing is asked before then.
            return out;
        }
        let was = kept.clone();
        let result = read(host, &mut kept, &memo, now);
        if kept != was {
            if let Err(why) = keep(host, &kept) {
                host.log(&format!("the new token could not be kept: {why}"));
            }
        }
        match result {
            Ok(readings) => {
                out.readings = readings;
                out.memo = Some(memo_text(&Memo { f: true, w: 0 }));
            }
            Err(Stop::Refused(status)) => out.reply.problem = Some(Problem::new(ProblemKind::SignIn, format!("Garmin refused the key ({status}): it may have ended; make a new one and sign in again"))),
            Err(Stop::Busy) => {
                out.memo = Some(memo_text(&Memo { f: memo.f, w: now + WAIT }));
                out.reply.problem = Some(Problem::new(ProblemKind::Unreachable, "Garmin asks to wait (429): nothing is asked for six hours"));
            }
            Err(Stop::Unreachable(why)) => out.reply.problem = Some(Problem::new(ProblemKind::Unreachable, why)),
        }
        out
    }
}

fn memo_text(memo: &Memo) -> String {
    serde_json::to_string(memo).unwrap_or_default()
}

/// The secret kept: the whole, or without the token when it would not fit.
fn keep(host: &mut dyn Host, kept: &Kept) -> Result<(), String> {
    let mut text = serde_json::to_string(kept).map_err(|e| e.to_string())?;
    if text.len() > KEPT_BYTES {
        text = serde_json::to_string(&Kept { t: String::new(), u: 0, ..kept.clone() }).map_err(|e| e.to_string())?;
    }
    host.keep_secret(&text).map_err(|why| why.0)
}

/// A request to Garmin's API: its status, or why it stopped.
fn ask(host: &mut dyn Host, request: Request) -> Result<sioul_extension::Answer, Stop> {
    let request = request.header("User-Agent", AGENT);
    let path = request.url.split('?').next().unwrap_or("").to_string();
    match host.web(&request) {
        Ok(answer) if answer.status == 429 => Err(Stop::Busy),
        Ok(answer) if answer.status == 401 || answer.status == 403 => Err(Stop::Refused(answer.status)),
        Ok(answer) => Ok(answer),
        Err(refused) => Err(Stop::Unreachable(format!("{path}: Sioul refused the request ({})", refused.0))),
    }
}

/// The key exchanged for an access token: the token and when it ends. Garmin
/// answers the token alone, as text: asked for JSON, it refuses (406), so any
/// format is taken, as Garmin's own client does.
fn exchange(host: &mut dyn Host, key: &str, now: i64) -> Result<(String, i64), Stop> {
    let request = Request { method: "POST", url: format!("{API}{TOKEN_PATH}"), headers: Vec::new(), body: None }.header("Authorization", &format!("ApiKey {key}")).header("Accept", "*/*");
    let answer = ask(host, request)?;
    if answer.status != 200 {
        return Err(Stop::Unreachable(format!("{TOKEN_PATH}: Garmin answered {}", answer.status)));
    }
    let (token, life) = token_of(&answer.body).ok_or_else(|| Stop::Unreachable(format!("{TOKEN_PATH}: an answer without a token")))?;
    host.hide(&[token.as_str()]);
    Ok((token, now + life))
}

/// The token in Garmin's answer, and its life in seconds: a JSON object
/// naming it `access_token` (or `accessToken`, `token`), its life
/// `expires_in` (or `expiresIn`; a day when unsaid); or the token alone.
fn token_of(body: &str) -> Option<(String, i64)> {
    let plain = |t: &str| (!t.is_empty() && t.len() <= 4096 && !t.contains(char::is_whitespace)).then(|| t.to_string());
    match serde_json::from_str::<Value>(body) {
        Ok(Value::Object(fields)) => {
            let token = ["access_token", "accessToken", "token"].iter().find_map(|k| fields.get(*k)?.as_str().and_then(plain))?;
            let life = ["expires_in", "expiresIn"].iter().find_map(|k| fields.get(*k)?.as_i64()).filter(|l| *l > 60).unwrap_or(TOKEN_LIFE);
            Some((token, life.min(TOKEN_LIFE)))
        }
        Ok(Value::String(token)) => plain(&token).map(|t| (t, TOKEN_LIFE)),
        Ok(_) => None,
        Err(_) => plain(body.trim()).map(|t| (t, TOKEN_LIFE)),
    }
}

/// The days read, as readings: the token exchanged first when it has ended
/// or is refused once; the end day asked again up to today when refused.
fn read(host: &mut dyn Host, kept: &mut Kept, memo: &Memo, now: i64) -> Result<Vec<Reading>, Stop> {
    let mut fresh = false;
    if kept.t.is_empty() || kept.u <= now + 60 {
        let (token, until) = exchange(host, &kept.k, now)?;
        (kept.t, kept.u, fresh) = (token, until, true);
    }
    let today = now.div_euclid(DAY);
    let from = day_text(today - if memo.f { BACK_DAYS } else { FIRST_DAYS - 1 });
    let mut until = today + 1;
    loop {
        let url = format!("{API}{REPORTS_PATH}?startDate={from}&endDate={}&chunks={CHUNKS}", day_text(until));
        match ask(host, Request::get(url).header("Authorization", &format!("Bearer {}", kept.t)).header("Accept", "application/json")) {
            Err(Stop::Refused(_)) if !fresh => {
                // A token Garmin no longer takes: exchanged once again.
                let (token, ends) = exchange(host, &kept.k, now)?;
                (kept.t, kept.u, fresh) = (token, ends, true);
            }
            Err(stop) => return Err(stop),
            Ok(answer) if answer.status == 400 && until > today => until = today,
            Ok(answer) if answer.status == 200 => {
                let Some(days) = answer.json() else { return Err(Stop::Unreachable(format!("{REPORTS_PATH}: an answer that is not JSON"))) };
                return Ok(readings_of(&days, now));
            }
            Ok(answer) => return Err(Stop::Unreachable(format!("{REPORTS_PATH}: Garmin answered {}", answer.status))),
        }
    }
}

/// The readings of Garmin's daily reports: a list of days (or one day), each
/// `date`, `charged`, `drained` and `bodyBatteryValuesArray`; one reading a
/// day, the last of a day handed twice, 62 days at most (the newest).
pub fn readings_of(days: &Value, now: i64) -> Vec<Reading> {
    let listed: Vec<&Value> = match days {
        Value::Array(all) => all.iter().collect(),
        Value::Object(_) => vec![days],
        _ => Vec::new(),
    };
    let mut out: Vec<Reading> = Vec::new();
    for day in listed {
        let Some(reading) = reading_of(day, now) else { continue };
        out.retain(|r| r.day != reading.day);
        out.push(reading);
    }
    out.sort_by(|a, b| a.day.cmp(&b.day));
    let most = sioul_extension::MOST_READINGS;
    if out.len() > most {
        out.drain(..out.len() - most);
    }
    out
}

/// A level as Garmin gives it, kept when it is a whole number from 0 to 100.
fn level(value: &Value) -> Option<u8> {
    value.as_i64().filter(|n| (0..=100).contains(n)).map(|n| n as u8)
}

/// One day's reading, from one of Garmin's daily reports; none when its day does not read.
pub fn reading_of(day: &Value, now: i64) -> Option<Reading> {
    let date = day["date"].as_str().or_else(|| day["calendarDate"].as_str()).filter(|d| d.len() == 10 && sioul_extension::real_day(d))?;
    // Each point: its instant (milliseconds) and the first number after it that is a level.
    let mut points: Vec<(i64, u8)> = day["bodyBatteryValuesArray"]
        .as_array()
        .map(|all| all.iter().filter_map(|p| {
            let p = p.as_array()?;
            let at = p.first()?.as_i64()? / 1000;
            let level = p.iter().skip(1).find(|v| v.is_number()).and_then(level)?;
            Some((at, level))
        }).collect())
        .unwrap_or_default();
    points.sort();
    let highest = points.iter().map(|p| p.1).max();
    let lowest = points.iter().map(|p| p.1).min();
    let peak = highest.and_then(|h| points.iter().find(|p| p.1 == h)).map(|p| p.0);
    let covered = peak.is_some_and(|peak| covered(&points, peak));
    Some(Reading {
        day: date.to_string(),
        morning: highest,
        charged: level(&day["charged"]),
        drained: level(&day["drained"]),
        lowest,
        highest,
        covered,
        read: instant_text(now),
        synced: points.last().map(|p| instant_text(p.0)).unwrap_or_default(),
    })
}

/// Whether the night before the morning's high (`peak`) was worn: within the
/// six hours before it, readings from four hours before at least, and no gap
/// longer than an hour between them.
fn covered(points: &[(i64, u8)], peak: i64) -> bool {
    let night: Vec<i64> = points.iter().map(|p| p.0).filter(|at| *at >= peak - NIGHT_LOOKED && *at <= peak).collect();
    let Some(first) = night.first() else { return false };
    peak - first >= NIGHT_LEAST && night.windows(2).all(|w| w[1] - w[0] <= LONGEST_GAP)
}

/// The key's renewal, one task: due a week before a year after the key was
/// given, its address Garmin's page that makes a new one.
fn renewal(kept: &Kept, french: bool) -> TaskSet {
    let due = day_text((kept.g + RENEW_AFTER).div_euclid(DAY));
    let (name, title, text) = if french {
        ("Clé Garmin", "Renouveler la clé Garmin de Sioul", "La clé de l’API personnelle de Garmin finit un an après sa création. Créez-en une nouvelle sur la page de Garmin, puis collez-la dans Réglages ▸ Extensions ▸ Se connecter…")
    } else {
        ("Garmin key", "Renew Sioul's Garmin key", "Garmin's Personal API key ends a year after it was made. Make a new one on Garmin's page, then paste it in Settings ▸ Extensions ▸ Sign in…")
    };
    let task = Task {
        id: format!("key-{}", day_text(kept.g.div_euclid(DAY))),
        title: title.to_string(),
        text: text.to_string(),
        address: MAKE_KEY.to_string(),
        also: Vec::new(),
        state: TaskState::Open,
        closed: None,
        start: Some(due.clone()),
        due: Some(due),
        updated: None,
        labels: Vec::new(),
        assigned: Vec::new(),
        context: String::new(),
        why: Some(Why::Other),
        area: Some(Area::Admin),
    };
    TaskSet { id: "key".to_string(), name: name.to_string(), whole: true, items: vec![task] }
}

/// The civil day (year, month, day) of a count of days since 1970-01-01.
fn civil(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

/// A day as `2026-12-28`, from a count of days since 1970.
fn day_text(days: i64) -> String {
    let (y, m, d) = civil(days);
    format!("{y:04}-{m:02}-{d:02}")
}

/// An instant in UTC as RFC 3339, from seconds since 1970.
fn instant_text(at: i64) -> String {
    let secs = at.rem_euclid(DAY);
    format!("{}T{:02}:{:02}:{:02}Z", day_text(at.div_euclid(DAY)), secs / 3600, secs % 3600 / 60, secs % 60)
}

#[cfg(test)]
mod tests {
    //! The extension against a stand-in of Garmin's Personal API, never
    //! Garmin itself: an invented key and token, invented days. The answers
    //! take the shapes Garmin's own client reads (`garmin/connect-personal-
    //! api-python`: the token's exchange, `get_daily_body_battery`), its
    //! series as `[milliseconds, level]` with Garmin's negative codes for a
    //! level not measured.

    use super::*;
    use serde_json::json;
    use sioul_extension::Answer;
    use sioul_extension::standin::{StandIn, manifest_entry, manifest_list, manifest_text};
    use std::cell::RefCell;
    use std::rc::Rc;

    /// 2026-12-28T07:30:00Z.
    const NOW: i64 = 1_798_443_000;
    const KEY: &str = "invented-personal-api-key-for-tests-0000000000";
    const TOKEN: &str = "invented-access-token-for-tests-1111111111111111";

    fn entry() -> String {
        let manifest = std::fs::read_to_string(format!("{}/manifest-entry.toml", env!("CARGO_MANIFEST_DIR"))).unwrap();
        manifest_entry(&manifest, "garmin").expect("garmin in its entry")
    }

    /// A night worn from 23:00 to 07:00 UTC, charging, then a morning.
    fn night(day: &str, start: i64, from: u8, to: u8) -> Value {
        let points: Vec<Value> = (0..=96).map(|i| json!([(start + i * 300) * 1000, from + ((to - from) as i64 * i / 96) as u8])).collect();
        json!({ "date": day, "charged": to - from, "drained": 2, "bodyBatteryValuesArray": points })
    }

    struct Service {
        token_status: u16,
        report_status: Vec<u16>,
        days: Value,
    }

    /// Days whose series keep the lowest and the highest point of each of `chunks` equal parts of the day.
    fn cut(days: &Value, chunks: i64) -> Value {
        let mut days = days.clone();
        for day in days.as_array_mut().into_iter().flatten() {
            let mut parts: std::collections::BTreeMap<i64, Vec<Value>> = Default::default();
            for point in day["bodyBatteryValuesArray"].as_array().unwrap() {
                parts.entry(point[0].as_i64().unwrap() / (DAY * 1000 / chunks)).or_default().push(point.clone());
            }
            let level = |p: &&Value| p[1].as_i64();
            let kept: Vec<Value> = parts.values().flat_map(|part| [part.iter().min_by_key(level).unwrap().clone(), part.iter().max_by_key(level).unwrap().clone()]).collect();
            day["bodyBatteryValuesArray"] = json!(kept);
        }
        days
    }

    /// A stand-in at `NOW` that answers as Garmin would; the asks recorded.
    fn standin(garmin: Rc<RefCell<Service>>) -> StandIn {
        let mut s = StandIn::new(NOW);
        s.hosts = manifest_list(&entry(), "hosts");
        s.web = Box::new(move |request: &Request| {
            let mut g = garmin.borrow_mut();
            let auth = request.headers.iter().find(|(n, _)| n == "Authorization").map(|(_, v)| v.clone()).unwrap_or_default();
            if request.url.contains(TOKEN_PATH) {
                assert_eq!(request.method, "POST");
                if auth != format!("ApiKey {KEY}") {
                    return Answer::new(401, "{}");
                }
                // Garmin's answer is the token alone, as text: JSON alone asked for is refused.
                let accepts: Vec<&str> = request.headers.iter().filter(|(n, _)| n == "Accept").map(|(_, v)| v.as_str()).collect();
                if accepts != ["*/*"] {
                    return Answer::new(406, "{}");
                }
                return Answer::new(g.token_status, TOKEN);
            }
            assert!(request.url.contains(REPORTS_PATH) && request.method == "GET", "{}", request.url);
            if auth != format!("Bearer {TOKEN}") {
                return Answer::new(401, "{}");
            }
            let status = if g.report_status.is_empty() { 200 } else { g.report_status.remove(0) };
            // The series as Garmin cuts it: each day in `chunks` equal parts (one when unsaid), the lowest and the highest of each.
            let chunks = request.url.split("chunks=").nth(1).and_then(|n| n.parse().ok()).unwrap_or(1);
            Answer::new(status, cut(&g.days, chunks).to_string())
        });
        s
    }

    fn garmin(days: Value) -> Rc<RefCell<Service>> {
        Rc::new(RefCell::new(Service { token_status: 200, report_status: Vec::new(), days }))
    }

    /// The manifest's entry: readings and the key's task, Garmin's one host,
    /// the key as a token whose page the help names, GET and POST (the token's exchange).
    #[test]
    fn the_entry_asks_for_the_key_alone() {
        let entry = entry();
        assert_eq!(manifest_list(&entry, "brings"), ["readings", "tasks"]);
        assert_eq!(manifest_list(&entry, "hosts"), ["personal.connectapi.garmin.com"]);
        assert_eq!(manifest_list(&entry, "credentials"), ["token"]);
        // Garmin's page that makes the key is on another of its hosts: a Sioul before 0.7.0
        // leaves out an entry whose make_token names it, so the field's help says the address.
        assert_eq!(manifest_text(&entry, "make_token"), None);
        assert!(entry.matches(MAKE_KEY.trim_start_matches("https://")).count() == 2, "in English and in French");
        assert_eq!(manifest_list(&entry, "methods"), ["GET", "POST"]);
    }

    /// Signing in exchanges the key once and keeps key, token and the day
    /// given; neither reaches the log. A key refused says sign in again.
    #[test]
    fn signing_in_keeps_the_key_never_shows_it() {
        let g = garmin(json!([]));
        let mut s = standin(g.clone());
        let reply = s.sign_in_with::<Garmin>("en", None, &[("token", KEY)]);
        assert_eq!(reply["signed_in"], true, "{reply}");
        let kept: Kept = serde_json::from_str(s.secret.as_deref().unwrap()).unwrap();
        assert_eq!((kept.k.as_str(), kept.t.as_str(), kept.g, kept.u), (KEY, TOKEN, NOW, NOW + 86_400));
        assert!(!s.log_shows(KEY) && !s.log_shows(TOKEN));
        let mut refused = standin(g);
        let reply = refused.sign_in_with::<Garmin>("en", None, &[("token", "another-key-that-garmin-refuses")]);
        assert_eq!(reply["problem"]["kind"], "sign-in", "{reply}");
        assert!(refused.secret.is_none());
    }

    /// A refresh: one request for 28 days on a first run, then two days back;
    /// the token exchanged at most once a day; one reading a day, the
    /// morning's high, the night covered; the key's renewal as one task due a
    /// week before a year.
    #[test]
    fn a_refresh_hands_the_mornings() {
        let days = json!([night("2026-12-27", NOW - DAY - 8 * 3600 - 1800, 20, 70), night("2026-12-28", NOW - 8 * 3600 - 1800, 10, 38)]);
        let g = garmin(days);
        let mut s = standin(g.clone());
        s.sign_in_with::<Garmin>("en", None, &[("token", KEY)]);
        s.asked.clear();
        let reply = s.refresh::<Garmin>("en");
        assert!(reply["problem"].is_null(), "{reply}");
        assert_eq!(s.asked.len(), 1, "the token kept: one request");
        assert!(s.asked[0].url.ends_with("startDate=2026-12-01&endDate=2026-12-29&chunks=48"), "{}", s.asked[0].url);
        let readings = reply["readings"].as_array().unwrap();
        assert_eq!(readings.len(), 2);
        assert_eq!((readings[1]["day"].as_str(), readings[1]["morning"].as_u64(), readings[1]["lowest"].as_u64(), readings[1]["covered"].as_bool()), (Some("2026-12-28"), Some(38), Some(10), Some(true)));
        assert_eq!(readings[1]["charged"], 28);
        assert_eq!(readings[1]["read"], "2026-12-28T07:30:00Z");
        let task = &reply["tasks"][0]["items"][0];
        assert_eq!((reply["tasks"][0]["id"].as_str(), task["due"].as_str(), task["address"].as_str()), (Some("key"), Some("2027-12-21"), Some(MAKE_KEY)));
        assert!(!reply.to_string().contains(KEY) && !reply.to_string().contains(TOKEN), "never the key nor the token");
        s.asked.clear();
        s.refresh::<Garmin>("en");
        assert!(s.asked[0].url.contains("startDate=2026-12-26"), "two days back once read: {}", s.asked[0].url);
        // A day later: the token ended, exchanged once.
        s.now += DAY;
        s.asked.clear();
        s.refresh::<Garmin>("fr");
        assert_eq!(s.asked.iter().filter(|r| r.url.contains(TOKEN_PATH)).count(), 1);
        assert!(!s.log_shows(KEY) && !s.log_shows(TOKEN));
    }

    /// A worn night reads as covered in the half-hour pairs asked for, a flat
    /// one too, and never in the one pair a day Garmin gives when none is
    /// asked; two hours without the watch are still seen. What 0.1.1 kept is
    /// no first read: its days are read once again.
    #[test]
    fn a_worn_night_is_covered_in_the_points_asked_for() {
        let start = NOW - 8 * 3600 - 1800;
        let covered = |days: Value, chunks: i64| readings_of(&cut(&days, chunks), NOW)[0].covered;
        let worn = json!([night("2026-12-28", start, 10, 38)]);
        assert!(covered(worn.clone(), CHUNKS));
        assert!(!covered(worn.clone(), 1), "one pair a day: what 0.1.1 read");
        let level = |i: i64| if i < 96 { 38 } else { 39 };
        let flat: Vec<Value> = (0..=96).map(|i| json!([(start + i * 300) * 1000, level(i)])).collect();
        assert!(covered(json!([{ "date": "2026-12-28", "bodyBatteryValuesArray": flat }]), CHUNKS), "a level that does not move");
        let mut off = worn.clone();
        off[0]["bodyBatteryValuesArray"].as_array_mut().unwrap().drain(48..72);
        assert!(!covered(off, CHUNKS), "two hours without the watch");
        let mut s = standin(garmin(worn));
        s.sign_in_with::<Garmin>("en", None, &[("token", KEY)]);
        s.memo = Some(r#"{"f":true}"#.to_string());
        s.asked.clear();
        assert_eq!(s.refresh::<Garmin>("en")["readings"][0]["covered"], true);
        assert!(s.asked[0].url.contains("startDate=2026-12-01"), "{}", s.asked[0].url);
        s.refresh::<Garmin>("en");
        assert!(s.asked[1].url.contains("startDate=2026-12-26"), "then two days back: {}", s.asked[1].url);
    }

    /// Out of bounds: Garmin's negative codes and levels past 100 left out; a
    /// night with a gap of two hours, or put on at waking, not covered; a day
    /// that is none left out; a day twice, the last.
    #[test]
    fn the_series_is_read_in_its_bounds() {
        let start = NOW - 8 * 3600;
        let mut points: Vec<Value> = (0..=96).filter(|i| !(30..54).contains(i)).map(|i| json!([(start + i * 300) * 1000, 20 + i / 4])).collect();
        points.push(json!([(start + 97 * 300) * 1000, -2]));
        points.push(json!([(start + 98 * 300) * 1000, 140]));
        let gap = reading_of(&json!({ "date": "2026-12-28", "bodyBatteryValuesArray": points }), NOW).unwrap();
        assert_eq!((gap.morning, gap.highest, gap.lowest, gap.covered), (Some(44), Some(44), Some(20), false), "a gap of two hours");
        let put_on: Vec<Value> = (0..12).map(|i| json!([(NOW - 3600 + i * 300) * 1000, 50])).collect();
        assert!(!reading_of(&json!({ "date": "2026-12-28", "bodyBatteryValuesArray": put_on }), NOW).unwrap().covered, "put on at waking");
        let described = json!([(NOW - 600) * 1000, "MEASURED", 33, 2.0]);
        assert_eq!(reading_of(&json!({ "date": "2026-12-28", "bodyBatteryValuesArray": [described] }), NOW).unwrap().morning, Some(33), "a point with its status");
        assert!(reading_of(&json!({ "date": "2026-02-30" }), NOW).is_none());
        let twice = readings_of(&json!([{ "date": "2026-12-28", "charged": 5 }, { "date": "2026-12-28", "charged": 9 }]), NOW);
        assert_eq!((twice.len(), twice[0].charged), (1, Some(9)));
        assert_eq!(reading_of(&json!({ "date": "2026-12-28", "charged": 300 }), NOW).unwrap().charged, None);
    }

    /// Garmin's refusals: a token refused is exchanged once again, then the
    /// sign-in is said ended; 429 asks nothing more for six hours, the
    /// renewal still handed; an end day refused is asked again up to today.
    #[test]
    fn garmin_s_refusals() {
        let g = garmin(json!([night("2026-12-28", NOW - 8 * 3600 - 1800, 10, 38)]));
        let mut s = standin(g.clone());
        s.sign_in_with::<Garmin>("en", None, &[("token", KEY)]);
        g.borrow_mut().report_status = vec![400];
        s.asked.clear();
        let reply = s.refresh::<Garmin>("en");
        assert!(reply["problem"].is_null() && reply["readings"].as_array().is_some_and(|r| r.len() == 1), "{reply}");
        assert!(s.asked[1].url.ends_with("endDate=2026-12-28&chunks=48"), "{}", s.asked[1].url);
        g.borrow_mut().report_status = vec![401, 401];
        let reply = s.refresh::<Garmin>("en");
        assert_eq!(reply["problem"]["kind"], "sign-in", "{reply}");
        g.borrow_mut().report_status = vec![429];
        let reply = s.refresh::<Garmin>("en");
        assert_eq!(reply["problem"]["kind"], "unreachable");
        s.asked.clear();
        let reply = s.refresh::<Garmin>("en");
        assert!(s.asked.is_empty() && reply["tasks"][0]["items"][0]["id"].is_string(), "nothing asked while waiting: {reply}");
        s.now += WAIT + 1;
        let reply = s.refresh::<Garmin>("en");
        assert!(reply["problem"].is_null(), "{reply}");
        // No key kept on the device.
        let mut none = standin(garmin(json!([])));
        assert_eq!(none.refresh::<Garmin>("en")["problem"]["kind"], "sign-in");
    }

    /// The token's answer in each shape Garmin may give it; a day's text.
    #[test]
    fn the_token_and_the_days_read() {
        assert_eq!(token_of(r#"{"access_token":"abc","expires_in":3600}"#), Some(("abc".into(), 3600)));
        assert_eq!(token_of(r#"{"accessToken":"abc"}"#), Some(("abc".into(), DAY)));
        assert_eq!(token_of("abc"), Some(("abc".into(), DAY)));
        assert_eq!(token_of("{}"), None);
        assert_eq!(day_text(0), "1970-01-01");
        assert_eq!(day_text(NOW.div_euclid(DAY)), "2026-12-28");
        assert_eq!(instant_text(NOW), "2026-12-28T07:30:00Z");
        assert_eq!(day_text(11_016), "2000-02-29");
    }
}
