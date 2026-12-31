//! Keeps out programs by the name they give, and closes paths. It is a simple filter: a bot that
//! lies about its name gets through.

use podnest_core::{Error, Result};
use serde::{Deserialize, Serialize};

use super::MOST_BOTS;

/// Which programs do not get in.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Bots {
    /// Those that collect pages to train AI. `engine` knows their names.
    pub ai: bool,
    /// Whoever asks for a path that only a break-in try asks for, such as `/.env`.
    pub probes: bool,
    /// A part of the name that a program gives (its `User-Agent`), in any case.
    pub names: Vec<String>,
    /// Closed for everybody, with all below them.
    pub paths: Vec<String>,
}

/// What must never be kept out: people, and Podnest's own look whether an app answers.
const WELCOME: [&str; 10] = [
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) \
     Chrome/140.0.0.0 Safari/537.36 Edg/140.0.0.0",
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) \
     Version/18.5 Safari/605.1.15",
    "Mozilla/5.0 (iPhone; CPU iPhone OS 18_5 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like \
     Gecko) Version/18.5 Mobile/15E148 Safari/604.1",
    "Mozilla/5.0 (Linux; Android 10; K) AppleWebKit/537.36 (KHTML, like Gecko) \
     Chrome/140.0.0.0 Mobile Safari/537.36",
    "Mozilla/5.0 (X11; Linux x86_64; rv:140.0) Gecko/20100101 Firefox/140.0",
    "Mozilla/5.0 (iPad; CPU OS 18_5 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) \
     CriOS/140.0.0.0 Mobile/15E148 Safari/604.1",
    "Mozilla/5.0 (iPhone; CPU iPhone OS 18_5 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like \
     Gecko) FxiOS/140.0 Mobile/15E148 Safari/605.1.15",
    "Mozilla/5.0 (Linux; Android 10; K) AppleWebKit/537.36 (KHTML, like Gecko) \
     SamsungBrowser/28.0 Chrome/130.0.0.0 Mobile Safari/537.36",
    "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 \
     Safari/537.36 OPR/124.0.0.0",
    "Podnest/1.0 (uptime check)",
];

impl Bots {
    /// Each written in one way only, and without repeats.
    pub(super) fn check(&self) -> Result<Self> {
        if self.names.len().max(self.paths.len()) > MOST_BOTS {
            return Err(wrong(format!("At most {MOST_BOTS} names and {MOST_BOTS} paths.")));
        }
        let mut names: Vec<String> = Vec::new();
        for text in &self.names {
            let new = name(text)?;
            if !names.iter().any(|old| old.eq_ignore_ascii_case(&new)) {
                names.push(new);
            }
        }
        let mut paths = Vec::new();
        for text in &self.paths {
            let new = path(text)?;
            if !paths.contains(&new) {
                paths.push(new);
            }
        }
        Ok(Self { names, paths, ..*self })
    }

    /// Keeps out whom one of both keeps out.
    pub(super) fn and(mut self, other: Self) -> Self {
        self.ai |= other.ai;
        self.probes |= other.probes;
        for (all, more) in [(&mut self.names, other.names), (&mut self.paths, other.paths)] {
            for one in more {
                if !all.contains(&one) {
                    all.push(one);
                }
            }
        }
        self
    }

    /// Whether somebody gets in that `before` kept out.
    pub(super) fn opens(&self, before: &Self) -> bool {
        self.clone().and(before.clone()) != *self
    }
}

fn wrong(message: String) -> Error {
    Error::invalid("bots", message)
}

fn name(text: &str) -> Result<String> {
    let text = text.trim();
    let sent = |byte: u8| byte == b' ' || byte.is_ascii_graphic();
    if !(3..=100).contains(&text.len()) || !text.bytes().all(sent) {
        return Err(wrong(format!(
            "\"{text}\" is not the name of a bot. It has 3 to 100 letters, digits or signs."
        )));
    }
    let small = text.to_ascii_lowercase();
    if WELCOME.iter().any(|welcome| welcome.to_ascii_lowercase().contains(&small)) {
        return Err(wrong(format!(
            "\"{text}\" would keep out people with a browser, or Podnest's own check of this app."
        )));
    }
    Ok(text.to_owned())
}

fn path(text: &str) -> Result<String> {
    let invalid = || {
        wrong(format!(
            "\"{text}\" is not a path. Write it like /admin, which also closes all below it. It \
             has only letters, digits and the signs - . _ ~ in it."
        ))
    };
    let path = text.trim();
    let path = path.strip_suffix("/*").unwrap_or(path);
    let path = path.strip_suffix('/').unwrap_or(path);
    let part = |part: &str| {
        !["", ".", ".."].contains(&part)
            && part.bytes().all(|b| b.is_ascii_alphanumeric() || b"-._~".contains(&b))
    };
    let parts = path.strip_prefix('/').ok_or_else(invalid)?;
    if path.len() > 200 || !parts.split('/').all(part) {
        return Err(invalid());
    }
    // Certificates, and the way back from Podnest's sign-in.
    let first = parts.split('/').next().unwrap_or_default().to_ascii_lowercase();
    if [".well-known", ".podnest"].contains(&&*first) {
        return Err(wrong(format!("Podnest itself needs /{first}, so it stays open.")));
    }
    Ok(path.to_owned())
}
