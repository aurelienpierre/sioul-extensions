// SPDX-License-Identifier: GPL-3.0-or-later

//! The extension against recorded answers only, never a real platform: the
//! answers in `tests/recorded/` are written from the field names the
//! community clients read (TS `models/`, HA `api.py`), with invented people,
//! schools and platform (`platforms::EXAMPLE`, which exists in the tests'
//! builds alone: this file is the crate's own `mod recorded`). The stand-in
//! host answers only the hosts the repository's manifest names, and the
//! invented platform's, as Sioul does.

use serde_json::{Value, json};
use sioul_extension::standin::StandIn;
use sioul_extension::{Answer, Request, SignIn, run};
use crate::{CLIENT_SECRET, MOST_ASKS, RETURN, Skolengo, account_hash, holidays};
use std::cell::RefCell;
use std::rc::Rc;

/// 2026-11-18T10:00:00Z, a Wednesday.
const NOW: i64 = 1_794_996_000;
const ALEX: &str = "ESKO-P-00000000-0000-4000-8000-000000000001";
const SAM: &str = "ESKO-P-00000000-0000-4000-8000-000000000002";
const SCHOOL_B: &str = "SKO-E-00000000-0000-4000-8000-00000000000b";

fn recorded(name: &str) -> String {
    std::fs::read_to_string(format!("{}/tests/recorded/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

/// The hosts the repository's manifest names for this extension.
fn manifest_hosts() -> Vec<String> {
    let manifest = std::fs::read_to_string(format!("{}/../manifest.toml", env!("CARGO_MANIFEST_DIR"))).unwrap();
    let list = manifest.split("hosts = [").nth(1).unwrap().split(']').next().unwrap();
    list.split(',').map(|h| h.trim().trim_matches('"').to_string()).filter(|h| !h.is_empty()).collect()
}

/// What the platform answers, as recorded; what each test changes.
#[derive(Clone)]
struct Platform {
    /// The renewal: the answer's file and its status.
    renewal: (u16, &'static str),
    /// The gateway answers 401 to this many requests first.
    refuse_first: usize,
    /// A day whose ranges answer 500 for Alex.
    bad_day: Option<&'static str>,
    /// The gateway answers 429 (`Retry-After: 120`) from this request of `/agendas` on.
    wait_from: Option<usize>,
    /// What the Ministry's open data answers.
    ministry: u16,
}

impl Default for Platform {
    fn default() -> Self {
        Self { renewal: (200, "token-renewed.json"), refuse_first: 0, bad_day: Some("2026-11-20"), wait_from: None, ministry: 200 }
    }
}

/// The user of the sign-in kept, as `signed_in` keeps it.
const USER: &str = "ESKO-U-00000000-0000-4000-8000-0000000000aa";

/// A memo whose far weeks were read `ago` seconds before `NOW`.
fn memo_read(ago: i64) -> String {
    json!({ "v": 1, "account": account_hash(USER), "whole": NOW - ago, "wait": 0 }).to_string()
}

fn param(url: &str, name: &str) -> String {
    sioul_extension::url::query_value(url, name).unwrap_or_default()
}

/// A JSON:API document of the days of `file` from `from` to `until`, as the gateway gives a range.
fn days(file: &str, from: &str, until: &str) -> String {
    let mut document: Value = serde_json::from_str(&recorded(file)).unwrap();
    let kept: Vec<Value> = document["data"].as_array().unwrap().iter().filter(|d| d["attributes"]["date"].as_str().is_some_and(|date| date >= from && date <= until)).cloned().collect();
    document["data"] = Value::Array(kept);
    document.to_string()
}

fn web(platform: Platform) -> impl FnMut(&Request) -> Answer {
    let refused = Rc::new(RefCell::new(platform.refuse_first));
    let agendas = Rc::new(RefCell::new(0usize));
    move |request: &Request| {
        let url = request.url.as_str();
        if let Some(query) = url.strip_prefix(&format!("{}?", holidays::RECORDS)) {
            let filter = param(url, "where");
            assert!(!query.contains("key") && request.headers.iter().all(|(n, _)| !n.eq_ignore_ascii_case("Authorization")), "a public request, keyless");
            for (location, file) in [("Toulouse", "calendrier-toulouse-2026-2027.json"), ("Bordeaux", "calendrier-bordeaux-2026-2027.json")] {
                if filter == format!("location=\"{location}\" and annee_scolaire=\"2026-2027\"") {
                    return Answer::new(platform.ministry, if platform.ministry == 200 { recorded(file) } else { String::new() });
                }
            }
            panic!("not recorded: {filter}");
        }
        let header = |name: &str| request.headers.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.clone()).unwrap_or_default();
        if url == "https://sso.example.org/oidc/.well-known" {
            return Answer::new(200, recorded("discovery.json"));
        }
        if url == "https://sso.example.org/oidc/token" {
            let body = request.body.clone().unwrap_or_default();
            assert!(body.contains(&format!("client_secret={CLIENT_SECRET}")), "{body}");
            if body.contains("grant_type=authorization_code") {
                assert!(body.contains("code=OC-0000-recorded") && body.contains("redirect_uri=skoapp-prod%3A%2F%2Fsign-in-callback"), "{body}");
                return Answer::new(200, recorded("token-code.json"));
            }
            assert!(body.contains("grant_type=refresh_token"), "{body}");
            return Answer::new(platform.renewal.0, recorded(platform.renewal.1));
        }
        let api = url.strip_prefix("https://api.skolengo.com/api/v1/bff-sko-app").expect("only the gateway is asked");
        assert_eq!(header("X-Skolengo-Ems-Code"), "example");
        assert_eq!(header("X-Skolengo-Date-Format"), "utc");
        if *refused.borrow() > 0 {
            *refused.borrow_mut() -= 1;
            return Answer::new(401, "");
        }
        let token = header("Authorization");
        assert!(token == "Bearer AT-first-0000000000000000" || token == "Bearer AT-renewed-00000000000000" || token == "Bearer AT-kept-000000000000000", "{token}");
        if api.starts_with("/users-info/ESKO-U-00000000-0000-4000-8000-0000000000aa?") {
            assert!(param(url, "include").contains("students.school"));
            return Answer::new(200, recorded("users-info-parent.json"));
        }
        if api.starts_with("/agendas?") {
            assert!(!url.contains("page%5B"), "no page parameter (HA api.py:1147-1157)");
            let (pupil, from, until) = (param(url, "filter[student.id]"), param(url, "filter[date][GE]"), param(url, "filter[date][LE]"));
            assert!(from <= until && until.as_str() <= "2027-07-10" && from.as_str() >= "2026-09-01", "{from}..{until}");
            *agendas.borrow_mut() += 1;
            if platform.wait_from.is_some_and(|n| *agendas.borrow() >= n) {
                return Answer { status: 429, headers: vec![("retry-after".into(), "120".into())], body: String::new() };
            }
            if pupil == ALEX {
                if platform.bad_day.is_some_and(|bad| from.as_str() <= bad && bad <= until.as_str()) {
                    return Answer::new(500, "{\"errors\":[{\"status\":\"500\"}]}");
                }
                return Answer::new(200, days("agendas-alex.json", &from, &until));
            }
            assert_eq!(pupil, SAM);
            assert_eq!(header("X-Skolengo-School-Id"), SCHOOL_B, "each pupil's own school");
            return Answer::new(200, days("agendas-sam.json", &from, &until));
        }
        panic!("not recorded: {url}");
    }
}

fn stand_in(platform: Platform) -> StandIn {
    let mut host = StandIn::new(NOW);
    host.hosts = manifest_hosts();
    host.hosts.push("sso.example.org".into());
    host.web = Box::new(web(platform));
    host
}

fn call(host: &mut StandIn, text: Value) -> Value {
    serde_json::from_str(&run::<Skolengo>(host, text.to_string().as_bytes())).unwrap()
}

/// A sign-in kept, as `sign-in` keeps it; the access token's end is `expires`.
fn signed_in(host: &mut StandIn, expires: i64) {
    host.secret = Some(
        json!({
            "platform": "example",
            "token_endpoint": "https://sso.example.org/oidc/token",
            "refresh": "RT-kept-000000000000000",
            "sub": USER,
            "access": "AT-kept-000000000000000",
            "expires": expires
        })
        .to_string(),
    );
}

#[test]
fn the_sign_in_s_steps() {
    let mut host = stand_in(Platform::default());
    // First the platforms, each by its code.
    let reply = call(&mut host, json!({ "interface": 1, "call": "sign-in", "lang": "fr", "choice": null }));
    let choices = reply["choose"].as_array().unwrap();
    assert_eq!(choices.len(), 19);
    assert!(choices.iter().all(|c| c["id"].as_str().is_some_and(|i| !i.is_empty()) && c["name"].as_str().is_some_and(|n| !n.is_empty())));
    // Then the platform's page, and its return with the state the page was opened with.
    host.page = Some(Box::new(|open: &str| SignIn::Returned(format!("{RETURN}?code=OC-0000-recorded&state={}", param(open, "state")))));
    let reply = call(&mut host, json!({ "interface": 1, "call": "sign-in", "lang": "fr", "choice": "example" }));
    assert_eq!(reply, json!({ "signed_in": true }), "{:?}", host.log);
    let (open, watch) = &host.opened[0];
    assert_eq!(watch, RETURN);
    assert!(open.starts_with("https://sso.example.org/oidc/authorize?response_type=code&client_id=SkoApp.Prod.0d349217"), "{open}");
    assert!(open.contains("redirect_uri=skoapp-prod%3A%2F%2Fsign-in-callback") && !open.contains("code_challenge"), "{open}");
    assert!(open.contains("scope=openid+profile+email&"), "the scopes the platform lists among HA's: {open}");
    // E1: a state that cannot be guessed (the review's scratch test), another at each sign-in.
    let state = param(open, "state");
    assert!(state.len() >= 22 && state != format!("sioul-{NOW}"), "a state that cannot be guessed: {state}");
    host.page = Some(Box::new(|_: &str| SignIn::Cancelled));
    call(&mut host, json!({ "interface": 1, "call": "sign-in", "choice": "example" }));
    let other = param(&host.opened[1].0, "state");
    assert!(other.len() >= 22 && other != state, "a second sign-in at the same second sends another state: {other}");
    let kept: Value = serde_json::from_str(host.secret.as_deref().unwrap()).unwrap();
    assert_eq!((kept["platform"].as_str(), kept["refresh"].as_str(), kept["sub"].as_str()), (Some("example"), Some("RT-first-0000000000000000"), Some("ESKO-U-00000000-0000-4000-8000-0000000000aa")));
    assert_eq!(kept["expires"], NOW + 86_400);
    for secret in ["OC-0000-recorded", "RT-first-0000000000000000", "AT-first-0000000000000000"] {
        assert!(!host.log_shows(secret), "{secret} in {:?}", host.log);
    }
    // A return with another state, or none at all, keeps nothing new.
    let mut host = stand_in(Platform::default());
    host.sign_in = Some(SignIn::Returned(format!("{RETURN}?code=OC-0000-recorded&state=sioul-1")));
    let reply = call(&mut host, json!({ "interface": 1, "call": "sign-in", "choice": "example" }));
    assert_eq!(reply["problem"]["kind"], "sign-in");
    assert_eq!(host.secret, None);
    host.sign_in = Some(SignIn::Cancelled);
    let reply = call(&mut host, json!({ "interface": 1, "call": "sign-in", "choice": "example" }));
    assert_eq!(reply, json!({ "cancelled": true }));
    assert_eq!(host.secret, None);
}

#[test]
fn a_refresh_brings_one_agenda_per_child() {
    let mut host = stand_in(Platform::default());
    signed_in(&mut host, NOW + 3_600);
    let reply = call(&mut host, json!({ "interface": 1, "call": "refresh", "lang": "en", "memo": memo_read(3_600) }));
    assert_eq!(reply["problem"], Value::Null, "{:?}", host.log);
    let agendas = reply["agendas"].as_array().unwrap();
    assert_eq!(agendas.len(), 4, "two timetables, then each school's holidays");
    assert_eq!((agendas[0]["id"].as_str(), agendas[0]["name"].as_str()), (Some("esko-p-00000000-0000-4000-8000-000000000001"), Some("Timetable: Alex")));
    assert_eq!((agendas[1]["id"].as_str(), agendas[1]["name"].as_str()), (Some("esko-p-00000000-0000-4000-8000-000000000002"), Some("Timetable: Sam")));
    let sam = agendas[1]["calendar"].as_str().unwrap();
    assert!(sam.contains("UID:L-S1@skolengo\r\n") && sam.contains("LOCATION:Labo 2\r\n") && !sam.contains("L-A1"), "{sam}");
    // A week back, four ahead, fifteen days a request: three requests a pupil when no day fails.
    let asked_sam = host.asked.iter().filter(|r| r.url.contains("ESKO-P-00000000-0000-4000-8000-000000000002")).count();
    assert_eq!(asked_sam, 3);
    // Nothing renewed: the access token kept was still good.
    assert!(!host.asked.iter().any(|r| r.url.ends_with("/oidc/token")));
    // In French, the names too.
    let reply = call(&mut host, json!({ "interface": 1, "call": "refresh", "lang": "fr", "memo": memo_read(3_600) }));
    assert_eq!(reply["agendas"][1]["name"], "Emploi du temps\u{202f}: Sam");
}

#[test]
fn a_lesson_is_an_event_and_a_cancelled_one_cancelled() {
    let mut host = stand_in(Platform::default());
    signed_in(&mut host, NOW + 3_600);
    let reply = call(&mut host, json!({ "interface": 1, "call": "refresh", "lang": "en" }));
    let alex = reply["agendas"][0]["calendar"].as_str().unwrap().replace("\r\n ", "");
    let event = |uid: &str| alex.split("BEGIN:VEVENT\r\n").find(|e| e.starts_with(&format!("UID:{uid}@skolengo"))).unwrap_or_else(|| panic!("{uid} in {alex}")).to_string();
    let maths = event("L-A1");
    for line in ["DTSTART:20261119T080000Z", "DTEND:20261119T090000Z", "SUMMARY:Mathématiques", "LOCATION:B12", "DESCRIPTION:M. Jean Exemple", "STATUS:CONFIRMED", "TRANSP:TRANSPARENT"] {
        assert!(maths.contains(&format!("{line}\r\n")), "{line} in {maths}");
    }
    let history = event("L-A2");
    assert!(history.contains("STATUS:CANCELLED\r\n") && history.contains("SUMMARY:Histoire-géographie\r\n"), "{history}");
    // Kept, said cancelled: the agenda never asks Sioul to take its cancelled events out
    // (`cancelled` absent reads "keep", docs/extensions.md), and the event stays free.
    assert!(history.contains("TRANSP:TRANSPARENT\r\n"), "{history}");
    assert_eq!(reply["agendas"][0].get("cancelled"), None);
    // No category of its own: Sioul adds the extension's name, and its other marks.
    assert!(!alex.contains("CATEGORIES"), "{alex}");
    assert!(event("L-A4").contains("DESCRIPTION:M. Jean Exemple\r\n") && !event("L-A4").contains("LOCATION:"));
    // The same answers make the same bytes: nothing to write on the next refresh.
    let again = call(&mut host, json!({ "interface": 1, "call": "refresh", "lang": "en" }));
    assert_eq!(again["agendas"][0]["calendar"], reply["agendas"][0]["calendar"]);
}

#[test]
fn a_day_answering_500_keeps_what_it_had() {
    let mut host = stand_in(Platform::default());
    signed_in(&mut host, NOW + 3_600);
    let reply = call(&mut host, json!({ "interface": 1, "call": "refresh", "lang": "en", "memo": memo_read(3_600) }));
    assert_eq!(reply["problem"], Value::Null);
    let alex = &reply["agendas"][0];
    // 20 November alone, in Paris's day: what Sioul had there stays.
    assert_eq!(alex["unread"], json!([{ "from": "2026-11-19T23:00:00Z", "until": "2026-11-20T23:00:00Z" }]));
    // The days asked, a week back and four ahead, in Paris's days: Sioul removes a lesson of them
    // it no longer finds, the unread day aside.
    assert_eq!(alex["period"], json!({ "from": "2026-11-10T23:00:00Z", "until": "2026-12-16T23:00:00Z" }));
    let calendar = alex["calendar"].as_str().unwrap();
    assert!(calendar.contains("UID:L-A1@skolengo") && calendar.contains("UID:L-A4@skolengo") && !calendar.contains("UID:L-A3@skolengo"));
    assert!(host.log.iter().any(|l| l.contains("500 for 2026-11-20 alone")), "{:?}", host.log);
    assert_eq!(reply["agendas"][1]["unread"], json!([]), "the other child's days were all read");
    // Every day failing: no agenda for that child (the last copy stays whole), a problem said.
    let mut host = stand_in(Platform { bad_day: None, ..Platform::default() });
    signed_in(&mut host, NOW + 3_600);
    host.web = Box::new({
        let mut inner = web(Platform::default());
        move |request: &Request| if request.url.contains("ESKO-P-00000000-0000-4000-8000-000000000001") { Answer::new(500, "") } else { inner(request) }
    });
    let reply = call(&mut host, json!({ "interface": 1, "call": "refresh", "lang": "en", "memo": memo_read(3_600) }));
    assert_eq!(reply["agendas"].as_array().unwrap().iter().filter(|a| a["name"].as_str().unwrap().starts_with("Timetable")).count(), 1);
    assert_eq!(reply["agendas"][0]["name"], "Timetable: Sam");
    assert_eq!(reply["problem"]["kind"], "unreachable");
    assert!(host.asked.len() < 40, "the halvings are capped: {}", host.asked.len());
}

#[test]
fn a_renewal_keeps_the_new_tokens() {
    // The access token kept has ended: renewed first, the new refresh token kept.
    let mut host = stand_in(Platform::default());
    signed_in(&mut host, NOW - 10);
    let reply = call(&mut host, json!({ "interface": 1, "call": "refresh", "lang": "en" }));
    assert_eq!(reply["problem"], Value::Null, "{:?}", host.log);
    assert_eq!(reply["agendas"].as_array().unwrap().iter().filter(|a| a["id"].as_str().unwrap().starts_with("esko-")).count(), 2);
    let renewal = host.asked.iter().find(|r| r.url.ends_with("/oidc/token")).unwrap();
    assert!(renewal.body.as_deref().unwrap().contains("refresh_token=RT-kept-000000000000000"));
    let kept: Value = serde_json::from_str(host.secret.as_deref().unwrap()).unwrap();
    assert_eq!((kept["refresh"].as_str(), kept["access"].as_str()), (Some("RT-renewed-00000000000000"), Some("AT-renewed-00000000000000")));
    assert_eq!(kept["expires"], NOW + 86_400);
    for secret in ["RT-kept-000000000000000", "RT-renewed-00000000000000", "AT-renewed-00000000000000"] {
        assert!(!host.log_shows(secret), "{secret}");
    }
    // A token the gateway refuses (401) is renewed once, and the request asked again.
    let mut host = stand_in(Platform { refuse_first: 1, ..Platform::default() });
    signed_in(&mut host, NOW + 3_600);
    let reply = call(&mut host, json!({ "interface": 1, "call": "refresh", "lang": "en" }));
    assert_eq!(reply["problem"], Value::Null, "{:?}", host.log);
    assert_eq!(host.asked.iter().filter(|r| r.url.ends_with("/oidc/token")).count(), 1);
}

#[test]
fn a_refused_token_asks_to_sign_in_again() {
    let mut host = stand_in(Platform { renewal: (400, "token-refused.json"), ..Platform::default() });
    signed_in(&mut host, NOW - 10);
    let before = host.secret.clone();
    let reply = call(&mut host, json!({ "interface": 1, "call": "refresh", "lang": "en" }));
    assert_eq!(reply["problem"]["kind"], "sign-in");
    assert_eq!(reply["agendas"], json!([]), "nothing replaced");
    assert_eq!(host.secret, before, "the sign-in kept is left for the person to renew");
    // The gateway refusing even the renewed token: the same.
    let mut host = stand_in(Platform { refuse_first: 5, ..Platform::default() });
    signed_in(&mut host, NOW + 3_600);
    let reply = call(&mut host, json!({ "interface": 1, "call": "refresh", "lang": "en" }));
    assert_eq!(reply["problem"]["kind"], "sign-in");
    // No sign-in kept at all.
    let mut host = stand_in(Platform::default());
    let reply = call(&mut host, json!({ "interface": 1, "call": "refresh", "lang": "en" }));
    assert_eq!(reply["problem"]["kind"], "sign-in");
    assert!(host.asked.is_empty());
}

#[test]
fn a_school_that_does_not_subscribe_is_said_refused() {
    let mut host = stand_in(Platform::default());
    signed_in(&mut host, NOW + 3_600);
    host.web = Box::new(|_| Answer::new(403, recorded("refusal-not-subscribed.json")));
    let reply = call(&mut host, json!({ "interface": 1, "call": "refresh", "lang": "en" }));
    assert_eq!(reply["problem"]["kind"], "refused");
    assert!(reply["problem"]["detail"].as_str().unwrap().contains("SKO_APP_NOT_SUBSCRIBED"));
}

#[test]
fn every_request_goes_to_a_host_the_manifest_names() {
    let mut host = stand_in(Platform::default());
    signed_in(&mut host, NOW - 10);
    call(&mut host, json!({ "interface": 1, "call": "refresh", "lang": "en" }));
    host.sign_in = Some(SignIn::Returned(format!("{RETURN}?code=OC-0000-recorded&state=sioul-{NOW}")));
    call(&mut host, json!({ "interface": 1, "call": "sign-in", "choice": "example" }));
    // The manifest's hosts, and the invented platform's (which only the tests know).
    let mut hosts = manifest_hosts();
    hosts.push("sso.example.org".into());
    assert!(!host.asked.is_empty());
    for request in &host.asked {
        let named = sioul_extension::url::https_host(&request.url).unwrap();
        assert!(hosts.contains(&named), "{named}");
    }
    // And every real platform's sign-in service is named in the manifest.
    let hosts = manifest_hosts();
    for platform in crate::platforms::PLATFORMS {
        assert!(hosts.contains(&sioul_extension::url::https_host(platform.discovery).unwrap()), "{}", platform.code);
    }
}

/// The `/agendas` ranges asked for one pupil, in order.
fn ranges_of(host: &StandIn, pupil: &str) -> Vec<(String, String)> {
    host.asked.iter().filter(|r| r.url.contains("/agendas?") && param(&r.url, "filter[student.id]") == pupil).map(|r| (param(&r.url, "filter[date][GE]"), param(&r.url, "filter[date][LE]"))).collect()
}

#[test]
fn the_whole_year_once_a_day_the_near_weeks_at_each_refresh() {
    let mut host = stand_in(Platform { bad_day: None, ..Platform::default() });
    signed_in(&mut host, NOW + 86_400);
    // No memo yet (a first run): the whole year.
    let reply = call(&mut host, json!({ "interface": 1, "call": "refresh", "lang": "en", "memo": null }));
    assert_eq!(reply["problem"], Value::Null, "{:?}", host.log);
    let alex = ranges_of(&host, ALEX);
    // The near weeks first (a week back, four ahead), then 1 September to the day before Toulouse's
    // summer holidays (the departure, Saturday 3 July 2027, is still a class day).
    assert_eq!(alex[0], ("2026-11-11".into(), "2026-11-25".into()));
    assert_eq!(alex.iter().map(|r| r.0.as_str()).min(), Some("2026-09-01"));
    assert_eq!(alex.iter().map(|r| r.1.as_str()).max(), Some("2027-07-03"));
    // Every day once: fifteen days a request, none asked twice.
    let days: usize = alex.iter().map(|(a, b)| (b.parse::<jiff::civil::Date>().unwrap() - a.parse::<jiff::civil::Date>().unwrap()).get_days() as usize + 1).sum();
    assert_eq!(days, 306, "1 September 2026 to 3 July 2027");
    assert_eq!(alex.len(), 22, "3 near, 19 far: {alex:?}");
    // Sam's school is in Bordeaux: the same summer, its own académie asked.
    assert_eq!(ranges_of(&host, SAM).iter().map(|r| r.1.as_str()).max(), Some("2027-07-03"));
    let period = &reply["agendas"][0]["period"];
    assert_eq!(period, &json!({ "from": "2026-08-31T22:00:00Z", "until": "2027-07-03T22:00:00Z" }));
    assert_eq!(reply["agendas"][0]["unread"], json!([]));
    // The requests of a whole year: the account, two académies' holidays, 22 ranges a pupil.
    assert_eq!(host.asked.len(), 1 + 2 + 44);
    let memo: Value = serde_json::from_str(reply["memo"].as_str().unwrap()).unwrap();
    assert_eq!((memo["whole"].as_i64(), memo["account"].as_str()), (Some(NOW), Some(account_hash(USER).as_str())));
    assert!(!reply["memo"].as_str().unwrap().contains(USER), "the memo names no account");
    // The next refresh, three hours later, with that memo: the near weeks alone, the holidays kept.
    let memo = reply["memo"].as_str().unwrap().to_string();
    host.asked.clear();
    host.now = NOW + 3 * 3_600;
    let again = call(&mut host, json!({ "interface": 1, "call": "refresh", "lang": "en", "memo": memo }));
    assert_eq!(again["problem"], Value::Null, "{:?}", host.log);
    assert_eq!(host.asked.len(), 1 + 3 + 3, "the account and three ranges a pupil: {:?}", host.asked.iter().map(|r| &r.url).collect::<Vec<_>>());
    assert!(!host.asked.iter().any(|r| r.url.starts_with(holidays::RECORDS)));
    assert_eq!(again["agendas"][0]["period"], json!({ "from": "2026-11-10T23:00:00Z", "until": "2026-12-16T23:00:00Z" }), "only the near weeks: the far ones keep what they had");
    assert_eq!(again["agendas"][2]["calendar"], reply["agendas"][2]["calendar"], "the holidays from the memo, the same bytes");
    // A day later: the whole year again.
    let memo = again["memo"].as_str().unwrap().to_string();
    host.asked.clear();
    host.now = NOW + 22 * 3_600;
    call(&mut host, json!({ "interface": 1, "call": "refresh", "lang": "en", "memo": memo }));
    assert_eq!(ranges_of(&host, ALEX).len(), 22);
    // Another account's memo is no memo.
    let foreign = json!({ "v": 1, "account": account_hash("ESKO-U-other"), "whole": NOW, "wait": NOW + 9_999 }).to_string();
    host.asked.clear();
    host.now = NOW;
    call(&mut host, json!({ "interface": 1, "call": "refresh", "lang": "en", "memo": foreign }));
    assert_eq!(ranges_of(&host, ALEX).len(), 22, "read whole, its wait not taken");
    // A Sioul that keeps no memo (before 3 December 2026: no key `memo` in its call) would ask
    // the whole year at every refresh: the near weeks alone, as Skolengo 0.1.0 read them.
    host.asked.clear();
    let old = call(&mut host, json!({ "interface": 1, "call": "refresh", "lang": "en" }));
    assert_eq!(old["problem"], Value::Null, "{:?}", host.log);
    assert_eq!(ranges_of(&host, ALEX).len(), 3);
    assert_eq!(old["agendas"][0]["period"], json!({ "from": "2026-11-10T23:00:00Z", "until": "2026-12-16T23:00:00Z" }));
    assert!(old["agendas"].as_array().unwrap().iter().any(|a| a["id"] == "holidays-toulouse"), "the holidays all the same");
}

#[test]
fn each_school_s_holidays_come_as_free_whole_days() {
    let mut host = stand_in(Platform::default());
    signed_in(&mut host, NOW + 3_600);
    let reply = call(&mut host, json!({ "interface": 1, "call": "refresh", "lang": "fr", "memo": memo_read(3_600) }));
    let by_id = |reply: &Value, id: &str| reply["agendas"].as_array().unwrap().iter().find(|a| a["id"] == id).cloned().unwrap_or_else(|| panic!("{id} in {reply}"));
    let toulouse = &by_id(&reply, "holidays-toulouse");
    assert_eq!((toulouse["name"].as_str(), toulouse["busy"].as_bool()), (Some("Vacances scolaires\u{202f}: Toulouse"), Some(false)));
    assert_eq!(by_id(&reply, "holidays-bordeaux")["name"], "Vacances scolaires\u{202f}: Bordeaux");
    let calendar = toulouse["calendar"].as_str().unwrap().replace("\r\n ", "");
    assert_eq!(calendar.matches("BEGIN:VEVENT").count(), 6, "the teachers' summer left out: {calendar}");
    let christmas = calendar.split("BEGIN:VEVENT\r\n").find(|e| e.contains("SUMMARY:Vacances de Noël")).unwrap();
    // Departure Saturday 19 December after class, classes resume Monday 4 January.
    for line in ["DTSTART;VALUE=DATE:20261220", "DTEND;VALUE=DATE:20270104", "STATUS:CONFIRMED", "TRANSP:TRANSPARENT", "CATEGORIES:Vacances scolaires"] {
        assert!(christmas.contains(&format!("{line}\r\n")), "{line} in {christmas}");
    }
    let bridge = calendar.split("BEGIN:VEVENT\r\n").find(|e| e.contains("SUMMARY:Pont de l'Ascension")).unwrap();
    assert!(bridge.contains("DTSTART;VALUE=DATE:20270507\r\n") && bridge.contains("DTEND;VALUE=DATE:20270508\r\n"), "{bridge}");
    // The holidays read, all of them: what Sioul held there and no longer finds goes.
    assert_eq!(toulouse["period"], json!({ "from": "2026-10-17T22:00:00Z", "until": "2027-09-01T22:00:00Z" }));
    // In English, the usual names in English.
    let reply = call(&mut host, json!({ "interface": 1, "call": "refresh", "lang": "en", "memo": memo_read(3_600) }));
    let toulouse = by_id(&reply, "holidays-toulouse");
    let calendar = toulouse["calendar"].as_str().unwrap().replace("\r\n ", "");
    assert!(calendar.contains("SUMMARY:Christmas holidays\r\n") && calendar.contains("CATEGORIES:School holidays\r\n"), "{calendar}");
    assert_eq!(toulouse["name"], "School holidays: Toulouse");
}

#[test]
fn holidays_unreachable_keep_the_last_read_and_never_empty_a_calendar() {
    let mut host = stand_in(Platform { ministry: 503, ..Platform::default() });
    signed_in(&mut host, NOW + 3_600);
    // Never read on this device: no agenda of holidays at all, the timetables as usual, no problem.
    let reply = call(&mut host, json!({ "interface": 1, "call": "refresh", "lang": "en", "memo": memo_read(3_600) }));
    assert_eq!(reply["problem"], Value::Null, "{:?}", host.log);
    assert_eq!(reply["agendas"].as_array().unwrap().len(), 2);
    assert!(host.log.iter().any(|l| l.contains("holidays of Toulouse, 2026-2027: answered 503")), "{:?}", host.log);
    // Read a month and more ago: asked again, and the last read handed back when it fails.
    let mut host = stand_in(Platform::default());
    signed_in(&mut host, NOW + 3_600);
    let first = call(&mut host, json!({ "interface": 1, "call": "refresh", "lang": "en", "memo": memo_read(3_600) }));
    let memo = first["memo"].as_str().unwrap().to_string();
    let mut host = stand_in(Platform { ministry: 500, ..Platform::default() });
    signed_in(&mut host, NOW + 3_600);
    host.now = NOW + 31 * 86_400;
    let later = call(&mut host, json!({ "interface": 1, "call": "refresh", "lang": "en", "memo": memo }));
    assert_eq!(host.asked.iter().filter(|r| r.url.starts_with(holidays::RECORDS)).count(), 2);
    assert_eq!(later["agendas"][2]["calendar"], first["agendas"][2]["calendar"]);
}

#[test]
fn a_server_asking_to_wait_is_left_alone() {
    let mut host = stand_in(Platform { bad_day: None, wait_from: Some(5), ..Platform::default() });
    signed_in(&mut host, NOW + 3_600);
    let reply = call(&mut host, json!({ "interface": 1, "call": "refresh", "lang": "en", "memo": null }));
    // The fifth range answered 429: nothing more asked of the gateway, the rest unread, said.
    assert_eq!(host.asked.iter().filter(|r| r.url.contains("/agendas?")).count(), 5);
    assert_eq!(reply["problem"]["kind"], "unreachable");
    let alex = &reply["agendas"][0];
    assert_eq!(alex["period"], json!({ "from": "2026-08-31T22:00:00Z", "until": "2027-07-03T22:00:00Z" }));
    assert!(alex["unread"].as_array().unwrap().len() >= 10, "the far days not asked keep what they had: {}", alex["unread"]);
    let sam = reply["agendas"][1]["unread"].as_array().unwrap();
    assert!(sam.len() >= 9, "Sam's far days, in periods of 31 days at most: {sam:?}");
    // Its wait kept: a refresh before its end asks nothing; the whole year still due after it.
    let memo: Value = serde_json::from_str(reply["memo"].as_str().unwrap()).unwrap();
    assert_eq!((memo["wait"].as_i64(), memo["whole"].as_i64()), (Some(NOW + 120), Some(0)));
    host.asked.clear();
    host.now = NOW + 60;
    let soon = call(&mut host, json!({ "interface": 1, "call": "refresh", "lang": "en", "memo": reply["memo"] }));
    assert!(host.asked.is_empty());
    assert_eq!((soon["problem"]["kind"].as_str(), soon.get("memo")), (Some("unreachable"), None), "the memo left as it is");
}

#[test]
fn a_call_s_requests_spent_leave_the_far_days_unread() {
    // Five pupils at the same school: a whole year is some 105 ranges, more than a call may ask.
    let mut host = stand_in(Platform { bad_day: None, ..Platform::default() });
    signed_in(&mut host, NOW + 3_600);
    let mut users: Value = serde_json::from_str(&recorded("users-info-parent.json")).unwrap();
    let ids: Vec<String> = (3..=7).map(|n| format!("ESKO-P-00000000-0000-4000-8000-00000000000{n}")).collect();
    users["data"]["relationships"]["students"]["data"] = Value::Array(ids.iter().map(|id| json!({ "id": id, "type": "student" })).collect());
    for id in &ids {
        users["included"].as_array_mut().unwrap().push(json!({ "id": id, "type": "student", "attributes": { "firstName": "Pupil" }, "relationships": { "school": { "data": { "id": "SKO-E-00000000-0000-4000-8000-00000000000a", "type": "school" } } } }));
    }
    let users = users.to_string();
    let mut inner = web(Platform { bad_day: None, ..Platform::default() });
    host.web = Box::new(move |request: &Request| {
        if request.url.contains("/users-info/") {
            return Answer::new(200, users.clone());
        }
        if request.url.contains("/agendas?") {
            return Answer::new(200, r#"{"data": []}"#);
        }
        inner(request)
    });
    let reply = call(&mut host, json!({ "interface": 1, "call": "refresh", "lang": "en", "memo": null }));
    assert_eq!(host.asked.len(), MOST_ASKS);
    let agendas = reply["agendas"].as_array().unwrap();
    assert_eq!(agendas.len(), 6, "five timetables and Toulouse's holidays");
    // Every pupil's near weeks were asked first.
    for id in &ids {
        assert!(ranges_of(&host, id).contains(&("2026-11-11".into(), "2026-11-25".into())), "{id}");
    }
    assert_eq!(agendas[0]["unread"], json!([]), "the first pupil's year whole");
    assert!(!agendas[4]["unread"].as_array().unwrap().is_empty(), "the last pupil's far days unread");
    let memo: Value = serde_json::from_str(reply["memo"].as_str().unwrap()).unwrap();
    assert_eq!(memo["whole"], NOW, "read for the day: asking the year at every refresh would spend 90 requests at each");
    assert!(host.log.iter().any(|l| l.contains("requests of a call are spent")), "{:?}", host.log);
    // Three hours later: the near weeks alone, as for any family.
    signed_in(&mut host, NOW + 3 * 86_400);
    host.asked.clear();
    host.now = NOW + 3 * 3_600;
    call(&mut host, json!({ "interface": 1, "call": "refresh", "lang": "en", "memo": reply["memo"] }));
    assert_eq!(host.asked.len(), 1 + 5 * 3, "the account and three ranges a pupil");
    // The next day, the far weeks begin with the second pupil: the first one's wait their turn.
    signed_in(&mut host, NOW + 3 * 86_400);
    host.asked.clear();
    host.now = NOW + 86_400;
    let next = call(&mut host, json!({ "interface": 1, "call": "refresh", "lang": "en", "memo": reply["memo"] }));
    let agendas = next["agendas"].as_array().unwrap();
    assert_eq!(agendas[1]["unread"], json!([]), "the second pupil's year whole");
    assert!(!agendas[0]["unread"].as_array().unwrap().is_empty(), "the first pupil's far days wait a day");
}

/// All the call's requests answered, the last one included: not spent, the
/// year read (1 + 4 × 22 + a renewal = 90 requests).
#[test]
fn a_call_that_uses_its_last_request_is_not_spent() {
    let mut host = stand_in(Platform { bad_day: None, ..Platform::default() });
    signed_in(&mut host, NOW - 10);
    let mut users: Value = serde_json::from_str(&recorded("users-info-parent.json")).unwrap();
    let ids: Vec<String> = (3..=6).map(|n| format!("ESKO-P-00000000-0000-4000-8000-00000000000{n}")).collect();
    users["data"]["relationships"]["students"]["data"] = Value::Array(ids.iter().map(|id| json!({ "id": id, "type": "student" })).collect());
    for id in &ids {
        users["included"].as_array_mut().unwrap().push(json!({ "id": id, "type": "student", "attributes": { "firstName": "Pupil" }, "relationships": { "school": { "data": { "id": "SKO-E-00000000-0000-4000-8000-00000000000a", "type": "school" } } } }));
    }
    let users = users.to_string();
    let mut inner = web(Platform { bad_day: None, ..Platform::default() });
    host.web = Box::new(move |request: &Request| {
        if request.url.contains("/users-info/") {
            return Answer::new(200, users.clone());
        }
        if request.url.contains("/agendas?") {
            return Answer::new(200, r#"{"data": []}"#);
        }
        inner(request)
    });
    // The holidays kept: one renewal, the account, 88 ranges.
    let first = call(&mut host, json!({ "interface": 1, "call": "refresh", "lang": "en", "memo": memo_read(3_600) }));
    let memo: Value = serde_json::from_str(first["memo"].as_str().unwrap()).unwrap();
    let kept = json!({ "v": 1, "account": account_hash(USER), "whole": 0, "wait": 0, "holidays": memo["holidays"] }).to_string();
    signed_in(&mut host, NOW - 10);
    host.asked.clear();
    let reply = call(&mut host, json!({ "interface": 1, "call": "refresh", "lang": "en", "memo": kept }));
    assert_eq!(host.asked.len(), MOST_ASKS, "{:?}", host.log);
    assert!(!host.log.iter().any(|l| l.contains("requests of a call are spent")), "{:?}", host.log);
    assert!(reply["agendas"].as_array().unwrap().iter().all(|a| a["unread"] == json!([])));
}

#[test]
fn days_between_the_year_and_the_near_weeks_are_unread() {
    use jiff::civil::date;
    // Late July: the year ended on 3 July, the near weeks run from the 18th.
    let far = crate::far_ranges((date(2026, 9, 1), date(2027, 7, 3)), (date(2027, 7, 18), date(2027, 8, 22))).unwrap();
    assert_eq!(far, vec![(date(2026, 9, 1), date(2027, 7, 3))]);
    let gaps = crate::gaps(date(2026, 9, 1), date(2027, 8, 22), &[(date(2026, 9, 1), date(2027, 7, 3)), (date(2027, 7, 18), date(2027, 8, 22))]).unwrap();
    assert_eq!(gaps, vec![(date(2027, 7, 4), date(2027, 7, 17))]);
    // The near weeks inside the year: the far ranges on both sides.
    let far = crate::far_ranges((date(2026, 9, 1), date(2027, 7, 3)), (date(2026, 11, 11), date(2026, 12, 16))).unwrap();
    assert_eq!(far, vec![(date(2026, 9, 1), date(2026, 11, 10)), (date(2026, 12, 17), date(2027, 7, 3))]);
    let paris = jiff::tz::db().get("Europe/Paris").unwrap();
    let periods = crate::unread_periods(vec![(date(2027, 1, 1), date(2027, 3, 1)), (date(2027, 1, 5), date(2027, 1, 6))], &paris).unwrap();
    assert_eq!(periods.len(), 2, "60 days in two periods of 31 at most");
    assert_eq!((periods[0].from.as_str(), periods[1].until.as_str()), ("2026-12-31T23:00:00Z", "2027-03-01T23:00:00Z"));
}

/// The summer: every day after the year's last class day answers 500 (HA
/// `coordinator.py:303-309`). The first refresh halves its ranges and finds
/// them; the next ones, until the day's whole read, ask none of them again
/// and bring agendas whose days are all unread, no problem said.
#[test]
fn summer_days_answering_500_are_asked_once_a_day() {
    // 20 July 2027: the near weeks, 13 July to 17 August, all in Toulouse's and Bordeaux's summer.
    const JULY: i64 = 1_816_077_600;
    let mut host = stand_in(Platform { bad_day: None, ..Platform::default() });
    signed_in(&mut host, JULY + 3 * 86_400);
    host.now = JULY;
    let mut inner = web(Platform { bad_day: None, ..Platform::default() });
    host.web = Box::new(move |request: &Request| {
        if request.url.contains("/agendas?") {
            let until = param(&request.url, "filter[date][LE]");
            return if until.as_str() >= "2027-07-04" { Answer::new(500, "{\"errors\":[{\"status\":\"500\"}]}") } else { Answer::new(200, r#"{"data": []}"#) };
        }
        inner(request)
    });
    let near_memo = json!({ "v": 1, "account": account_hash(USER), "whole": JULY - 3_600, "wait": 0 }).to_string();
    let first = call(&mut host, json!({ "interface": 1, "call": "refresh", "lang": "en", "memo": near_memo }));
    let halved = host.asked.iter().filter(|r| r.url.contains("/agendas?")).count();
    assert!(halved > 6, "the first refresh halves its ranges: {halved}");
    let memo: Value = serde_json::from_str(first["memo"].as_str().unwrap()).unwrap();
    assert!(memo["failing"].as_array().is_some_and(|f| !f.is_empty()), "{memo}");
    assert!(!first["memo"].as_str().unwrap().contains(ALEX), "the memo names no pupil");
    // Three hours later: none of those days asked again, both timetables come all unread, no problem.
    host.asked.clear();
    host.now = JULY + 3 * 3_600;
    let later = call(&mut host, json!({ "interface": 1, "call": "refresh", "lang": "en", "memo": first["memo"] }));
    assert_eq!(host.asked.iter().filter(|r| r.url.contains("/agendas?")).count(), 0, "{:?}", host.log);
    assert_eq!(later["problem"], Value::Null, "{:?}", host.log);
    let alex = &later["agendas"][0];
    assert_eq!(alex["name"], "Timetable: Alex");
    assert_eq!(alex["period"], json!({ "from": "2027-07-12T22:00:00Z", "until": "2027-08-17T22:00:00Z" }));
    assert_eq!(alex["unread"], json!([{ "from": "2027-07-12T22:00:00Z", "until": "2027-08-12T22:00:00Z" }, { "from": "2027-08-12T22:00:00Z", "until": "2027-08-17T22:00:00Z" }]));
    // The next day's whole read asks them again (one new day of the near weeks aside, each refresh asks none).
    host.asked.clear();
    host.now = JULY + 86_400;
    let memo = later["memo"].clone();
    call(&mut host, json!({ "interface": 1, "call": "refresh", "lang": "en", "memo": memo }));
    assert!(host.asked.iter().filter(|r| r.url.contains("/agendas?")).count() > 2 * 19, "the near weeks halved again, and the year: {}", host.asked.len());
}

/// A school whose postcode gives no French académie (here none at all): no
/// holidays for its pupil, and the log says so; the other school's come.
#[test]
fn a_school_without_an_academie_is_said_and_brings_no_holidays() {
    let mut host = stand_in(Platform::default());
    signed_in(&mut host, NOW + 3_600);
    let users = recorded("users-info-parent.json").replace("\"zipCode\": \"33000\",", "");
    let mut inner = web(Platform::default());
    host.web = Box::new(move |request: &Request| if request.url.contains("/users-info/") { Answer::new(200, users.clone()) } else { inner(request) });
    let reply = call(&mut host, json!({ "interface": 1, "call": "refresh", "lang": "en", "memo": memo_read(3_600) }));
    let ids: Vec<&str> = reply["agendas"].as_array().unwrap().iter().filter_map(|a| a["id"].as_str()).collect();
    assert!(ids.contains(&"holidays-toulouse") && !ids.contains(&"holidays-bordeaux"), "{ids:?}");
    assert!(host.log.iter().any(|l| l.contains("1 pupil(s) at a school without a French académie")), "{:?}", host.log);
}
