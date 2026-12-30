#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""A stand-in of Pennylane's company API, version 2, for trials without an account.

It answers as Pennylane's reference says, never as Sioul's extension expects:
written from the reference's pages alone (each rule names its page and the date
it was read), before the extension's code was looked at. Where the reference
says nothing, a scenario says what to answer, and the journal says it was asked.
It serves the invented company of company.json and Python's standard library is
all it needs. It listens on this computer alone.

    python3 server.py --port 8443 --cert chain.pem --key key.pem \\
        --journal journal.jsonl --scenario scenario.json

    --cert, --key   TLS with this certificate; without them, plain HTTP, for a look with curl
    --host          127.0.0.1 unless named
    --journal       one JSON line a request (never a token); standard output unless named
    --scenario      a file read again at each request: the name of a scenario, or a
                    JSON object of settings on top of one ({"scenario": "firm", …})
    --clean-pace    no pace limit (for a look by hand; a trial keeps it)

The scenarios (SCENARIOS, below): plain, firm, firm-list-of-companies,
bare-scopes, scopes-missing, token-refused-after, rate-limited-at,
pdf-elsewhere, pdf-not-a-pdf, pdf-expired, changes.
"""
import argparse
import base64
import binascii
import datetime
import hashlib
import hmac
import json
import pathlib
import re
import ssl
import sys
import threading
import time
import urllib.parse
from collections import defaultdict, deque
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

HERE = pathlib.Path(__file__).resolve().parent
API = "/api/external/v2"
SITE = "https://app.pennylane.com"
UTC = datetime.timezone.utc
# reference/getcustomerinvoices, 29 Dec 2026: "Available fields and values".
COMPARED = {"lt", "lteq", "gt", "gteq", "eq", "not_eq", "in", "not_in"}
AMONG = {"eq", "not_eq", "in", "not_in"}
INVOICE_FILTERS = {
    "id": COMPARED, "date": COMPARED, "customer_id": COMPARED, "billing_subscription_id": COMPARED, "quote_id": COMPARED,
    "invoice_number": AMONG, "draft": {"eq"}, "credit_note": {"eq"}, "self_billed": {"eq"}, "external_reference": {"eq"}, "flow_id": AMONG, "category_id": {"in"},
}
# reference/getcustomers, 29 Dec 2026.
CUSTOMER_FILTERS = {
    "id": COMPARED, "customer_type": {"eq", "not_eq"}, "ledger_account_id": AMONG, "name": {"start_with", "eq"},
    "external_reference": AMONG | {"start_with"}, "reg_no": AMONG, "emails": {"in"},
}
# docs/rate-limiting-1, 6 Feb 2026: 25 requests in 5 seconds, for a token.
PACE, WINDOW = 25, 5.0
# reference/getcustomerinvoice: "The URL will expire after 30 minutes."
LINK_LASTS = 30 * 60
# reference/getcustomerinvoiceschanges: "Changes for the last 4 weeks are retained".
KEPT = datetime.timedelta(weeks=4)

READS = ["customer_invoices:readonly", "customers:readonly"]
DEFAULTS = {
    # What /me gives as the token's scopes. The scopes page (docs/v2-scopes, 31 Mar 2026) writes
    # them « customers:readonly »; the schema of /me gives bare names as its example.
    "scopes": READS,
    # What a firm's token without X-Company-Id gets: 400 (docs/firm-api, « Errors », 30 Dec 2026).
    # Another status, or "no-company" (200 from /me, its company null, as its schema allows), on demand.
    "firm_without_company": 400,
    # GET /companies: no page of the company API names it (404 on 29 Dec 2026).
    "companies": False,
    # Refused (401) once this many requests were answered since the scenario was set.
    "token_refused_after": None,
    # The request, counted since the scenario was set, that answers 429, and what it asks to wait.
    "rate_limited_at": None, "retry_after": 60,
    # "plain", "elsewhere" (the link sends on to a host of its own), "not-a-pdf" (a web page).
    # "expired": 404, plain words (the reference says a link lasts thirty minutes, not what follows).
    "pdf": "plain",
    # The company's changes made, and in the change logs.
    "changes": False,
}
SCENARIOS = {
    "plain": {},
    "firm": {"firm_without_company": 400},
    "firm-list-of-companies": {"firm_without_company": "no-company", "companies": True},
    "bare-scopes": {"scopes": ["customer_invoices", "customers"]},
    "scopes-missing": {"scopes": ["customers:readonly"]},
    "token-refused-after": {"token_refused_after": 5},
    "rate-limited-at": {"rate_limited_at": 5},
    "pdf-elsewhere": {"pdf": "elsewhere"},
    "pdf-not-a-pdf": {"pdf": "not-a-pdf"},
    "pdf-expired": {"pdf": "expired"},
    "changes": {"changes": True},
}


class Refused(Exception):
    def __init__(self, status, body, headers=None):
        super().__init__(status)
        self.status, self.body, self.headers = status, body, headers or {}


def error(status, code, message, details=None):
    """docs/error-handling-status-codes, 6 Feb 2026: error (a machine's code), message, details."""
    body = {"error": code, "message": message}
    if details is not None:
        body["details"] = details
    return Refused(status, body)


def bad(message):
    return error(400, "bad_request", message)


def stamp(at):
    """As the reference's examples: 2023-08-30T10:08:08.146343Z."""
    return at.astimezone(UTC).strftime("%Y-%m-%dT%H:%M:%S.%fZ")


def a_pdf(words):
    """A small true PDF, one page, with these words."""
    drawn = f"BT /F1 18 Tf 72 760 Td ({words}) Tj ET".encode("ascii", "replace")
    parts = [b"<</Type/Catalog/Pages 2 0 R>>", b"<</Type/Pages/Kids[3 0 R]/Count 1>>",
             b"<</Type/Page/Parent 2 0 R/MediaBox[0 0 595 842]/Contents 4 0 R/Resources<</Font<</F1 5 0 R>>>>>>",
             b"<</Length %d>>stream\n%s\nendstream" % (len(drawn), drawn), b"<</Type/Font/Subtype/Type1/BaseFont/Helvetica>>"]
    out, at = b"%PDF-1.4\n", []
    for n, part in enumerate(parts, 1):
        at.append(len(out))
        out += b"%d 0 obj%s endobj\n" % (n, part)
    table = len(out)
    out += b"xref\n0 6\n0000000000 65535 f \n" + b"".join(b"%010d 00000 n \n" % a for a in at)
    return out + b"trailer<</Size 6/Root 1 0 R>>\nstartxref\n%d\n%%%%EOF\n" % table


class Company:
    """company.json, and its changes once a scenario asked for them."""

    def __init__(self, path=HERE / "company.json", now=None):
        whole = json.loads(pathlib.Path(path).read_text(encoding="utf-8"))
        self.company, self.user, self.tokens = whole["company"], whole["user"], whole["tokens"]
        self.kinds = {kind: {one["id"]: one for one in whole[kind]} for kind in ("customers", "customer_invoices")}
        self.changes, self.logs = whole["changes"], {kind: [] for kind in self.kinds}
        self.changed = False
        self.touched = {}
        self.started = now or datetime.datetime.now(UTC)
        self.secret = hashlib.sha256(str(time.time_ns()).encode()).digest()

    def change(self, now):
        if self.changed:
            return
        self.changed = True
        tick = 0
        for kind, of in self.changes.items():
            for one in of:
                at, tick = now + datetime.timedelta(microseconds=tick), tick + 1
                held = self.kinds[kind]
                if one["operation"] == "delete":
                    held.pop(one["id"])
                elif one["operation"] == "insert":
                    held[one["id"]] = one["record"]
                else:
                    held[one["id"]] = {**held[one["id"]], **one["set"]}
                self.touched[kind, one["id"]] = at
                self.logs[kind].append({"id": one["id"], "operation": one["operation"], "processed_at": stamp(at), "updated_at": stamp(at), "created_at": self.made(one)})

    def made(self, one):
        day = one.get("date")
        return f"{day}T09:00:00.000000Z" if day else "2023-01-02T09:00:00.000000Z"

    def times(self, kind, one):
        made = self.made(one)
        at = self.touched.get((kind, one["id"]))
        return {"created_at": made, "updated_at": stamp(at) if at else made}

    # --- the records, as the reference shapes them

    def customer(self, one):
        """reference/getcustomers, 29 Dec 2026: a company or an individual."""
        ident = one["id"]
        shared = {
            "id": ident, "name": one["name"], "billing_iban": None, "payment_conditions": "30_days", "recipient": one["recipient"], "phone": one["phone"], "reference": None,
            "notes": None, "ledger_account": {"id": 4000 + ident, "number": f"411{ident}", "url": f"{SITE}{API}/ledger_accounts/{4000 + ident}"}, "emails": one["emails"],
            "billing_address": one["billing_address"], "delivery_address": {"address": "", "postal_code": "", "city": "", "country_alpha2": "FR"}, **self.times("customers", one),
            "customer_type": one["customer_type"], "external_reference": f"standin-{ident}", "billing_language": "fr_FR",
            "mandates": {"url": f"{SITE}{API}/gocardless_mandates"}, "pro_account_mandates": {"url": f"{SITE}{API}/pro_account/mandates"}, "contacts": {"url": f"{SITE}{API}/customers/{ident}/contacts"},
        }
        if one["customer_type"] == "company":
            return {**shared, "vat_number": one["vat_number"], "reg_no": one["reg_no"], "electronic_billing_address": None, "public_administration": False}
        return {**shared, "first_name": one["first_name"], "last_name": one["last_name"]}

    def line(self, invoice, at, one):
        """reference/getcustomerinvoiceinvoicelines, 29 Dec 2026."""
        amounts = {}
        if invoice["currency"] == "EUR":
            amounts = {"amount": one["currency_amount"], "tax": one["currency_tax"]}
        else:
            rate = float(invoice["exchange_rate"])
            amounts = {"amount": f"{float(one['currency_amount']) * rate:.2f}", "tax": f"{float(one['currency_tax']) * rate:.2f}"}
        return {
            **one, **amounts, "description": "", "unit": None, "product": None, "ean_code": None, "ledger_account": {"id": 1255, "number": "706000", "url": f"{SITE}{API}/ledger_accounts/1255"},
            "discount": {"type": "absolute", "value": "0"}, "section_rank": None, "rank": at, "imputation_dates": None,
            # "service_date: single service date (end_date only)"; its start is "null for single-date types"
            "performance_period": {"start_date": None, "end_date": invoice["date"], "date_type": "service_date"}, **self.times("customer_invoices", invoice), "substance": "services", "custom_fields": [],
        }

    def lines(self, invoice):
        return [self.line(invoice, at, one) for at, one in enumerate(invoice["invoice_lines"])]

    def invoice(self, one):
        """reference/getcustomerinvoices, 29 Dec 2026: its lines are an address, never the lines."""
        ident = one["id"]
        beside = lambda name: {"url": f"{SITE}{API}/customer_invoices/{ident}/{name}"}
        named = lambda kind, other: {"id": other, "url": f"{SITE}{API}/{kind}/{other}"} if other else None
        kept = ("id", "label", "invoice_number", "currency", "amount", "currency_amount", "currency_amount_before_tax", "exchange_rate", "date", "deadline", "currency_tax", "tax",
                "paid", "status", "draft", "remaining_amount_with_tax", "remaining_amount_without_tax")
        return {
            **{key: one[key] for key in kept},
            # "Null if the company does not use German accounting": this one is French
            "performance_date": None, "language": "fr_FR", "email_status": "not_sent" if one["draft"] else "sent", "discount": {"type": "absolute", "value": "0"},
            "ledger_entry": {"id": 42000 + ident}, "public_file_url": self.link(ident) if one["has_pdf"] else None, "filename": f"{one['invoice_number'] or 'brouillon'}.pdf" if one["has_pdf"] else None,
            "special_mention": None, "sale_type": "services", "customer": named("customers", one["customer_id"]), "payment_method_ledger_account": None,
            "invoice_line_sections": beside("invoice_line_sections"), "invoice_lines": beside("invoice_lines"), "custom_header_fields": beside("custom_header_fields"), "categories": beside("categories"),
            "pdf_invoice_free_text": "", "pdf_invoice_subject": "", "pdf_description": None, "billing_subscription": None, "credited_invoice": named("customer_invoices", one["credited_invoice_id"]),
            "customer_invoice_template": None, "transaction_reference": None, "payments": beside("payments"), "matched_transactions": beside("matched_transactions"), "appendices": beside("appendices"),
            "installments": None, "quote": None, "external_reference": f"standin-{ident}", "purchase_order_reference": None, "contract_reference": None, "sales_order_reference": None, "seller_identifiers": [],
            "electronic_billing_address": None, "e_invoicing": None, "custom_fields": [], "factur_x": False, "schematron_validation_status": None,
            "archived_at": f"{one['date']}T10:00:00.000000Z" if one["status"] == "archived" else None, **self.times("customer_invoices", one),
        }

    def transaction(self, one):
        """reference/getcustomerinvoicematchedtransactions, 29 Dec 2026."""
        at = f"{one['date']}T06:00:00.000000Z"
        return {
            "id": one["id"], "label": one["label"], "attachment_required": False, "date": one["date"], "outstanding_balance": "0.0", "created_at": at, "updated_at": at, "archived_at": None,
            "currency": "EUR", "currency_amount": one["amount"], "amount": one["amount"], "currency_fee": None, "fee": None, "journal": {"id": 42},
            "bank_account": {"id": 53, "url": f"{SITE}{API}/bank_accounts/53"}, "pro_account_expense": None, "customer": None, "categories": [],
        }

    # --- a PDF's link

    def signed(self, ident, until):
        said = f"{ident}.{until}"
        return said + "." + hmac.new(self.secret, said.encode(), hashlib.sha256).hexdigest()[:24]

    def link(self, ident):
        token = base64.b64encode(self.signed(ident, int(time.time()) + LINK_LASTS).encode()).decode()
        return f"{SITE}/public/invoice/pdf?" + urllib.parse.urlencode({"encrypted_id": token})

    def linked(self, token):
        """The invoice a link names, None once its thirty minutes passed or for one never given."""
        try:
            said = base64.b64decode(token, validate=True).decode()
            ident, until, _ = said.split(".")
        except (ValueError, binascii.Error):
            return None
        if not hmac.compare_digest(said, self.signed(ident, until)) or int(until) < time.time():
            return None
        return int(ident)


def compared(value, operator, asked):
    if operator in ("in", "not_in"):
        return (value in asked) == (operator == "in")
    if operator == "start_with":
        return str(value).lower().startswith(str(asked).lower())
    if operator in ("eq", "not_eq"):
        return (value == asked) == (operator == "eq")
    if value is None:
        return False
    return {"lt": value < asked, "lteq": value <= asked, "gt": value > asked, "gteq": value >= asked}[operator]


def as_asked(field, value):
    """A filter's value in the field's own type; a number or a yes may come as a string."""
    if field in ("draft", "credit_note", "self_billed"):
        if str(value).lower() not in ("true", "false"):
            raise bad(f"Invalid value for filter {field}")
        return str(value).lower() == "true"
    if field == "id" or field.endswith("_id"):
        if field == "flow_id":
            return str(value)
        if not re.fullmatch(r"\d+", str(value)):
            raise bad(f"Invalid value for filter {field}")
        return int(value)
    if field == "date":
        try:
            return datetime.date.fromisoformat(str(value)).isoformat()
        except ValueError:
            raise bad("Invalid value for filter date") from None
    return str(value)


def filtered(records, raw, allowed, read):
    """docs/setting-up-filters: a JSON array of {field, operator, value}; `in` takes an array."""
    if raw is None:
        return records
    try:
        asked = json.loads(raw)
        assert isinstance(asked, list) and all(isinstance(f, dict) and {"field", "operator", "value"} <= set(f) for f in asked)
    except (ValueError, AssertionError):
        raise bad("The filter must be a JSON array of objects with field, operator and value") from None
    for one in asked:
        field, operator, value = one["field"], one["operator"], one["value"]
        if operator not in allowed.get(field, ()):
            raise bad(f"Unsupported filter: {field} {operator}")
        if operator in ("in", "not_in"):
            if not isinstance(value, list):
                raise bad(f"The value of {field} {operator} must be an array")
            value = [as_asked(field, v) for v in value]
        else:
            value = as_asked(field, value)
        if field == "emails":
            records = [r for r in records if set(r["emails"]) & set(value)]
        else:
            records = [r for r in records if compared(read(r, field), operator, value)]
    return records


def invoice_field(one, field):
    if field == "credit_note":
        return one["status"] == "credit_note"
    if field == "self_billed":
        return False
    if field == "external_reference":
        return f"standin-{one['id']}"
    return one.get(field)


def customer_field(one, field):
    if field == "external_reference":
        return f"standin-{one['id']}"
    if field == "ledger_account_id":
        return 4000 + one["id"]
    return one.get(field)


class Standin:
    """The answers, apart from the network: `answer` takes a request and gives (status, headers, body)."""

    def __init__(self, company, scenario=lambda: "plain", paced=True, clock=time.monotonic):
        self.company, self.scenario, self.paced, self.clock = company, scenario, paced, clock
        self.lock = threading.Lock()
        self.asked = defaultdict(deque)
        self.said, self.count = None, 0
        self.room = {}

    def settings(self):
        said = self.scenario()
        if said != self.said:
            self.said, self.count = said, 0
        chosen = said if isinstance(said, dict) else {"scenario": said}
        name = chosen.get("scenario", "plain")
        if name not in SCENARIOS:
            raise SystemExit(f"No scenario {name!r}: {', '.join(SCENARIOS)}")
        unknown = set(chosen) - set(DEFAULTS) - {"scenario"}
        if unknown:
            raise SystemExit(f"No setting {', '.join(sorted(unknown))}: {', '.join(DEFAULTS)}")
        return name, {**DEFAULTS, **SCENARIOS[name], **{k: v for k, v in chosen.items() if k != "scenario"}}

    def answer(self, method, target, headers):
        """And what the journal says of it."""
        with self.lock:
            name, settings = self.settings()
            split = urllib.parse.urlsplit(target)
            query = dict(urllib.parse.parse_qsl(split.query, keep_blank_values=True))
            bearer = re.fullmatch(r"[Bb]earer (.+)", headers.get("Authorization") or "")
            whose = next((k for k, v in self.company.tokens.items() if bearer and v == bearer[1]), None)
            noted = {
                "at": stamp(datetime.datetime.now(UTC)), "scenario": name, "method": method, "path": split.path,
                "query": {k: v for k, v in query.items() if k not in ("filter", "encrypted_id")}, "length": len(target),
                "token": whose or ("wrong" if headers.get("Authorization") else "none"), "company": headers.get("X-Company-Id"), "agent": bool(headers.get("User-Agent")),
            }
            if "filter" in query:
                try:
                    noted["filter"] = json.loads(query["filter"])
                except ValueError:
                    noted["filter"] = query["filter"]
            if method != "GET":
                noted["WRITE"] = True
            self.room = {}
            try:
                status, more, body = self.answered(method, split.path, query, headers, whose, settings, noted)
            except Refused as no:
                status, more, body = no.status, no.headers, no.body
            noted["status"] = status
            return status, {**self.room, **more}, body, noted

    def answered(self, method, path, query, headers, whose, settings, noted):
        if method != "GET":
            raise error(405, "method_not_allowed", "This stand-in is read only")
        if path == "/public/invoice/pdf":
            return self.pdf(query, settings, noted)
        if path == "/standin/elsewhere.pdf":
            noted["elsewhere"] = True
            return 200, {"Content-Type": "application/pdf"}, a_pdf("elsewhere")
        if not path.startswith(API + "/"):
            raise Refused(404, {"error": "Not Found", "status": 404})
        self.count += 1
        after = settings["token_refused_after"]
        if whose is None or after is not None and self.count > after:
            # The 401 of every reference page, 29 Dec 2026.
            raise Refused(401, {"error": "The access token is invalid", "status": 401})
        self.pace(whose, settings)
        if whose == "firm":
            # docs/firm-api, 22 Oct 2026: each request of a firm's token names its company.
            company = headers.get("X-Company-Id")
            if company is None:
                self.no_company(path, settings, noted)
            elif not re.fullmatch(r"\d+", company):
                raise bad("X-Company-Id must be an integer")
            elif int(company) != self.company.company["id"]:
                raise Refused(404, {"error": "Not Found", "status": 404})
        if settings["changes"]:
            self.company.change(datetime.datetime.now(UTC))
        return 200, {}, self.read(path[len(API):], query, whose, headers, settings, noted)

    def pace(self, whose, settings):
        if settings["rate_limited_at"] == self.count:
            raise self.wait(settings["retry_after"])
        now, asked = self.clock(), self.asked[whose]
        while asked and now - asked[0] >= WINDOW:
            asked.popleft()
        if self.paced and len(asked) >= PACE:
            raise self.wait(max(1, round(WINDOW - (now - asked[0]))))
        asked.append(now)
        # "Every API response includes the following headers"
        self.room = {"ratelimit-limit": str(PACE), "ratelimit-remaining": str(max(0, PACE - len(asked))), "ratelimit-reset": str(int(time.time() + WINDOW - (now - asked[0])))}

    def wait(self, seconds):
        """docs/rate-limiting-1, 6 Feb 2026: plain words, and these headers."""
        return Refused(429, f"Rate limit exceeded. Please retry in {seconds} seconds.".encode(),
                       {"Content-Type": "text/plain", "retry-after": str(seconds), "ratelimit-limit": str(PACE), "ratelimit-remaining": "0", "ratelimit-reset": str(int(time.time()) + seconds)})

    def no_company(self, path, settings, noted):
        says = settings["firm_without_company"]
        noted["firm_without_company"] = True
        if says == "no-company":
            if path in (API + "/me", API + "/companies"):
                return
            says = 400
        raise error(says, "forbidden" if says == 403 else "bad_request", "X-Company-Id is required")

    def scope(self, settings, name):
        if not {name, name + ":readonly", name + ":all"} & set(settings["scopes"]):
            # docs/error-handling-status-codes, « Missing scope ».
            raise error(403, "forbidden", f"Missing scope: {name}:readonly")

    def read(self, path, query, whose, headers, settings, noted):
        company = self.company
        if path == "/me":
            bound = whose == "company" or headers.get("X-Company-Id") is not None
            return {"user": company.user, "company": company.company if bound else None, "scopes": settings["scopes"]}
        if path == "/companies" and settings["companies"]:
            return {"items": [{"id": company.company["id"], "name": company.company["name"]}], "has_more": False, "next_cursor": None}
        if path == "/customers":
            self.scope(settings, "customers")
            of, more = self.page(path, query, filtered(list(company.kinds["customers"].values()), query.get("filter"), CUSTOMER_FILTERS, customer_field), ("id",))
            return {"items": [company.customer(one) for one in of], **more}
        if path == "/customer_invoices":
            self.scope(settings, "customer_invoices")
            of, more = self.page(path, query, filtered(list(company.kinds["customer_invoices"].values()), query.get("filter"), INVOICE_FILTERS, invoice_field), ("id", "date"))
            out = {"items": [company.invoice(one) for one in of], **more}
            include = query.get("include")
            if include not in (None, "", "invoice_lines"):
                raise bad(f"Unsupported include: {include}")
            # Those made from imported accounting entries, left out unless asked; this company has none.
            if query.get("include_invoices_created_from_ledger_entries", "false") not in ("true", "false"):
                raise bad("include_invoices_created_from_ledger_entries must be true or false")
            if include == "invoice_lines" and of:
                out["included"] = {"invoice_lines": {str(one["id"]): self.included(one) for one in of}}
            return out
        beside = re.fullmatch(r"/customer_invoices/(\d+)(/invoice_lines|/matched_transactions)?", path)
        if beside:
            self.scope(settings, "customer_invoices")
            one = company.kinds["customer_invoices"].get(int(beside[1]))
            if one is None:
                raise Refused(404, {"error": "Not Found", "status": 404})
            if beside[2] is None:
                return company.invoice(one)
            if beside[2] == "/invoice_lines":
                of, more = self.page(path, query, company.lines(one), ("id", "rank"))
                return {"items": of, **more}
            # "An archived or draft invoice returns an empty list."
            held = [] if one["status"] in ("archived", "draft") else one["matched_transactions"]
            of, more = self.page(path, query, held, ("id",))
            return {"items": [company.transaction(t) for t in of], **more}
        if path in ("/changelogs/customers", "/changelogs/customer_invoices"):
            kind = path.rsplit("/", 1)[1]
            self.scope(settings, kind)
            return self.log(path, query, company.logs[kind])
        noted["unknown"] = True
        raise Refused(404, {"error": "Not Found", "status": 404})

    def included(self, one):
        """« Invoice lines grouped by parent invoice ID », 20 at most each (reference/getcustomerinvoices)."""
        lines = self.company.lines(one)
        more = len(lines) > 20
        return {"items": lines[:20], "has_more": more, "next_url": f"{SITE}{API}/customer_invoices/{one['id']}/invoice_lines?sort=rank&cursor={self.cursor('/customer_invoices/%d/invoice_lines' % one['id'], 20)}" if more else None}

    # --- lists: docs/using-cursor-based-pagination, 3 Jun 2026

    def limit(self, query, most):
        raw = query.get("limit", "20")
        if not re.fullmatch(r"\d+", raw) or not 1 <= int(raw) <= most:
            raise bad(f"limit must be between 1 and {most}")
        return int(raw)

    def cursor(self, path, at):
        """A place alone: "sort" and "filter" are to be sent again with it, or the list goes on in another order."""
        return base64.urlsafe_b64encode(json.dumps([path, at]).encode()).decode()

    def at(self, path, query):
        """Where a cursor says the list goes on; one of another list is refused (400)."""
        if not query.get("cursor"):
            return 0
        try:
            of, at = json.loads(base64.urlsafe_b64decode(query["cursor"]))
            assert of == path
        except (ValueError, AssertionError, TypeError, binascii.Error):
            raise bad("Invalid cursor") from None
        return at

    def page(self, path, query, records, sorts):
        limit = self.limit(query, 100)
        start, sort = self.at(path, query), query.get("sort") or "-id"
        field = sort.lstrip("-")
        if field not in sorts:
            raise bad(f"Unsupported sort: {field}")
        ordered = sorted(records, key=lambda r: (r[field], r["id"]), reverse=sort.startswith("-"))
        more = start + limit < len(ordered)
        return ordered[start:start + limit], {"has_more": more, "next_cursor": self.cursor(path, start + limit) if more else None}

    def log(self, path, query, records):
        """reference/getcustomerinvoiceschanges, 29 Dec 2026."""
        limit = self.limit(query, 1000)
        since = query.get("start_date")
        if since and query.get("cursor"):
            raise bad("start_date and cursor cannot be used together")
        begin, kept = 0, records
        if since:
            try:
                day = datetime.datetime.fromisoformat(since.replace("Z", "+00:00"))
                assert day.tzinfo is not None
            except (ValueError, AssertionError):
                raise bad("start_date must be an RFC 3339 date") from None
            if day < datetime.datetime.now(UTC) - KEPT:
                raise error(422, "unprocessable_entity", "start_date is older than 4 weeks")
            # "at or after this date"
            begin = next((n for n, r in enumerate(records) if datetime.datetime.fromisoformat(r["processed_at"].replace("Z", "+00:00")) >= day), len(records))
        else:
            begin = self.at(path, query)
        more = begin + limit < len(kept)
        return {"items": kept[begin:begin + limit], "has_more": more, "next_cursor": self.cursor(path, begin + limit) if more else None}

    def pdf(self, query, settings, noted):
        ident = self.company.linked(query.get("encrypted_id", ""))
        noted["pdf"] = ident
        one = self.company.kinds["customer_invoices"].get(ident)
        if one is None or settings["pdf"] == "expired":
            raise Refused(404, b"Not Found", {"Content-Type": "text/plain"})
        if settings["pdf"] == "elsewhere":
            return 302, {"Location": "https://files.standin.example/standin/elsewhere.pdf"}, b""
        if settings["pdf"] == "not-a-pdf":
            return 200, {"Content-Type": "text/html"}, b"<!doctype html><title>Pennylane</title><p>Not the file."
        return 200, {"Content-Type": "application/pdf"}, a_pdf(f"{one['invoice_number'] or 'DRAFT'} {one['currency_amount']} {one['currency']}")


def served(standin, journal):
    class Handler(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"
        server_version = "standin"
        sys_version = ""

        def go(self):
            size = int(self.headers.get("Content-Length") or 0)
            self.rfile.read(size)
            status, more, body, noted = standin.answer(self.command, self.path, self.headers)
            raw = body if isinstance(body, bytes) else json.dumps(body, ensure_ascii=False).encode()
            journal(noted)
            self.send_response(status)
            for key, value in {"Content-Type": "application/json", **more}.items():
                self.send_header(key, value)
            self.send_header("Content-Length", str(len(raw)))
            self.end_headers()
            if self.command != "HEAD":
                self.wfile.write(raw)

        do_GET = do_HEAD = do_POST = do_PUT = do_PATCH = do_DELETE = do_OPTIONS = go

        def log_message(self, *_):
            pass

    return Handler


def main():
    about = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    about.add_argument("--host", default="127.0.0.1")
    about.add_argument("--port", type=int, default=8080)
    about.add_argument("--cert")
    about.add_argument("--key")
    about.add_argument("--journal")
    about.add_argument("--scenario")
    about.add_argument("--clean-pace", action="store_true")
    asked = about.parse_args()
    if bool(asked.cert) != bool(asked.key):
        about.error("--cert and --key go together")

    def scenario():
        if not asked.scenario:
            return "plain"
        try:
            text = pathlib.Path(asked.scenario).read_text(encoding="utf-8").strip()
        except FileNotFoundError:
            return "plain"
        return json.loads(text) if text.startswith("{") else text or "plain"

    out = open(asked.journal, "a", encoding="utf-8") if asked.journal else sys.stdout
    writing = threading.Lock()

    def journal(noted):
        with writing:
            out.write(json.dumps(noted, ensure_ascii=False) + "\n")
            out.flush()

    server = ThreadingHTTPServer((asked.host, asked.port), served(Standin(Company(), scenario, not asked.clean_pace), journal))
    server.daemon_threads = True
    if asked.cert:
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain(asked.cert, asked.key)
        server.socket = context.wrap_socket(server.socket, server_side=True)
    print(f"The stand-in listens on {asked.host}:{server.server_address[1]}", file=sys.stderr, flush=True)
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass


if __name__ == "__main__":
    main()
