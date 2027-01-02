// SPDX-License-Identifier: GPL-3.0-or-later

//! A stand-in for Sioul, on a computer, for tests on recorded answers: the
//! web answered by a function the test gives, the secret kept in memory, the
//! sign-in answered as the test says (or as a function of the page opened),
//! the time fixed, random bytes never the same twice (not random: a test's). Every ask crosses the
//! same JSON as on `wasm32` ([`crate::forms`]), and the web's limits that an
//! extension can meet are checked as Sioul checks them: `https`, the hosts
//! named, no redirect followed.

use crate::{Answer, Host, Refused, Request, SignIn, forms};
use serde_json::{Value, json};

/// The stand-in. Its fields are the test's to set and to read.
pub struct StandIn {
    /// The time, seconds since 1970.
    pub now: i64,
    /// The hosts the manifest would name; empty: any.
    pub hosts: Vec<String>,
    /// What the web answers.
    pub web: Box<dyn FnMut(&Request) -> Answer>,
    /// Every request made, in order.
    pub asked: Vec<Request>,
    pub secret: Option<String>,
    /// The keyring refuses with this word (`keyring`): its secret neither read nor kept.
    pub secret_refused: Option<String>,
    /// The signing key kept (its PEM). The stand-in signs nothing real: see [`StandIn::signed`].
    pub key: Option<String>,
    /// Why the next refreshes run (`person`, `mail`); none: Sioul's own rhythm.
    pub because: Option<String>,
    /// What the person does on the sign-in page; none: `page` says, or no sign-in may be asked.
    pub sign_in: Option<SignIn>,
    /// What the person does on the page opened, given its address (a return that carries its `state`).
    pub page: Option<Box<dyn FnMut(&str) -> SignIn>>,
    /// Random bytes drawn so far: each draw differs.
    pub drawn: u64,
    /// Each sign-in asked: the page opened and the address watched for.
    pub opened: Vec<(String, String)>,
    pub log: Vec<String>,
    pub hidden: Vec<String>,
    /// The memo Sioul keeps for the extension on this device: handed in each
    /// [`StandIn::refresh`] call, replaced by the text a reply carries, kept
    /// when it carries none, forgotten by an empty one.
    pub memo: Option<String>,
    /// The sets that have a list or an address book, handed in each
    /// [`StandIn::refresh`] call as `brought`; none: the key is left out, as
    /// an older Sioul does.
    pub brought: Option<Vec<String>>,
    /// Seconds each web request takes: `now` moves on by that much after
    /// each answer (a slow line, for an extension's own time budget).
    pub tick: i64,
}

impl StandIn {
    /// A stand-in at `now`, whose web answers nothing (status 0 would not read: every request is refused).
    pub fn new(now: i64) -> Self {
        Self { now, hosts: Vec::new(), web: Box::new(|_| Answer::new(599, "")), asked: Vec::new(), secret: None, secret_refused: None, key: None, because: None, sign_in: None, page: None, drawn: 0, opened: Vec::new(), log: Vec::new(), hidden: Vec::new(), memo: None, brought: None, tick: 0 }
    }

    /// A `refresh` call, run as Sioul's engine runs one: the memo kept is
    /// handed in (`null` when there is none), and the reply's memo taken as
    /// Sioul takes it (absent or `null`: kept; a text: in its place; `""`:
    /// forgotten). A memo weighing more than [`crate::MOST_MEMO`] escaped
    /// ([`crate::memo_weight`]) makes the reply nonsense to Sioul, and a call
    /// past [`crate::MOST_CALL`] bytes is not made: the stand-in fails the
    /// test. Returns the reply.
    pub fn refresh<E: crate::Extension>(&mut self, lang: &str) -> Value {
        let mut call = json!({ "interface": crate::INTERFACE, "call": "refresh", "lang": lang, "memo": self.memo });
        if let Some(brought) = &self.brought {
            call["brought"] = json!(brought);
        }
        if let Some(why) = &self.because {
            call["asked"] = json!(why);
        }
        let call = call.to_string();
        assert!(call.len() <= crate::MOST_CALL, "a call of {} bytes: Sioul would not make it", call.len());
        let reply: Value = serde_json::from_str(&crate::run::<E>(self, call.as_bytes())).unwrap_or(Value::Null);
        match reply.get("memo") {
            Some(Value::String(memo)) if memo.is_empty() => self.memo = None,
            Some(Value::String(memo)) => {
                assert!(crate::memo_weight(memo) <= crate::MOST_MEMO, "a memo weighing {} escaped: Sioul would take nothing of this reply", crate::memo_weight(memo));
                self.memo = Some(memo.clone());
            }
            Some(Value::Null) | None => {}
            Some(other) => panic!("a memo that is not a text: {other}"),
        }
        reply
    }

    /// Whether a value the extension hid shows in the log.
    pub fn log_shows(&self, value: &str) -> bool {
        self.log.iter().any(|l| l.contains(value))
    }

    /// A credentials `sign-in` call, run as Sioul's engine runs one
    /// (login-core-design.md): every value is hidden from the log first, then
    /// the values are handed to the extension in the call JSON under their
    /// fixed kind (`email`, `password`…). The extension does its own auth and
    /// keeps only what it chooses through `secret`; Sioul keeps nothing of
    /// them after the call. Returns the reply as JSON.
    pub fn sign_in_with<E: crate::Extension>(&mut self, lang: &str, choice: Option<&str>, credentials: &[(&str, &str)]) -> Value {
        let values: Vec<&str> = credentials.iter().map(|(_, value)| *value).collect();
        self.hide(&values);
        let fields: serde_json::Map<String, Value> = credentials.iter().map(|(kind, value)| ((*kind).to_string(), Value::String((*value).to_string()))).collect();
        let call = json!({ "interface": crate::INTERFACE, "call": "sign-in", "lang": lang, "choice": choice, "credentials": fields });
        serde_json::from_str(&crate::run::<E>(self, call.to_string().as_bytes())).unwrap_or(Value::Null)
    }

    /// The `sign-in` call Sioul makes after a `choose` reply: the choice alone, never the form's values again.
    pub fn choose<E: crate::Extension>(&mut self, lang: &str, choice: &str) -> Value {
        let call = json!({ "interface": crate::INTERFACE, "call": "sign-in", "lang": lang, "choice": choice });
        serde_json::from_str(&crate::run::<E>(self, call.to_string().as_bytes())).unwrap_or(Value::Null)
    }

    /// The stand-in's signature of `text`: a mark that tells the text signed, never a real signature.
    pub fn signed(text: &str) -> String {
        crate::url::base64url_encode(format!("signed:{}", text.len()).as_bytes())
    }

    fn checked(&self, request: &Request) -> Result<(), Refused> {
        let host = crate::url::https_host(&request.url).ok_or_else(|| Refused("scheme".into()))?;
        if !self.hosts.is_empty() && !self.hosts.iter().any(|h| h.eq_ignore_ascii_case(&host)) {
            return Err(Refused("host".into()));
        }
        Ok(())
    }
}

impl Host for StandIn {
    fn web(&mut self, request: &Request) -> Result<Answer, Refused> {
        // Through the JSON the module would write, and back.
        let ask = forms::web(request);
        let request = Request {
            method: if ask["method"] == "POST" { "POST" } else { "GET" },
            url: ask["url"].as_str().unwrap_or("").to_string(),
            headers: ask["headers"].as_array().map(|all| all.iter().filter_map(|h| Some((h[0].as_str()?.to_string(), h[1].as_str()?.to_string()))).collect()).unwrap_or_default(),
            body: ask["body"].as_str().map(str::to_string),
        };
        if let Err(refused) = self.checked(&request) {
            return forms::web_answer(&json!({ "refused": refused.0 }));
        }
        let answer = (self.web)(&request);
        self.asked.push(request);
        self.now += self.tick;
        let headers: Vec<[String; 2]> = answer.headers.iter().map(|(n, v)| [n.to_ascii_lowercase(), v.clone()]).collect();
        forms::web_answer(&json!({ "status": answer.status, "headers": headers, "body": answer.body }))
    }

    fn secret(&mut self) -> Result<Option<String>, Refused> {
        if let Some(why) = &self.secret_refused {
            return forms::secret_answer(&json!({ "refused": why }));
        }
        forms::secret_answer(&json!({ "secret": self.secret }))
    }

    fn keep_secret(&mut self, secret: &str) -> Result<(), Refused> {
        if let Some(why) = &self.secret_refused {
            return forms::done(&json!({ "refused": why }));
        }
        if secret.len() > 2400 {
            return forms::done(&json!({ "refused": "size" }));
        }
        self.secret = Some(secret.to_string());
        forms::done(&json!({ "kept": true }))
    }

    fn forget_secret(&mut self) -> Result<(), Refused> {
        self.secret = None;
        self.key = None;
        forms::done(&json!({ "forgotten": true }))
    }

    fn keep_key(&mut self, pem: &str) -> Result<(), Refused> {
        // As strict as Sioul on the PEM's form: its marks on lines of their own.
        if !(pem.starts_with("-----BEGIN PRIVATE KEY-----\n") || pem.starts_with("-----BEGIN RSA PRIVATE KEY-----\n")) || !pem.trim_end().ends_with("PRIVATE KEY-----") || pem.contains(' ') && pem.lines().any(|l| !l.starts_with("-----") && l.contains(' ')) {
            return forms::done(&json!({ "refused": "form" }));
        }
        self.key = Some(pem.to_string());
        forms::done(&json!({ "kept": true }))
    }

    fn sign(&mut self, text: &str) -> Result<Option<String>, Refused> {
        forms::sign_answer(&json!({ "signature": self.key.as_ref().map(|_| Self::signed(text)) }))
    }

    fn sign_in(&mut self, open: &str, watch: &str) -> Result<SignIn, Refused> {
        self.opened.push((open.to_string(), watch.to_string()));
        let act = self.sign_in.take().or_else(|| self.page.as_mut().map(|page| page(open)));
        let answer: Value = match act {
            None => json!({ "refused": "not-now" }),
            Some(SignIn::Cancelled) => json!({ "cancelled": true }),
            Some(SignIn::Returned(address)) if address.starts_with(watch) => json!({ "returned": address }),
            Some(SignIn::Returned(_)) => json!({ "cancelled": true }),
        };
        forms::sign_in_answer(&answer)
    }

    fn now(&mut self) -> i64 {
        forms::now_answer(&json!({ "unix": self.now }))
    }

    fn random(&mut self, bytes: usize) -> Result<String, Refused> {
        if !(1..=64).contains(&bytes) {
            return forms::random_answer(&json!({ "refused": "form" }));
        }
        // Splitmix64 from a counter: different each draw, the same from one run to the next.
        let mut out = Vec::with_capacity(bytes);
        while out.len() < bytes {
            self.drawn += 1;
            let mut z = self.drawn.wrapping_mul(0x9E37_79B9_7F4A_7C15);
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            out.extend_from_slice(&(z ^ (z >> 31)).to_le_bytes());
        }
        out.truncate(bytes);
        forms::random_answer(&json!({ "random": crate::url::base64url_encode(&out) }))
    }

    fn log(&mut self, line: &str) {
        let mut line = line.to_string();
        for value in &self.hidden {
            line = line.replace(value.as_str(), "[hidden]");
        }
        self.log.push(line);
    }

    fn hide(&mut self, values: &[&str]) {
        self.hidden.extend(values.iter().filter(|v| v.len() >= 4).map(|v| v.to_string()));
    }
}

/// The entry of extension `id` in a manifest's text (from its `id` line to
/// the next `[[extension]]`), for tests that check what the manifest says
/// against what the extension does.
pub fn manifest_entry(manifest: &str, id: &str) -> Option<String> {
    let entry = manifest.split(&format!("id = \"{id}\"")).nth(1)?;
    Some(entry.split("[[extension]]").next().unwrap_or("").to_string())
}

/// A list of strings of a manifest entry (`hosts`, `credentials`, `brings`), on one line or several.
pub fn manifest_list(entry: &str, name: &str) -> Vec<String> {
    let Some(list) = entry.split(&format!("\n{name} = [")).nth(1) else { return Vec::new() };
    let list = list.split(']').next().unwrap_or("");
    list.split(',').map(|h| h.trim().trim_matches('"').to_string()).filter(|h| !h.is_empty()).collect()
}

/// A string of a manifest entry (`version`, `make_token`, `file`).
pub fn manifest_text(entry: &str, name: &str) -> Option<String> {
    let line = entry.lines().find(|line| line.starts_with(&format!("{name} = \"")))?;
    Some(line.split_once('"')?.1.rsplit_once('"')?.0.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_manifest_entry_reads() {
        let manifest = "format = 1\n\n[[extension]]\nid = \"one\"\nbrings = [\"agenda\"]\nhosts = [\n    \"a.example.org\",\n    \"b.example.org\",\n]\n\n[[extension]]\nid = \"two\"\nversion = \"0.1.0\"\nbrings = [\"tasks\"]\ncredentials = [\"token\"]\nmake_token = \"https://example.org/new?a=1&b=two\"\n";
        let one = manifest_entry(manifest, "one").unwrap();
        assert_eq!(manifest_list(&one, "hosts"), vec!["a.example.org", "b.example.org"]);
        assert_eq!(manifest_list(&one, "credentials"), Vec::<String>::new());
        assert_eq!(manifest_text(&one, "make_token"), None, "one entry never reads another's");
        let two = manifest_entry(manifest, "two").unwrap();
        assert_eq!((manifest_list(&two, "brings"), manifest_list(&two, "credentials")), (vec!["tasks".to_string()], vec!["token".to_string()]));
        assert_eq!(manifest_text(&two, "make_token").as_deref(), Some("https://example.org/new?a=1&b=two"));
        assert_eq!(manifest_text(&two, "version").as_deref(), Some("0.1.0"));
        assert_eq!(manifest_entry(manifest, "three"), None);
    }
}
