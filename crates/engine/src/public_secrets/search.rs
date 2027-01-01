//! Finds secrets in the files of a site, in the forms that build tools leave them in.
//!
//! Nothing here ever gives back a value or the text around it, only the names of the env vars.

use std::collections::BTreeSet;

use aho_corasick::AhoCorasick;
use base64::{
    Engine as _,
    engine::general_purpose::{STANDARD_NO_PAD, URL_SAFE_NO_PAD},
};
use podnest_actions::areas::deploys::DeployEnv;
use podnest_core::{OrInternal, Result};

/// A shorter value is in many files by chance.
const SHORTEST: usize = 12;
/// Of a longer value, its start is enough. So the search needs little memory.
const LONGEST: usize = 256;
/// More env vars are left out. Each one has about 16 forms, and all of them are in memory.
const MOST_VALUES: usize = 300;
/// In one text. Values that lie in each other can have very many, and nobody can stop a search that
/// runs.
const MOST_HITS: usize = 2_000_000;

/// Has no `Debug`, because it holds the values.
pub struct Search {
    forms: Option<AhoCorasick>,
    /// The env var of each form.
    names: Vec<String>,
    wanted: usize,
    /// How many secrets were too many.
    pub left_out: usize,
}

pub struct Hits<'a> {
    /// The names of the env vars whose values are in the text.
    pub names: BTreeSet<&'a str>,
    /// There were too many to look at all of them.
    pub is_cut: bool,
}

impl Search {
    /// `hosts` are the app's own addresses, which are no secret, also if an env var calls them one.
    pub fn new(env: &DeployEnv, hosts: &[String]) -> Result<Self> {
        let public: Vec<&str> =
            env.values().filter(|one| !one.secret).map(|one| one.value.expose()).collect();
        let mut forms = BTreeSet::new();
        let (mut wanted, mut left_out) = (0, 0);
        for (name, one) in env.iter().filter(|(_, one)| one.secret) {
            let value = one.value.expose().trim();
            if value.len() < SHORTEST
                || public.iter().any(|public| public.contains(value))
                || is_own_address(value, hosts)
            {
                continue;
            }
            if wanted == MOST_VALUES {
                left_out += 1;
                continue;
            }
            wanted += 1;
            forms.extend(forms_of(start_of(value)).into_iter().map(|form| (form, name.clone())));
        }
        let (forms, names): (Vec<_>, Vec<_>) = forms.into_iter().unzip();
        // Its error names no pattern, but nobody has to rely on that.
        let forms = (!forms.is_empty())
            .then(|| AhoCorasick::new(&forms).map_err(|_| anyhow::anyhow!("too many env vars")))
            .transpose()
            .internal()?;
        Ok(Self { forms, names, wanted, left_out })
    }

    /// This can take a moment.
    pub fn look_in(&self, text: &[u8]) -> Hits<'_> {
        let mut names = BTreeSet::new();
        let hits = self.forms.iter().flat_map(|forms| forms.find_overlapping_iter(text));
        for (count, one) in hits.enumerate() {
            if count == MOST_HITS {
                return Hits { names, is_cut: true };
            }
            names.insert(&*self.names[one.pattern().as_usize()]);
            if names.len() == self.wanted {
                break;
            }
        }
        Hits { names, is_cut: false }
    }

    fn names_in(&self, text: &[u8]) -> BTreeSet<&str> {
        self.look_in(text).names
    }
}

impl Search {
    /// Whether an address has a secret in it, also one that is written with percent signs.
    pub fn is_in_address(&self, address: &str) -> bool {
        let plain = address.replace('+', "%2B").replace(['&', '='], "%26");
        let read = url::form_urlencoded::parse(plain.as_bytes()).map(|(name, _)| name);
        !self.names_in(address.as_bytes()).is_empty()
            || read.into_iter().any(|text| !self.names_in(text.as_bytes()).is_empty())
    }
}

/// An address of the app itself, with nothing in it that could be a secret.
fn is_own_address(value: &str, hosts: &[String]) -> bool {
    let host = value.trim_start_matches("https://").trim_start_matches("http://");
    hosts.iter().any(|own| own.eq_ignore_ascii_case(host.trim_end_matches('/')))
}

fn start_of(value: &str) -> &str {
    let end = (0..=LONGEST.min(value.len())).rev().find(|at| value.is_char_boundary(*at));
    &value[..end.unwrap_or_default()]
}

fn forms_of(value: &str) -> BTreeSet<Vec<u8>> {
    let json = in_json(value);
    // As many frameworks write JSON into a page.
    let codes = |upper: bool| {
        let mut all = String::new();
        for letter in json.chars() {
            match letter {
                '<' | '>' | '&' | '\'' | '=' | '+' if upper => {
                    all.push_str(&format!("\\u{:04X}", letter as u32));
                }
                '<' | '>' | '&' | '\'' if !upper => {
                    all.push_str(&format!("\\u{:04x}", letter as u32));
                }
                letter => all.push(letter),
            }
        }
        all
    };
    let html = value.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    let mut forms: BTreeSet<Vec<u8>> = [
        value.to_owned(),
        in_json(&json),
        json.replace('/', "\\/"),
        codes(false),
        codes(true),
        html.replace('"', "&quot;").replace('\'', "&#39;"),
        html.replace('"', "&#34;").replace('\'', "&#39;"),
        html.replace('"', "&quot;").replace('\'', "&#x27;"),
        html,
        json,
    ]
    .map(String::into_bytes)
    .into();
    for before in 0..3 {
        forms.extend(in_base64(value, before));
    }
    forms
}

fn in_json(text: &str) -> String {
    let quoted = serde_json::Value::from(text).to_string();
    quoted[1..quoted.len() - 1].to_owned()
}

/// What base64 makes of the value if `before` more bytes come before it, such as in `user:password`.
/// Only the letters that do not depend on what is around it.
fn in_base64(value: &str, before: usize) -> [Vec<u8>; 2] {
    let mut bytes = vec![0; before];
    bytes.extend_from_slice(value.as_bytes());
    let (start, end) = ((before * 8).div_ceil(6), bytes.len() * 8 / 6);
    [STANDARD_NO_PAD.encode(&bytes), URL_SAFE_NO_PAD.encode(&bytes)]
        .map(|text| text.as_bytes()[start..end].to_vec())
}

#[cfg(test)]
mod tests {
    use podnest_actions::areas::deploys::EnvValue;
    use podnest_core::Secret;

    use super::*;

    const KEY: &str = r#"sk"live\4f<9a&b/c+1é"#;

    fn env(values: &[(&str, &str, bool)]) -> DeployEnv {
        let one = |(name, value, secret): &(&str, &str, bool)| {
            let value = EnvValue {
                value: Secret::from(*value),
                build_time: false,
                secret: *secret,
                store: None,
                database: None,
            };
            ((*name).to_owned(), value)
        };
        values.iter().map(one).collect()
    }

    fn search(values: &[(&str, &str, bool)]) -> Search {
        Search::new(&env(values), &["shop.example.com".to_owned()]).unwrap()
    }

    #[test]
    fn a_value_is_found_in_every_form() {
        let search = search(&[("KEY", KEY, true), ("OTHER", "another-long-value", true)]);
        let json = serde_json::to_string(KEY).unwrap();
        let mut texts = vec![
            format!("const key=`{KEY}`"),
            format!("const key={json}"),
            serde_json::to_string(&format!("{{\"key\":{json}}}")).unwrap(),
            json.replace('<', "\\u003c").replace('&', "\\u0026"),
            json.replace('<', "\\u003C").replace('&', "\\u0026").replace('+', "\\u002B"),
            json.replace('/', "\\/"),
            "<p title=\"sk&quot;live\\4f&lt;9a&amp;b/c+1é\">".to_owned(),
        ];
        for around in ["", "a", "ab", "abc", "user:"] {
            let whole = format!("{around}{KEY}{around}");
            texts.push(base64::engine::general_purpose::STANDARD.encode(&whole));
            texts.push(base64::engine::general_purpose::URL_SAFE.encode(&whole));
        }
        for text in texts {
            let found = search.names_in(format!("x{{y:'{text}'}}").as_bytes());
            assert_eq!(found, ["KEY"].into(), "{text}");
        }
        assert!(search.names_in(&KEY.as_bytes()[..KEY.len() - 3]).is_empty());
        assert!(search.names_in(b"").is_empty());
    }

    #[test]
    fn what_is_no_secret_is_not_searched_for() {
        let nothing = search(&[
            ("SHORT", "only11chars", true),
            ("SAME", "pk_test_1234567890", true),
            ("PUBLIC_KEY", "pk_test_1234567890", false),
            ("SITE", "https://Shop.example.com/", true),
            ("OPEN", "a-value-that-may-be-read", false),
            ("EMPTY", "", true),
        ]);
        assert!(nothing.forms.is_none());
        assert!(nothing.names_in(b"only11chars https://shop.example.com/").is_empty());
        let address = search(&[("HOOK", "https://shop.example.com/hook/abc", true)]);
        assert!(address.forms.is_some());
    }

    #[test]
    fn an_address_with_a_secret_is_known() {
        let search = search(&[("KEY", "pass word/12+34é", true)]);
        for address in
            ["http://shop.test/pass%20word/12+34%C3%A9.js", "/a.js?key=pass%20word%2F12%2B34%c3%a9"]
        {
            assert!(search.is_in_address(address), "{address}");
        }
        assert!(!search.is_in_address("http://shop.test/a.js?v=12+34"));
    }

    #[test]
    fn two_env_vars_can_have_values_in_each_other() {
        let values = [("A", "abcdefghijklmnop", true), ("B", "cdefghijklmn", true)];
        let twice = [("C", "abcdefghijklmnop", true)];
        let search = search(&[&values[..], &twice].concat());
        assert_eq!(search.names_in(b"-abcdefghijklmnop-"), ["A", "B", "C"].into());
        assert_eq!(search.names_in(b"-cdefghijklmn-"), ["B"].into());
    }

    #[test]
    fn many_env_vars_and_many_hits_have_a_limit() {
        let many: Vec<(String, String)> = (0..MOST_VALUES + 5)
            .map(|one| (format!("K{one:04}"), format!("a-secret-number-{one:04}")))
            .collect();
        let many: Vec<_> = many.iter().map(|(name, value)| (&**name, &**value, true)).collect();
        let found = search(&many);
        assert_eq!((found.left_out, found.wanted), (5, MOST_VALUES));
        assert_eq!(found.names_in(b"a-secret-number-0299 a-secret-number-0300"), ["K0299"].into());

        // Each letter of the text ends one hit for every value, and the last name is never found.
        let inside: Vec<String> = (SHORTEST..LONGEST).map(|length| "a".repeat(length)).collect();
        let mut inside: Vec<_> = inside.iter().map(|value| ("IN", &**value, true)).collect();
        for (at, one) in inside.iter_mut().enumerate() {
            one.0 = Box::leak(format!("IN{at}").into_boxed_str());
        }
        inside.push(("NOT", "never-in-the-text", true));
        let found = search(&inside);
        let hits = found.look_in(&vec![b'a'; 1_000_000]);
        assert!(hits.is_cut && hits.names.len() == inside.len() - 1);
        assert!(!found.look_in(&[b'a'; 1_000]).is_cut);
    }

    #[test]
    fn the_start_of_a_long_value_is_enough() {
        let long = "é1".repeat(2_000);
        let search = search(&[("LONG", &long, true)]);
        assert_eq!(search.names_in(format!("'{long}'").as_bytes()), ["LONG"].into());
    }
}
