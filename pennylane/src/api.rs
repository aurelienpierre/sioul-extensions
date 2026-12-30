// SPDX-License-Identifier: GPL-3.0-or-later

//! Pennylane's answers read into Sioul's shapes: a customer as a contact, a
//! customer invoice as an invoice. Read leniently: a field that is absent,
//! null, or of another type than expected is no value, never the whole
//! answer; an amount that is not a decimal string Sioul reads is left out.
//!
//! The shapes are those of Pennylane's v2 company API reference (read 14
//! and 29 December 2026): lists `{items, has_more, next_cursor}`, customers of two
//! kinds (`company`, `individual`), invoices with `invoice_number`,
//! `status`, `date`, `deadline`, amounts as strings, `customer {id}`,
//! `public_file_url`; their lines beside the list when it is asked with
//! `include=invoice_lines` (`included.invoice_lines`, by invoice, twenty at
//! most each), else by their own path; the days of the service in each line's
//! `performance_period` (the invoice's own `performance_date` is null for a
//! company that is not German). What the reference leaves open (a
//! field's exact name in an answer) is read under each name it may take, and
//! checked with a real account before use.

use serde_json::Value;
use sioul_extension::{Contact, Invoice, InvoiceFile, InvoiceLine, PersonId, PostalAddress, decimal};

/// A JSON value as a text: a string as it is, a number written out; "" otherwise.
pub fn text(value: &Value) -> String {
    match value {
        Value::String(text) => text.trim().to_string(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

/// The first of `names` that holds a text.
fn first(value: &Value, names: &[&str]) -> String {
    names.iter().map(|n| text(&value[*n])).find(|t| !t.is_empty()).unwrap_or_default()
}

/// An amount as Sioul reads one, or "" (`decimal`: never a float's exponent).
pub fn amount(value: &Value) -> String {
    let text = text(value);
    if decimal(&text) { text } else { String::new() }
}

/// A day `YYYY-MM-DD` from a day or an RFC 3339 instant; "" otherwise.
pub fn day(value: &Value) -> String {
    let text = text(value);
    let head = text.get(..10).unwrap_or("");
    let fits = head.len() == 10 && head.bytes().enumerate().all(|(i, b)| if i == 4 || i == 7 { b == b'-' } else { b.is_ascii_digit() });
    if fits { head.to_string() } else { String::new() }
}

/// An id as text: Pennylane's ids are numbers.
pub fn id(value: &Value) -> String {
    text(&value["id"])
}

/// A customer of Pennylane as a person of the set of customers: its id, its
/// name (an individual's first and last names kept apart), its addresses
/// (billing first, then delivery), its e-mail addresses and phone, and its
/// identifiers (a company's VAT number and registration number, a SIREN of 9
/// digits, a SIRET of 14). Its IBAN is never read.
pub fn customer(value: &Value) -> Option<Contact> {
    let id = id(value);
    let given = first(value, &["first_name"]);
    let family = first(value, &["last_name"]);
    let joined = [given.as_str(), family.as_str()].iter().filter(|p| !p.is_empty()).copied().collect::<Vec<_>>().join(" ");
    let name = Some(first(value, &["name"])).filter(|n| !n.is_empty()).unwrap_or(joined);
    if id.is_empty() || name.is_empty() {
        return None;
    }
    let address = |value: &Value| PostalAddress {
        lines: text(&value["address"]).lines().map(str::trim).filter(|l| !l.is_empty()).map(str::to_string).collect(),
        postcode: text(&value["postal_code"]),
        city: text(&value["city"]),
        country: text(&value["country_alpha2"]).to_ascii_uppercase(),
    };
    let addresses: Vec<PostalAddress> = [address(&value["billing_address"]), address(&value["delivery_address"])].into_iter().filter(|a| *a != PostalAddress::default()).fold(Vec::new(), |mut all, a| {
        if !all.contains(&a) {
            all.push(a);
        }
        all
    });
    let mut emails: Vec<String> = value["emails"].as_array().map(|all| all.iter().map(text).filter(|e| !e.is_empty()).collect()).unwrap_or_default();
    let single = text(&value["email"]);
    if !single.is_empty() && !emails.contains(&single) {
        emails.push(single);
    }
    let phones: Vec<String> = [text(&value["phone"])].into_iter().filter(|p| !p.is_empty()).collect();
    let mut ids = Vec::new();
    let vat = text(&value["vat_number"]);
    if !vat.is_empty() {
        ids.push(PersonId { kind: "vat".into(), value: vat });
    }
    let registration = text(&value["reg_no"]);
    let digits: String = registration.chars().filter(char::is_ascii_digit).collect();
    if !registration.is_empty() {
        let kind = match digits.len() {
            9 if digits.len() == registration.chars().filter(|c| !c.is_whitespace()).count() => "siren",
            14 if digits.len() == registration.chars().filter(|c| !c.is_whitespace()).count() => "siret",
            _ => "registration",
        };
        ids.push(PersonId { kind: kind.into(), value: registration });
    }
    let org = if given.is_empty() && family.is_empty() { String::new() } else { first(value, &["company_name"]) };
    Contact { id, name, given, family, phones, emails, org, note: String::new(), addresses, ids, profiles: Vec::new() }.bounded()
}

/// A line of an invoice.
fn line(value: &Value) -> InvoiceLine {
    let discount = match &value["discount"] {
        Value::Object(_) => amount(&value["discount"]["value"]),
        other => amount(other),
    };
    InvoiceLine {
        label: first(value, &["label"]),
        description: first(value, &["description"]),
        quantity: amount(&value["quantity"]),
        unit: first(value, &["unit"]),
        unit_price: Some(amount(&value["raw_currency_unit_price"])).filter(|p| !p.is_empty()).unwrap_or_else(|| amount(&value["unit_price"])),
        vat: first(value, &["vat_rate"]),
        amount: Some(amount(&value["currency_amount_before_tax"])).filter(|p| !p.is_empty()).unwrap_or_else(|| amount(&value["amount"])),
        discount,
    }
}

/// Lines in the order of the invoice's PDF: by section, then by their place
/// in it (`section_rank`, `rank`), as Pennylane's reference says to sort
/// them; as they came where neither is said.
pub fn lines(values: &[Value]) -> Vec<InvoiceLine> {
    let mut ordered: Vec<&Value> = values.iter().collect();
    let place = |line: &Value, name: &str| line[name].as_i64().unwrap_or(i64::MAX);
    ordered.sort_by_key(|line| (place(line, "section_rank"), place(line, "rank")));
    ordered.into_iter().map(line).collect()
}

/// The lines an invoice carries, as Pennylane writes them: its
/// `invoice_lines` list when it holds them, whole; none when it holds only
/// their link, or some of them that it does not say are all
/// (`has_more: false`).
pub fn lines_of(value: &Value) -> Option<&Vec<Value>> {
    let held = &value["invoice_lines"];
    held.as_array().or_else(|| held["items"].as_array().filter(|_| held["has_more"].as_bool() == Some(false)))
}

/// Its lines put in an invoice, in the PDF's order, and the days they bill:
/// the first and the last of their `performance_period`s. A single day says
/// its end alone (`start_date` null).
pub fn put_lines(invoice: &mut Invoice, values: &[Value]) {
    invoice.lines = lines(values);
    let mut days: Vec<String> = values.iter().flat_map(|line| [day(&line["performance_period"]["start_date"]), day(&line["performance_period"]["end_date"])]).filter(|day| !day.is_empty()).collect();
    days.sort();
    invoice.service_from = days.first().cloned().unwrap_or_default();
    invoice.service_to = days.last().cloned().unwrap_or_default();
}

/// The invoices of a list's answer, each with its lines put back in it where
/// the answer holds them beside the list (`included.invoice_lines`, an
/// object by the invoice's id: `{items, has_more, next_url}`). An invoice the
/// answer says nothing of, or whose lines it holds in part, keeps their link
/// alone (`lines_of`): they are asked by its own path.
pub fn with_lines(items: Vec<Value>, answer: &Value) -> Vec<Value> {
    let beside = &answer["included"]["invoice_lines"];
    items
        .into_iter()
        .map(|mut item| {
            let held = &beside[id(&item).as_str()];
            if held["items"].is_array() {
                item["invoice_lines"] = held.clone();
            }
            item
        })
        .collect()
}

/// A customer invoice of Pennylane as an invoice for Sioul: its number (none
/// on a draft), kind (a credit note when its status or kind says so), state
/// (Pennylane's own word), days, amounts as decimal strings, customer,
/// credited invoice, references, e-invoicing, its lines and the days they
/// bill when the answer holds them, its PDF's link (`public_file_url`, a draft's never: a draft's PDF
/// has no final number), and its last change.
pub fn invoice(value: &Value) -> Option<Invoice> {
    let id = id(value);
    if id.is_empty() {
        return None;
    }
    let state = first(value, &["status"]);
    // Pennylane's `amount` is in euros, its `currency_*` in the invoice's
    // currency; what is left to pay says no currency: read only for an
    // invoice in euros, where both are one (the sandbox may tell more).
    let currency = first(value, &["currency"]).to_ascii_uppercase();
    let euros = currency.is_empty() || currency == "EUR";
    let draft = value["draft"].as_bool().unwrap_or(false) || state == "draft";
    let credit = value["credit_note"].as_bool().unwrap_or(false) || state == "credit_note" || first(value, &["kind", "invoice_kind"]) == "credit_note";
    let left = if euros { amount(&value["remaining_amount_with_tax"]) } else { String::new() };
    let paid = value["paid"].as_bool().unwrap_or(false) || state == "paid";
    let url = first(value, &["public_file_url", "file_url"]);
    let file = (!draft && url.starts_with("https://")).then(|| InvoiceFile { url, name: first(value, &["filename", "file_name"]) });
    let e_invoicing = match &value["e_invoicing"] {
        Value::Object(_) => text(&value["e_invoicing"]["status"]),
        other => text(other),
    };
    let mut read = Invoice {
        id,
        number: if draft { String::new() } else { first(value, &["invoice_number", "number"]) },
        kind: if credit { "credit-note".into() } else { "invoice".into() },
        draft,
        state,
        date: day(&value["date"]),
        due: day(&value["deadline"]),
        service_from: String::new(),
        service_to: String::new(),
        total: Some(amount(&value["currency_amount"])).filter(|a| !a.is_empty() || !euros).unwrap_or_else(|| amount(&value["amount"])),
        currency,
        before_tax: amount(&value["currency_amount_before_tax"]),
        tax: amount(&value["currency_tax"]),
        left,
        paid,
        paid_on: Vec::new(),
        label: first(value, &["label"]),
        customer: id_of(&value["customer"]),
        customer_name: first(&value["customer"], &["name"]),
        credits: id_of(&value["credited_invoice"]),
        external_reference: first(value, &["external_reference"]),
        purchase_order: first(value, &["purchase_order_reference"]),
        e_invoicing,
        factur_x: value["factur_x"].as_bool().unwrap_or(false),
        lines: Vec::new(),
        file,
        updated: text(&value["updated_at"]),
    };
    if let Some(lines) = lines_of(value) {
        put_lines(&mut read, lines);
    }
    Some(read)
}

/// An id a field names: `{id}` or a number.
fn id_of(value: &Value) -> String {
    match value {
        Value::Object(_) => text(&value["id"]),
        other => text(other),
    }
}

/// Whether its answer holds an invoice's lines (`include=invoice_lines`), or only their link.
pub fn holds_lines(value: &Value) -> bool {
    lines_of(value).is_some()
}

/// The days of the payments matched to an invoice (`…/matched_transactions`), never their labels.
pub fn paid_days(value: &Value) -> Vec<String> {
    let mut days: Vec<String> = value["items"].as_array().map(|all| all.iter().map(|t| day(&t["date"])).filter(|d| !d.is_empty()).collect()).unwrap_or_default();
    days.sort();
    days.dedup();
    days.truncate(sioul_extension::MOST_PAID_ON);
    days
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_customer_reads_as_a_person() {
        let company = json!({ "id": 7, "name": "Exemple SARL", "customer_type": "company", "emails": ["compta@example.org", ""], "phone": "+33 1 23 45 67 89",
            "billing_address": { "address": "1 rue de l'Exemple\nBât. B", "postal_code": "75001", "city": "Paris", "country_alpha2": "fr" },
            "delivery_address": { "address": "1 rue de l'Exemple\nBât. B", "postal_code": "75001", "city": "Paris", "country_alpha2": "FR" },
            "vat_number": "FR00123456789", "reg_no": "123 456 789", "billing_iban": "FR76 0000 0000 0000" });
        let person = customer(&company).unwrap();
        assert_eq!((person.id.as_str(), person.name.as_str()), ("7", "Exemple SARL"));
        assert_eq!(person.emails, vec!["compta@example.org".to_string()]);
        assert_eq!(person.addresses, vec![PostalAddress { lines: vec!["1 rue de l'Exemple".into(), "Bât. B".into()], postcode: "75001".into(), city: "Paris".into(), country: "FR".into() }], "the same delivery address kept once");
        assert_eq!(person.ids, vec![PersonId { kind: "vat".into(), value: "FR00123456789".into() }, PersonId { kind: "siren".into(), value: "123 456 789".into() }]);
        assert!(!serde_json::to_string(&person).unwrap().contains("FR76"), "the IBAN is never read");
        let individual = json!({ "id": 8, "customer_type": "individual", "first_name": "Marie", "last_name": "Exemple", "email": "marie@example.org", "reg_no": "ABC" });
        let person = customer(&individual).unwrap();
        assert_eq!((person.name.as_str(), person.given.as_str(), person.family.as_str()), ("Marie Exemple", "Marie", "Exemple"));
        assert_eq!(person.ids, vec![PersonId { kind: "registration".into(), value: "ABC".into() }]);
        assert!(customer(&json!({ "id": 9 })).is_none(), "no name");
    }

    #[test]
    fn an_invoice_reads_with_exact_amounts() {
        let value = json!({ "id": 1001, "invoice_number": "F-2026-0042", "status": "late", "draft": false, "date": "2026-11-20", "deadline": "2026-12-20", "currency": "eur",
            "amount": "120.0", "currency_amount": "120.00", "currency_amount_before_tax": "100.00", "currency_tax": "20.00", "remaining_amount_with_tax": "120.00", "paid": false,
            "customer": { "id": 7, "url": "https://app.pennylane.com/api/external/v2/customers/7" }, "credited_invoice": null, "external_reference": "shop-12",
            "public_file_url": "https://app.pennylane.com/public/invoice/pdf?token=abc", "filename": "F-2026-0042.pdf", "updated_at": "2026-11-20T10:00:00Z",
            "e_invoicing": { "status": "not_eligible" },
            "invoice_lines": [{ "label": "Massage", "quantity": "2", "unit": "hour", "raw_currency_unit_price": "41.666667", "vat_rate": "FR_200", "currency_amount_before_tax": "83.33", "discount": { "type": "absolute", "value": "0" } }] });
        let read = invoice(&value).unwrap();
        assert_eq!((read.id.as_str(), read.number.as_str(), read.kind.as_str(), read.state.as_str()), ("1001", "F-2026-0042", "invoice", "late"));
        assert_eq!((read.total.as_str(), read.before_tax.as_str(), read.tax.as_str(), read.left.as_str(), read.currency.as_str()), ("120.00", "100.00", "20.00", "120.00", "EUR"));
        assert_eq!((read.customer.as_str(), read.credits.as_str(), read.e_invoicing.as_str()), ("7", "", "not_eligible"));
        assert_eq!(read.lines[0].unit_price, "41.666667");
        assert_eq!(read.lines[0].vat, "FR_200");
        assert_eq!(read.file.as_ref().map(|f| f.name.as_str()), Some("F-2026-0042.pdf"));
        // A draft: no number, no file (a draft's PDF has no final number).
        let draft = invoice(&json!({ "id": 1002, "status": "draft", "draft": true, "invoice_number": "", "public_file_url": "https://app.pennylane.com/x.pdf" })).unwrap();
        assert!(draft.draft && draft.number.is_empty() && draft.file.is_none());
        // A credit note answering an invoice.
        let credit = invoice(&json!({ "id": 1003, "status": "credit_note", "credited_invoice": { "id": 1001 } })).unwrap();
        assert_eq!((credit.kind.as_str(), credit.credits.as_str()), ("credit-note", "1001"));
        // An amount Sioul would not read is left out, never the invoice.
        assert_eq!(invoice(&json!({ "id": 1004, "currency_amount": 1.2e30 })).unwrap().total, "");
        assert!(!holds_lines(&json!({ "invoice_lines": { "url": "https://app.pennylane.com/x" } })));
        assert!(!holds_lines(&json!({ "invoice_lines": { "items": [{ "label": "one" }] } })), "not said to be all: not taken for all");
        // The days billed: over all the lines, a single day saying its end alone; the invoice's own `performance_date` not read.
        let billed = invoice(&json!({ "id": 1008, "performance_date": "2020-01-01", "invoice_lines": [
            { "label": "a", "performance_period": { "start_date": null, "end_date": "2026-11-12", "date_type": "service_date" } },
            { "label": "b", "performance_period": { "start_date": "2026-11-03", "end_date": "2026-11-28", "date_type": "service_period" } },
            { "label": "c", "performance_period": null }] })).unwrap();
        assert_eq!((billed.service_from.as_str(), billed.service_to.as_str()), ("2026-11-03", "2026-11-28"));
        let unsaid = invoice(&json!({ "id": 1009, "performance_date": "2026-11-12", "invoice_lines": [{ "label": "a" }] })).unwrap();
        assert_eq!((unsaid.service_from.as_str(), unsaid.service_to.as_str()), ("", ""));
        // The lines beside the list, by invoice: put back in it when they are whole; in the PDF's order.
        let list = json!({ "items": [{ "id": 1 }, { "id": 2 }, { "id": 3 }], "included": { "invoice_lines": {
            "1": { "items": [{ "label": "last", "section_rank": 2, "rank": 0 }, { "label": "second", "section_rank": 1, "rank": 1 }, { "label": "first", "section_rank": 1, "rank": 0 }], "has_more": false, "next_url": null },
            "2": { "items": [{ "label": "one of many" }], "has_more": true, "next_url": "https://app.pennylane.com/x" } } } });
        let held = with_lines(list["items"].as_array().unwrap().clone(), &list);
        assert_eq!(lines(lines_of(&held[0]).unwrap()).iter().map(|l| l.label.as_str()).collect::<Vec<_>>(), ["first", "second", "last"]);
        assert!(!holds_lines(&held[1]) && !holds_lines(&held[2]), "in part, or not said: asked by their own path");
        assert_eq!(with_lines(vec![json!({ "id": 1 })], &json!({ "items": [] })), vec![json!({ "id": 1 })], "nothing beside the list");
        // Another currency: never the euros' `amount` for its total, and what is left (no currency said) not read.
        let dollars = invoice(&json!({ "id": 1005, "status": "upcoming", "currency": "USD", "amount": "92.50", "remaining_amount_with_tax": "92.50" })).unwrap();
        assert_eq!((dollars.total.as_str(), dollars.left.as_str(), dollars.currency.as_str()), ("", "", "USD"));
        let dollars = invoice(&json!({ "id": 1006, "currency": "usd", "amount": "92.50", "currency_amount": "100.00", "remaining_amount_with_tax": "92.50" })).unwrap();
        assert_eq!((dollars.total.as_str(), dollars.left.as_str()), ("100.00", ""));
        let euros = invoice(&json!({ "id": 1007, "amount": "120.00", "remaining_amount_with_tax": "20.00" })).unwrap();
        assert_eq!((euros.total.as_str(), euros.left.as_str()), ("120.00", "20.00"), "no currency said: euros, as Pennylane's default");
        assert_eq!(paid_days(&json!({ "items": [{ "date": "2026-11-22", "label": "a bank's words" }, { "date": "2026-11-21T08:00:00Z" }, { "date": "2026-11-22" }] })), vec!["2026-11-21".to_string(), "2026-11-22".to_string()]);
    }
}
