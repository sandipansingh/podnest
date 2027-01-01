//! Fills in one template: the values of its env file and the text of its mounted files.
//! `templates/converter/src/render.ts` does the same for the start tests.

use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap, HashSet},
};

use base64::{
    Engine,
    prelude::{BASE64_STANDARD, BASE64_URL_SAFE_NO_PAD},
};
use podnest_core::{Error, OrInternal, Result, Secret};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{Definition, Make, Variable};

/// Env vars by name.
pub type Values = BTreeMap<String, Secret>;

const LOWER: &str = "abcdefghijklmnopqrstuvwxyz0123456789";
const LETTERS: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
const SYMBOLS: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789!@#%^*_-+=";
const DEFAULT_LENGTH: usize = 32;
/// The longest in the catalog has 128.
const MOST_LENGTH: usize = 4096;
/// A token that is part of a service's settings has to outlive it.
const HUNDRED_YEARS: i64 = 100 * 365 * 86_400;

/// What a template is filled in with.
pub struct Fill<'a> {
    /// All random values come from it, so that a plan and the change that follows make the same.
    pub seed: &'a Secret,
    pub now_ms: i64,
    /// The address for a variable that holds one.
    pub domain: &'a dyn Fn(&str) -> String,
    /// What a person filled in.
    pub given: &'a Values,
    /// The values of an installed service that stay. Leave out those that are made of others, so
    /// that a new version may change them.
    pub kept: &'a Values,
}

#[derive(Debug)]
pub struct Rendered {
    pub env: Values,
    /// By their path from the project's folder.
    pub files: BTreeMap<String, Secret>,
}

impl Fill<'_> {
    pub fn render(&self, template: &Definition) -> Result<Rendered> {
        self.check(template)?;
        let filling = Filling {
            fill: self,
            by_name: template.variables.iter().map(|v| (v.name.as_str(), v)).collect(),
            done: RefCell::new(HashMap::from([("PODNEST_SCHEME".into(), Some("https".into()))])),
            busy: RefCell::default(),
        };
        let mut env = Values::new();
        for variable in &template.variables {
            if let Some(value) = filling.resolve(&variable.name)? {
                env.insert(variable.name.clone(), value.into());
            }
        }
        let missing: Vec<_> = template
            .variables
            .iter()
            .filter(|v| v.required && env.get(&v.name).is_none_or(|v| v.expose().trim().is_empty()))
            .map(|variable| variable.name.as_str())
            .collect();
        if !missing.is_empty() {
            let message = format!("Please fill in: {}.", missing.join(", "));
            return Err(Error::invalid("variables", message));
        }
        let done = filling.done.into_inner();
        let known = |name: &str| done.get(name).cloned().flatten();
        let files = template.files.iter().map(|file| {
            let content = expand(&file.content, |name, fallback| {
                // Files know no fallbacks. Such text belongs to the program that reads them.
                Ok(if fallback.is_none() { known(name) } else { None })
            })?;
            // People choose the whole path of their own files.
            let folder = if template.is_own() { "" } else { "files/" };
            Ok((format!("{folder}{}", file.path), Secret::from(content)))
        });
        let files = files.collect::<Result<_>>()?;
        Ok(Rendered { env, files })
    }

    fn check(&self, template: &Definition) -> Result<()> {
        for name in self.given.keys() {
            if !template.variables.iter().any(|v| v.is_input() && v.name == *name) {
                let message = format!("{} does not ask for \"{name}\".", template.name);
                return Err(Error::invalid("variables", message));
            }
        }
        Ok(())
    }

    /// As many random bytes as asked for. Each variable gets its own.
    fn random(&self, name: &str, length: usize) -> Vec<u8> {
        let mut bytes = Vec::new();
        let mut round = 0u64;
        while bytes.len() < length {
            let part = Sha256::new()
                .chain_update(self.seed.expose())
                .chain_update([0])
                .chain_update(name)
                .chain_update([0])
                .chain_update(round.to_be_bytes())
                .finalize();
            bytes.extend_from_slice(&part);
            round += 1;
        }
        bytes.truncate(length);
        bytes
    }

    fn pick(&self, name: &str, from: &str, length: usize) -> String {
        let from = from.as_bytes();
        // Two bytes for each character, so that all of them come up equally often.
        let bytes = self.random(name, length * 2);
        let pick =
            |pair: &[u8; 2]| char::from(from[usize::from(u16::from_be_bytes(*pair)) % from.len()]);
        bytes.as_chunks().0.iter().map(pick).collect()
    }
}

/// One template while it is filled in.
struct Filling<'a> {
    fill: &'a Fill<'a>,
    by_name: HashMap<&'a str, &'a Variable>,
    done: RefCell<HashMap<String, Option<String>>>,
    /// Those that wait for another one. A circle would never end.
    busy: RefCell<HashSet<String>>,
}

impl Filling<'_> {
    fn resolve(&self, name: &str) -> Result<Option<String>> {
        if let Some(value) = self.done.borrow().get(name) {
            return Ok(value.clone());
        }
        let Some(variable) = self.by_name.get(name) else { return Ok(None) };
        if !self.busy.borrow_mut().insert(name.to_owned()) {
            return Ok(None);
        }
        let value = self.value(variable)?;
        self.busy.borrow_mut().remove(name);
        self.done.borrow_mut().insert(name.to_owned(), value.clone());
        Ok(value)
    }

    fn value(&self, variable: &Variable) -> Result<Option<String>> {
        let Fill { given, kept, .. } = self.fill;
        if let Some(given) = given.get(&variable.name) {
            return Ok(Some(given.expose().to_owned()).filter(|given| !given.is_empty()));
        }
        if let Some(kept) = kept.get(&variable.name) {
            return Ok(Some(kept.expose().to_owned()));
        }
        self.make(variable)
    }

    fn make(&self, variable: &Variable) -> Result<Option<String>> {
        let Fill { now_ms, domain, .. } = *self.fill;
        let name = variable.name.as_str();
        let length = variable.length.unwrap_or(DEFAULT_LENGTH).min(MOST_LENGTH);
        let pick = |from| self.fill.pick(name, from, length);
        let Some(make) = variable.make else { return self.expand(variable.value.as_deref()) };
        Ok(Some(match make {
            Make::Input => return self.expand(variable.value.as_deref()),
            Make::Domain => domain(name),
            Make::Password | Make::String => pick(LETTERS),
            Make::Symbols => pick(SYMBOLS),
            Make::Lowercase => pick(LOWER),
            Make::Base64 => BASE64_STANDARD.encode(self.fill.random(name, length)),
            Make::Hex => {
                let mut text = hex(&self.fill.random(name, length.div_ceil(2)));
                text.truncate(length);
                text
            }
            Make::Uuid => uuid(self.fill.random(name, 16)),
            Make::Username => format!("u{}", self.fill.pick(name, LOWER, 9)),
            Make::Email => format!("{}@example.com", self.fill.pick(name, LOWER, 8)),
            Make::Port => {
                let bytes = self.fill.random(name, 2);
                (20_000 + u32::from(u16::from_be_bytes([bytes[0], bytes[1]])) % 40_000).to_string()
            }
            Make::Timestamp if variable.unit.as_deref() == Some("s") => (now_ms / 1000).to_string(),
            Make::Timestamp => now_ms.to_string(),
            Make::Jwt => self.token(variable)?,
        }))
    }

    fn token(&self, variable: &Variable) -> Result<String> {
        let read = |name: &Option<String>| match name {
            Some(name) => self.resolve(name),
            None => Ok(None),
        };
        let secret = read(&variable.secret)?.ok_or_else(|| {
            Error::invalid("variables", format!("{} needs a secret to sign it.", variable.name))
        })?;
        let now = self.fill.now_ms / 1000;
        let mut body = json!({ "iss": "supabase", "iat": now, "exp": now + HUNDRED_YEARS });
        if let Some(role) = &variable.role {
            body["role"] = json!(role);
        }
        if let Some(own) = read(&variable.payload)? {
            let own: serde_json::Map<String, Value> = serde_json::from_str(&own).internal()?;
            for (name, value) in own {
                body[name] = value;
            }
        }
        let part = |value: Value| BASE64_URL_SAFE_NO_PAD.encode(value.to_string());
        let text = format!("{}.{}", part(json!({ "alg": "HS256", "typ": "JWT" })), part(body));
        let signature = BASE64_URL_SAFE_NO_PAD.encode(hmac(secret.as_bytes(), text.as_bytes()));
        Ok(format!("{text}.{signature}"))
    }

    fn expand(&self, text: Option<&str>) -> Result<Option<String>> {
        let Some(text) = text else { return Ok(None) };
        let look = |name: &str, fallback: Option<&str>| {
            let value = self.resolve(name)?;
            Ok(match fallback {
                Some(fallback) => value.filter(|v| !v.is_empty()).or(Some(fallback.to_owned())),
                None => value,
            })
        };
        expand(text, look).map(Some)
    }
}

/// Replaces `${NAME}`, `${NAME:-fallback}` and `${NAME:?message}`. `look` gets the name and the
/// fallback, and what it does not know stays as it is.
fn expand(
    text: &str,
    look: impl Fn(&str, Option<&str>) -> Result<Option<String>>,
) -> Result<String> {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("${") {
        out.push_str(&rest[..start]);
        rest = &rest[start..];
        let found = rest.find('}').and_then(|end| Some((end, reference(&rest[2..end])?)));
        let Some((end, (name, fallback))) = found else {
            out.push_str("${");
            rest = &rest[2..];
            continue;
        };
        let whole = &rest[..=end];
        out.push_str(look(name, fallback)?.as_deref().unwrap_or(whole));
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

/// The name in `NAME:-fallback`, and its fallback. `None` if it is something else.
fn reference(text: &str) -> Option<(&str, Option<&str>)> {
    let end = text.find(|c: char| !(c.is_ascii_alphanumeric() || "_.".contains(c)));
    let (name, after) = text.split_at(end.unwrap_or(text.len()));
    if !name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') || after.contains('{') {
        return None;
    }
    if after.is_empty() {
        return Some((name, None));
    }
    let after = after.strip_prefix(':').unwrap_or(after);
    match after.strip_prefix('-') {
        Some(fallback) => Some((name, Some(fallback))),
        None => after.starts_with('?').then_some((name, None)),
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn uuid(mut bytes: Vec<u8>) -> String {
    bytes[6] = bytes[6] & 0x0f | 0x40;
    bytes[8] = bytes[8] & 0x3f | 0x80;
    let text = hex(&bytes);
    let parts = [&text[..8], &text[8..12], &text[12..16], &text[16..20], &text[20..]];
    parts.join("-")
}

/// HMAC with SHA-256, from RFC 2104.
fn hmac(key: &[u8], message: &[u8]) -> [u8; 32] {
    let mut block = [0u8; 64];
    if key.len() > block.len() {
        block[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        block[..key.len()].copy_from_slice(key);
    }
    let inner =
        Sha256::new().chain_update(block.map(|b| b ^ 0x36)).chain_update(message).finalize();
    Sha256::new().chain_update(block.map(|b| b ^ 0x5c)).chain_update(inner).finalize().into()
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn definition(variables: Value, files: Value) -> Definition {
        serde_json::from_value(json!({
            "slug": "app", "name": "App", "version": "1", "compose": "services: {}",
            "source": { "collection": "dokploy", "path": "p", "commit": "c", "license": "MIT" },
            "variables": variables, "files": files,
        }))
        .unwrap()
    }

    fn fill<'a>(seed: &'a Secret, given: &'a Values, kept: &'a Values) -> Fill<'a> {
        let domain = &|name: &str| format!("{}.apps.test", name.to_lowercase());
        Fill { seed, now_ms: 1_700_000_000_123, domain, given, kept }
    }

    fn values(of: &[(&str, &str)]) -> Values {
        of.iter().map(|(name, value)| ((*name).into(), Secret::from(*value))).collect()
    }

    fn env(variables: Value, given: &[(&str, &str)], kept: &[(&str, &str)]) -> Result<Values> {
        let (seed, given, kept) = (Secret::from("seed"), values(given), values(kept));
        Ok(fill(&seed, &given, &kept).render(&definition(variables, json!([])))?.env)
    }

    #[test]
    fn makes_what_the_name_says() {
        let made = env(
            json!([
                { "name": "PASSWORD", "make": "password", "length": 20 },
                { "name": "OTHER", "make": "password", "length": 20 },
                { "name": "DEFAULT", "make": "string" },
                { "name": "LOWER", "make": "lowercase", "length": 50 },
                { "name": "SYMBOLS", "make": "symbols", "length": 50 },
                { "name": "HEX", "make": "hex", "length": 33 },
                { "name": "BASE64", "make": "base64", "length": 64 },
                { "name": "UUID", "make": "uuid" },
                { "name": "USER", "make": "username" },
                { "name": "MAIL", "make": "email" },
                { "name": "PORT", "make": "port" },
                { "name": "S", "make": "timestamp", "unit": "s" },
                { "name": "MS", "make": "timestamp", "unit": "ms" },
                { "name": "HOST", "make": "domain" },
            ]),
            &[],
            &[],
        )
        .unwrap();
        let get = |name: &str| made[name].expose();
        assert_eq!(get("PASSWORD").len(), 20);
        assert!(get("PASSWORD").chars().all(|c| c.is_ascii_alphanumeric()));
        assert_ne!(get("PASSWORD"), get("OTHER"));
        assert_eq!(get("DEFAULT").len(), 32);
        assert!(get("LOWER").chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()));
        assert_eq!((get("LOWER").len(), get("SYMBOLS").len()), (50, 50));
        assert_eq!(get("HEX").len(), 33);
        assert!(get("HEX").chars().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(BASE64_STANDARD.decode(get("BASE64")).unwrap().len(), 64);
        let uuid = get("UUID");
        assert_eq!((uuid.len(), &uuid[14..15]), (36, "4"));
        assert!("89ab".contains(&uuid[19..20]));
        assert!(get("USER").starts_with('u') && get("USER").len() == 10);
        assert!(get("MAIL").ends_with("@example.com"));
        assert!((20_000..60_000).contains(&get("PORT").parse().unwrap()));
        assert_eq!((get("S"), get("MS")), ("1700000000", "1700000000123"));
        assert_eq!(get("HOST"), "host.apps.test");
    }

    #[test]
    fn the_same_seed_gives_the_same_values() {
        let one = definition(json!([{ "name": "A", "make": "password" }]), json!([]));
        let none = Values::new();
        let with = |seed: &str| {
            fill(&seed.into(), &none, &none).render(&one).unwrap().env["A"].expose().to_owned()
        };
        assert_eq!(with("x"), with("x"));
        assert_ne!(with("x"), with("y"));
    }

    #[test]
    fn a_value_points_at_others() {
        let made = env(
            json!([
                { "name": "URL", "value": "${PODNEST_SCHEME}://${HOST}/${MISSING}" },
                { "name": "HOST", "make": "domain" },
                { "name": "EMPTY", "make": "input" },
                { "name": "FALLBACK", "value": "${EMPTY:-a}${EMPTY-b}${HOST:-c}" },
                { "name": "LOOP", "value": "x${LOOP}" },
                { "name": "PLAIN", "value": "$HOME ${ and $${}" },
            ]),
            &[],
            &[],
        )
        .unwrap();
        assert_eq!(made["URL"].expose(), "https://host.apps.test/${MISSING}");
        assert_eq!(made["FALLBACK"].expose(), "abhost.apps.test");
        assert_eq!(made["LOOP"].expose(), "x${LOOP}");
        assert_eq!(made["PLAIN"].expose(), "$HOME ${ and $${}");
        assert!(!made.contains_key("EMPTY"));
    }

    #[test]
    fn a_person_fills_in_only_what_is_asked() {
        let variables = json!([
            { "name": "MAIL", "make": "input", "required": true },
            { "name": "ZONE", "make": "input", "value": "UTC" },
            { "name": "KEY", "make": "password" },
        ]);
        let made = env(variables.clone(), &[("MAIL", "a@b.c")], &[]).unwrap();
        assert_eq!((made["MAIL"].expose(), made["ZONE"].expose()), ("a@b.c", "UTC"));
        let made = env(variables.clone(), &[("MAIL", "a@b.c"), ("ZONE", "")], &[]).unwrap();
        assert!(!made.contains_key("ZONE"), "an empty one is left out");

        for given in [&[][..], &[("MAIL", " ")]] {
            let error = env(variables.clone(), given, &[]).unwrap_err();
            assert!(error.public_message().contains("MAIL"), "{error}");
        }
        for name in ["KEY", "PATH"] {
            let error = env(variables.clone(), &[("MAIL", "a@b.c"), (name, "x")], &[]).unwrap_err();
            assert_eq!(error.code(), "invalid");
        }
    }

    #[test]
    fn an_update_keeps_every_value() {
        let variables = json!([
            { "name": "KEY", "make": "password" },
            { "name": "HOST", "make": "domain" },
            { "name": "URL", "value": "https://${HOST}/v2" },
            { "name": "NEW", "make": "password" },
            { "name": "ZONE", "make": "input", "value": "UTC" },
            { "name": "MODE", "value": "fast" },
        ]);
        let kept = [
            ("KEY", "old"),
            ("HOST", "own.example.com"),
            ("MODE", "slow"),
            ("GONE", "x"),
            ("ZONE", "Asia/Kolkata"),
        ];
        let made = env(variables, &[], &kept).unwrap();
        assert_eq!(made["KEY"].expose(), "old");
        assert_eq!(made["HOST"].expose(), "own.example.com");
        assert_eq!(made["ZONE"].expose(), "Asia/Kolkata");
        assert_eq!(made["MODE"].expose(), "slow");
        assert_eq!(made["URL"].expose(), "https://own.example.com/v2");
        assert_eq!(made["NEW"].expose().len(), 32);
        assert!(!made.contains_key("GONE"));
    }

    #[test]
    fn signs_a_token() {
        let made = env(
            json!([
                { "name": "ANON", "make": "jwt", "secret": "KEY", "role": "anon" },
                { "name": "OWN", "make": "jwt", "secret": "KEY", "payload": "BODY" },
                { "name": "KEY", "make": "input", "value": "Jefe" },
                { "name": "BODY", "value": "{\"sub\":\"me\"}" },
            ]),
            &[],
            &[],
        )
        .unwrap();
        let read = |name: &str| {
            let parts: Vec<_> = made[name].expose().split('.').collect();
            let signed = format!("{}.{}", parts[0], parts[1]);
            assert_eq!(parts[2], BASE64_URL_SAFE_NO_PAD.encode(hmac(b"Jefe", signed.as_bytes())));
            let body = BASE64_URL_SAFE_NO_PAD.decode(parts[1]).unwrap();
            serde_json::from_slice::<Value>(&body).unwrap()
        };
        let body = read("ANON");
        assert_eq!((&body["role"], &body["iat"]), (&json!("anon"), &json!(1_700_000_000)));
        assert_eq!(read("OWN")["sub"], "me");
        // From RFC 4231, test case 2.
        let known = hmac(b"Jefe", b"what do ya want for nothing?");
        assert_eq!(known[..4], [0x5b, 0xdc, 0xc1, 0x46]);
    }

    #[test]
    fn fills_in_the_files() {
        let (seed, none) = (Secret::from("seed"), Values::new());
        let app = definition(
            json!([{ "name": "HOST", "make": "domain" }]),
            json!([{ "path": "a/b.conf", "content": "host ${HOST} ${OTHER} $x" }]),
        );
        let files = fill(&seed, &none, &none).render(&app).unwrap().files;
        assert_eq!(files["files/a/b.conf"].expose(), "host host.apps.test ${OTHER} $x");
    }
}
