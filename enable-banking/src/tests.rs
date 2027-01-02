// SPDX-License-Identifier: GPL-3.0-or-later

//! The extension against a stand-in of Enable Banking, never Enable Banking
//! itself: the shapes of its API's reference (2 January 2027), with an
//! invented application, key, bank session, accounts and payments.

use super::*;
use sioul_extension::standin::{StandIn, manifest_entry, manifest_list, manifest_text};
use sioul_extension::{Answer, Request};
use std::cell::RefCell;
use std::rc::Rc;

/// 2027-01-02T12:00:00Z.
const NOW: i64 = 1_798_891_200;
const APP: &str = "12345678-1234-4234-8234-123456789abc";
const UID: &str = "0a0a0a0a-0000-4000-8000-00000000000";

/// An invented key: its form alone is a key's.
fn key() -> String {
    format!("-----BEGIN PRIVATE KEY-----\n{}\n{}\n-----END PRIVATE KEY-----\n", "QUJD".repeat(16), "REVG".repeat(9))
}

struct Service {
    active: bool,
    accounts: usize,
    /// A refusal for a path that contains the text: each used once.
    refusals: Vec<(&'static str, u16, &'static str)>,
    /// The same, for as long as it stands.
    always: Option<(&'static str, u16, &'static str)>,
    /// What each account's plain read gives instead of its own payment.
    gives: Option<Vec<Value>>,
    /// The pages of a whole read (`strategy=longest`) and of a plain one.
    longest: usize,
    plain: usize,
    bodies: Vec<Value>,
}

fn service() -> Rc<RefCell<Service>> {
    Rc::new(RefCell::new(Service { active: true, accounts: 2, refusals: Vec::new(), always: None, gives: None, longest: 2, plain: 1, bodies: Vec::new() }))
}

fn payment(day: &str, amount: &str, words: &str) -> Value {
    json!({ "entry_reference": format!("{day}.1"), "status": "BOOK", "booking_date": day, "transaction_amount": { "currency": "EUR", "amount": amount }, "credit_debit_indicator": "DBIT", "creditor": { "name": "Shop Exemple" }, "remittance_information": [words] })
}

fn standin(service: &Rc<RefCell<Service>>) -> StandIn {
    let entry = entry();
    let mut s = StandIn::new(NOW);
    s.hosts = manifest_list(&entry, "hosts");
    let service = service.clone();
    s.web = Box::new(move |request: &Request| {
        let mut e = service.borrow_mut();
        let auth = request.headers.iter().find(|(n, _)| n == "Authorization").map(|(_, v)| v.clone()).unwrap_or_default();
        let parts: Vec<&str> = auth.strip_prefix("Bearer ").unwrap_or("").split('.').collect();
        assert_eq!(parts.len(), 3, "a token: {}", request.url);
        let read = |part: &str| serde_json::from_slice::<Value>(&url::base64url(part).unwrap()).unwrap();
        assert_eq!(read(parts[0]), json!({ "typ": "JWT", "alg": "RS256", "kid": APP }));
        let claims = read(parts[1]);
        assert!(claims["iss"] == "enablebanking.com" && claims["aud"] == "api.enablebanking.com" && claims["exp"].as_i64().unwrap() - claims["iat"].as_i64().unwrap() <= 86_400);
        assert_eq!(parts[2], StandIn::signed(&format!("{}.{}", parts[0], parts[1])));
        if let Some(at) = e.refusals.iter().position(|(path, _, _)| request.url.contains(path)) {
            let (_, status, code) = e.refusals.remove(at);
            return Answer::new(status, json!({ "message": "Said of JEAN EXEMPLE", "error": code }).to_string());
        }
        if let Some((_, status, code)) = e.always.filter(|(path, _, _)| request.url.contains(path)) {
            return Answer::new(status, json!({ "error": code }).to_string());
        }
        let path = request.url.strip_prefix("https://api.enablebanking.com").unwrap();
        let (path, _) = path.split_once('?').unwrap_or((path, ""));
        let ask = |name: &str| url::query_value(&request.url, name);
        if let Some(body) = &request.body {
            e.bodies.push(serde_json::from_str(body).unwrap());
        }
        let answer = match (request.method, path) {
            ("GET", "/application") => json!({ "name": "Sioul", "kid": APP, "active": e.active }),
            ("GET", "/aspsps") => {
                assert_eq!((ask("country").as_deref(), ask("psu_type").as_deref()), (Some("FR"), Some("personal")));
                json!({ "aspsps": [{ "name": "La Banque Postale", "country": "FR", "maximum_consent_validity": 15_552_000 }, { "name": "Banque Exemple", "country": "FR", "maximum_consent_validity": 7_776_000 }] })
            }
            ("POST", "/auth") => json!({ "url": "https://auth.enablebanking.com/ais/start?sessionid=1", "authorization_id": "x" }),
            ("POST", "/sessions") => {
                let until = e.bodies.iter().rev().find_map(|b| b["access"]["valid_until"].as_str()).unwrap().replace('Z', ".000000+00:00");
                let accounts: Vec<Value> = (0..e.accounts)
                    .map(|i| json!({ "uid": format!("{UID}{i}"), "identification_hash": format!("hash-{i}"), "name": "JEAN EXEMPLE", "product": if i == 0 { json!("Compte courant") } else { Value::Null }, "cash_account_type": if i == 0 { "CACC" } else { "CARD" }, "currency": if i == 0 { "EUR" } else { "XXX" }, "account_id": { "iban": "FR7612345000019876543210042" } }))
                    .collect();
                json!({ "session_id": format!("5e551000-0000-4000-8000-{:012}", e.bodies.len()), "accounts": accounts, "access": { "valid_until": until } })
            }
            ("GET", p) if p.ends_with("/balances") => json!({ "balances": [{ "name": "B", "balance_type": "CLBD", "balance_amount": { "currency": "EUR", "amount": "812.4" }, "reference_date": "2027-01-01" }] }),
            ("GET", p) if p.ends_with("/transactions") => {
                let page: usize = ask("continuation_key").map_or(0, |k| k.parse().unwrap());
                let whole = ask("strategy").as_deref() == Some("longest");
                let count = if whole { e.longest } else { e.plain };
                let transactions = match (whole, page) {
                    // An empty page that still has a next: Enable Banking's own warning.
                    (true, 0) if count > 1 => json!([]),
                    (true, _) => json!([payment("2026-03-02", "9.00", "OLD"), payment("2026-12-30", "23.98", "CB SHOP")]),
                    (false, _) => e.gives.clone().map_or_else(|| json!([payment("2026-12-30", "23.98", "CB SHOP")]), Value::Array),
                };
                json!({ "transactions": transactions, "continuation_key": if page + 1 < count { json!((page + 1).to_string()) } else { Value::Null } })
            }
            other => panic!("not an address of the API: {other:?}"),
        };
        Answer::new(200, answer.to_string())
    });
    // The bank's page, where the person says yes: it returns the state it was given.
    let asked = Rc::new(RefCell::new(0));
    s.page = Some(Box::new(move |_| {
        *asked.borrow_mut() += 1;
        SignIn::Cancelled
    }));
    s
}

fn entry() -> String {
    let manifest = std::fs::read_to_string(format!("{}/manifest-entry.toml", env!("CARGO_MANIFEST_DIR"))).unwrap();
    manifest_entry(&manifest, "enable-banking").unwrap()
}

/// The bank's page answers with `query`, `STATE` standing for the state asked.
fn returns(s: &mut StandIn, service: &Rc<RefCell<Service>>, query: &'static str) {
    let service = service.clone();
    s.page = Some(Box::new(move |page| {
        assert_eq!(url::https_host(page).as_deref(), Some("auth.enablebanking.com"));
        let state = service.borrow().bodies.last().unwrap()["state"].as_str().unwrap().to_string();
        SignIn::Returned(format!("{RETURN}?{}", query.replace("STATE", &state)))
    }));
}

/// A stand-in signed in at La Banque Postale.
fn signed_in(service: &Rc<RefCell<Service>>) -> StandIn {
    let mut s = standin(service);
    returns(&mut s, service, "state=STATE&code=c0de-invented");
    let reply = s.sign_in_with::<EnableBanking>("en", None, &[("username", APP), ("token", &key())]);
    assert_eq!(reply["choose"][1]["name"], "La Banque Postale", "{reply}");
    let reply = s.choose::<EnableBanking>("en", "La Banque Postale");
    assert_eq!(reply, json!({ "signed_in": true }));
    s.asked.clear();
    s
}

/// The call that follows a read, a minute later: it asks nothing, and hands the renewal.
fn a_minute_later(s: &mut StandIn) -> Value {
    s.now += 60;
    let asked = s.asked.len();
    let reply = s.refresh::<EnableBanking>("fr");
    assert!(s.asked.len() == asked && reply.get("more").is_none() && reply.get("memo").is_none(), "{reply}");
    reply
}

fn by_person(s: &mut StandIn) -> Value {
    s.because = Some("person".into());
    let reply = s.refresh::<EnableBanking>("en");
    s.because = None;
    reply
}

#[test]
fn the_entry_asks_for_no_more_than_the_extension_uses() {
    let entry = entry();
    assert_eq!(manifest_list(&entry, "brings"), ["money", "tasks"]);
    assert_eq!(manifest_list(&entry, "hosts"), ["api.enablebanking.com", "auth.enablebanking.com"]);
    assert_eq!(manifest_list(&entry, "credentials"), ["username", "token"]);
    assert_eq!(manifest_list(&entry, "methods"), ["GET", "POST"]);
    assert_eq!(manifest_text(&entry, "sign_in").as_deref(), Some(RETURN));
    assert_eq!(manifest_text(&entry, "version").as_deref(), Some(env!("CARGO_PKG_VERSION")));
}

#[test]
fn signing_in_asks_to_read_alone_and_keeps_no_key() {
    let e = service();
    let s = signed_in(&e);
    let bodies = &e.borrow().bodies;
    let (auth, code) = (&bodies[0], &bodies[1]);
    assert_eq!(auth["aspsp"], json!({ "name": "La Banque Postale", "country": "FR" }));
    assert_eq!(auth["access"], json!({ "valid_until": "2027-07-01T11:59:00Z", "balances": true, "transactions": true }));
    assert_eq!((auth["redirect_url"].as_str(), auth["psu_type"].as_str()), (Some(RETURN), Some("personal")));
    assert_eq!(code["code"], "c0de-invented");
    assert_eq!(s.opened, vec![("https://auth.enablebanking.com/ais/start?sessionid=1".to_string(), RETURN.to_string())]);
    let secret = s.secret.clone().unwrap();
    assert!(!secret.contains("PRIVATE KEY") && !secret.contains("JEAN") && !secret.contains("98765"), "neither the key, nor the holder, nor the number");
    assert_eq!(s.key.as_deref(), Some(key().as_str()));
    let kept: Kept = serde_json::from_str(&secret).unwrap();
    assert_eq!(kept.until, NOW + 180 * DAY - 60);
    assert_eq!(kept.accounts.iter().map(|a| (a.n.as_str(), a.c.as_str())).collect::<Vec<_>>(), [("Compte courant …0042", "EUR"), ("Card …0042", "")], "a card's XXX is no currency");
}

/// A field of one line turns the key's line ends into spaces or drops them;
/// the id may be pasted as its file's name.
#[test]
fn a_key_is_read_whatever_the_field_did_to_its_lines() {
    for pasted in [key(), key().replace('\n', " "), key().replace('\n', ""), key().replace('\n', "\r\n"), format!("  {}  ", key())] {
        assert_eq!(pem(&pasted).as_deref(), Some(key().as_str()));
    }
    for wrong in ["", "QUJD", "-----BEGIN PUBLIC KEY-----\nQUJD\n-----END PUBLIC KEY-----", "-----BEGIN PRIVATE KEY-----\n\n-----END PRIVATE KEY-----", "-----BEGIN PRIVATE KEY-----\nQUJD"] {
        assert_eq!(pem(wrong), None, "{wrong}");
    }
    assert_eq!(application_id(&format!(" {APP}.pem ")).as_deref(), Some(APP));
    assert_eq!(application_id("Sioul"), None);
}

#[test]
fn a_sign_in_that_lacks_something_says_what() {
    let e = service();
    let mut s = standin(&e);
    for (fields, word) in [(vec![("username", ""), ("token", "")], "left empty"), (vec![("username", "Sioul"), ("token", "x")], "the application's id is not one"), (vec![("username", APP), ("token", "x")], "the private key is not one"), (vec![("username", APP), ("token", "")], "needs its own private key")] {
        let reply = s.sign_in_with::<EnableBanking>("en", None, &fields);
        assert!(reply["problem"]["kind"] == "sign-in" && reply["problem"]["detail"].as_str().unwrap().contains(word), "{reply}");
    }
    assert!(s.asked.is_empty() && s.secret.is_none());
    e.borrow_mut().active = false;
    let reply = s.sign_in_with::<EnableBanking>("en", None, &[("username", APP), ("token", &key())]);
    assert!(reply["problem"]["detail"].as_str().unwrap().contains("not active yet"), "{reply}");
    e.borrow_mut().active = true;
    e.borrow_mut().refusals = vec![("/application", 401, "")];
    let reply = s.sign_in_with::<EnableBanking>("en", None, &[("username", APP), ("token", &key())]);
    assert!(reply["problem"]["kind"] == "sign-in" && reply["problem"]["detail"].as_str().unwrap().contains("refused the application's id or its key"), "{reply}");
}

#[test]
fn the_banks_page_may_be_closed_refused_or_forged() {
    let e = service();
    let mut s = standin(&e);
    s.sign_in_with::<EnableBanking>("en", None, &[("username", APP), ("token", &key())]);
    assert_eq!(s.choose::<EnableBanking>("en", "La Banque Postale"), json!({ "cancelled": true }));
    returns(&mut s, &e, "state=STATE&error=access_denied&error_description=Cancelled+by+user");
    assert_eq!(s.choose::<EnableBanking>("en", "La Banque Postale"), json!({ "cancelled": true }));
    returns(&mut s, &e, "state=STATE&error=server_error&error_description=JEAN");
    let reply = s.choose::<EnableBanking>("en", "La Banque Postale");
    assert!(reply["problem"]["kind"] == "refused" && !reply.to_string().contains("JEAN"), "{reply}");
    returns(&mut s, &e, "state=another&code=c0de");
    assert_eq!(s.choose::<EnableBanking>("en", "La Banque Postale")["problem"]["kind"], "refused");
    assert!(!e.borrow().bodies.iter().any(|b| b.get("code").is_some()), "no code of another sign-in is used");
    e.borrow_mut().accounts = 0;
    returns(&mut s, &e, "state=STATE&code=c0de");
    let reply = s.choose::<EnableBanking>("en", "La Banque Postale");
    assert!(reply["problem"]["detail"].as_str().unwrap().contains("link each account"), "{reply}");
}

/// Within the hour after the yes, all the bank has, at each refresh (a card
/// chosen a minute later must find it too); then the last 89 days.
#[test]
fn the_first_hour_reads_everything_then_the_last_days() {
    let e = service();
    let mut s = signed_in(&e);
    let first = by_person(&mut s);
    assert_eq!(first["problem"], Value::Null, "{first}");
    let sets = first["money"].as_array().unwrap();
    assert_eq!(sets.len(), 2);
    assert_eq!((sets[0]["name"].as_str(), sets[0]["currency"].as_str(), sets[0]["until"].as_str()), (Some("Compte courant …0042"), Some("EUR"), Some("2027-07-01")));
    assert_eq!(sets[0]["period"], json!({ "from": "2026-03-02", "until": "2027-01-02" }));
    assert_eq!(sets[0]["balance"], json!({ "day": "2027-01-01", "amount": "812.40" }));
    let id = sets[0]["id"].as_str().unwrap();
    assert_eq!(sets[0]["lines"][0], json!({ "id": format!("{id}/2026-12-30/-23.98/1"), "day": "2026-12-30", "amount": "-23.98", "label": "CB SHOP", "who": "Shop Exemple" }));
    assert!(s.asked[0].url.contains("strategy=longest") && !s.asked[0].url.contains("date_from"));
    s.now += 600;
    assert_eq!(by_person(&mut s)["money"][0]["lines"].as_array().unwrap().len(), 2, "the card chosen ten minutes later");
    s.now += 7 * 3600;
    s.asked.clear();
    let later = s.refresh::<EnableBanking>("en");
    assert!(s.asked[0].url.contains("date_from=2026-10-05") && !s.asked[0].url.contains("longest"), "{}", s.asked[0].url);
    assert_eq!(later["money"][0]["lines"][0]["id"], first["money"][0]["lines"][0]["id"], "the same line, the same id");
}

#[test]
fn its_own_rhythm_is_six_hours_and_the_persons_is_theirs() {
    let e = service();
    let mut s = signed_in(&e);
    by_person(&mut s);
    assert!(s.asked.iter().filter(|r| r.url.contains("/accounts/")).all(|r| r.headers.iter().any(|(n, _)| n == "Psu-User-Agent")), "the person is there, and said so");
    s.asked.clear();
    s.now += 3 * 3600;
    let reply = s.refresh::<EnableBanking>("en");
    assert!(s.asked.is_empty() && reply.get("money").is_none() && reply["problem"].is_null(), "{reply}");
    s.now += 3 * 3600 - 60;
    assert!(s.refresh::<EnableBanking>("en")["money"].is_array());
    assert!(s.asked.iter().all(|r| !r.headers.iter().any(|(n, _)| n.starts_with("Psu"))), "nobody there, nothing claimed");
    let day = s.now;
    let reads = (0..8).filter(|i| { s.now = day + (i + 1) * 3 * 3600; s.refresh::<EnableBanking>("en")["money"].is_array() }).count();
    assert_eq!(reads, 4, "four reads in a day of three-hour calls");
}

#[test]
fn a_bank_that_wants_more_of_the_person_is_asked_without() {
    let e = service();
    let mut s = signed_in(&e);
    e.borrow_mut().refusals = vec![("/transactions", 422, "PSU_HEADER_NOT_PROVIDED")];
    let reply = by_person(&mut s);
    assert!(reply["problem"].is_null() && reply["money"].as_array().unwrap().len() == 2, "{reply}");
    assert_eq!(s.asked.iter().filter(|r| r.headers.iter().any(|(n, _)| n == "Psu-User-Agent")).count(), 1);
}

#[test]
fn reads_spent_wait_six_hours() {
    let e = service();
    let mut s = signed_in(&e);
    e.borrow_mut().always = Some(("/transactions", 429, "ASPSP_RATE_LIMIT_EXCEEDED"));
    let reply = s.refresh::<EnableBanking>("en");
    assert_eq!((reply["problem"]["kind"].as_str(), s.asked.len()), (Some("unreachable"), 1), "the other accounts are not asked: {reply}");
    e.borrow_mut().always = None;
    s.asked.clear();
    s.now += 3 * 3600;
    s.refresh::<EnableBanking>("en");
    assert!(s.asked.is_empty());
    s.now += 3 * 3600 + 60;
    assert!(s.refresh::<EnableBanking>("en")["money"].is_array());
}

/// A bank in trouble is asked as seldom as one that answers, and what went
/// wrong is said until a read says otherwise; offline, nothing was asked of it.
#[test]
fn a_bank_in_trouble_is_asked_every_six_hours_and_said_meanwhile() {
    let e = service();
    let mut s = signed_in(&e);
    s.now += 2 * 3600;
    e.borrow_mut().always = Some(("/transactions", 400, "ASPSP_ERROR"));
    let (day, mut asked) = (s.now, 0);
    for i in 0..8 {
        s.now = day + i * 3 * 3600;
        s.asked.clear();
        let reply = s.refresh::<EnableBanking>("en");
        asked += usize::from(!s.asked.is_empty());
        assert!(reply["problem"]["kind"] == "unreachable" && reply["problem"]["detail"].as_str().unwrap().contains("ASPSP_ERROR"), "{i}: {reply}");
    }
    assert_eq!(asked, 4);
    e.borrow_mut().always = None;
    s.now += 3 * 3600;
    assert!(s.refresh::<EnableBanking>("en")["problem"].is_null());
    s.now += 3 * 3600;
    assert!(s.refresh::<EnableBanking>("en")["problem"].is_null());
}

/// One account the service refuses never ends the sign-in while another is read.
#[test]
fn one_account_refused_leaves_the_others() {
    let e = service();
    let mut s = signed_in(&e);
    s.now += 2 * 3600;
    e.borrow_mut().refusals = vec![("/transactions", 403, "")];
    let reply = s.refresh::<EnableBanking>("en");
    assert!(reply["problem"]["kind"] == "refused" && reply["money"].as_array().unwrap().len() == 1, "{reply}");
    // The permission ends between two accounts: what was read stands, the bank is not asked
    // again meanwhile, and the next read says it alone.
    e.borrow_mut().always = Some(("0000001/transactions", 401, "EXPIRED_SESSION"));
    let reply = by_person(&mut s);
    assert!(reply["problem"]["kind"] == "sign-in" && reply["money"].as_array().unwrap().len() == 1, "{reply}");
    let quiet = a_minute_later(&mut s);
    assert!(quiet["problem"]["kind"] == "sign-in" && quiet["tasks"][0]["items"].is_array(), "{quiet}");
    e.borrow_mut().always = Some(("/accounts/", 401, "EXPIRED_SESSION"));
    s.now += 6 * 3600;
    let reply = s.refresh::<EnableBanking>("en");
    assert!(reply["problem"]["kind"] == "sign-in" && reply.get("money").is_none(), "{reply}");
}

/// Through the memo, from one refresh to the next: a payment booked again two days later.
#[test]
fn a_payment_that_moved_is_the_same_at_the_next_refresh() {
    let e = service();
    let mut s = signed_in(&e);
    s.now += 2 * 3600;
    let id = |reply: &Value| reply["money"][0]["lines"][0]["id"].as_str().unwrap().to_string();
    let first = id(&by_person(&mut s));
    e.borrow_mut().gives = Some(vec![payment("2027-01-01", "23.98", "CB SHOP")]);
    let reply = by_person(&mut s);
    assert_eq!((id(&reply), reply["money"][0]["lines"][0]["day"].as_str()), (first, Some("2027-01-01")));
    // One that does not read is said on the card, the others handed.
    e.borrow_mut().gives = Some(vec![payment("2027-01-01", "23.98", "CB SHOP"), payment("2027-01-01", "abc", "CB SHOP")]);
    let reply = by_person(&mut s);
    assert!(reply["problem"]["kind"] == "changed" && reply["money"].as_array().unwrap().len() == 2, "{reply}");
}

/// The same transaction on two pages is one; twice on one page, it is two.
#[test]
fn a_transaction_on_two_pages_counts_once() {
    let e = service();
    let mut s = signed_in(&e);
    s.now += 2 * 3600;
    e.borrow_mut().plain = 2;
    assert_eq!(by_person(&mut s)["money"][0]["lines"].as_array().unwrap().len(), 1);
    e.borrow_mut().plain = 1;
    e.borrow_mut().gives = Some(vec![payment("2026-12-30", "23.98", "CB SHOP"); 2]);
    assert_eq!(by_person(&mut s)["money"][0]["lines"].as_array().unwrap().len(), 2);
}

#[test]
fn many_accounts_share_the_requests() {
    for (accounts, pages) in [(8, 6), (16, 3)] {
        let e = service();
        e.borrow_mut().accounts = accounts;
        let mut s = signed_in(&e);
        s.now += 2 * 3600;
        e.borrow_mut().plain = pages;
        let reply = s.refresh::<EnableBanking>("en");
        assert!(reply["problem"].is_null() && reply["money"].as_array().unwrap().len() == accounts && s.asked.len() <= 90, "{accounts}: {}", reply["problem"]);
    }
}

#[test]
fn a_permission_that_ended_asks_to_sign_in_and_hands_nothing_else() {
    let e = service();
    let mut s = signed_in(&e);
    e.borrow_mut().always = Some(("/accounts/", 401, "EXPIRED_SESSION"));
    let reply = s.refresh::<EnableBanking>("en");
    assert!(reply["problem"]["kind"] == "sign-in" && reply.get("tasks").is_none() && reply.get("money").is_none(), "{reply}");
    assert!(reply["problem"]["detail"].as_str().unwrap().contains("EXPIRED_SESSION"));
    e.borrow_mut().always = None;
    s.asked.clear();
    s.now = NOW + 180 * DAY;
    let reply = s.refresh::<EnableBanking>("en");
    assert!(s.asked.is_empty() && reply["problem"]["detail"].as_str().unwrap().contains("2027-07-01"), "{reply}");
}

/// One account in trouble never holds back the other, and a read cut short hands nothing.
#[test]
fn a_read_cut_short_hands_nothing_of_it() {
    let e = service();
    let mut s = signed_in(&e);
    e.borrow_mut().refusals = vec![("/transactions", 400, "ASPSP_ERROR"), ("/transactions", 400, "ASPSP_ERROR")];
    let reply = s.refresh::<EnableBanking>("en");
    assert_eq!(reply["money"].as_array().unwrap().len(), 1, "{reply}");
    assert!(reply["problem"]["detail"].as_str().unwrap().starts_with("account 1 of 2"), "{reply}");
    // More pages than a refresh may read: the whole read gives up, the last days stand.
    e.borrow_mut().longest = 1000;
    s.asked.clear();
    let reply = by_person(&mut s);
    assert!(reply["problem"].is_null() && reply["money"][0]["lines"].as_array().unwrap().len() == 1, "{reply}");
    assert!(s.asked.len() <= 90, "{}", s.asked.len());
    e.borrow_mut().plain = 1000;
    s.asked.clear();
    let reply = by_person(&mut s);
    assert!(reply.get("money").is_none() && reply["problem"]["kind"] == "unreachable" && s.asked.len() <= 90, "{} {reply}", s.asked.len());
}

#[test]
fn an_account_younger_than_the_days_asked_gives_what_it_has() {
    let e = service();
    let mut s = signed_in(&e);
    s.now += 2 * 3600;
    e.borrow_mut().refusals = vec![("/transactions", 400, "WRONG_TRANSACTIONS_PERIOD")];
    let reply = s.refresh::<EnableBanking>("en");
    assert!(reply["problem"].is_null() && reply["money"].as_array().unwrap().len() == 2, "{reply}");
    assert!(s.asked[1].url.contains("strategy=longest") && s.asked[1].url.contains("date_from="));
}

/// To renew: both fields empty, straight to the same bank; the accounts keep their ids.
#[test]
fn a_renewal_asks_for_nothing_again() {
    let e = service();
    let mut s = signed_in(&e);
    let before: Kept = serde_json::from_str(s.secret.as_deref().unwrap()).unwrap();
    let read = s.refresh::<EnableBanking>("fr");
    assert!(read["more"] == true && read.get("tasks").is_none_or(|t| t.as_array().unwrap().is_empty()), "a reply with a memo has no task: {read}");
    let task = a_minute_later(&mut s)["tasks"][0].clone();
    assert!(task["whole"] != json!(true) && task["items"].as_array().unwrap().len() == 1, "another device's renewal is never let go: {task}");
    assert_eq!((task["id"].as_str(), task["items"][0]["due"].as_str(), task["items"][0]["title"].as_str()), (Some("permission"), Some("2027-06-24"), Some("Renouveler l’autorisation de lecture : La Banque Postale")));
    s.now = NOW + 175 * DAY;
    let reply = s.sign_in_with::<EnableBanking>("fr", None, &[("username", ""), ("token", "")]);
    assert_eq!(reply, json!({ "signed_in": true }));
    let after: Kept = serde_json::from_str(s.secret.as_deref().unwrap()).unwrap();
    assert!(after.until == s.now + 180 * DAY - 60 && after.accounts.iter().map(|a| &a.i).eq(before.accounts.iter().map(|a| &a.i)));
    // What was said of the permission before never holds the new one back.
    let mut memo: Memo = serde_json::from_str(s.memo.as_deref().unwrap()).unwrap();
    (memo.l, memo.w) = (s.now - 120, s.now + WAIT);
    memo.says(Some(&Problem::new(ProblemKind::SignIn, "before")));
    s.memo = serde_json::to_string(&memo).ok();
    let reply = s.refresh::<EnableBanking>("fr");
    assert!(reply["problem"].is_null() && reply["money"].is_array(), "{reply}");
    // The renewal asked for is done, the next one open.
    s.refresh::<EnableBanking>("fr");
    let items = a_minute_later(&mut s)["tasks"][0]["items"].clone();
    assert_eq!(after.done, task["items"][0]["id"].as_str().unwrap());
    assert!(items[0]["state"] == "open" && items[0]["id"] != items[1]["id"] && items[1]["id"] == task["items"][0]["id"] && items[1]["state"] == "done", "{items}");
    // A renewal given up leaves what stood.
    s.page = None;
    s.sign_in = Some(SignIn::Cancelled);
    assert_eq!(s.sign_in_with::<EnableBanking>("fr", None, &[("username", ""), ("token", "")]), json!({ "cancelled": true }));
    assert_eq!(serde_json::from_str::<Kept>(s.secret.as_deref().unwrap()).unwrap(), after);
}

#[test]
fn nothing_private_reaches_the_log() {
    let e = service();
    let mut s = signed_in(&e);
    e.borrow_mut().refusals = vec![("/balances", 500, "ASPSP_ERROR")];
    let reply = s.refresh::<EnableBanking>("en");
    assert!(reply["money"][0].get("balance").is_none() && reply["money"][0]["lines"].is_array(), "no balance, the lines all the same");
    assert!(!s.log.is_empty());
    assert!(!s.memo.as_deref().unwrap_or("").contains("SHOP") && !s.memo.as_deref().unwrap_or("").contains("Shop"));
    for value in [APP, "QUJD", "c0de", "JEAN", "Shop", "23.98", "0042", "5e551000", UID, "Bearer ey"] {
        assert!(!s.log_shows(value), "{value}: {:?}", s.log);
    }
}

#[test]
fn many_accounts_fit_the_keyring() {
    let e = service();
    e.borrow_mut().accounts = 20;
    let s = signed_in(&e);
    let text = s.secret.unwrap();
    let kept: Kept = serde_json::from_str(&text).unwrap();
    assert!(text.len() <= KEPT_BYTES && kept.accounts.len() == MOST_MONEY_SETS, "{} bytes", text.len());
}

#[test]
fn instants_read_with_their_shift() {
    assert_eq!(instant("2027-01-02T12:00:00.000000+00:00"), Some(NOW));
    assert_eq!(instant("2027-01-02T13:00:00+01:00"), Some(NOW));
    assert_eq!(instant("2027-01-02T12:00:00Z"), Some(NOW));
    assert_eq!(instant("soon"), None);
}
