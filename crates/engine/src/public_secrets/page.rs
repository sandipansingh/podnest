//! Reads what the app answers: the head, the body, and the files that a page names.

use std::borrow::Cow;

use url::Url;

/// An answer of the app. Has no `Debug`, because a secret can be in it.
pub struct Page {
    pub status: u16,
    pub to: Option<String>,
    pub body: Vec<u8>,
    /// Only the start of it arrived, or nobody can read it.
    pub is_cut: bool,
}

impl Page {
    /// None if it is no answer of a web server.
    pub fn read(raw: &[u8], is_cut: bool) -> Option<Self> {
        let end = raw.windows(4).position(|part| part == b"\r\n\r\n")?;
        let head = String::from_utf8_lossy(&raw[..end]);
        let mut lines = head.split("\r\n");
        let status = lines.next()?.strip_prefix("HTTP/1.")?.split(' ').nth(1)?.parse().ok()?;
        let mut page = Self { status, to: None, body: raw[end + 4..].to_vec(), is_cut };
        for (name, value) in lines.filter_map(|line| line.split_once(':')) {
            let value = value.trim();
            match &*name.to_ascii_lowercase() {
                "location" => page.to = Some(value.to_owned()),
                "transfer-encoding" if value.eq_ignore_ascii_case("chunked") => {
                    let whole;
                    (page.body, whole) = unchunk(&page.body);
                    page.is_cut |= !whole;
                }
                // It was asked not to.
                "content-encoding" if !value.eq_ignore_ascii_case("identity") => {
                    page.is_cut = true;
                }
                _ => {}
            }
        }
        Some(page)
    }
}

/// The parts of an answer without their lengths, and whether all arrived.
fn unchunk(mut raw: &[u8]) -> (Vec<u8>, bool) {
    let mut all = Vec::with_capacity(raw.len());
    loop {
        let Some(end) = raw.windows(2).position(|part| part == b"\r\n") else {
            return (all, false);
        };
        let size = String::from_utf8_lossy(&raw[..end]);
        let size = size.split(';').next().unwrap_or_default().trim();
        let Ok(size) = usize::from_str_radix(size, 16) else { return (all, false) };
        raw = &raw[end + 2..];
        if size == 0 {
            return (all, true);
        }
        if raw.len() < size {
            all.extend_from_slice(raw);
            return (all, false);
        }
        all.extend_from_slice(&raw[..size]);
        raw = raw[size..].strip_prefix(b"\r\n").unwrap_or(&raw[size..]);
    }
}

/// The address of something that a page names, if it is on the same site. `hosts` are all of its
/// names. Never another host: what it says is not the app's.
pub fn on_site(page: &Url, text: &str, hosts: &[String]) -> Option<Url> {
    let mut to = page.join(text.trim()).ok()?;
    let is_own = to.host_str().is_some_and(|host| {
        page.host_str() == Some(host) || hosts.iter().any(|own| own.eq_ignore_ascii_case(host))
    });
    if !matches!(to.scheme(), "http" | "https") || !is_own || to.port() != page.port() {
        return None;
    }
    to.set_fragment(None);
    to.set_host(page.host_str()).ok()?;
    to.set_scheme(page.scheme()).ok()?;
    Some(to)
}

/// The addresses of the scripts and styles that a page loads, as they are written there.
pub fn files_of(page: &str) -> Vec<String> {
    let mut files = Vec::new();
    let mut rest = page;
    while let Some(at) = rest.find('<') {
        rest = &rest[at + 1..];
        if rest.starts_with("!--") {
            rest = rest.find("-->").map_or("", |end| &rest[end..]);
            continue;
        }
        let name = rest.split(|one: char| !one.is_ascii_alphanumeric()).next().unwrap_or_default();
        let wanted = match &*name.to_ascii_lowercase() {
            "script" => "src",
            "link" => "href",
            _ => continue,
        };
        let (values, after) = attributes(&rest[name.len()..]);
        rest = after;
        let value = |name: &str| {
            values.iter().find(|(one, _)| one.eq_ignore_ascii_case(name)).map(|(_, value)| value)
        };
        if wanted == "href" {
            let loads = ["stylesheet", "modulepreload", "preload", "prefetch", "manifest"];
            let rel = value("rel").map(|rel| rel.to_ascii_lowercase()).unwrap_or_default();
            let what = value("as").map(|what| what.to_ascii_lowercase()).unwrap_or_default();
            let is_code = matches!(&*what, "" | "script" | "style" | "fetch");
            if !is_code || !rel.split_whitespace().any(|one| loads.contains(&one)) {
                continue;
            }
        }
        if let Some(value) = value(wanted).filter(|value| !value.is_empty()) {
            files.push(value.replace("&amp;", "&"));
        }
    }
    files
}

/// The attributes of a tag, and what comes after it.
fn attributes(mut rest: &str) -> (Vec<(&str, Cow<'_, str>)>, &str) {
    let mut all = Vec::new();
    loop {
        rest = rest.trim_start_matches(|one: char| one.is_whitespace() || one == '/');
        if rest.is_empty() || rest.starts_with('>') {
            return (all, rest);
        }
        let end = |one: char| one.is_whitespace() || matches!(one, '=' | '>' | '/');
        // A `=` at the start belongs to the name, so this always goes on.
        let first = rest.chars().next().map_or(0, char::len_utf8);
        let length = rest[first..].find(end).map_or(rest.len(), |at| first + at);
        let name = &rest[..length];
        rest = rest[length..].trim_start();
        let Some(value) = rest.strip_prefix('=') else {
            all.push((name, Cow::Borrowed("")));
            continue;
        };
        let value = value.trim_start();
        let quote = value.chars().next().filter(|one| matches!(one, '"' | '\''));
        let text = if let Some(quote) = quote {
            let value = &value[1..];
            let end = value.find(quote).unwrap_or(value.len());
            rest = value.get(end + 1..).unwrap_or_default();
            &value[..end]
        } else {
            let end = value.find(|one: char| one.is_whitespace() || one == '>');
            let end = end.unwrap_or(value.len());
            rest = &value[end..];
            &value[..end]
        };
        all.push((name, Cow::Borrowed(text)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_is_read() {
        let raw = b"HTTP/1.1 302 Found\r\nlocation: /en\r\nX-A: b\r\n\r\nbody";
        let page = Page::read(raw, false).unwrap();
        assert_eq!((page.status, page.to.as_deref()), (302, Some("/en")));
        assert_eq!((&*page.body, page.is_cut), (&b"body"[..], false));
        for no in ["", "hello", "HTTP/1.1 200 OK\r\n", "SSH-2.0-x\r\n\r\n", "HTTP/1.1 x\r\n\r\n"] {
            assert!(Page::read(no.as_bytes(), false).is_none(), "{no}");
        }
        let head = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n";
        for (body, text, is_cut) in [
            ("3\r\nsec\r\n3;a=b\r\nret\r\n0\r\n\r\n", "secret", false),
            ("3\r\nsec\r\n9\r\nret", "secret", true),
            ("3\r\nsec\r\n", "sec", true),
            ("ffffffffffffffff\r\nsec", "sec", true),
            ("x\r\n", "", true),
        ] {
            let page = Page::read(format!("{head}{body}").as_bytes(), false).unwrap();
            assert_eq!((&*page.body, page.is_cut), (text.as_bytes(), is_cut), "{body}");
        }
        let packed = b"HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\n\r\nx";
        assert!(Page::read(packed, false).unwrap().is_cut);
    }

    #[test]
    fn the_scripts_and_styles_of_a_page_are_found() {
        let page = r#"<!doctype html><!-- <script src="/old.js"></script> -->
            <SCRIPT type=module crossorigin SRC="/assets/app.js?a=1&amp;b=2"></SCRIPT>
            <script src = 'b.js' defer></script><script src=/c.js></script><script>let a = 1 < 2</script>
            <link rel="stylesheet" href="/a.css"><link rel="modulepreload" href="/m.js"/>
            <link rel=preload as=font href="/f.woff2"><link rel="preload" as="script" href="/p.js">
            <link rel="icon" href="/i.png"><a href="/other">x</a><script src=""></script>
            <script async src="/end.js"#;
        let files = files_of(page);
        let all =
            ["/assets/app.js?a=1&b=2", "b.js", "/c.js", "/a.css", "/m.js", "/p.js", "/end.js"];
        assert_eq!(files, all);
        for broken in
            ["<", "<script", "<script =", "<script src", "<script src=", "<link é='", "<!--"]
        {
            assert!(files_of(broken).is_empty(), "{broken}");
        }
    }

    #[test]
    fn only_addresses_of_the_site_are_asked() {
        let page = Url::parse("http://shop.test/en/").unwrap();
        let hosts = ["www.shop.test".to_owned()];
        let to = |text: &str| on_site(&page, text, &hosts).map(String::from);
        for (text, address) in [
            ("a.js", "http://shop.test/en/a.js"),
            ("/a.js?v=1#x", "http://shop.test/a.js?v=1"),
            ("//shop.test/a.js", "http://shop.test/a.js"),
            ("https://www.shop.test/a.js", "http://shop.test/a.js"),
            ("/a b\r\nX: y.js", "http://shop.test/a%20bX:%20y.js"),
        ] {
            assert_eq!(to(text).as_deref(), Some(address), "{text}");
        }
        for text in [
            "https://cdn.test/a.js",
            "//169.254.169.254/",
            "http://shop.test:9000/a.js",
            "data:text/javascript,1",
            "file:///etc/passwd",
            "http://shop.test.evil.test/",
        ] {
            assert_eq!(to(text), None, "{text}");
        }
    }
}
