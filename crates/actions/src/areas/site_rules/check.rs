//! What people may type for a rule.

use std::{
    collections::BTreeMap,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
};

use podnest_core::{Error, Result, Secret};

use super::{LONGEST_PAGE, MAINTENANCE, MOST_ADDRESSES, SERVER_ERRORS};

const MOST_PAGES: usize = 10;
const MOST_HEADERS: usize = 50;

/// These belong to one connection, so setting them would break the answers. A cookie could take
/// the place of one of Podnest's own.
const NOT_FOR_PEOPLE: [&str; 9] = [
    "connection",
    "content-encoding",
    "content-length",
    "keep-alive",
    "set-cookie",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
];

/// Addresses and ranges, each written in one way only and without repeats.
pub(super) fn addresses(field: &str, texts: &[String]) -> Result<Vec<String>> {
    if texts.len() > MOST_ADDRESSES {
        return Err(Error::invalid(field, format!("At most {MOST_ADDRESSES} are possible.")));
    }
    let mut all = Vec::new();
    for text in texts {
        let address = address(text.trim()).ok_or_else(|| {
            let help = "Write it like 203.0.113.7, or like 203.0.113.0/24 for a range.";
            Error::invalid(field, format!("\"{text}\" is not an IP address. {help}"))
        })?;
        if !all.contains(&address) {
            all.push(address);
        }
    }
    Ok(all)
}

fn address(text: &str) -> Option<String> {
    let Some((ip, size)) = text.split_once('/') else {
        // Caddy sees IPv4 visitors as IPv4, never in the IPv6 form.
        return Some(text.parse::<IpAddr>().ok()?.to_canonical().to_string());
    };
    let digits = !size.is_empty() && size.bytes().all(|b| b.is_ascii_digit());
    let size: u32 = size.parse().ok().filter(|_| digits)?;
    match ip.parse().ok()? {
        IpAddr::V4(ip) if size <= 32 => {
            let mask = u32::MAX.checked_shl(32 - size).unwrap_or(0);
            Some(format!("{}/{size}", ip & Ipv4Addr::from(mask)))
        }
        IpAddr::V6(ip) if size <= 128 => {
            let mask = u128::MAX.checked_shl(128 - size).unwrap_or(0);
            Some(format!("{}/{size}", ip & Ipv6Addr::from(mask)))
        }
        _ => None,
    }
}

pub(super) fn pages(pages: &BTreeMap<String, String>) -> Result<()> {
    let invalid = |message: String| Err(Error::invalid("pages", message));
    if pages.len() > MOST_PAGES {
        return invalid(format!("At most {MOST_PAGES} pages are possible."));
    }
    for (name, page) in pages {
        let status = name.len() == 3
            && name.starts_with(['4', '5'])
            && name.bytes().all(|b| b.is_ascii_digit());
        if !status && name != SERVER_ERRORS && name != MAINTENANCE {
            return invalid(format!(
                "\"{name}\" is not an error from 400 to 599, {SERVER_ERRORS} or {MAINTENANCE}."
            ));
        }
        if page.trim().is_empty() {
            return invalid(format!("The page for {name} is empty."));
        }
        if page.len() > LONGEST_PAGE {
            let most = LONGEST_PAGE / 1024;
            return invalid(format!("The page for {name} is longer than {most} KB."));
        }
    }
    Ok(())
}

pub(super) fn headers(headers: &BTreeMap<String, String>) -> Result<()> {
    let invalid = |message: String| Err(Error::invalid("headers", message));
    if headers.len() > MOST_HEADERS {
        return invalid(format!("At most {MOST_HEADERS} headers are possible."));
    }
    let mut seen = Vec::new();
    for (name, value) in headers {
        let small = name.to_ascii_lowercase();
        let letter = |b: u8| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b);
        if name.is_empty() || name.len() > 100 || !name.bytes().all(letter) {
            return invalid(format!("\"{name}\" is not a name for a header."));
        }
        if NOT_FOR_PEOPLE.contains(&&*small) {
            return invalid(format!("{name} cannot be set here."));
        }
        if value.len() > 4000 || !value.bytes().all(|b| (0x20..0x7f).contains(&b)) {
            return invalid(format!("{name} may only hold plain letters, digits and signs."));
        }
        if seen.contains(&small) {
            return invalid(format!("{name} is there twice."));
        }
        seen.push(small);
    }
    Ok(())
}

pub(super) fn username(name: &str) -> Result<()> {
    // A colon ends the name when a browser sends it, and Caddy fills in what is in braces.
    let fine = |b: u8| b.is_ascii_graphic() && !b":{}".contains(&b);
    if (1..=100).contains(&name.len()) && name.bytes().all(fine) {
        return Ok(());
    }
    let message = "A name has 1 to 100 letters, digits or signs, without spaces and : { }.";
    Err(Error::invalid("username", message))
}

pub(super) fn password(password: &Secret) -> Result<()> {
    let password = password.expose();
    let message = if password.chars().count() < 8 {
        "The password needs at least 8 characters."
    } else if password.len() > 72 {
        // The hash would ignore the rest.
        "The password is too long. It has at most 72 characters."
    } else if password.chars().any(char::is_control) {
        "The password may not hold line breaks."
    } else {
        return Ok(());
    };
    Err(Error::invalid("password", message))
}

/// A bcrypt hash, the only one that Caddy is told to expect.
pub(super) fn hash(hash: &Secret) -> Result<()> {
    let hash = hash.expose();
    let fine = |b: u8| b.is_ascii_alphanumeric() || b"$./".contains(&b);
    if hash.len() == 60 && hash.starts_with("$2") && hash.bytes().all(fine) {
        return Ok(());
    }
    Err(Error::invalid("login", "This is not the hash of a password."))
}
