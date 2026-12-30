#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""What a trial through Sioul's window must have come to, step by step (trial.toml).

Run by Sioul's tools/trial/drive.py inside its sandbox, after each step, with the step's name: it reads
the stand-in's journal, what Sioul keeps (through `sioul store cat`) and what an agent reads (`sioul mcp`),
and compares them with company.json. A line a check: passed, or failed with what was expected and found.
"""
import collections
import json
import os
import pathlib
import subprocess
import sys

from server import API, HERE, PACE, WINDOW

STEP = sys.argv[1] if len(sys.argv) > 1 else ""
FAILED = []


def check(what, found, expected=True):
    good = found == expected
    print(f"passed: {what}" if good else f"FAILED: {what}: expected {str(expected)[:300]}, found {str(found)[:300]}")
    if not good:
        FAILED.append(what)


def sioul(*words, **more):
    return subprocess.run([os.environ["TRIAL_SIOUL"], *words], capture_output=True, text=True, **more)


def kept(path):
    return sioul("store", "cat", path, "--any").stdout


def agent(*calls):
    """The answers of Sioul's agents' server to these tools, in one session of it."""
    asked = [{"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "trial", "version": "0"}}},
             {"jsonrpc": "2.0", "method": "notifications/initialized"}]
    asked += [{"jsonrpc": "2.0", "id": n, "method": "tools/call", "params": {"name": name, "arguments": arguments}} for n, (name, arguments) in enumerate(calls, 1)]
    said = sioul("mcp", input="".join(json.dumps(one) + "\n" for one in asked), timeout=300)
    answers = {one["id"]: one for one in map(json.loads, said.stdout.splitlines()) if "id" in one}
    out = []
    for n in range(1, len(calls) + 1):
        result = answers.get(n, {}).get("result") or {"isError": True, "content": [{"text": str(answers.get(n) or said.stderr[-300:])}]}
        out.append((not result.get("isError"), result.get("structuredContent") or {}, "\n".join(part.get("text", "") for part in result.get("content", []))))
    return out


def company(changed):
    whole = json.loads((HERE / "company.json").read_text(encoding="utf-8"))
    invoices = {one["id"]: one for one in whole["customer_invoices"]}
    customers = {one["id"]: one for one in whole["customers"]}
    gone = []
    for kind, of in ((invoices, "customer_invoices"), (customers, "customers")) if changed else ():
        for one in whole["changes"].get(of, []):
            if one["operation"] == "delete":
                gone.append(kind.pop(one["id"]))
            elif one["operation"] == "insert":
                kind[one["id"]] = one["record"]
            else:
                kind[one["id"]] = {**kind[one["id"]], **one["set"]}
    return invoices, customers, gone


def journal():
    lines = (pathlib.Path(os.environ["TRIAL_OUT"]) / "journal.jsonl").read_text(encoding="utf-8").splitlines()
    return [json.loads(line) for line in lines]


def record():
    import tomllib
    read = tomllib.loads(kept("state/extensions.toml") or "")
    return next((one for one in read.get("extension", []) if one["offer"]["id"] == "pennylane"), {})


def asked_fairly(requests):
    check("nothing but GET reached the service", [r["method"] for r in requests if r.get("WRITE")], [])
    check("no address the reference does not know", [r["path"] for r in requests if r.get("unknown")], [])
    check("the token goes with the API's requests alone", {r["token"] for r in requests if r["path"].startswith(API)} <= {"company"} and not any(r["token"] != "none" for r in requests if not r["path"].startswith(API)))
    import datetime
    at = [datetime.datetime.fromisoformat(r["at"].replace("Z", "+00:00")).timestamp() for r in requests if r["path"].startswith(API)]
    busiest = max((sum(1 for other in at if one <= other < one + WINDOW) for one in at), default=0)
    check(f"never more than {PACE} requests in {WINDOW:.0f} seconds (the most: {busiest})", busiest <= PACE)


def the_books(changed, without=()):
    """Every invoice as Pennylane has it, each with its PDF but those of `without`."""
    invoices, customers, gone = company(changed)
    (well, data, said), = agent(("external_invoices", {}))
    if not well:
        return check("the agents' server lists the external invoices", said[:200], "a list") or {}
    found = {one["id"]: one for one in data["invoices"]}
    left = {str(one["id"]) for one in gone if not one["draft"]}
    check("every invoice is kept, none twice", (len(found), len(data["invoices"])), (len(invoices) + len(left), len(invoices) + len(left)))
    check("the numbered one deleted there stays, marked; the draft goes", ({i for i, one in found.items() if one["gone"]}, [str(one["id"]) for one in gone if one["draft"] and str(one["id"]) in found]), (left, []))
    wrong = collections.defaultdict(list)
    for ident, one in invoices.items():
        got = found.get(str(ident))
        if got is None:
            wrong["missing"].append(ident)
            continue
        same = {
            "number": (got["number"], one["invoice_number"] or ""), "state": (got["state"], one["status"]), "day": (got["date"], one["date"]), "due": (got["due"], one["deadline"] or ""),
            "total": (got["total"], one["currency_amount"]), "before tax": (got["before_tax"], one["currency_amount_before_tax"]), "tax": (got["tax"], one["currency_tax"]), "currency": (got["currency"], one["currency"]),
            "left": (got["left"], one["remaining_amount_with_tax"] if one["currency"] == "EUR" else ""), "payments": (got["paid_on"], sorted({t["date"] for t in one["matched_transactions"]})),
            "lines": ([line.get("label", "") for line in got["lines"]], [line["label"] for line in one["invoice_lines"]]),
            "lines' amounts": ([line.get("amount", "") for line in got["lines"]], [line["currency_amount_before_tax"] for line in one["invoice_lines"]]),
            "credits": (bool(got["credits"]), bool(one["credited_invoice_id"])), "draft": (got["draft"], one["draft"]),
            "PDF": (got["has_file"], not one["draft"] and ident not in without),
        }
        for what, (have, want) in same.items():
            if have != want:
                wrong[what].append((ident, have, want))
    check("each invoice's number, state, days, amounts, lines, payments and PDF", {what: (len(some), some[0]) for what, some in wrong.items()}, {})
    return found


def first(requests):
    calls = [r for r in requests if r["path"] == API + "/customer_invoices"]
    check("no refusal, no wait", sorted({r["status"] for r in requests}), [200])
    check("the first page of the whole history is asked once", sum(1 for r in calls if r["query"].get("sort") == "id" and "filter" not in r), 1)
    found = the_books(False)
    invoices, customers, _ = company(False)
    names = ("Ada Exemple", "Basile Exemple", "Camille Exemple", "Diane Exemple", "Élie Exemple")
    contacts = dict(zip(names, agent(*(("search_contacts", {"query": name}) for name in names))))
    for name, cards, why in (("Ada Exemple", 1, "the number written another way"), ("Basile Exemple", 1, "the address in other capitals"), ("Camille Exemple", 2, "a name alone binds nothing"),
                             ("Diane Exemple", 1, "a landline two cards share binds the namesake"), ("Élie Exemple", 1, "the same")):
        well, data, said = contacts[name]
        check(f"{name}: {cards} card(s), {why}", sum(1 for one in data["contacts"] if one["name"] == name) if well else said[:200], cards)
    (well, data, said), = agent(("clients", {}))
    clients = data.get("clients", [])
    # A client with a card carries its card, whose name is its own; one without has its name written.
    uid = lambda address: address.removeprefix("urn:uuid:").rsplit("/", 1)[-1].casefold()
    named = {name for one in clients for name in (one["fields"]["name"], (one["fields"]["billing"] or {}).get("name", ""))}
    held = {uid(card) for one in clients for card in one["fields"]["cards"]}
    others = sorted({one["name"] for one in customers.values()} - named)
    by_card = agent(*(("search_contacts", {"query": name}) for name in others)) if others else []
    lost = [name for name, (_, data, _) in zip(others, by_card) if not any(uid(one["uri"]) in held for one in data.get("contacts", []) if one["name"] == name)]
    check("a client for each customer", len(clients) if well else said[:200], len(customers))
    check("each customer is a client", lost[:5] if well else said[:200], [])
    tied = [one for one in found.values() if one["client"]["tie"] in ("hand", "found") or one["client"]["items"]]
    check("each invoice finds its client", (len(tied), bool(found)), (len(found), True))
    nothing_leaks()


def nothing_leaks():
    log = kept("state/extensions/pennylane.log")
    window = (pathlib.Path(os.environ["TRIAL_OUT"]) / "window.log").read_text(encoding="utf-8", errors="replace")
    invoices, customers, _ = company(True)
    for where, text in (("the extension's log", log), ("the window's words", window)):
        check(f"{where}: neither the token nor a customer's name", [w for w in ["standin-company-token", *(c["name"] for c in customers.values())] if w in text], [])
    check("a bank's words are in no invoice", "MOTS-DE-LA-BANQUE" in json.dumps(agent(("external_invoices", {}))[0][1]), False)
    plain = subprocess.run(["grep", "-rlE", "standin-company-token|MOTS-DE-LA-BANQUE", os.environ["HOME"]], capture_output=True, text=True).stdout.split()
    check("nor in clear in any file of the profile", plain, [])


def elsewhere(requests):
    refused = [r for r in requests if r["status"] == 302]
    check("the PDF was asked, and its other host never", (bool(refused), any(r.get("elsewhere") for r in requests)), (True, False))
    the_books(True, without={20601})
    check("it is asked again", "20601" in record().get("wanted", []))


def changes(requests):
    the_books(True)
    check("read from the change logs, never whole again", any(r["path"].startswith(API + "/changelogs/") for r in requests) and not any(r["query"].get("sort") == "id" and r["path"] == API + "/customer_invoices" for r in requests))
    well, data, said = agent(("search_contacts", {"query": "Gaspard Exemple"}))[0]
    check("the customer's new number is on the card", "98 20 08" in said or "98200 8" in said or "39982008" in said.replace(" ", ""))
    nothing_leaks()


def waits(requests):
    api = [r for r in requests if r["path"].startswith(API)]
    check("asked to wait, nothing more is asked", (len(api), api[-1]["status"] if api else None), (2, 429))
    check("a wait is no problem", record().get("problem"), None)
    the_books(True)


def refused(requests):
    api = [r for r in requests if r["path"].startswith(API)]
    check("refused once, nothing more is asked", [r["status"] for r in api], [401])
    kept_now = record()
    check("a sign-in is asked for", (kept_now.get("problem"), kept_now.get("signed_in")), ("sign-in", False))
    the_books(True)


def main():
    steps = {"first": first, "elsewhere": elsewhere, "changes": changes, "waits": waits, "refused": refused}
    if STEP not in steps or "TRIAL_OUT" not in os.environ:
        sys.exit(f"check.py: run by Sioul's tools/trial/drive.py after a step: {', '.join(steps)}")
    seen = pathlib.Path(os.environ["TRIAL_OUT"]) / "journal-seen"
    before = int(seen.read_text()) if seen.exists() else 0
    requests = journal()[before:]
    seen.write_text(str(before + len(requests)))
    asked_fairly(requests)
    steps[STEP](requests)
    sys.exit(1 if FAILED else 0)


if __name__ == "__main__":
    main()
