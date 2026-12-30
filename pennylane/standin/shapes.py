#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""The shapes of a real company's answers, never a value of them.

For a session with a real account: it asks Pennylane a few pages, with GET
alone, and writes what each answer is made of: its keys, the type of each
value and whether it is ever null, the shape of its numbers and dates, the
words of the closed lists the reference prints (a status, a scope, a VAT
rate), the names of the answer's headers, its status, and the hosts a PDF's
link goes through. No name, number, date, amount or address is written, so
its file can be read whole before it leaves this computer. Compare it then with the
same file made from the stand-in:

    PENNYLANE_TOKEN=… python3 shapes.py [--company 123] > real.json
    python3 shapes.py --compare real.json standin.json

Against the stand-in: --site http://127.0.0.1:8080. The token is read from the
environment and written nowhere.
"""
import argparse
import datetime
import json
import os
import re
import sys
import urllib.error
import urllib.parse
import urllib.request

API = "/api/external/v2"
SITE = "https://app.pennylane.com"
# The closed lists: the keys whose words the reference prints. Any other text is « text ».
CLOSED = {"status", "operation", "vat_rate", "customer_type", "date_type", "substance", "sale_type", "email_status", "language", "billing_language", "currency", "accounting_logic", "payment_conditions", "type", "error"}
WORD = re.compile(r"[A-Za-z][A-Za-z0-9_]{0,39}")
SCOPE = re.compile(r"[a-z_]{2,40}(:(readonly|all))?")


def kind(value, key):
    if value is None:
        return "null"
    if isinstance(value, bool):
        return "yes/no"
    if isinstance(value, (int, float)):
        return "number"
    if key == "scopes" and SCOPE.fullmatch(value):
        return "scope " + value
    if key in CLOSED and WORD.fullmatch(value):
        return "word " + value
    for name, form in (("amount as text", r"-?\d+(\.\d+)?"), ("day", r"\d{4}-\d\d-\d\d"), ("instant", r"\d{4}-\d\d-\d\dT[\d:.]+(Z|[+-]\d\d:\d\d)"), ("empty text", "")):
        if re.fullmatch(form, value):
            return name
    if value.startswith("https://"):
        return "address"
    return "text"


def shape(value, key, out, at):
    """Every place of the answer, and the kinds seen there. A key that is a number (an id) reads as <id>."""
    if isinstance(value, dict):
        out.setdefault(at or ".", set()).add("object")
        for name, one in value.items():
            named = "<id>" if name.isdigit() else name
            shape(one, named, out, f"{at}.{named}")
    elif isinstance(value, list):
        out.setdefault(at or ".", set()).add("list" if value else "empty list")
        for one in value:
            shape(one, key, out, at + "[]")
    else:
        out.setdefault(at or ".", set()).add(kind(value, key))


class NoFollowing(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *_):
        return None


OPENER = urllib.request.build_opener(NoFollowing)


def get(address, headers):
    try:
        answer = OPENER.open(urllib.request.Request(address, headers=headers), timeout=30)
    except urllib.error.HTTPError as no:
        answer = no
    with answer:
        return answer.status, answer.headers, answer.read()


def asked(site, token, company):
    headers = {"Authorization": f"Bearer {token}", "User-Agent": "standin-shapes", "Accept": "application/json"}
    out = {}

    def ask(name, path, query=None, bare=False):
        given = dict(headers)
        if company and not bare:
            given["X-Company-Id"] = company
        status, came, raw = get(site + API + path + ("?" + urllib.parse.urlencode(query) if query else ""), given)
        said = out[name] = {"status": status, "headers": sorted({h.lower() for h in came})}
        try:
            body = json.loads(raw)
        except ValueError:
            said["body"] = "not JSON"
            return {}
        held = {}
        shape(body, "", held, "")
        said["body"] = {at: sorted(kinds) for at, kinds in sorted(held.items())}
        return body if status == 200 and isinstance(body, dict) else {}

    ask("me", "/me")
    if company:
        ask("me, no company named", "/me", bare=True)
    ask("companies", "/companies", bare=True)
    ask("customers", "/customers", {"limit": 100, "sort": "id"})
    first = ask("invoices, with their lines", "/customer_invoices", {"limit": 100, "sort": "-id", "include": "invoice_lines"})
    of = first.get("items") or []
    paid = next((o for o in of if o.get("paid")), None)
    if of:
        ask("an invoice's lines", f"/customer_invoices/{int(of[0]['id'])}/invoice_lines", {"limit": 100})
    if paid:
        ask("a paid one's payments", f"/customer_invoices/{int(paid['id'])}/matched_transactions", {"limit": 100})
    since = (datetime.datetime.now(datetime.timezone.utc) - datetime.timedelta(days=20)).strftime("%Y-%m-%dT%H:%M:%SZ")
    ask("changes of invoices", "/changelogs/customer_invoices", {"limit": 100, "start_date": since})
    ask("changes of customers", "/changelogs/customers", {"limit": 100, "start_date": since})
    ask("changes from too long ago", "/changelogs/customers", {"start_date": "2020-01-01T00:00:00Z"})
    ask("a wrong cursor", "/customers", {"cursor": "nonsense"})
    ask("an invoice that is not there", "/customer_invoices/1")
    link = next((o["public_file_url"] for o in of if o.get("public_file_url")), None)
    if link:
        out["a PDF's way"] = way(link, site)
    return out


def way(link, site):
    """The hosts a PDF's link goes through, without the token, and what comes at its end."""
    hosts = []
    if site != SITE:
        link = link.replace(SITE, site, 1)
    for _ in range(6):
        hosts.append(urllib.parse.urlsplit(link).hostname)
        try:
            status, came, raw = get(link, {"User-Agent": "standin-shapes"})
        except urllib.error.URLError:
            return {"hosts": hosts, "status": "not reached"}
        if status in (301, 302, 303, 307, 308) and came.get("Location"):
            link = urllib.parse.urljoin(link, came["Location"])
            continue
        return {"hosts": hosts, "status": status, "type": (came.get("Content-Type") or "").split(";")[0], "a PDF": raw[:5] == b"%PDF-"}
    return {"hosts": hosts, "status": "too many"}


def compare(one, other):
    """What the two do not share, a line each; the number of lines."""
    a, b = (json.load(open(name, encoding="utf-8")) for name in (one, other))
    lines = 0
    for name in sorted(set(a) | set(b)):
        if name not in a or name not in b:
            print(f"{name}: only in {one if name in a else other}")
            lines += 1
            continue
        for key in sorted(set(a[name]) | set(b[name])):
            left, right = a[name].get(key), b[name].get(key)
            if key == "body" and isinstance(left, dict) and isinstance(right, dict):
                for at in sorted(set(left) | set(right)):
                    if left.get(at) != right.get(at):
                        print(f"{name} {at}: {left.get(at, 'absent')} | {right.get(at, 'absent')}")
                        lines += 1
            elif left != right:
                print(f"{name}, {key}: {left} | {right}")
                lines += 1
    return lines


def main():
    about = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    about.add_argument("--site", default=SITE)
    about.add_argument("--company")
    about.add_argument("--compare", nargs=2, metavar="FILE")
    given = about.parse_args()
    if given.compare:
        print(f"{compare(*given.compare)} differences")
        return
    token = os.environ.get("PENNYLANE_TOKEN")
    if not token:
        sys.exit("PENNYLANE_TOKEN holds no token")
    if given.site != SITE and not re.match(r"https?://(127\.0\.0\.1|localhost)(:\d+)?$", given.site):
        sys.exit("The token goes to Pennylane, or to a stand-in on this computer, nowhere else")
    json.dump(asked(given.site, token, given.company), sys.stdout, ensure_ascii=False, indent=1)
    print()


if __name__ == "__main__":
    main()
