//! Leads the visitors of one path to another path or site.

use podnest_core::{Error, Result};
use serde::{Deserialize, Serialize};
use url::Url;

use super::MOST_REDIRECTS;

const LONGEST: usize = 2000;
/// Browsers give up after 20 redirects, and nobody needs so many.
const MOST_IN_A_ROW: usize = 10;

/// Leads visitors on. What they wrote after `?` goes along, unless `to` has its own.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Redirect {
    /// A path such as `/old`, or `/old/*` with everything below it, as browsers send it.
    pub from: String,
    /// Such as `/new` or `https://shop.org/new`. A `/*` at the end stands for the rest of the path.
    pub to: String,
    /// Browsers remember it, so it cannot be taken back for those who saw it.
    #[serde(default)]
    pub permanent: bool,
}

impl Redirect {
    /// The site that it leads to, if that is not a path here.
    pub fn other_host(&self) -> Option<String> {
        Some(Url::parse(&self.to).ok()?.host_str()?.to_owned())
    }

    /// The path that this leads to from another one, without what is after it. It is empty for a
    /// path of another site.
    fn follow(&self, path: &str, hosts: &[String]) -> Option<String> {
        let rest = match self.from.strip_suffix("/*") {
            Some(start) => {
                let rest = path.strip_prefix(start)?;
                rest.is_empty().then_some("").or_else(|| rest.strip_prefix('/'))?
            }
            None => (path == self.from).then_some("")?,
        };
        let to = match Url::parse(&self.to) {
            Ok(url) if hosts.iter().any(|host| Some(host.as_str()) == url.host_str()) => {
                url.path().to_owned()
            }
            Ok(_) => return Some(String::new()),
            Err(_) => self.to.split(['?', '#']).next()?.to_owned(),
        };
        Some(match to.strip_suffix('*') {
            Some(start) => format!("{start}{rest}"),
            None => to,
        })
    }
}

/// Each written as browsers send it.
pub(super) fn check(redirects: &[Redirect], hosts: &[String]) -> Result<Vec<Redirect>> {
    if redirects.len() > MOST_REDIRECTS {
        return Err(wrong(format!("At most {MOST_REDIRECTS} redirects are possible.")));
    }
    let mut all: Vec<Redirect> = Vec::new();
    for Redirect { from, to, permanent } in redirects {
        let new = Redirect { from: source(from)?, to: target(to)?, permanent: *permanent };
        if new.to.ends_with("/*") && !new.from.ends_with("/*") {
            return Err(wrong(format!(
                "\"{to}\" ends with a star, but \"{from}\" does not. Write a star at the end of \
                 both, or only in the first."
            )));
        }
        if all.iter().any(|other| other.from == new.from) {
            return Err(wrong(format!("\"{from}\" is there twice.")));
        }
        all.push(new);
    }
    if let Some(first) = circle(&all, hosts) {
        return Err(wrong(format!("\"{}\" leads visitors round in a circle.", first.from)));
    }
    Ok(all)
}

/// The first redirect whose visitors come round again. `hosts` are the names of this site.
pub(super) fn circle<'a>(all: &'a [Redirect], hosts: &[String]) -> Option<&'a Redirect> {
    all.iter().find(|first| {
        let mut path = first.from.replace('*', "x");
        for step in 0.. {
            if path.len() > 1 {
                path.truncate(path.trim_end_matches('/').len().max(1));
            }
            match all.iter().find_map(|redirect| redirect.follow(&path, hosts)) {
                // They left this site.
                Some(next) if next.is_empty() => break,
                Some(next) if step < MOST_IN_A_ROW => path = next,
                Some(_) => return true,
                None => break,
            }
        }
        false
    })
}

fn wrong(message: String) -> Error {
    Error::invalid("redirects", message)
}

fn source(text: &str) -> Result<String> {
    let invalid = || {
        wrong(format!(
            "\"{text}\" is not a path. Write it like /old, or like /old/* for all below."
        ))
    };
    let (start, all) = match text.trim().strip_suffix("/*") {
        Some(start) => (start, true),
        None => (text.trim(), false),
    };
    if all && start.is_empty() {
        return Ok("/*".to_owned());
    }
    if start.contains(['?', '#', '*']) {
        return Err(invalid());
    }
    let path = path(start).ok_or_else(invalid)?;
    let path = path.trim_end_matches('/');
    Ok(match (path, all) {
        (path, true) => format!("{path}/*"),
        ("", false) => "/".to_owned(),
        (path, false) => path.to_owned(),
    })
}

fn target(text: &str) -> Result<String> {
    let invalid = || {
        wrong(format!(
            "\"{text}\" is not a place to go. Write it like /new or https://example.com/new, with \
             /* at the end to keep the rest of the path."
        ))
    };
    let text = text.trim();
    let (start, all) = match text.strip_suffix("/*") {
        Some(start) => (start, true),
        None => (text, false),
    };
    if start.contains('*') || (all && start.contains(['?', '#'])) {
        return Err(invalid());
    }
    let star = if all { "*" } else { "" };
    // With its slash, as browsers read a path such as `/a/..` in another way without it.
    let start = if all { format!("{start}/") } else { start.to_owned() };
    if start.starts_with('/') {
        return Ok(format!("{}{star}", path(&start).ok_or_else(invalid)?));
    }
    let url = parse(&start).filter(|url| {
        matches!(url.scheme(), "http" | "https")
            && url.username().is_empty()
            && url.password().is_none()
    });
    Ok(format!("{}{star}", url.ok_or_else(invalid)?))
}

/// The path, and what is after it, as browsers send it. Two slashes at the start would be another
/// site, also if they only come out after `/a/..` is taken away.
fn path(text: &str) -> Option<String> {
    let base = "http://site";
    let url = parse(&format!("{base}{text}")).filter(|_| text.starts_with('/'))?;
    let path = url.as_str().strip_prefix(base)?;
    (!path.starts_with("//")).then(|| path.to_owned())
}

/// `Url` leaves out line breaks and takes a backslash for a slash.
fn parse(text: &str) -> Option<Url> {
    let odd = text.len() > LONGEST || text.contains('\\') || text.contains(char::is_control);
    if odd { None } else { Url::parse(text).ok() }
}
