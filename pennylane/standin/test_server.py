#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""The stand-in held to the reference's words. `python3 -m unittest test_server.py`, from this folder."""
import datetime
import json
import subprocess
import sys
import threading
import unittest
import urllib.error
import urllib.parse
import urllib.request
from http.server import ThreadingHTTPServer

import server
from company import made


class Test(unittest.TestCase):
    def setUp(self):
        self.now = 0.0
        self.said = "plain"
        self.standin = server.Standin(server.Company(), lambda: self.said, clock=lambda: self.now)

    def ask(self, path, query=None, token="standin-company-token", company=None, method="GET", late=True):
        # Slowly enough for the pace, unless a test hurries.
        self.now += 1 if late else 0
        headers = {"Authorization": f"Bearer {token}", "User-Agent": "test"}
        if company:
            headers["X-Company-Id"] = company
        target = path if path.startswith("/public") else server.API + path + ("?" + urllib.parse.urlencode(query) if query else "")
        self.status, self.headers, body, self.noted = self.standin.answer(method, target, headers)
        return body

    def all(self, path, **query):
        out, cursor = [], None
        while True:
            body = self.ask(path, {**query, **({"cursor": cursor} if cursor else {})})
            self.assertEqual(self.status, 200, body)
            self.assertLessEqual(len(body["items"]), int(query.get("limit", 20)))
            out += body["items"]
            cursor = body["next_cursor"]
            self.assertEqual(cursor is not None, body["has_more"])
            if not cursor:
                return out

    def test_the_company_is_what_its_rule_makes(self):
        self.assertEqual((server.HERE / "company.json").read_text(encoding="utf-8"), made())

    def test_lists_are_paged_sorted_and_filtered(self):
        of = self.all("/customer_invoices", limit=100, sort="id")
        self.assertEqual([o["id"] for o in of], list(range(20001, 20601)))
        self.assertEqual(self.ask("/customer_invoices")["items"][0]["id"], 20600, "by -id unless asked")
        after = self.all("/customer_invoices", limit=100, sort="id", filter='[{"field":"id","operator":"gt","value":"20590"}]')
        self.assertEqual(len(after), 10)
        some = self.all("/customer_invoices", filter='[{"field":"id","operator":"in","value":[20001,20002]}]')
        self.assertEqual(len(some), 2)
        self.assertEqual(len(self.all("/customer_invoices", limit=100, filter='[{"field":"draft","operator":"eq","value":"true"}]')), 40)
        self.assertEqual(len(self.all("/customers", limit=100)), 130)
        for query in ({"limit": 101}, {"limit": 0}, {"sort": "amount"}, {"cursor": "nonsense"}, {"include": "payments"}, {"include_invoices_created_from_ledger_entries": "yes"}, {"filter": "id=3"},
                      {"filter": '[{"field":"status","operator":"eq","value":"paid"}]'}, {"filter": '[{"field":"id","operator":"in","value":"20001"}]'}):
            self.ask("/customer_invoices", query)
            self.assertEqual(self.status, 400, query)

    def test_lines_are_beside_the_invoices_twenty_at_most(self):
        only = '[{"field":"id","operator":"eq","value":20300}]'
        plain = self.ask("/customer_invoices", {"filter": only})
        self.assertEqual(list(plain["items"][0]["invoice_lines"]), ["url"])
        self.assertNotIn("included", plain)
        with_lines = self.ask("/customer_invoices", {"filter": only, "include": "invoice_lines"})
        held = with_lines["included"]["invoice_lines"]["20300"]
        self.assertEqual((len(held["items"]), held["has_more"]), (20, True))
        self.assertEqual(list(with_lines["items"][0]["invoice_lines"]), ["url"])
        self.assertEqual(len(self.all("/customer_invoices/20300/invoice_lines", limit=100)), 105)
        nexts = self.ask("/customer_invoices/20300/invoice_lines", dict(urllib.parse.parse_qsl(urllib.parse.urlsplit(held["next_url"]).query)))
        self.assertEqual(nexts["items"][0]["rank"], 20)
        # docs/using-cursor-based-pagination: the sort and the filters are sent again with a cursor.
        first = self.ask("/customer_invoices", {"sort": "id", "limit": 2})
        self.assertEqual([o["id"] for o in self.ask("/customer_invoices", {"sort": "id", "limit": 2, "cursor": first["next_cursor"]})["items"]], [20003, 20004])
        self.assertEqual([o["id"] for o in self.ask("/customer_invoices", {"limit": 2, "cursor": first["next_cursor"]})["items"]], [20598, 20597], "the sort forgotten")
        none = self.ask("/customer_invoices", {"include": "invoice_lines", "filter": '[{"field":"id","operator":"eq","value":1}]'})
        self.assertNotIn("included", none, "« present when at least one invoice is returned »")
        self.assertIsNone(plain["items"][0]["performance_date"], "a French company")
        self.assertEqual(held["items"][0]["performance_period"], {"start_date": None, "end_date": plain["items"][0]["date"], "date_type": "service_date"})

    def test_a_firm_s_token_names_its_company_each_time(self):
        # docs/firm-api, « Errors »: missing or not an integer, 400; a company unknown or not the firm's, 404.
        for said in ("plain", "firm"):
            self.said = said
            self.ask("/me", token="standin-firm-token")
            self.assertEqual(self.status, 400)
        self.ask("/me", token="standin-firm-token", company="Exemple")
        self.assertEqual(self.status, 400)
        self.assertEqual(self.ask("/me", token="standin-firm-token", company="501")["company"]["id"], 501)
        self.ask("/customers", token="standin-firm-token", company="502")
        self.assertEqual(self.status, 404)
        self.ask("/companies", token="standin-firm-token", company="501")
        self.assertEqual(self.status, 404, "no page names a list of companies")
        # "Ignored when the token is already bound to a company."
        self.ask("/me", company="502")
        self.assertEqual(self.status, 200)

    def test_refusals(self):
        self.ask("/me", token="another")
        self.assertEqual((self.status, self.noted["token"]), (401, "wrong"))
        self.assertNotIn("another", json.dumps(self.noted))
        self.said = "scopes-missing"
        self.assertEqual(self.ask("/customer_invoices")["message"], "Missing scope: customer_invoices:readonly")
        self.assertEqual(self.status, 403)
        self.said = "bare-scopes"
        self.assertEqual(self.ask("/me")["scopes"], ["customer_invoices", "customers"])
        self.ask("/customer_invoices")
        self.assertEqual(self.status, 200)
        self.ask("/customers", method="POST")
        self.assertEqual((self.status, self.noted["WRITE"]), (405, True))
        self.said = "token-refused-after"
        self.assertEqual([self.ask("/me") and self.status for _ in range(6)], [200] * 5 + [401])

    def test_the_pace_is_counted(self):
        for _ in range(25):
            self.ask("/me", late=False)
            self.assertEqual(self.status, 200)
        self.ask("/me", late=False)
        self.assertEqual((self.status, self.headers["retry-after"], self.headers["ratelimit-remaining"]), (429, "5", "0"))
        self.now += 5
        self.ask("/me", late=False)
        self.assertEqual((self.status, self.headers["ratelimit-limit"], self.headers["ratelimit-remaining"]), (200, "25", "24"), "said at every answer")
        self.said = "rate-limited-at"
        self.assertEqual([self.ask("/me") and self.status for _ in range(6)], [200] * 4 + [429, 200])

    def test_changes_are_made_and_logged(self):
        before = server.stamp(datetime.datetime.now(server.UTC))
        self.assertEqual(self.all("/changelogs/customer_invoices"), [])
        self.said = "changes"
        log = self.ask("/changelogs/customer_invoices", {"start_date": before})["items"]
        self.assertEqual([c["operation"] for c in log], ["update", "delete", "delete", "insert"])
        self.ask(f"/customer_invoices/{log[1]['id']}")
        self.assertEqual(self.status, 404)
        self.assertEqual(self.ask(f"/customer_invoices/{log[0]['id']}")["status"], "paid")
        self.assertEqual(len(self.ask(f"/customer_invoices/{log[0]['id']}/matched_transactions")["items"]), 1)
        self.assertEqual(self.ask("/changelogs/customers")["items"][0]["id"], 1008)
        first = self.ask("/changelogs/customer_invoices", {"limit": 1})
        second = self.ask("/changelogs/customer_invoices", {"limit": 1, "cursor": first["next_cursor"]})
        self.assertEqual(second["items"][0]["id"], log[1]["id"])
        self.ask("/changelogs/customer_invoices", {"start_date": before, "cursor": first["next_cursor"]})
        self.assertEqual(self.status, 400)
        self.ask("/changelogs/customer_invoices", {"start_date": "2025-01-01T00:00:00Z"})
        self.assertEqual(self.status, 422)

    def test_a_pdf_s_link(self):
        link = self.ask("/customer_invoices/20001")["public_file_url"].removeprefix(server.SITE)
        body = self.ask(link)
        self.assertTrue(body.startswith(b"%PDF-") and body.endswith(b"%%EOF\n"))
        self.assertEqual(self.noted["pdf"], 20001)
        self.assertNotIn("encrypted_id", self.noted["query"])
        self.said = "pdf-elsewhere"
        self.ask(link)
        self.assertEqual((self.status, self.headers["Location"][:26]), (302, "https://files.standin.exam"))
        self.said = "pdf-not-a-pdf"
        self.assertTrue(self.ask(link).startswith(b"<!doctype"))
        self.said = "pdf-expired"
        self.ask(link)
        self.assertEqual(self.status, 404)
        self.ask("/public/invoice/pdf?encrypted_id=AAAA")
        self.assertEqual(self.status, 404)

    def test_totals_come_from_the_lines(self):
        for one in self.standin.company.kinds["customer_invoices"].values():
            for total, of in (("currency_amount", "currency_amount"), ("currency_tax", "currency_tax")):
                self.assertEqual(round(sum(float(l[of]) for l in one["invoice_lines"]), 2), float(one[total]), one["id"])

    def test_it_answers_over_http(self):
        journal = []
        http = ThreadingHTTPServer(("127.0.0.1", 0), server.served(self.standin, journal.append))
        self.addCleanup(http.server_close)
        self.addCleanup(http.shutdown)
        threading.Thread(target=http.serve_forever, daemon=True).start()

        def asked(path, token="standin-company-token", **more):
            request = urllib.request.Request(f"http://127.0.0.1:{http.server_address[1]}{path}", headers={"Authorization": f"Bearer {token}"}, **more)
            try:
                with urllib.request.urlopen(request, timeout=10) as answer:
                    return answer.status, answer.headers, answer.read()
            except urllib.error.HTTPError as refused:
                with refused:
                    return refused.code, refused.headers, refused.read()

        status, headers, body = asked(server.API + "/customers?limit=1")
        self.assertEqual((status, headers["Content-Type"], headers["ratelimit-remaining"]), (200, "application/json", "24"))
        self.assertEqual(headers["Content-Length"], str(len(body)))
        self.assertEqual(json.loads(body)["items"][0]["id"], 1130)
        self.assertEqual(asked(server.API + "/me", token="another")[0], 401)
        self.assertEqual(asked(server.API + "/customers", data=b"{}")[0], 405)
        link = self.ask("/customer_invoices/20001")["public_file_url"].removeprefix(server.SITE)
        status, headers, body = asked(link)
        self.assertEqual((status, headers["Content-Type"], body[:5]), (200, "application/pdf", b"%PDF-"))
        self.assertEqual([(one["method"], one["status"], one["token"]) for one in journal], [("GET", 200, "company"), ("GET", 401, "wrong"), ("POST", 405, "company"), ("GET", 200, "company")])

    def test_it_starts(self):
        asked = subprocess.run([sys.executable, "server.py", "--help"], cwd=server.HERE, capture_output=True, text=True, check=True)
        self.assertIn("pdf-elsewhere", asked.stdout)


if __name__ == "__main__":
    unittest.main()
