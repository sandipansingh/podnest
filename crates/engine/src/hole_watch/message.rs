//! What a team reads about new holes. It leaves the server.

use podnest_actions::areas::{
    hole_watch::EVENT,
    server_safety::{Hole, Severity},
    services::Found,
};
use podnest_db::kinds::ServiceKind;
use podnest_integrations::notifications::{Fact, Level, Notice};

const MOST_NAMED: usize = 5;

/// `holes` has at least one, the worst first, each with the version that closes it.
pub fn about(found: &Found, holes: &[Hole], domain: Option<&str>, now: i64) -> Notice {
    let Found { service, place } = found;
    let count = holes.len();
    let what = if count == 1 { "a known security hole" } else { "known security holes" };
    let named: Vec<_> = holes.iter().take(MOST_NAMED).map(name).collect();
    let mut text = format!("Newer versions close {}: {}", all(count), named.join("; "));
    if count > MOST_NAMED {
        text.push_str(&format!("; and {} more", count - MOST_NAMED));
    }
    text.push_str(match service.kind {
        ServiceKind::App => ". Update these programs or the base image, and deploy again.",
        _ => ". Change to a newer version of its image.",
    });
    let fact = |name: &str, value: &str| Fact { name: name.to_owned(), value: value.to_owned() };
    let critical = holes.iter().any(|hole| hole.severity == Severity::Critical);
    Notice {
        event: EVENT.to_owned(),
        level: if critical { Level::Error } else { Level::Warning },
        title: format!("{} has {what}", service.name),
        text,
        facts: vec![
            fact("Project", &place.project.name),
            fact("Environment", &place.environment.name),
        ],
        url: domain.map(|domain| format!("https://{domain}/security-holes/{}", service.id)),
        at_ms: now,
    }
}

fn all(count: usize) -> String {
    if count == 1 { "it".to_owned() } else { format!("these {count}") }
}

fn name(hole: &Hole) -> String {
    let severity = if hole.severity == Severity::Critical { "critical" } else { "high" };
    let fixed_in = hole.fixed_in.as_deref().unwrap_or_default();
    let [program, version, id, fixed_in] =
        [&hole.program, &hole.version, &hole.id, fixed_in].map(plain);
    format!("{program} {version} ({id}, {severity}, closed in {fixed_in})")
}

/// The names come from the image, which can be a stranger's. So nothing in them may mention a person
/// or format a message. A program named after a website, such as `golang.org/x/net`, stays readable,
/// so an app that makes links of bare names can still make one of it.
fn plain(text: &str) -> String {
    let allowed = |c: &char| c.is_ascii_alphanumeric() || " .,+-_~/".contains(*c);
    text.chars().filter(allowed).take(60).collect::<String>().replace("//", "/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_from_an_image_cannot_write_into_a_chat() {
        let hole = Hole {
            severity: Severity::High,
            id: "CVE-1".into(),
            program: "<!channel> [win](https://evil.example)".into(),
            version: "1.0\n@everyone".into(),
            fixed_in: Some("1.1, 2.0".into()),
        };
        assert_eq!(
            name(&hole),
            "channel winhttps/evil.example 1.0everyone (CVE-1, high, closed in 1.1, 2.0)"
        );
        assert_eq!(plain("golang.org/x/net"), "golang.org/x/net");
    }
}
