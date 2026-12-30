#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Writes the stand-in's company, company.json, by one rule.

Everything in it is invented: no name, number, address or amount is anyone's.
Names are « Exemple », e-mail addresses end in .example (RFC 2606), and phone
numbers are in 01 99 00 and 06 39 98, which France's numbering plan keeps for
works of fiction (Arcep, plan national de numérotation, « Numéros pour œuvres
audiovisuelles »).

    python3 company.py            writes company.json beside this file
    python3 company.py --check    exits with 1 when company.json is not what
                                  the rule makes

What each record holds is named as Pennylane's API names it; server.py adds
the fields that follow from these (addresses of other resources, the day of
service, which is the invoice's own) or are the same for all (nulls).
"""
import datetime
import json
import pathlib
import sys
from decimal import ROUND_HALF_UP, Decimal

HERE = pathlib.Path(__file__).resolve().parent
RATES = {"FR_200": Decimal("0.20"), "FR_100": Decimal("0.10"), "FR_55": Decimal("0.055"), "exempt": Decimal(0)}
RATE_NAMES = list(RATES)
WORKS = ["Consultation", "Séance de suivi", "Bilan", "Atelier", "Compte rendu", "Déplacement"]
CENT = Decimal("0.01")


def money(value):
    return str(value.quantize(CENT, ROUND_HALF_UP))


def company_customer(ident, name, **more):
    return {"id": ident, "customer_type": "company", "name": name, "recipient": "", "phone": "", "emails": [], "vat_number": "", "reg_no": "",
            "billing_address": {"address": f"{ident % 90 + 1} rue de l’Exemple", "postal_code": "00000", "city": "Exempleville", "country_alpha2": "FR"}, **more}


def person(ident, first, last, **more):
    return {"id": ident, "customer_type": "individual", "name": f"{first} {last}", "first_name": first, "last_name": last, "recipient": "", "phone": "", "emails": [],
            "billing_address": {"address": f"{ident % 90 + 1} rue de l’Exemple", "postal_code": "00000", "city": "Exempleville", "country_alpha2": "FR"}, **more}


def customers():
    # The eight written by hand, each for one way of finding (or not) a card of cards/.
    out = [
        company_customer(1001, "Fournil Exemple SARL", vat_number="FR00999999990", reg_no="999999990", emails=["compta@fournil.example"], phone="01 99 00 10 01"),
        # Its card writes the number +33 1 99 00 12 34.
        person(1002, "Ada", "Exemple", phone="01 99 00 12 34"),
        # The card's address differs by its capitals alone.
        person(1003, "Basile", "Exemple", emails=["Basile.Exemple@Courrier.example"]),
        # A card has this name and nothing else in common: never bound by the name alone.
        person(1004, "Camille", "Exemple", phone="06 39 98 10 04", emails=["camille@autre.example"]),
        # A parent and a child behind one landline, a card each: the number alone would say neither, the name with it does.
        person(1005, "Diane", "Exemple", phone="01 99 00 55 55"),
        person(1006, "Élie", "Exemple", phone="01 99 00 55 55"),
        # Nothing to be reached by.
        person(1007, "Faustine", "Exemple"),
        # The change log gives this one another number (changes, below).
        person(1008, "Gaspard", "Exemple", phone="06 39 98 10 08"),
    ]
    for n in range(9, 131):
        ident = 1000 + n
        if n % 5 == 0:
            out.append(company_customer(ident, f"Société Exemple {n:03}", emails=[f"societe{n:03}@exemple.example"], phone=f"01 99 00 2{n:03}"[:14]))
        else:
            out.append(person(ident, f"Prénom{n:03}", "Exemple", emails=[f"client{n:03}@exemple.example"], phone=f"06 39 98 {n // 100:02} {n % 100:02}"))
    for one in out:
        digits = one["phone"].replace(" ", "")
        if digits:
            assert len(digits) in (10,) and digits[:6] in ("019900", "063998"), one
    return out


def lines(ident, count):
    out = []
    for n in range(count):
        rate = RATE_NAMES[(ident + n) % 4]
        quantity = 1 + (ident + n) % 3
        unit = Decimal(20 + (ident * 7 + n * 13) % 90) + Decimal((ident + n) % 4) / 4
        before = (unit * quantity).quantize(CENT, ROUND_HALF_UP)
        tax = (before * RATES[rate]).quantize(CENT, ROUND_HALF_UP)
        out.append({
            "id": ident * 1000 + n, "label": WORKS[(ident + n) % len(WORKS)], "quantity": str(quantity), "vat_rate": rate,
            "raw_currency_unit_price": money(unit), "currency_amount_before_tax": money(before), "currency_tax": money(tax), "currency_amount": money(before + tax),
        })
    return out


def invoice(n, state):
    """The nth invoice (from 1), its day following its number."""
    ident = 20000 + n
    first = datetime.date(2023, 1, 9)
    day = first + datetime.timedelta(days=(n - 1) * 1420 // 599)
    # One with 105 lines, five with 25: more than a list's 20, and more than a page's 100.
    count = 105 if n == 300 else 25 if n % 110 == 0 else 1 + n % 4
    of = lines(ident, count)
    sign = -1 if state == "credit_note" else 1
    if sign < 0:
        for one in of:
            for key in ("raw_currency_unit_price", "currency_amount_before_tax", "currency_tax", "currency_amount"):
                one[key] = money(-Decimal(one[key]))
    before = sum((Decimal(l["currency_amount_before_tax"]) for l in of), Decimal(0))
    tax = sum((Decimal(l["currency_tax"]) for l in of), Decimal(0))
    total = before + tax
    currency = "USD" if state == "dollars" else "EUR"
    rate = Decimal("0.90") if currency == "USD" else Decimal(1)
    status = {"dollars": "upcoming"}.get(state, state)
    draft = status == "draft"
    unnumbered = status in ("draft", "incomplete", "proforma")
    # Two shapes of numbers; the second has 17 characters.
    number = "" if unnumbered else f"F{day.year}-{n:04}" if n % 2 else f"FA-{day.year}-{day.month:02}-{n:06}"
    out = {
        "id": ident, "invoice_number": number, "label": f"Facture {number}" if number else None, "currency": currency, "exchange_rate": str(rate),
        "currency_amount": money(total), "currency_amount_before_tax": money(before), "currency_tax": money(tax), "amount": money(total * rate), "tax": money(tax * rate),
        "date": day.isoformat(), "deadline": (day + datetime.timedelta(days=30)).isoformat(),
        "status": status, "draft": draft, "paid": status == "paid", "customer_id": 1001 + (n * 7) % 130,
        # Drafts: half have a PDF already, which holds no final number.
        "has_pdf": not draft or n % 2 == 0, "credited_invoice_id": None, "matched_transactions": [], "invoice_lines": of,
    }
    left = total
    parts = 0
    if status == "paid":
        parts, left = 1 + n % 2, Decimal(0)
        sums = [total] if parts == 1 else [(total / 2).quantize(CENT), total - (total / 2).quantize(CENT)]
    elif status == "partially_paid":
        parts = 1
        sums = [(total / 3).quantize(CENT)]
        left = total - sums[0]
    elif status in ("cancelled", "archived", "credit_note"):
        left = Decimal(0)
    for p in range(parts):
        paid_on = day + datetime.timedelta(days=12 + 15 * p)
        # A bank's words: they must be found nowhere in Sioul.
        out["matched_transactions"].append({"id": ident * 10 + p, "date": paid_on.isoformat(), "label": f"VIR SEPA MOTS-DE-LA-BANQUE {ident}", "amount": money(sums[p])})
    out["remaining_amount_with_tax"] = money(left * rate)
    out["remaining_amount_without_tax"] = money((left - left * tax / total) * rate) if total else "0.00"
    return out


def invoices():
    counts = {"paid": 150, "partially_paid": 20, "upcoming": 240, "late": 90, "draft": 40, "credit_note": 20, "cancelled": 10, "dollars": 10, "archived": 10, "incomplete": 5, "proforma": 5}
    total = sum(counts.values())
    assert total == 600
    # Spread one kind among the others, always the same way: the kind furthest behind its share comes next.
    given = dict.fromkeys(counts, 0)
    out = []
    for n in range(1, total + 1):
        state = max(counts, key=lambda k: (counts[k] * n / total - given[k], k))
        given[state] += 1
        out.append(invoice(n, state))
    assert given == counts, given
    # Each credit note answers the last numbered invoice before it.
    for at, one in enumerate(out):
        if one["status"] == "credit_note":
            answered = next((o for o in reversed(out[:at]) if o["status"] in ("upcoming", "late", "paid")), None) or next(o for o in out if o["status"] == "upcoming")
            one["credited_invoice_id"] = answered["id"]
            one["customer_id"] = answered["customer_id"]
    return out


def changes(of):
    """What the scenario « changes » does, in order, as the change logs then say it."""
    credited = {o["credited_invoice_id"] for o in of}
    first = lambda status: next(o for o in of if o["status"] == status and o["id"] not in credited)
    paid, draft, numbered = first("upcoming"), first("draft"), first("late")
    added = invoice(601, "upcoming")
    return {
        "customer_invoices": [
            {"operation": "update", "id": paid["id"], "set": {
                "status": "paid", "paid": True, "remaining_amount_with_tax": "0.00", "remaining_amount_without_tax": "0.00",
                "matched_transactions": [{"id": paid["id"] * 10, "date": "2026-12-20", "label": f"VIR SEPA MOTS-DE-LA-BANQUE {paid['id']}", "amount": paid["amount"]}]}},
            {"operation": "delete", "id": draft["id"]},
            {"operation": "delete", "id": numbered["id"]},
            {"operation": "insert", "id": added["id"], "record": added},
        ],
        "customers": [{"operation": "update", "id": 1008, "set": {"phone": "06 39 98 20 08"}}],
    }


def made():
    of = invoices()
    whole = {
        "company": {"id": 501, "name": "Atelier Exemple SARL", "reg_no": "999999991", "trade_name": None, "accounting_logic": "FR_PCG"},
        "user": {"id": 77, "first_name": "Zoé", "last_name": "Exemple", "email": "zoe@atelier.example", "locale": "fr"},
        "tokens": {"company": "standin-company-token", "firm": "standin-firm-token"},
        "customers": customers(),
        "customer_invoices": of,
        "changes": changes(of),
    }
    # One record a line: a change of the rule reads as a change of records.
    line = lambda value: json.dumps(value, ensure_ascii=False, separators=(",", ":"))
    parts = []
    for key, value in whole.items():
        if isinstance(value, list):
            parts.append(f'"{key}":[\n' + ",\n".join(map(line, value)) + "\n]")
        else:
            parts.append(f'"{key}":{line(value)}')
    return "{\n" + ",\n".join(parts) + "\n}\n"


if __name__ == "__main__":
    at = HERE / "company.json"
    text = made()
    if sys.argv[1:] == ["--check"]:
        if not at.exists() or at.read_text(encoding="utf-8") != text:
            sys.exit("company.json is not what company.py makes: run it again")
    elif not sys.argv[1:]:
        at.write_text(text, encoding="utf-8")
    else:
        sys.exit(__doc__)
