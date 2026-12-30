// SPDX-License-Identifier: GPL-3.0-or-later

//! The extension against a stand-in Pennylane, never the real one: answers
//! written from the shapes of Pennylane's v2 company API reference (read 14
//! and 29 December 2026), with an invented company ("Exemple SARL", id 501), an
//! invented firm's second company (502), invented customers ("Marie
//! Exemple", 7; "Jean Exemple", 8), invented invoices (1001 numbered and
//! late, 1002 a draft, 1003 paid, 1004 a credit note), an invented token;
//! and, for a long history, the company of `standin/company.json`.
//! Nothing here is real but Pennylane's API address. The stand-in host
//! answers only the hosts the extension names (`HOSTS`), as Sioul does.

use crate::{HOSTS, METHODS, Pennylane};
use serde_json::{Value, json};
use sioul_extension::standin::StandIn;
use sioul_extension::{Answer, Request, run, url};
use std::cell::RefCell;
use std::rc::Rc;

/// 2026-12-14T10:00:00Z.
const NOW: i64 = 1_797_242_400;
const TOKEN: &str = "tok-invented-0000000000000000000000";

/// A stand-in of Pennylane's API: its lists paged `per_page` at a time,
/// cursors the next item's place; what a path answers instead (a status, a
/// body, headers); every request seen.
#[derive(Default)]
struct Fake {
    me: Value,
    companies: Vec<Value>,
    customers: Vec<Value>,
    invoices: Vec<Value>,
    customer_changes: Vec<Value>,
    invoice_changes: Vec<Value>,
    per_page: usize,
    /// A path's own answer, its status, body and headers, by the path's beginning.
    instead: Vec<(String, u16, String, Vec<(String, String)>)>,
    /// Lines left out of the lists (`include=invoice_lines` not answered), given by their own path.
    lines_apart: bool,
    /// The token is a firm's: without `X-Company-Id`, every path answers this (a status, `/me`'s own words aside).
    firm: Option<u16>,
    seen: Vec<Request>,
}

fn invoice(id: u64, changes: Value) -> Value {
    let mut one = json!({
        "id": id, "invoice_number": format!("F-2026-{id:04}"), "label": "Massages", "draft": false, "status": "late",
        "date": "2026-11-20", "deadline": "2026-12-20", "currency": "EUR",
        "amount": "120.00", "currency_amount": "120.00", "currency_amount_before_tax": "100.00", "currency_tax": "20.00", "remaining_amount_with_tax": "120.00", "paid": false,
        "customer": { "id": 7, "url": "https://app.pennylane.com/api/external/v2/customers/7" },
        "public_file_url": format!("https://app.pennylane.com/public/invoice/pdf?token=invented-{id}"), "filename": format!("F-2026-{id:04}.pdf"),
        "updated_at": "2026-11-20T10:00:00Z",
        "invoice_lines": [{ "label": "Massage", "quantity": "2", "unit": "hour", "raw_currency_unit_price": "50.000000", "vat_rate": "FR_200", "currency_amount_before_tax": "100.00" }]
    });
    for (key, value) in changes.as_object().unwrap() {
        one[key] = value.clone();
    }
    one
}

impl Fake {
    fn company() -> Fake {
        Fake {
            me: json!({ "user": { "id": 1 }, "company": { "id": 501, "name": "Exemple SARL" }, "scopes": ["customer_invoices:readonly", "customers:readonly"] }),
            customers: vec![
                json!({ "id": 7, "customer_type": "individual", "first_name": "Marie", "last_name": "Exemple", "emails": ["marie@example.org"], "phone": "+33 1 23 45 67 89", "billing_address": { "address": "1 rue de l'Exemple", "postal_code": "75001", "city": "Paris", "country_alpha2": "FR" } }),
                json!({ "id": 8, "customer_type": "company", "name": "Jean Exemple SAS", "emails": ["jean@example.org"], "vat_number": "FR00123456789", "reg_no": "123456789" }),
            ],
            invoices: vec![
                invoice(1001, json!({})),
                invoice(1002, json!({ "draft": true, "status": "draft", "invoice_number": "" })),
                invoice(1003, json!({ "status": "paid", "paid": true, "remaining_amount_with_tax": "0.00", "customer": { "id": 8 } })),
                invoice(1004, json!({ "status": "credit_note", "credited_invoice": { "id": 1003 }, "customer": { "id": 8 } })),
            ],
            per_page: 100,
            ..Fake::default()
        }
    }

    fn list(&self, items: &[Value], url_: &str) -> Value {
        let at: usize = url::query_value(url_, "cursor").and_then(|c| c.parse().ok()).unwrap_or(0);
        // A page of `limit` at most, as Pennylane answers (1 to 100).
        let limit: usize = url::query_value(url_, "limit").and_then(|l| l.parse().ok()).unwrap_or(20);
        assert!((1..=100).contains(&limit), "a limit Pennylane refuses: {limit}");
        let end = (at + self.per_page.min(limit)).min(items.len());
        let more = end < items.len();
        json!({ "items": items[at.min(items.len())..end], "has_more": more, "next_cursor": if more { Value::String(end.to_string()) } else { Value::Null } })
    }

    /// The invoice a path under it names (`/customer_invoices/1001/…`).
    fn named(&self, path: &str) -> Value {
        let id: u64 = path.split('/').nth(2).and_then(|id| id.parse().ok()).unwrap_or(0);
        self.invoices.iter().find(|i| i["id"] == id).cloned().unwrap_or_default()
    }

    /// The company of the stand-in server (`standin/company.json`), so that both serve the same data.
    fn of_the_standin() -> Fake {
        let text = std::fs::read_to_string(format!("{}/standin/company.json", env!("CARGO_MANIFEST_DIR"))).unwrap();
        let mut whole: Value = serde_json::from_str(&text).unwrap();
        for invoice in whole["customer_invoices"].as_array_mut().unwrap() {
            let id = invoice["id"].clone();
            invoice["customer"] = json!({ "id": invoice["customer_id"] });
            let day = invoice["date"].clone();
            if !invoice["credited_invoice_id"].is_null() {
                invoice["credited_invoice"] = json!({ "id": invoice["credited_invoice_id"] });
            }
            if invoice["has_pdf"] == true {
                invoice["public_file_url"] = json!(format!("https://app.pennylane.com/public/invoice/pdf?encrypted_id=invented-{id}"));
            }
            for (rank, line) in invoice["invoice_lines"].as_array_mut().unwrap().iter_mut().enumerate() {
                line["rank"] = json!(rank);
                line["performance_period"] = json!({ "start_date": null, "end_date": day, "date_type": "service_date" });
            }
        }
        Fake {
            me: json!({ "user": whole["user"], "company": whole["company"], "scopes": ["customer_invoices:readonly", "customers:readonly"] }),
            customers: whole["customers"].as_array().unwrap().clone(),
            invoices: whole["customer_invoices"].as_array().unwrap().clone(),
            per_page: 100,
            ..Fake::default()
        }
    }

    fn answer(&mut self, request: &Request) -> Answer {
        self.seen.push(request.clone());
        let path = request.url.strip_prefix(crate::API).unwrap_or(&request.url).to_string();
        let bare = path.split('?').next().unwrap_or("").to_string();
        if let Some((_, status, body, headers)) = self.instead.iter().find(|(p, ..)| path.starts_with(p.as_str())) {
            return Answer { status: *status, headers: headers.clone(), body: body.clone() };
        }
        let ok = |value: Value| Answer::new(200, value.to_string());
        if let Some(status) = self.firm
            && !request.headers.iter().any(|(name, _)| name == "X-Company-Id")
        {
            return Answer::new(status, r#"{"error":"refused","message":"X-Company-Id is required"}"#);
        }
        // Every rule of the filter holds (Pennylane's filter is a list of rules, all of them).
        let filtered = |items: &[Value]| -> Vec<Value> {
            let Some(filter) = url::query_value(&request.url, "filter").and_then(|f| serde_json::from_str::<Value>(&f).ok()) else { return items.to_vec() };
            let holds = |item: &Value, rule: &Value| -> bool {
                let field = &item[rule["field"].as_str().unwrap_or("")];
                match rule["operator"].as_str() {
                    Some("in") => rule["value"].as_array().is_some_and(|ids| ids.contains(field)),
                    Some("gteq") => field.as_str().unwrap_or("") >= rule["value"].as_str().unwrap_or(""),
                    Some("gt") => field.as_u64().unwrap_or(0) > rule["value"].as_u64().unwrap_or(0),
                    other => panic!("an operator the stand-in does not know: {other:?}"),
                }
            };
            items.iter().filter(|i| filter.as_array().unwrap().iter().all(|rule| holds(i, rule))).cloned().collect()
        };
        match bare.as_str() {
            "/me" => ok(self.me.clone()),
            // The reference names no list of companies (its page is a 404, 29 December 2026).
            "/companies" if self.companies.is_empty() => Answer::new(404, r#"{"error":"Not Found","status":404}"#),
            "/companies" => ok(json!({ "items": self.companies, "has_more": false, "next_cursor": null })),
            "/customers" => {
                let items = filtered(&self.customers);
                ok(self.list(&items, &request.url))
            }
            "/customer_invoices" => {
                // Its lines never in the invoice: their address there, and twenty at
                // most beside the list, by the invoice's id, when they are asked.
                // An invoice made from imported entries is left out unless asked for.
                let imported = url::query_value(&request.url, "include_invoices_created_from_ledger_entries").as_deref() == Some("true");
                let shown: Vec<Value> = filtered(&self.invoices).into_iter().filter(|i| imported || i["from_entries"] != true).collect();
                let mut list = self.list(&shown, &request.url);
                let mut beside = json!({});
                for item in list["items"].as_array_mut().unwrap() {
                    let id = item["id"].to_string();
                    let address = format!("{}/customer_invoices/{id}/invoice_lines", crate::API);
                    let lines = item["invoice_lines"].as_array().cloned().unwrap_or_default();
                    let more = lines.len() > 20;
                    beside[&id] = json!({ "items": &lines[..lines.len().min(20)], "has_more": more, "next_url": if more { json!(format!("{address}?cursor=20")) } else { Value::Null } });
                    item["invoice_lines"] = json!({ "url": address });
                }
                if url::query_value(&request.url, "include").as_deref() == Some("invoice_lines") && !self.lines_apart {
                    list["included"] = json!({ "invoice_lines": beside });
                }
                ok(list)
            }
            // A change log from its `start_date` on, as Pennylane keeps it.
            "/changelogs/customers" => ok(json!({ "items": since(&self.customer_changes, &request.url), "has_more": false, "next_cursor": null })),
            "/changelogs/customer_invoices" => ok(json!({ "items": since(&self.invoice_changes, &request.url), "has_more": false, "next_cursor": null })),
            path if path.ends_with("/invoice_lines") => {
                let lines = self.named(path)["invoice_lines"].as_array().cloned().unwrap_or_default();
                ok(self.list(&lines, &request.url))
            }
            path if path.ends_with("/matched_transactions") => {
                let own = json!([{ "id": 9, "date": "2026-11-25", "label": "a bank's own words", "amount": "120.00" }]);
                let paid = self.named(path)["matched_transactions"].as_array().cloned().unwrap_or_else(|| own.as_array().unwrap().clone());
                ok(self.list(&paid, &request.url))
            }
            _ => Answer::new(404, r#"{"error":"Not Found","status":404}"#),
        }
    }
}

/// The changes of a log processed at its `start_date` or after.
fn since(changes: &[Value], url_: &str) -> Vec<Value> {
    let start = url::query_value(url_, "start_date").unwrap_or_default();
    changes.iter().filter(|c| c["processed_at"].as_str().unwrap_or("") >= start.as_str()).cloned().collect()
}

/// A stand-in host before the fake Pennylane, its hosts the extension's own.
fn host(fake: &Rc<RefCell<Fake>>) -> StandIn {
    let mut host = StandIn::new(NOW);
    host.hosts = HOSTS.iter().map(|h| h.to_string()).collect();
    let fake = fake.clone();
    host.web = Box::new(move |request| fake.borrow_mut().answer(request));
    host
}

fn signed_in(fake: &Rc<RefCell<Fake>>, company: &str) -> StandIn {
    let mut host = host(fake);
    host.secret = Some(if company.is_empty() { json!({ "t": TOKEN }) } else { json!({ "t": TOKEN, "c": company }) }.to_string());
    host
}

/// What the keyring keeps, read.
fn kept(host: &StandIn) -> Value {
    serde_json::from_str(host.secret.as_deref().unwrap_or("null")).unwrap()
}

fn refresh(host: &mut StandIn, memo: Option<&str>, wanted: &[&str]) -> Value {
    let call = json!({ "interface": 1, "call": "refresh", "lang": "en", "memo": memo, "brought": [], "wanted_files": wanted });
    serde_json::from_str(&run::<Pennylane>(host, call.to_string().as_bytes())).unwrap()
}

/// A company's own token: checked, kept, never logged.
#[test]
fn a_company_s_token_signs_in() {
    let fake = Rc::new(RefCell::new(Fake::company()));
    let mut host = host(&fake);
    let reply = host.sign_in_with::<Pennylane>("en", None, &[("token", TOKEN)]);
    assert_eq!(reply, json!({ "signed_in": true }));
    assert_eq!(kept(&host), json!({ "t": TOKEN }));
    assert!(!host.log_shows(TOKEN));
    let asked = &fake.borrow().seen;
    assert!(asked.iter().all(|r| r.method == "GET"), "read only: GET alone");
    assert!(asked[0].headers.iter().any(|(n, v)| n == "Authorization" && v == &format!("Bearer {TOKEN}")));
}

/// A token that does not read invoices or customers, or one refused, is said precisely.
#[test]
fn a_missing_scope_or_a_refused_token_is_said() {
    let fake = Rc::new(RefCell::new(Fake::company()));
    fake.borrow_mut().me["scopes"] = json!(["customers:readonly"]);
    let reply = host(&fake).sign_in_with::<Pennylane>("en", None, &[("token", TOKEN)]);
    assert_eq!(reply["problem"]["kind"], "refused");
    assert!(reply["problem"]["detail"].as_str().unwrap().contains("customer_invoices"), "{reply}");
    let fake = Rc::new(RefCell::new(Fake::company()));
    fake.borrow_mut().instead.push(("/me".into(), 401, r#"{"error":"Unauthorized"}"#.into(), Vec::new()));
    let reply = host(&fake).sign_in_with::<Pennylane>("en", None, &[("token", TOKEN)]);
    assert_eq!(reply["problem"]["kind"], "sign-in");
    let reply = host(&fake).sign_in_with::<Pennylane>("en", None, &[]);
    assert!(reply["problem"]["detail"].as_str().unwrap().contains("no token"), "{reply}");
}

/// A firm's token reaches several companies: which one is asked, then sent with every request.
#[test]
fn a_firm_s_token_asks_which_company() {
    let fake = Rc::new(RefCell::new(Fake::company()));
    {
        let mut f = fake.borrow_mut();
        f.me["company"] = Value::Null;
        f.companies = vec![json!({ "id": 501, "name": "Exemple SARL" }), json!({ "id": 502, "name": "Autre Exemple" })];
    }
    let mut host = host(&fake);
    let reply = host.sign_in_with::<Pennylane>("fr", None, &[("token", TOKEN)]);
    assert_eq!(reply, json!({ "choose": [{ "id": "501", "name": "Exemple SARL" }, { "id": "502", "name": "Autre Exemple" }] }));
    // Chosen: the token kept when the choice was asked, the company with it.
    let chosen: Value = serde_json::from_str(&run::<Pennylane>(&mut host, br#"{"interface":1,"call":"sign-in","lang":"fr","choice":"502"}"#)).unwrap();
    assert_eq!(chosen, json!({ "signed_in": true }));
    assert_eq!(kept(&host), json!({ "t": TOKEN, "c": "502" }));
    let reply = refresh(&mut host, None, &[]);
    assert!(reply["problem"].is_null(), "{reply}");
    assert!(fake.borrow().seen.iter().rev().take(3).all(|r| r.headers.iter().any(|(n, v)| n == "X-Company-Id" && v == "502")), "every request names the company");
}

/// A firm's token without its company's number (D1 of 29 December 2026):
/// said for what it is, whether Pennylane refuses `/me` (400, as its page of
/// the firms' API says) or answers it without a company, and nothing kept.
/// With the number: sent with every request, from the first, and kept.
#[test]
fn a_firm_s_token_needs_its_company_s_number() {
    let fake = Rc::new(RefCell::new(Fake::company()));
    fake.borrow_mut().me["company"] = Value::Null;
    let mut h = host(&fake);
    let reply = h.sign_in_with::<Pennylane>("en", None, &[("token", TOKEN)]);
    assert_eq!(reply["problem"]["kind"], "refused", "{reply}");
    assert!(reply["problem"]["detail"].as_str().unwrap().contains("accounting firm") && h.secret.is_none(), "{reply}");
    for status in [400, 404, 422] {
        let fake = Rc::new(RefCell::new(Fake::company()));
        fake.borrow_mut().firm = Some(status);
        let mut h = host(&fake);
        let reply = h.sign_in_with::<Pennylane>("en", None, &[("token", TOKEN), ("username", " ")]);
        assert!(reply["problem"]["detail"].as_str().unwrap_or_default().contains("accounting firm") && h.secret.is_none(), "{status}: {reply}");
        // Pasted with a space, or a zero before: read all the same.
        let reply = h.sign_in_with::<Pennylane>("en", None, &[("token", TOKEN), ("username", "0501 ")]);
        assert_eq!(reply, json!({ "signed_in": true }), "{status}");
        assert_eq!(kept(&h), json!({ "t": TOKEN, "c": "501" }));
        fake.borrow_mut().seen.clear();
        assert_eq!(refresh(&mut h, None, &[])["invoices"]["whole"], true);
        assert!(fake.borrow().seen.iter().all(|r| r.headers.iter().any(|(n, v)| n == "X-Company-Id" && v == "501")), "every request names the company");
    }
    // A permission missing (403) is said in Pennylane's words, never taken for a firm's.
    for number in ["", "501"] {
        let fake = Rc::new(RefCell::new(Fake::company()));
        fake.borrow_mut().instead.push(("/me".into(), 403, r#"{"error":"forbidden","message":"Missing permission"}"#.into(), Vec::new()));
        let reply = host(&fake).sign_in_with::<Pennylane>("en", None, &[("token", TOKEN), ("username", number)]);
        let detail = reply["problem"]["detail"].as_str().unwrap_or_default();
        assert!(reply["problem"]["kind"] == "refused" && detail.contains("Missing permission") && !detail.contains("accounting firm"), "{number}: {reply}");
    }
    // The token itself refused: a sign-in problem, never taken for a firm's.
    let fake = Rc::new(RefCell::new(Fake::company()));
    fake.borrow_mut().firm = Some(401);
    assert_eq!(host(&fake).sign_in_with::<Pennylane>("en", None, &[("token", TOKEN)])["problem"]["kind"], "sign-in");
}

/// A number that is not one, or of a company out of the token's reach, is
/// said; a company's own token given a number all the same keeps none, since
/// Pennylane passes it over.
#[test]
fn a_company_s_number_is_checked() {
    let fake = Rc::new(RefCell::new(Fake::company()));
    let reply = host(&fake).sign_in_with::<Pennylane>("en", None, &[("token", TOKEN), ("username", "Exemple SARL")]);
    assert!(reply["problem"]["detail"].as_str().unwrap().contains("digits") && fake.borrow().seen.is_empty(), "{reply}");
    let mut h = host(&fake);
    assert_eq!(h.sign_in_with::<Pennylane>("en", None, &[("token", TOKEN), ("username", "999")]), json!({ "signed_in": true }));
    assert_eq!(kept(&h), json!({ "t": TOKEN }), "the company's own token: no number");
    fake.borrow_mut().instead.push(("/me".into(), 404, r#"{"error":"Not Found","status":404}"#.into(), Vec::new()));
    let reply = host(&fake).sign_in_with::<Pennylane>("en", None, &[("token", TOKEN), ("username", "999")]);
    assert!(reply["problem"]["detail"].as_str().unwrap().contains("does not reach the company"), "{reply}");
}

/// The scopes as `/me`'s schema writes them (bare names) read as its scopes'
/// page writes them (D2 of 29 December 2026); in a form not known here they
/// refuse nothing: the first request says what is missing, in Pennylane's words (D4).
#[test]
fn the_scopes_read_in_either_form() {
    let signs = |scopes: Value| {
        let fake = Rc::new(RefCell::new(Fake::company()));
        fake.borrow_mut().me["scopes"] = scopes;
        host(&fake).sign_in_with::<Pennylane>("en", None, &[("token", TOKEN)])
    };
    let yes = json!({ "signed_in": true });
    for good in [json!(["customer_invoices", "customers"]), json!(["customers:all", "customer_invoices:readonly", "suppliers:all"]), json!(["read"]), json!(["customers.read", "customer_invoices"]), json!([]), json!(null)] {
        assert_eq!(signs(good.clone()), yes, "{good}");
    }
    for (short, lacks) in [(json!(["customer_invoices", "suppliers"]), "read customers "), (json!(["customers:all"]), "read customer_invoices "), (json!(["suppliers:readonly"]), "customer_invoices nor customers")] {
        assert!(signs(short.clone())["problem"]["detail"].as_str().unwrap_or_default().contains(lacks), "{short}");
    }
    let fake = Rc::new(RefCell::new(Fake::company()));
    fake.borrow_mut().instead.push(("/customer_invoices".into(), 403, r#"{"error":"forbidden","message":"Missing scope: customer_invoices:readonly"}"#.into(), Vec::new()));
    let reply = refresh(&mut signed_in(&fake, ""), None, &[]);
    let detail = reply["problem"]["detail"].as_str().unwrap();
    assert!(detail.contains("Missing scope: customer_invoices:readonly") && !detail.contains("forbidden"), "{detail}");
}

/// The entry it will be published with (`manifest-entry.toml`), as this code asks and checks.
#[test]
fn its_entry_says_what_it_does() {
    use sioul_extension::standin::{manifest_entry, manifest_list, manifest_text};
    let entry = manifest_entry(&std::fs::read_to_string(format!("{}/manifest-entry.toml", env!("CARGO_MANIFEST_DIR"))).unwrap(), "pennylane").unwrap();
    assert_eq!(manifest_text(&entry, "version").as_deref(), Some(env!("CARGO_PKG_VERSION")));
    assert_eq!(manifest_list(&entry, "hosts"), HOSTS);
    assert_eq!(manifest_list(&entry, "methods"), METHODS);
    assert_eq!(manifest_list(&entry, "credentials"), ["token", "username"]);
    assert_eq!(manifest_list(&entry, "brings"), ["contacts", "invoices"]);
    assert!(manifest_text(&entry, "make_token").is_some_and(|page| page.starts_with("https://app.pennylane.com/")));
}

/// The first read is whole: every customer as a client, every invoice of the
/// whole history (no day's filter, no period) with its lines, a draft without its file, a paid
/// one with the days its payments were matched, and the set said whole.
#[test]
fn a_first_read_is_whole() {
    let fake = Rc::new(RefCell::new(Fake::company()));
    let mut host = signed_in(&fake, "");
    let reply = refresh(&mut host, None, &[]);
    assert!(reply["problem"].is_null() && reply.get("more").is_none(), "{reply}");
    let customers = &reply["contacts"][0];
    assert_eq!((customers["id"].as_str(), customers["clients"].as_bool()), (Some("customers"), Some(true)));
    assert_eq!(customers["people"].as_array().unwrap().len(), 2);
    assert_eq!(customers["people"][0]["addresses"][0]["postcode"], "75001");
    assert_eq!(customers["people"][1]["ids"], json!([{ "kind": "vat", "value": "FR00123456789" }, { "kind": "siren", "value": "123456789" }]));
    let set = &reply["invoices"];
    assert_eq!((set["whole"].as_bool(), set["customers"].as_str()), (Some(true), Some("customers")));
    assert!(set.get("period").is_none(), "the whole history: no period: {set}");
    assert!(fake.borrow().seen.iter().filter(|r| r.url.contains("/customer_invoices?")).all(|r| url::query_value(&r.url, "filter").is_none()), "no day's filter");
    assert_eq!(set["listed"], json!(["1001", "1002", "1003", "1004"]));
    let items = set["items"].as_array().unwrap();
    assert_eq!(items.len(), 4);
    assert_eq!((items[0]["number"].as_str(), items[0]["state"].as_str(), items[0]["total"].as_str()), (Some("F-2026-1001"), Some("late"), Some("120.00")));
    assert_eq!(items[0]["lines"][0]["unit_price"], "50.000000");
    assert!(items[0]["file"]["url"].as_str().unwrap().starts_with("https://app.pennylane.com/"));
    assert!(items[1]["draft"].as_bool().unwrap() && items[1].get("file").is_none() && items[1].get("number").is_none(), "a draft: no number, no file");
    assert_eq!(items[2]["paid_on"], json!(["2026-11-25"]), "the days of the payments, never their labels");
    assert!(!reply.to_string().contains("a bank's own words"));
    assert_eq!((items[3]["kind"].as_str(), items[3]["credits"].as_str()), (Some("credit-note"), Some("1003")));
    let memo: Value = serde_json::from_str(reply["memo"].as_str().unwrap()).unwrap();
    assert_eq!((memo["customers_at"].as_str(), memo["invoices_at"].as_str()), (Some("2026-12-14T09:00:00Z"), Some("2026-12-14T09:00:00Z")), "an hour before it began: a clock ahead misses nothing");
    assert!(fake.borrow().seen.iter().any(|r| r.url.contains("include=invoice_lines")));
    assert!(fake.borrow().seen.iter().all(|r| r.method == "GET"));
}

/// A whole read of more than a refresh reads, page by page across refreshes:
/// `more` until the last page, the ids listed across them, said whole once.
#[test]
fn a_long_whole_read_pages_across_refreshes() {
    let fake = Rc::new(RefCell::new(Fake::company()));
    {
        let mut f = fake.borrow_mut();
        f.per_page = 1;
        f.customers = (1..=18).map(|n| json!({ "id": 100 + n, "name": format!("Customer {n}") })).collect();
    }
    let mut host = signed_in(&fake, "");
    let first = refresh(&mut host, None, &[]);
    assert_eq!(first["more"], true, "ten pages a refresh: {first}");
    assert_eq!(first["contacts"][0]["people"].as_array().unwrap().len(), 10);
    assert!(first.get("invoices").is_none(), "no invoice yet");
    // Eight pages of customers left, then two of invoices: the ten pages of this refresh.
    let second = refresh(&mut host, first["memo"].as_str(), &[]);
    assert_eq!(second["more"], true, "{second}");
    assert_eq!(second["contacts"][0]["people"].as_array().unwrap().len(), 8);
    assert_eq!(second["invoices"]["items"].as_array().unwrap().len(), 2, "the invoices begun in the same refresh");
    assert!(second["invoices"].get("whole").is_none(), "not whole before its last page");
    let third = refresh(&mut host, second["memo"].as_str(), &[]);
    assert!(third.get("more").is_none(), "{third}");
    assert_eq!(third["invoices"]["whole"], true);
    assert_eq!(third["invoices"]["listed"], json!(["1001", "1002", "1003", "1004"]), "every id of the read, across its refreshes");
}

/// After a whole read, what changed alone: a customer and an invoice read
/// again by their ids, an invoice deleted handed on as gone, the logs' place moved.
#[test]
fn later_reads_take_what_changed() {
    let fake = Rc::new(RefCell::new(Fake::company()));
    let mut host = signed_in(&fake, "");
    let first = refresh(&mut host, None, &[]);
    {
        let mut f = fake.borrow_mut();
        f.customer_changes = vec![json!({ "id": 7, "operation": "update", "processed_at": "2026-12-14T11:00:00Z" })];
        f.invoice_changes = vec![json!({ "id": 1001, "operation": "update", "processed_at": "2026-12-14T11:05:00Z" }), json!({ "id": 1002, "operation": "delete", "processed_at": "2026-12-14T11:06:00Z" })];
        f.invoices[0]["status"] = json!("paid");
        f.seen.clear();
    }
    host.now = NOW + 3 * 3600;
    let later = refresh(&mut host, first["memo"].as_str(), &[]);
    assert!(later["problem"].is_null(), "{later}");
    assert_eq!(later["contacts"][0]["people"].as_array().unwrap().iter().map(|p| p["id"].as_str().unwrap()).collect::<Vec<_>>(), ["7"]);
    let set = &later["invoices"];
    assert_eq!(set["items"].as_array().unwrap().iter().map(|i| i["id"].as_str().unwrap()).collect::<Vec<_>>(), ["1001"]);
    assert_eq!(set["items"][0]["state"], "paid");
    assert_eq!(set["gone"], json!(["1002"]));
    assert!(set.get("whole").is_none(), "a change log's read is never whole");
    let seen = &fake.borrow().seen;
    assert!(seen.iter().any(|r| r.url.contains("/changelogs/customer_invoices?") && r.url.contains("start_date=2026-12-14T09%3A00%3A00Z")), "from an hour before the whole read began");
    let memo: Value = serde_json::from_str(later["memo"].as_str().unwrap()).unwrap();
    assert_eq!((memo["customers_at"].as_str(), memo["invoices_at"].as_str()), (Some("2026-12-14T11:00:00Z"), Some("2026-12-14T11:06:00Z")));
}

/// A change log that no longer reaches back so far (422): a whole read at once.
#[test]
fn a_change_log_that_forgot_starts_a_whole_read() {
    let fake = Rc::new(RefCell::new(Fake::company()));
    let mut host = signed_in(&fake, "");
    let first = refresh(&mut host, None, &[]);
    fake.borrow_mut().instead.push(("/changelogs/".into(), 422, r#"{"error":"start_date is too old"}"#.into(), Vec::new()));
    host.now = NOW + 3 * 3600;
    let later = refresh(&mut host, first["memo"].as_str(), &[]);
    assert!(later["problem"].is_null(), "{later}");
    assert_eq!(later["invoices"]["whole"], true, "read whole again: {later}");
    // And four weeks after the last whole read, one again, whatever the logs say.
    let fake = Rc::new(RefCell::new(Fake::company()));
    let mut host = signed_in(&fake, "");
    let first = refresh(&mut host, None, &[]);
    host.now = NOW + 28 * 86_400;
    assert_eq!(refresh(&mut host, first["memo"].as_str(), &[])["invoices"]["whole"], true);
}

/// Pennylane asks to wait (429): what was read is handed, the wait kept, nothing asked before it ends.
#[test]
fn a_rate_limit_ends_the_refresh_cleanly() {
    let fake = Rc::new(RefCell::new(Fake::company()));
    fake.borrow_mut().instead.push(("/customer_invoices".into(), 429, r#"{"error":"Too many requests"}"#.into(), vec![("retry-after".into(), "30".into())]));
    let mut host = signed_in(&fake, "");
    let reply = refresh(&mut host, None, &[]);
    assert!(reply["problem"].is_null(), "no problem: {reply}");
    assert_eq!(reply["contacts"][0]["people"].as_array().unwrap().len(), 2, "the customers read are handed");
    let memo: Value = serde_json::from_str(reply["memo"].as_str().unwrap()).unwrap();
    assert_eq!(memo["wait_until"], NOW + 30);
    assert_eq!(reply["more"], true, "a short wait: the rest a minute later, not three hours");
    let asked = fake.borrow().seen.len();
    host.now = NOW + 10;
    let waiting = refresh(&mut host, reply["memo"].as_str(), &[]);
    assert_eq!(fake.borrow().seen.len(), asked, "nothing asked while it waits");
    assert!(waiting.get("memo").is_none(), "the memo kept as it was");
    assert_eq!(waiting["more"], true, "still a minute later");
    fake.borrow_mut().instead.clear();
    host.now = NOW + 40;
    let after = refresh(&mut host, reply["memo"].as_str(), &[]);
    assert_eq!(after["invoices"]["whole"], true, "the whole read goes on from where it stopped: {after}");
}

/// The files Sioul wants again: their invoices read first, for fresh links.
#[test]
fn the_files_wanted_are_asked_again() {
    let fake = Rc::new(RefCell::new(Fake::company()));
    let mut host = signed_in(&fake, "");
    let first = refresh(&mut host, None, &[]);
    fake.borrow_mut().seen.clear();
    host.now = NOW + 3 * 3600;
    let later = refresh(&mut host, first["memo"].as_str(), &["1003"]);
    let seen = &fake.borrow().seen;
    let filter = url::query_value(&seen[0].url, "filter").unwrap();
    assert_eq!(serde_json::from_str::<Value>(&filter).unwrap(), json!([{ "field": "id", "operator": "in", "value": [1003] }]));
    assert!(later["invoices"]["items"][0]["file"]["url"].as_str().unwrap().contains("invented-1003"));
}

/// Lines the list did not hold are read one invoice at a time.
#[test]
fn lines_apart_are_read_apart() {
    let fake = Rc::new(RefCell::new(Fake::company()));
    fake.borrow_mut().lines_apart = true;
    let mut host = signed_in(&fake, "");
    let reply = refresh(&mut host, None, &[]);
    assert_eq!(reply["invoices"]["items"][0]["lines"][0]["label"], "Massage");
    assert!(fake.borrow().seen.iter().any(|r| r.url.contains("/customer_invoices/1001/invoice_lines?limit=100")));
}

/// `count` lines, numbered from 1 in the PDF's order, given in the other order.
fn many_lines(count: usize) -> Value {
    (0..count).rev().map(|n| json!({ "id": 900 + n, "label": format!("Line {}", n + 1), "quantity": "1", "raw_currency_unit_price": "1.00", "vat_rate": "FR_200", "currency_amount_before_tax": "1.00", "section_rank": 1, "rank": n })).collect()
}

/// The lines beside the list (`included`, D3 of 29 December 2026) are read
/// there, at no request more; an invoice of more than twenty asks for its own,
/// to their last page (D5), a hundred each; all in the PDF's order.
#[test]
fn the_lines_beside_the_list_cost_no_request_and_a_long_invoice_is_read_whole() {
    let fake = Rc::new(RefCell::new(Fake::company()));
    fake.borrow_mut().invoices = vec![invoice(1001, json!({})), invoice(1002, json!({ "invoice_lines": many_lines(20) })), invoice(1003, json!({ "invoice_lines": many_lines(25) })), invoice(1004, json!({ "invoice_lines": many_lines(105) }))];
    let (reply, _) = counted(&fake, &mut signed_in(&fake, ""), None, &[]);
    assert_eq!(reply["invoices"]["whole"], true, "{reply}");
    let items = reply["invoices"]["items"].as_array().unwrap();
    assert_eq!(items.iter().map(|i| i["lines"].as_array().unwrap().len()).collect::<Vec<_>>(), [1, 20, 25, 105]);
    for item in &items[1..] {
        let labels: Vec<&str> = item["lines"].as_array().unwrap().iter().map(|l| l["label"].as_str().unwrap()).collect();
        assert_eq!(labels, (1..=labels.len()).map(|n| format!("Line {n}")).collect::<Vec<_>>(), "the PDF's order");
    }
    let apart: Vec<String> = fake.borrow().seen.iter().filter(|r| r.url.contains("/invoice_lines?")).map(|r| r.url.split('/').nth_back(1).unwrap().to_string()).collect();
    assert_eq!(apart, ["1003", "1004", "1004"], "one page of 25, two of 105, none for the others");
}

/// The lines' own path answering another shape is that invoice's alone: kept
/// without them and asked again, never with a part of them as if it were all.
#[test]
fn lines_of_another_shape_are_never_kept_in_part() {
    let fake = Rc::new(RefCell::new(Fake::company()));
    {
        let mut f = fake.borrow_mut();
        f.invoices = vec![invoice(1001, json!({ "invoice_lines": many_lines(25) })), invoice(1002, json!({}))];
        f.instead.push(("/customer_invoices/1001/invoice_lines".into(), 200, r#"{"items":[{"label":"One"}],"has_more":true,"next_cursor":null}"#.into(), Vec::new()));
    }
    let reply = refresh(&mut signed_in(&fake, ""), None, &[]);
    assert!(reply["problem"].is_null() && reply["invoices"]["whole"] == true, "{reply}");
    assert!(reply["invoices"]["items"][0].get("lines").is_none_or(|lines| lines == &json!([])), "{reply}");
    let memo: Value = serde_json::from_str(reply["memo"].as_str().unwrap()).unwrap();
    assert_eq!(memo["details"]["1001/lines"], NOW, "asked again a day later");
}

/// Each detail for itself: the payments' days refused, the lines are read and
/// handed all the same, that day and at every reading of it; and the other way round.
#[test]
fn a_detail_refused_never_empties_the_other() {
    for (refused, mark) in [("matched_transactions", "1001/payments"), ("invoice_lines", "1001/lines")] {
        let fake = Rc::new(RefCell::new(Fake::company()));
        {
            let mut f = fake.borrow_mut();
            f.invoices = vec![invoice(1001, json!({ "status": "paid", "paid": true, "invoice_lines": many_lines(25) }))];
            f.instead.push((format!("/customer_invoices/1001/{refused}"), 404, r#"{"error":"Not found"}"#.into(), Vec::new()));
        }
        let mut host = signed_in(&fake, "");
        let mut memo: Option<String> = None;
        for n in 0..3 {
            let (reply, _) = counted(&fake, &mut host, memo.as_deref(), &["1001"]);
            let item = &reply["invoices"]["items"][0];
            let (lines, days) = (item["lines"].as_array().map_or(0, Vec::len), item["paid_on"].as_array().map_or(0, Vec::len));
            assert_eq!((lines, days), if refused == "invoice_lines" { (0, 1) } else { (25, 0) }, "reading {n}: {reply}");
            memo = reply["memo"].as_str().map(str::to_string).or(memo);
            let kept: Value = serde_json::from_str(memo.as_deref().unwrap()).unwrap();
            assert_eq!(kept["details"], json!({ mark: NOW }), "that one alone, asked once");
            host.now += 3600;
        }
        let asked = fake.borrow().seen.iter().filter(|r| r.url.contains(&format!("/1001/{refused}?"))).count();
        assert_eq!(asked, 1, "not before a day");
    }
}

/// Texts longer than Sioul reads are cut before they are handed: one of them
/// would have Sioul refuse the whole reply, and the read stand still for good.
#[test]
fn texts_too_long_are_cut_and_never_stop_the_read() {
    let fake = Rc::new(RefCell::new(Fake::company()));
    let long = "é".repeat(3_000);
    fake.borrow_mut().invoices = vec![invoice(1001, json!({ "label": long, "external_reference": long, "currency": "euros", "public_file_url": format!("https://app.pennylane.com/{}", "a".repeat(3_000)), "invoice_lines": [{ "label": long, "description": long, "unit": long, "vat_rate": long }] })), invoice(1002, json!({}))];
    let reply = refresh(&mut signed_in(&fake, ""), None, &[]);
    assert_eq!(reply["invoices"]["whole"], true, "{reply}");
    let item = &reply["invoices"]["items"][0];
    let length = |text: &Value| text.as_str().unwrap().chars().count();
    for text in [&item["label"], &item["external_reference"], &item["lines"][0]["label"], &item["lines"][0]["unit"], &item["lines"][0]["vat"]] {
        assert_eq!(length(text), sioul_extension::MOST_TEXT);
    }
    assert_eq!(length(&item["lines"][0]["description"]), sioul_extension::MOST_NOTE);
    assert!(item.get("file").is_none() && item.get("currency").is_none(), "an address too long, a currency that is none: left out");
    assert!(reply["invoices"]["items"][1].get("file").is_some());
}

/// The invoices Pennylane made from imported entries, which it leaves out
/// unless asked, are read too: by the whole read, and by their ids.
#[test]
fn the_imported_invoices_are_read_too() {
    let fake = Rc::new(RefCell::new(Fake::company()));
    fake.borrow_mut().invoices.push(invoice(1005, json!({ "from_entries": true })));
    let mut host = signed_in(&fake, "");
    let first = refresh(&mut host, None, &[]);
    assert_eq!(first["invoices"]["listed"], json!(["1001", "1002", "1003", "1004", "1005"]));
    host.now += 3600;
    let later = refresh(&mut host, first["memo"].as_str(), &["1005"]);
    assert_eq!(later["invoices"]["items"][0]["id"], "1005", "{later}");
}

/// Invoices whose details cost more than was counted for them (105 lines:
/// two pages, then their payments) never hold a refresh back: those read
/// before the requests were spent count, and the next goes on after them.
#[test]
fn long_invoices_changed_or_wanted_move_on_at_every_refresh() {
    let fake = Rc::new(RefCell::new(Fake::company()));
    let ids: Vec<u64> = (6001..6061).collect();
    fake.borrow_mut().invoices = ids.iter().map(|id| invoice(*id, json!({ "status": "paid", "paid": true, "invoice_lines": many_lines(105) }))).collect();
    let mut host = signed_in(&fake, "");
    let (_, memo) = until_done(&fake, &mut host, None, 4);
    fake.borrow_mut().invoice_changes = ids.iter().map(|id| json!({ "id": id, "operation": "update", "processed_at": format!("2026-12-14T11:{:02}:00Z", id - 6001) })).collect();
    host.now = NOW + 3 * 3600;
    let (replies, memo) = until_done(&fake, &mut host, memo, 4);
    let handed: std::collections::BTreeSet<String> = handed(&replies).into_iter().collect();
    assert_eq!(handed.len(), 60, "in {} refreshes", replies.len());
    assert!(replies.iter().flat_map(|r| r["invoices"]["items"].as_array().cloned().unwrap_or_default()).all(|i| i["lines"].as_array().map(Vec::len) == Some(105)));
    // The files wanted, within their thirty requests: nine read, the tenth the first of the next refresh.
    let wanted: Vec<String> = ids[..12].iter().map(u64::to_string).collect();
    let wanted: Vec<&str> = wanted.iter().map(String::as_str).collect();
    host.now += 3600;
    let (reply, _) = counted(&fake, &mut host, memo.as_deref(), &wanted);
    let kept: Value = serde_json::from_str(reply["memo"].as_str().unwrap()).unwrap();
    assert_eq!(kept["wanted_after"], "6009", "{kept}");
}

/// The stand-in server's company, a long history: 130 customers and 600
/// invoices over several refreshes, each within its requests, every invoice
/// once with all its lines, its payments' days and its amounts to the cent.
#[test]
fn the_stand_in_s_company_is_read_whole() {
    let fake = Rc::new(RefCell::new(Fake::of_the_standin()));
    let mut host = signed_in(&fake, "");
    let (replies, _) = until_done(&fake, &mut host, None, 10);
    let people: usize = replies.iter().map(|r| r["contacts"][0]["people"].as_array().map_or(0, Vec::len)).sum();
    assert_eq!(people, 130);
    let last = replies.last().unwrap();
    assert_eq!((last["invoices"]["whole"].as_bool(), last["invoices"]["listed"].as_array().map(Vec::len)), (Some(true), Some(600)));
    let read: Vec<Value> = replies.iter().flat_map(|r| r["invoices"]["items"].as_array().cloned().unwrap_or_default()).collect();
    assert_eq!(read.len(), 600, "each once");
    let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
    for (got, given) in read.iter().zip(&fake.borrow().invoices) {
        assert_eq!(text(&got["id"]), given["id"].to_string());
        assert_eq!((text(&got["number"]), text(&got["state"]), text(&got["total"]), text(&got["currency"])), (text(&given["invoice_number"]), text(&given["status"]), text(&given["currency_amount"]), text(&given["currency"])));
        assert_eq!(got["lines"].as_array().unwrap().len(), given["invoice_lines"].as_array().unwrap().len(), "{}", got["id"]);
        assert_eq!(got["lines"].as_array().unwrap().last().unwrap()["label"], given["invoice_lines"].as_array().unwrap().last().unwrap()["label"]);
        let days: std::collections::BTreeSet<String> = given["matched_transactions"].as_array().unwrap().iter().map(|t| text(&t["date"])).collect();
        let paid_on: Vec<String> = got.get("paid_on").and_then(Value::as_array).map_or_else(Vec::new, |all| all.iter().map(text).collect());
        // Asked for a paid invoice alone; a draft's or an archived one's are none.
        assert_eq!(paid_on, days.into_iter().collect::<Vec<_>>(), "{}", got["id"]);
        assert_eq!((text(&got["before_tax"]), text(&got["tax"])), (text(&given["currency_amount_before_tax"]), text(&given["currency_tax"])), "{}", got["id"]);
        let left = if given["currency"] == "EUR" { text(&given["remaining_amount_with_tax"]) } else { String::new() };
        assert_eq!(text(&got["left"]), left, "what is left says no currency: {}", got["id"]);
        assert_eq!((text(&got["service_from"]), text(&got["service_to"])), (text(&given["date"]), text(&given["date"])));
        let draft = given["draft"] == true;
        assert_eq!(got.get("file").is_some(), !draft, "a draft's PDF is never fetched: {}", got["id"]);
    }
    assert!(!replies.iter().any(|r| r.to_string().contains("MOTS-DE-LA-BANQUE")), "a bank's words are kept nowhere");
}

/// Without a sign-in kept here, or a token refused at a refresh: a sign-in problem, the memo kept.
#[test]
fn a_refresh_without_a_good_token_asks_for_a_sign_in() {
    let fake = Rc::new(RefCell::new(Fake::company()));
    let reply = refresh(&mut host(&fake), None, &[]);
    assert_eq!(reply["problem"]["kind"], "sign-in");
    fake.borrow_mut().instead.push(("/customers".into(), 401, "{}".into(), Vec::new()));
    let reply = refresh(&mut signed_in(&fake, ""), None, &[]);
    assert_eq!(reply["problem"]["kind"], "sign-in");
    let fake = Rc::new(RefCell::new(Fake::company()));
    fake.borrow_mut().instead.push(("/customers".into(), 403, r#"{"error":"Missing scope customers:readonly"}"#.into(), Vec::new()));
    let reply = refresh(&mut signed_in(&fake, ""), None, &[]);
    assert_eq!(reply["problem"]["kind"], "refused");
    assert!(reply["problem"]["detail"].as_str().unwrap().contains("Missing scope"), "{reply}");
}

/// Paid invoices from `from`, `count` of them: each asks one request more (its payments' days).
fn paid(from: u64, count: u64) -> Vec<Value> {
    (from..from + count).map(|id| invoice(id, json!({ "status": "paid", "paid": true, "remaining_amount_with_tax": "0.00" }))).collect()
}

/// One refresh, and how many requests it asked: never more than a refresh's 90.
fn counted(fake: &Rc<RefCell<Fake>>, host: &mut StandIn, memo: Option<&str>, wanted: &[&str]) -> (Value, usize) {
    let before = fake.borrow().seen.len();
    let reply = refresh(host, memo, wanted);
    let asked = fake.borrow().seen.len() - before;
    assert!(asked <= 90, "a refresh asked {asked} requests");
    assert!(fake.borrow().seen[before..].iter().all(|r| METHODS.contains(&r.method)), "only the methods its entry names");
    (reply, asked)
}

/// Refreshes a minute apart while one says `more`, `most` at most: the replies, and the memo after them.
fn until_done(fake: &Rc<RefCell<Fake>>, host: &mut StandIn, memo: Option<String>, most: usize) -> (Vec<Value>, Option<String>) {
    let mut memo = memo;
    let mut replies = Vec::new();
    for _ in 0..most {
        let (reply, _) = counted(fake, host, memo.as_deref(), &[]);
        assert!(reply["problem"].is_null(), "{reply}");
        if let Some(kept) = reply["memo"].as_str() {
            memo = Some(kept.to_string());
        }
        let more = reply["more"] == true;
        replies.push(reply);
        if !more {
            return (replies, memo);
        }
        host.now += 60;
    }
    panic!("still more after {most} refreshes");
}

/// The ids of the invoices every reply handed.
fn handed(replies: &[Value]) -> Vec<String> {
    replies.iter().flat_map(|r| r["invoices"]["items"].as_array().cloned().unwrap_or_default()).map(|i| i["id"].as_str().unwrap().to_string()).collect()
}

/// A page of a hundred paid invoices, each asking one request more, never
/// stops the whole read (the review of 15 December 2026, B2): no page asks
/// more than what is left of the refresh's requests, the read goes on after
/// the last invoice it completed, and ends in two refreshes, each within
/// its 90 requests, every invoice listed once and handed with its payments' days.
#[test]
fn a_page_of_a_hundred_paid_invoices_never_stops_the_whole_read() {
    let fake = Rc::new(RefCell::new(Fake::company()));
    fake.borrow_mut().invoices = paid(2001, 100);
    let mut host = signed_in(&fake, "");
    let (replies, _) = until_done(&fake, &mut host, None, 3);
    assert_eq!(replies.len(), 2, "more than one refresh's requests, then done");
    assert_eq!(replies[0]["more"], true);
    let last = replies.last().unwrap();
    assert_eq!(last["invoices"]["whole"], true, "{last}");
    let listed: Vec<String> = last["invoices"]["listed"].as_array().unwrap().iter().map(|i| i.as_str().unwrap().to_string()).collect();
    assert_eq!(listed.len(), 100);
    assert_eq!(listed.iter().collect::<std::collections::BTreeSet<_>>().len(), 100, "nothing listed twice");
    let handed = handed(&replies);
    assert_eq!(handed.len(), 100, "each handed once: {handed:?}");
    assert!(replies.iter().flat_map(|r| r["invoices"]["items"].as_array().cloned().unwrap_or_default()).all(|i| i["paid_on"] == json!(["2026-11-25"])));
    // Never a page larger than Pennylane takes, nor than what is left can complete.
    for request in fake.borrow().seen.iter().filter(|r| r.url.contains("/customer_invoices?")) {
        let limit: u32 = url::query_value(&request.url, "limit").unwrap().parse().unwrap();
        assert!((1..=44).contains(&limit), "{limit}");
    }
}

/// Two hundred files that cannot be fetched, wanted again at every refresh
/// (B2): their invoices take thirty requests at most, going on after the
/// last one asked, so that each is asked in a few refreshes; the change logs
/// are read at every refresh all the same.
#[test]
fn two_hundred_files_wanted_again_leave_room_for_the_change_logs() {
    let fake = Rc::new(RefCell::new(Fake::company()));
    fake.borrow_mut().invoices = paid(3001, 200);
    let mut host = signed_in(&fake, "");
    let (_, memo) = until_done(&fake, &mut host, None, 4);
    let mut memo = memo;
    let ids: Vec<String> = (3001..3201).map(|id: u64| id.to_string()).collect();
    let wanted: Vec<&str> = ids.iter().map(String::as_str).collect();
    let mut asked_again = std::collections::BTreeSet::new();
    for n in 0..10 {
        host.now += 3 * 3600;
        let before = fake.borrow().seen.len();
        let (reply, _) = counted(&fake, &mut host, memo.as_deref(), &wanted);
        assert!(reply["problem"].is_null(), "{reply}");
        memo = reply["memo"].as_str().map(str::to_string).or(memo);
        let seen = fake.borrow().seen[before..].to_vec();
        assert!(seen.iter().any(|r| r.url.contains("/changelogs/customer_invoices?")), "refresh {n}: the change logs read");
        // The invoices asked again by their numbers: a whole read's first page carries no filter.
        for request in seen.iter().filter(|r| r.url.contains("/customer_invoices?")) {
            let Some(filter) = url::query_value(&request.url, "filter") else { continue };
            let filter: Value = serde_json::from_str(&filter).unwrap();
            asked_again.extend(filter[0]["value"].as_array().unwrap().iter().map(|v| v.as_u64().unwrap()));
        }
        if asked_again.len() == 200 {
            assert!(n >= 6, "thirty requests a refresh at most: {n}");
            return;
        }
    }
    panic!("only {} of the 200 asked again in ten refreshes", asked_again.len());
}

/// A hundred invoices changed between two refreshes (a bank's sync marking
/// them paid, B2): the change logs' places move at once, what they name
/// waits in the memo and is read over two refreshes, each within its
/// requests, every changed invoice handed.
#[test]
fn a_hundred_invoices_changed_are_read_over_a_few_refreshes() {
    let fake = Rc::new(RefCell::new(Fake::company()));
    fake.borrow_mut().invoices = paid(4001, 100);
    let mut host = signed_in(&fake, "");
    let (_, memo) = until_done(&fake, &mut host, None, 3);
    fake.borrow_mut().invoice_changes = (4001..4101u64).map(|id| json!({ "id": id, "operation": "update", "processed_at": format!("2026-12-14T11:{:02}:{:02}Z", (id - 4001) / 60, (id - 4001) % 60) })).collect();
    host.now = NOW + 3 * 3600;
    let (replies, memo) = until_done(&fake, &mut host, memo, 3);
    assert_eq!(replies.len(), 2, "two refreshes");
    let first: Value = serde_json::from_str(replies[0]["memo"].as_str().unwrap()).unwrap();
    assert_eq!(first["invoices_at"], "2026-12-14T11:01:39Z", "the log's place moved at once");
    assert!(first["invoices_left"].as_array().is_some_and(|left| !left.is_empty()), "the rest waits in the memo");
    let handed: std::collections::BTreeSet<String> = handed(&replies).into_iter().collect();
    assert_eq!(handed.len(), 100);
    let last: Value = serde_json::from_str(memo.as_deref().unwrap()).unwrap();
    assert!(last.get("invoices_left").is_none(), "nothing left");
}

/// An answer that does not have a list's shape stops the read (the review
/// of 15 December 2026, S1): said as a change of Pennylane's, never said
/// whole, nothing handed as gone; the whole read waits where it stood.
#[test]
fn an_answer_of_another_shape_is_never_taken_for_whole() {
    for body in [r#"{"data":[]}"#, r#"{"items":[],"has_more":true,"next_cursor":null}"#, r#"{"items":[]}"#, r#"{"items":{},"has_more":false}"#] {
        let fake = Rc::new(RefCell::new(Fake::company()));
        fake.borrow_mut().instead.push(("/customer_invoices".into(), 200, body.into(), Vec::new()));
        let reply = refresh(&mut signed_in(&fake, ""), None, &[]);
        assert_eq!(reply["problem"]["kind"], "changed", "{body}: {reply}");
        assert!(reply.get("invoices").is_none(), "{body}: nothing whole, nothing gone: {reply}");
        let memo: Value = serde_json::from_str(reply["memo"].as_str().unwrap()).unwrap();
        assert_eq!(memo["whole"]["stage"], "invoices", "{body}: the whole read waits where it stood");
    }
    // In a change log: its place does not move, nothing is gone.
    let fake = Rc::new(RefCell::new(Fake::company()));
    let mut host = signed_in(&fake, "");
    let first = refresh(&mut host, None, &[]);
    fake.borrow_mut().instead.push(("/changelogs/customer_invoices".into(), 200, r#"{"items":[{"id":1001,"operation":"delete"}],"has_more":true}"#.into(), Vec::new()));
    host.now = NOW + 3 * 3600;
    let later = refresh(&mut host, first["memo"].as_str(), &[]);
    assert_eq!(later["problem"]["kind"], "changed", "{later}");
    assert!(later.get("invoices").is_none(), "nothing handed as gone: {later}");
}

/// A request of a whole read that Pennylane refuses for good (400) starts it
/// again from its beginning at the next refresh, never the same place again
/// (the review of 15 December 2026, N3).
#[test]
fn a_whole_read_refused_for_good_starts_again_from_its_beginning() {
    let fake = Rc::new(RefCell::new(Fake::company()));
    fake.borrow_mut().instead.push(("/customer_invoices".into(), 400, r#"{"error":"Invalid filter"}"#.into(), Vec::new()));
    let mut host = signed_in(&fake, "");
    let first = refresh(&mut host, None, &[]);
    assert_eq!(first["problem"]["kind"], "changed", "{first}");
    let memo: Value = serde_json::from_str(first["memo"].as_str().unwrap()).unwrap();
    assert!(memo.get("whole").is_none(), "its place forgotten: {memo}");
    {
        let mut f = fake.borrow_mut();
        f.instead.clear();
        f.seen.clear();
    }
    host.now += 60;
    let again = refresh(&mut host, first["memo"].as_str(), &[]);
    assert!(fake.borrow().seen[0].url.contains("/customers?"), "from its beginning");
    assert_eq!(again["invoices"]["whole"], true, "{again}");
}

/// A whole read under way at New Year reads the whole history on both
/// sides of midnight: no page is asked with a day's filter.
#[test]
fn a_whole_read_across_new_year_asks_no_day() {
    let fake = Rc::new(RefCell::new(Fake::company()));
    {
        let mut f = fake.borrow_mut();
        f.per_page = 1;
        f.customers = (1..=18).map(|n| json!({ "id": 100 + n, "name": format!("Customer {n}") })).collect();
    }
    let mut host = signed_in(&fake, "");
    host.now = 1_798_758_000; // 2026-12-31T23:00:00Z
    let first = refresh(&mut host, None, &[]);
    assert_eq!(first["more"], true);
    host.now += 2 * 3600; // 2027-01-01T01:00:00Z
    let second = refresh(&mut host, first["memo"].as_str(), &[]);
    assert!(second["problem"].is_null(), "{second}");
    let asked: Vec<String> = fake.borrow().seen.iter().filter(|r| r.url.contains("/customer_invoices?")).map(|r| url::query_value(&r.url, "filter").unwrap_or_default()).collect();
    assert!(!asked.is_empty() && asked.iter().all(|f| !f.contains("date")), "{asked:?}");
}

/// A memo of an older version, whose whole read began from 1 January of the
/// year before, begins a whole read of the whole history at once instead of
/// the change logs; one under way keeps its first day until it ends.
#[test]
fn an_older_memo_reads_the_whole_history_at_once() {
    let fake = Rc::new(RefCell::new(Fake::company()));
    let mut host = signed_in(&fake, "");
    let first = refresh(&mut host, None, &[]);
    let mut memo: Value = serde_json::from_str(first["memo"].as_str().unwrap()).unwrap();
    assert_eq!(memo["history"], true, "{memo}");
    memo.as_object_mut().unwrap().remove("history");
    host.now += 3600;
    let seen = fake.borrow().seen.len();
    let again = refresh(&mut host, Some(&memo.to_string()), &[]);
    assert!(again["problem"].is_null(), "{again}");
    let asked: Vec<String> = fake.borrow().seen[seen..].iter().map(|r| r.url.clone()).collect();
    assert!(asked.iter().any(|u| u.contains("/customers?")) && !asked.iter().any(|u| u.contains("/changelogs/")), "a whole read, not the change logs: {asked:?}");
    assert_eq!(again["invoices"]["whole"], true, "{again}");
    // A read an older version began keeps its first day, and says its period.
    let mut under_way: Value = serde_json::from_str(again["memo"].as_str().unwrap()).unwrap();
    under_way["whole"] = json!({ "stage": "invoices", "cursor": "", "since": "2025-01-01", "began": host.now, "listed": [] });
    host.now += 3600;
    let seen = fake.borrow().seen.len();
    let older = refresh(&mut host, Some(&under_way.to_string()), &[]);
    let filters: Vec<String> = fake.borrow().seen[seen..].iter().filter(|r| r.url.contains("/customer_invoices?")).map(|r| url::query_value(&r.url, "filter").unwrap_or_default()).collect();
    assert!(!filters.is_empty() && filters.iter().all(|f| f.contains("2025-01-01")), "{filters:?}");
    assert_eq!(older["invoices"]["period"]["from"], "2025-01-01", "{older}");
    let after: Value = serde_json::from_str(older["memo"].as_str().unwrap()).unwrap();
    assert_eq!(after["history"], false, "a read from a first day is not the whole history: the next refresh reads it whole");
}

/// A detail Pennylane refuses for one invoice alone (a 404 on its payments'
/// days) is that invoice's alone (the coordinator's word of 15 December
/// 2026): the read ends whole, the twenty-nine others with their details,
/// the one kept without it and marked; asked again only a day later, never
/// gone, nothing restarted.
#[test]
fn one_invoice_whose_detail_is_refused_is_kept_without_it() {
    let fake = Rc::new(RefCell::new(Fake::company()));
    {
        let mut f = fake.borrow_mut();
        f.invoices = paid(5001, 30);
        f.instead.push(("/customer_invoices/5015/matched_transactions".into(), 404, r#"{"error":"Not found"}"#.into(), Vec::new()));
    }
    let mut host = signed_in(&fake, "");
    let (replies, memo) = until_done(&fake, &mut host, None, 2);
    let last = replies.last().unwrap();
    assert_eq!(last["invoices"]["whole"], true, "{last}");
    assert_eq!(last["invoices"]["listed"].as_array().unwrap().len(), 30, "listed: never gone");
    let items = last["invoices"]["items"].as_array().unwrap();
    assert_eq!(items.len(), 30);
    for item in items {
        let id = item["id"].as_str().unwrap();
        if id == "5015" {
            assert!(item.get("paid_on").is_none_or(|days| days == &json!([])), "kept without its detail: {item}");
        } else {
            assert_eq!(item["paid_on"], json!(["2026-11-25"]), "{id}");
        }
    }
    let kept: Value = serde_json::from_str(memo.as_deref().unwrap()).unwrap();
    assert_eq!(kept["details"], json!({ "5015/payments": NOW }), "marked, with when");
    // A day later, neither changed nor wanted, and still refused: asked again once, marked again.
    let mut other = signed_in(&fake, "");
    other.now = NOW + DAY_LATER;
    let before = fake.borrow().seen.len();
    let (still, _) = counted(&fake, &mut other, memo.as_deref(), &[]);
    let asked = |before: usize| fake.borrow().seen[before..].iter().filter(|r| r.url.contains("/5015/matched_transactions")).count();
    assert_eq!(asked(before), 1, "asked again of its own accord");
    let marked: Value = serde_json::from_str(still["memo"].as_str().unwrap()).unwrap();
    assert_eq!(marked["details"], json!({ "5015/payments": NOW + DAY_LATER }));
    other.now += 3600;
    let before = fake.borrow().seen.len();
    counted(&fake, &mut other, still["memo"].as_str(), &[]);
    assert_eq!(asked(before), 0, "not twice in a day");
    // Within the day: not asked again, even wanted.
    host.now = NOW + 3600;
    let before = fake.borrow().seen.len();
    let (soon, _) = counted(&fake, &mut host, memo.as_deref(), &["5015"]);
    assert!(soon["problem"].is_null(), "{soon}");
    assert!(!fake.borrow().seen[before..].iter().any(|r| r.url.contains("/5015/matched_transactions")), "not before a day");
    // A day later, answered: asked again, its mark gone.
    fake.borrow_mut().instead.clear();
    host.now = NOW + DAY_LATER;
    let before = fake.borrow().seen.len();
    let (later, _) = counted(&fake, &mut host, soon["memo"].as_str(), &["5015"]);
    assert!(fake.borrow().seen[before..].iter().any(|r| r.url.contains("/5015/matched_transactions")), "asked again a day later");
    assert_eq!(later["invoices"]["items"][0]["paid_on"], json!(["2026-11-25"]));
    let kept: Value = serde_json::from_str(later["memo"].as_str().unwrap()).unwrap();
    assert!(kept.get("details").is_none(), "{kept}");
}

/// A day and a minute.
const DAY_LATER: i64 = 86_400 + 60;

/// A list Pennylane refuses for good restarts the whole read once a day at
/// most: refused twice in a day, it restarts once; the card says why and
/// since when; nothing is handed as whole meanwhile. A day later it may
/// restart again.
#[test]
fn a_list_refused_twice_in_a_day_restarts_once() {
    let fake = Rc::new(RefCell::new(Fake::company()));
    fake.borrow_mut().instead.push(("/customer_invoices".into(), 400, r#"{"error":"Invalid filter"}"#.into(), Vec::new()));
    let mut host = signed_in(&fake, "");
    let first = refresh(&mut host, None, &[]);
    assert_eq!(first["problem"]["kind"], "changed", "{first}");
    assert!(first["problem"]["detail"].as_str().unwrap().contains("since 2026-12-14T10:00:00Z"), "{first}");
    assert!(first.get("invoices").is_none(), "nothing whole, nothing gone");
    let memo: Value = serde_json::from_str(first["memo"].as_str().unwrap()).unwrap();
    assert!(memo.get("whole").is_none(), "restarted: {memo}");
    // Again within the day: it starts from its beginning, is refused again, and keeps its place.
    fake.borrow_mut().seen.clear();
    host.now += 60;
    let second = refresh(&mut host, first["memo"].as_str(), &[]);
    assert!(fake.borrow().seen[0].url.contains("/customers?"), "the restart of the first refusal");
    assert!(second["problem"]["detail"].as_str().unwrap().contains("since 2026-12-14T10:00:00Z"), "since the first: {second}");
    let memo: Value = serde_json::from_str(second["memo"].as_str().unwrap()).unwrap();
    assert_eq!(memo["whole"]["stage"], "invoices", "not restarted twice in a day: {memo}");
    fake.borrow_mut().seen.clear();
    host.now += 60;
    let third = refresh(&mut host, second["memo"].as_str(), &[]);
    assert!(fake.borrow().seen[0].url.contains("/customer_invoices?"), "the same place, no restart");
    // A day after the restart: it may restart again.
    host.now = NOW + DAY_LATER;
    let fourth = refresh(&mut host, third["memo"].as_str(), &[]);
    let memo: Value = serde_json::from_str(fourth["memo"].as_str().unwrap()).unwrap();
    assert!(memo.get("whole").is_none(), "restarted again after a day: {memo}");
}

/// The token refused (401), even on one invoice's detail, stops the
/// refresh with a sign-in problem: nothing is marked, nothing said whole.
#[test]
fn a_401_on_a_detail_stops_everything_until_a_sign_in() {
    let fake = Rc::new(RefCell::new(Fake::company()));
    fake.borrow_mut().instead.push(("/customer_invoices/1003/matched_transactions".into(), 401, r#"{"error":"Unauthorized"}"#.into(), Vec::new()));
    let reply = refresh(&mut signed_in(&fake, ""), None, &[]);
    assert_eq!(reply["problem"]["kind"], "sign-in", "{reply}");
    assert!(reply["invoices"].get("whole").is_none(), "{reply}");
    let memo: Value = serde_json::from_str(reply["memo"].as_str().unwrap()).unwrap();
    assert!(memo.get("details").is_none(), "a 401 is no invoice's own: {memo}");
}

/// Pennylane asks to wait (429), on a detail too, or says it is down for a
/// while (503 with retry-after): the refresh waits as long as it says,
/// nothing marked; down without saying how long, it says it is unreachable.
#[test]
fn a_429_or_a_service_down_waits_as_it_says() {
    let fake = Rc::new(RefCell::new(Fake::company()));
    fake.borrow_mut().instead.push(("/customer_invoices/1003/matched_transactions".into(), 429, "{}".into(), vec![("retry-after".into(), "45".into())]));
    let reply = refresh(&mut signed_in(&fake, ""), None, &[]);
    assert!(reply["problem"].is_null(), "{reply}");
    let memo: Value = serde_json::from_str(reply["memo"].as_str().unwrap()).unwrap();
    assert_eq!(memo["wait_until"], NOW + 45);
    assert!(memo.get("details").is_none(), "a wait is no invoice's own: {memo}");
    let fake = Rc::new(RefCell::new(Fake::company()));
    fake.borrow_mut().instead.push(("/customer_invoices".into(), 503, "{}".into(), vec![("retry-after".into(), "120".into())]));
    let reply = refresh(&mut signed_in(&fake, ""), None, &[]);
    assert!(reply["problem"].is_null(), "{reply}");
    let memo: Value = serde_json::from_str(reply["memo"].as_str().unwrap()).unwrap();
    assert_eq!(memo["wait_until"], NOW + 120);
    assert!(reply["more"].as_bool() != Some(true), "a longer wait: the ordinary rhythm");
    let fake = Rc::new(RefCell::new(Fake::company()));
    fake.borrow_mut().instead.push(("/customer_invoices".into(), 503, "{}".into(), Vec::new()));
    let reply = refresh(&mut signed_in(&fake, ""), None, &[]);
    assert_eq!(reply["problem"]["kind"], "unreachable", "{reply}");
}
