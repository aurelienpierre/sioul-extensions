// SPDX-License-Identifier: GPL-3.0-or-later

//! GitHub's REST API, read only: every request a `GET` to `api.github.com`,
//! one after the other (GitHub asks for serial requests), with the access
//! token as a bearer, GitHub's media type, the API version the extension was
//! written for, and the extension's own name.
//!
//! - **A validator** (`If-None-Match` with the `ETag` of the last answer)
//!   rides on a request when the memo kept one: GitHub answers `304 Not
//!   Modified`, which does not count against its rate limit when the request
//!   is authorised.
//! - **GitHub's limits are obeyed exactly** (its "Rate limits for the REST
//!   API"): an answer saying `x-ratelimit-remaining: 0`, or carrying
//!   `retry-after`, or a refusal that names the rate limit, ends the run at
//!   once ([`Stop::Limited`]), with the time before which nothing is asked
//!   again (`x-ratelimit-reset`, or `retry-after` seconds, or a minute when
//!   GitHub says neither); the run writes nothing then.
//! - **Bounded**: at most [`MOST_REQUESTS`] requests a call (Sioul allows
//!   100), and at most [`MOST_SEARCHES`] of them searches (GitHub allows 30
//!   searches a minute).
//! - **The token never reaches a line of the log nor a problem's words**:
//!   the extension hides it from the log, and no message built here holds it.

use serde_json::Value;
use sioul_extension::{Answer, Host, Request};

/// GitHub's REST API.
pub const API: &str = "https://api.github.com";
/// The API version this extension was written against ("2022-11-28" is
/// supported for at least 24 months after its successor, GitHub says).
const VERSION: &str = "2022-11-28";
/// How the extension names itself: nothing of the device or the person.
const AGENT: &str = concat!("Sioul-extension-github/", env!("CARGO_PKG_VERSION"));
/// The most web requests a call makes: Sioul allows 100, a margin kept.
pub const MOST_REQUESTS: usize = 95;
/// The most searches a call makes: GitHub allows 30 a minute, and a call
/// never lasts less than one.
pub const MOST_SEARCHES: usize = 30;
/// The longest wait GitHub's words are taken for (a day): a reset further
/// off reads as a clock gone wrong, not a reason to stop for weeks.
pub const LONGEST_WAIT: i64 = 86_400;

/// What a request came to, short of a stop.
#[derive(Debug, Clone, PartialEq)]
pub enum Got {
    /// 200: the body as JSON, and its validator.
    Fresh(Value, Option<String>),
    /// 304: the same as the validator's answer.
    Unchanged,
    /// A redirect to another address of GitHub's API (an issue transferred).
    Moved(String),
    /// 404 or 410: GitHub no longer shows it to this token.
    Missing,
    /// Another status, with GitHub's own words cut short.
    Failed(u16, String),
    /// No answer: Sioul refused the request, or the network failed (Sioul's one word).
    Unanswered(String),
}

/// What ends a run at once: nothing is written then.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    /// GitHub's rate limit: no request before this time (seconds since 1970).
    Limited(i64),
    /// GitHub refused the token (401): sign in again.
    Token,
}

/// The client of one call.
pub struct Client<'h> {
    pub host: &'h mut dyn Host,
    token: String,
    /// Requests made, searches among them, and answers `304` among them.
    pub asked: usize,
    pub searched: usize,
    pub unchanged: usize,
}

impl<'h> Client<'h> {
    pub fn new(host: &'h mut dyn Host, token: String) -> Self {
        host.hide(&[&token]);
        Self { host, token, asked: 0, searched: 0, unchanged: 0 }
    }

    /// Whether one more request (a search, when `search`) stays within this call's bounds.
    pub fn may_ask(&self, search: bool) -> bool {
        self.asked < MOST_REQUESTS && (!search || self.searched < MOST_SEARCHES)
    }

    /// One `GET` of `url` (on `api.github.com`), with `validator` as `If-None-Match`.
    pub fn get(&mut self, url: &str, validator: Option<&str>, search: bool) -> Result<Got, Stop> {
        let mut request = Request::get(url)
            .header("Authorization", &format!("Bearer {}", self.token))
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", VERSION)
            .header("User-Agent", AGENT);
        if let Some(validator) = validator.filter(|v| !v.is_empty()) {
            request = request.header("If-None-Match", validator);
        }
        self.asked += 1;
        if search {
            self.searched += 1;
        }
        let answer = match self.host.web(&request) {
            Ok(answer) => answer,
            Err(refused) => return Ok(Got::Unanswered(refused.0)),
        };
        let now = self.host.now();
        if let Some(until) = limited(&answer, now) {
            return Err(Stop::Limited(until));
        }
        Ok(match answer.status {
            200 => match answer.json() {
                Some(body) => Got::Fresh(body, answer.header("etag").map(str::to_string)),
                None => Got::Failed(200, "an answer that is not JSON".into()),
            },
            304 => {
                self.unchanged += 1;
                Got::Unchanged
            }
            301 | 302 | 307 | 308 => match answer.header("location").filter(|to| sioul_extension::url::https_host(to).as_deref() == Some("api.github.com")) {
                Some(to) => Got::Moved(to.to_string()),
                None => Got::Failed(answer.status, "moved, but not to GitHub's API".into()),
            },
            401 => return Err(Stop::Token),
            404 | 410 => Got::Missing,
            status => Got::Failed(status, said(&answer)),
        })
    }
}

/// When GitHub asks to wait, the time before which nothing is asked again:
/// `retry-after` seconds; else, once `x-ratelimit-remaining` is 0, its
/// `x-ratelimit-reset`; else a minute for a 429, or for a 403 whose words
/// name the rate limit (GitHub: "wait for at least one minute"). None: go on.
pub fn limited(answer: &Answer, now: i64) -> Option<i64> {
    let number = |name: &str| answer.header(name).and_then(|v| v.trim().parse::<i64>().ok());
    let until = if let Some(seconds) = number("retry-after") {
        now + seconds.max(1)
    } else if answer.header("x-ratelimit-remaining").map(str::trim) == Some("0") {
        number("x-ratelimit-reset").filter(|reset| *reset > now).unwrap_or(now + 60)
    } else if answer.status == 429 || (answer.status == 403 && said(answer).to_ascii_lowercase().contains("rate limit")) {
        now + 60
    } else {
        return None;
    };
    Some(until.min(now + LONGEST_WAIT))
}

/// GitHub's own words for a refusal (`message`, then the first error's), one line, 160 characters at most.
fn said(answer: &Answer) -> String {
    let body: Value = answer.json().unwrap_or(Value::Null);
    let words = body["errors"][0]["message"].as_str().or(body["message"].as_str()).unwrap_or("");
    words.chars().map(|c| if c.is_control() { ' ' } else { c }).take(160).collect::<String>().trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(status: u16, headers: &[(&str, &str)], body: &str) -> Answer {
        Answer { status, headers: headers.iter().map(|(n, v)| (n.to_string(), v.to_string())).collect(), body: body.into() }
    }

    #[test]
    fn github_s_limits_read_as_github_says() {
        let now = 1_795_341_600;
        assert_eq!(limited(&answer(200, &[("x-ratelimit-remaining", "12")], "{}"), now), None);
        assert_eq!(limited(&answer(403, &[("x-ratelimit-remaining", "0"), ("x-ratelimit-reset", &(now + 900).to_string())], "{}"), now), Some(now + 900), "the primary limit: until its reset");
        assert_eq!(limited(&answer(200, &[("x-ratelimit-remaining", "0"), ("x-ratelimit-reset", &(now + 30).to_string())], "{}"), now), Some(now + 30), "the last request allowed: nothing more");
        assert_eq!(limited(&answer(403, &[("retry-after", "120")], "{}"), now), Some(now + 120), "a secondary limit: retry-after");
        assert_eq!(limited(&answer(429, &[], "{}"), now), Some(now + 60), "neither said: a minute");
        assert_eq!(limited(&answer(403, &[], r#"{"message":"You have exceeded a secondary rate limit."}"#), now), Some(now + 60));
        assert_eq!(limited(&answer(403, &[], r#"{"message":"Resource not accessible by personal access token"}"#), now), None, "a refusal that is not a limit");
        assert_eq!(limited(&answer(403, &[("x-ratelimit-remaining", "0"), ("x-ratelimit-reset", "99999999999")], "{}"), now), Some(now + LONGEST_WAIT), "a day at most");
        assert_eq!(limited(&answer(403, &[("x-ratelimit-remaining", "0"), ("x-ratelimit-reset", "garbage")], "{}"), now), Some(now + 60));
    }

    #[test]
    fn github_s_words_are_one_short_line() {
        let long = format!(r#"{{"message":"Validation Failed","errors":[{{"message":"line\nbreak {}"}}]}}"#, "x".repeat(300));
        let words = said(&answer(422, &[], &long));
        assert!(words.starts_with("line break x") && words.chars().count() <= 160, "{words}");
        assert_eq!(said(&answer(500, &[], "not json")), "");
    }
}
