// SPDX-License-Identifier: GPL-3.0-or-later

//! Enable Banking's API (<https://enablebanking.com/docs/api/reference/>,
//! read on 2 January 2027): each request signed with the person's own
//! application's key, as a JSON Web Token (RS256) that Sioul signs, and why a
//! request ended.

use serde_json::{Value, json};
use sioul_extension::{Host, Request, url};

/// The API.
pub const API: &str = "https://api.enablebanking.com";
/// How the extension names itself.
const AGENT: &str = "Sioul-extension-enable-banking/0.1.0";
/// A token's life: one call's, with room to spare (24 hours at most at Enable Banking).
const TOKEN_LIFE: i64 = 3600;
/// The most requests one call makes: Sioul allows 100.
const MOST_ASKS: usize = 90;
/// The longest one call goes on asking, in seconds: Sioul ends it at five minutes.
const LONGEST: i64 = 210;

/// Why a request ended. Each holds the service's own error code when it gave
/// one (`ASPSP_ERROR`), never another word of its answer, which may name a person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stop {
    /// The bank's permission has ended or was withdrawn.
    Ended(String),
    /// The application or its key refused.
    Application(String),
    /// The bank's daily reads are spent (429).
    Busy,
    /// The days asked are not available.
    Days,
    /// No answer, or the bank's own trouble.
    Down(String),
    /// An answer that does not read as the reference says.
    Changed(String),
}

impl Stop {
    /// In a few words, for the card and the log.
    pub fn words(&self) -> String {
        match self {
            Stop::Ended(why) => format!("the bank's permission has ended ({why})"),
            Stop::Application(why) => format!("Enable Banking refused the application or its key ({why})"),
            Stop::Busy => "the bank allows no more reads today (429)".to_string(),
            Stop::Days => "the bank does not give those days".to_string(),
            Stop::Down(why) | Stop::Changed(why) => why.clone(),
        }
    }
}

/// The API for one call: its token, and what it may still ask.
pub struct Api<'a> {
    pub host: &'a mut dyn Host,
    token: String,
    asks: usize,
    /// Whether the service was heard at all: a read spent, offline none was.
    pub heard: bool,
    began: i64,
    /// The person is there (they asked for this refresh): said to the bank with the
    /// request, as Enable Banking asks, so that it is not counted among the
    /// reads made without them. Not said again once a bank wants more than that.
    present: bool,
}

impl<'a> Api<'a> {
    /// A token signed with the key kept: none when no key is kept on this device.
    pub fn new(host: &'a mut dyn Host, app: &str, present: bool) -> Result<Option<Self>, String> {
        let now = host.now();
        let part = |value: Value| url::base64url_encode(value.to_string().as_bytes());
        let head = part(json!({ "typ": "JWT", "alg": "RS256", "kid": app }));
        let claims = part(json!({ "iss": "enablebanking.com", "aud": "api.enablebanking.com", "iat": now, "exp": now + TOKEN_LIFE }));
        let text = format!("{head}.{claims}");
        let Some(signature) = host.sign(&text).map_err(|why| why.0)? else { return Ok(None) };
        let token = format!("{text}.{signature}");
        host.hide(&[token.as_str()]);
        Ok(Some(Self { host, token, asks: 0, heard: false, began: now, present }))
    }

    /// The requests this call may still make.
    pub fn left(&mut self) -> usize {
        if self.host.now() - self.began > LONGEST { 0 } else { MOST_ASKS.saturating_sub(self.asks) }
    }

    pub fn get(&mut self, path: &str, query: &[(&str, &str)]) -> Result<Value, Stop> {
        self.ask(Request::get(url::with_query(&format!("{API}{path}"), query)))
    }

    pub fn post(&mut self, path: &str, body: &Value) -> Result<Value, Stop> {
        self.ask(Request::post_json(format!("{API}{path}"), body))
    }

    fn ask(&mut self, request: Request) -> Result<Value, Stop> {
        // The step's name for the log: never an account's or a session's id.
        let step = step(&request.url);
        loop {
            if self.left() == 0 {
                return Err(Stop::Down(format!("{step}: too long a read for one refresh")));
            }
            self.asks += 1;
            let said = self.present && step.starts_with("accounts");
            let mut request = request.clone().header("Authorization", &format!("Bearer {}", self.token)).header("Accept", "application/json").header("User-Agent", AGENT);
            if said {
                request = request.header("Psu-User-Agent", "Sioul");
            }
            let answer = self.host.web(&request).map_err(|why| Stop::Down(format!("{step}: not sent or no answer ({})", why.0)))?;
            self.heard = true;
            if (200..300).contains(&answer.status) {
                return answer.json().ok_or_else(|| Stop::Changed(format!("{step}: an answer that is not JSON")));
            }
            let code = error_code(&answer.body);
            if said && answer.status == 422 && code.contains("PSU") {
                // This bank wants every detail of the person's browser or none: none.
                self.present = false;
                continue;
            }
            return Err(stop_of(&step, answer.status, &code));
        }
    }
}

/// What a refusal means, from the error's code first, as Enable Banking asks
/// (a 401 may mean several things), then from its status.
fn stop_of(step: &str, status: u16, code: &str) -> Stop {
    let said = if code.is_empty() { status.to_string() } else { format!("{status} {code}") };
    match (status, code) {
        // EXPIRED_SESSION, and its kin: the reference's whole list could not be read.
        (400..=499, code) if code.contains("SESSION") => Stop::Ended(said),
        (429, _) | (_, "ASPSP_RATE_LIMIT_EXCEEDED") => Stop::Busy,
        (_, "WRONG_TRANSACTIONS_PERIOD") => Stop::Days,
        (401 | 403, _) => Stop::Application(said),
        _ => Stop::Down(format!("{step}: {said}")),
    }
}

/// A path without its ids (`/accounts/<id>/transactions` is `accounts/transactions`).
fn step(address: &str) -> String {
    let path = address.strip_prefix(API).unwrap_or("").split('?').next().unwrap_or("");
    path.split('/').filter(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_lowercase())).collect::<Vec<_>>().join("/")
}

/// The error's code in a refusal's body (`EXPIRED_SESSION`): the first word of
/// capitals with a `_`, wherever the body puts it; nothing else of the body is kept.
fn error_code(body: &str) -> String {
    body.split(|c: char| !(c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_'))
        .find(|word| (6..=64).contains(&word.len()) && word.contains('_') && word.starts_with(|c: char| c.is_ascii_uppercase()))
        .unwrap_or("")
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusal_is_read_by_its_code_and_says_nothing_else() {
        assert_eq!(error_code(r#"{"message":"Session of JEAN EXEMPLE is expired","code":401,"error":"EXPIRED_SESSION"}"#), "EXPIRED_SESSION");
        assert_eq!(error_code("<html>"), "");
        assert!(matches!(stop_of("accounts/balances", 401, "EXPIRED_SESSION"), Stop::Ended(_)));
        assert!(matches!(stop_of("accounts/balances", 401, ""), Stop::Application(_)));
        assert!(matches!(stop_of("accounts/balances", 400, "ASPSP_ERROR"), Stop::Down(_)));
        assert_eq!(stop_of("accounts/balances", 429, ""), Stop::Busy);
        assert_eq!(step("https://api.enablebanking.com/accounts/0f0e-1/transactions?x=1"), "accounts/transactions");
        assert_eq!(step("https://api.enablebanking.com/sessions"), "sessions");
    }
}
