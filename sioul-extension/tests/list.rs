// SPDX-License-Identifier: GPL-3.0-or-later
//! The list as it is published (`manifest.toml`), held to a rule of Sioul's
//! reader that no extension's own tests see: an entry that breaks it is left
//! out of the page by Sioul, with a word in the terminal alone.

use sioul_extension::standin::{manifest_list, manifest_text};

/// `make_token`'s page is on one of the entry's hosts, or on a domain one of
/// them is under. Sioul 0.7.0 also takes another host of the same
/// organisation's domain; until people run it, an entry whose page is there
/// goes without naming it.
#[test]
fn a_page_to_make_a_token_is_on_a_domain_the_hosts_are_under() {
    let list = std::fs::read_to_string(format!("{}/../manifest.toml", env!("CARGO_MANIFEST_DIR"))).unwrap();
    let entries: Vec<&str> = list.split("[[extension]]").skip(1).collect();
    assert!(entries.len() >= 4, "{} entries read", entries.len());
    for entry in entries {
        let id = manifest_text(entry, "id").expect("an id");
        let Some(page) = manifest_text(entry, "make_token") else { continue };
        let host = page.strip_prefix("https://").and_then(|rest| rest.split('/').next()).unwrap_or_default();
        let under = manifest_list(entry, "hosts").iter().any(|h| h == host || h.ends_with(&format!(".{host}")));
        assert!(host.contains('.') && under, "{id}: {page} is on none of its hosts' domains: Sioul leaves the entry out");
    }
}
