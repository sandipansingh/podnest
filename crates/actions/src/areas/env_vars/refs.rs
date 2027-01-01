//! Env vars that use others: `${{NAME}}` in a value stands for the value of that name, as the same
//! app gets it. `$${{NAME}}` stays as `${{NAME}}`. `${NAME}` and everything else stays too.

use std::collections::BTreeMap;

use podnest_core::{Error, Result, Secret};

use super::LONGEST_VALUE;
use crate::areas::deploys::DeployEnv;

/// One that uses another that uses another, and so on.
const DEEPEST: usize = 20;

#[derive(Debug, PartialEq, Eq)]
enum Part<'a> {
    Text(&'a str),
    Name(&'a str),
}

/// Whether `fill` would change this text.
pub(crate) fn uses_others(text: &str) -> bool {
    parts(text) != [Part::Text(text)] && !text.is_empty()
}

/// Narrower than what an env var may be called. `${{ github.sha }}` and the like belong to other
/// programs.
fn is_name(text: &str) -> bool {
    !text.is_empty()
        && !text.starts_with(|c: char| c.is_ascii_digit())
        && text.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn parts(text: &str) -> Vec<Part<'_>> {
    let mut parts = Vec::new();
    // Where the text begins that is in no part yet, and where to look for the next name.
    let (mut from, mut at) = (0, 0);
    while let Some(found) = text[at..].find("${{") {
        let start = at + found;
        at = start + 3;
        let Some((inside, _)) = text[at..].split_once("}}") else { break };
        let end = at + inside.len() + 2;
        let name = inside.trim_matches([' ', '\t']);
        if !is_name(name) {
            continue;
        }
        if text[from..start].ends_with('$') {
            // Without one of the two `$`.
            parts.push(Part::Text(&text[from..start - 1]));
            from = start;
        } else {
            parts.extend([Part::Text(&text[from..start]), Part::Name(name)]);
            from = end;
        }
        at = end;
    }
    parts.push(Part::Text(&text[from..]));
    parts.retain(|part| *part != Part::Text(""));
    parts
}

/// Puts the values into all that use others, from their `template`. What uses a secret is a secret
/// too. After an error nothing is changed. No error says what a value is.
pub fn fill(env: &mut DeployEnv) -> Result<()> {
    let mut done = BTreeMap::new();
    for (name, value) in &*env {
        if value.template.is_some() {
            value_of(env, name, &mut Vec::new(), &mut done)?;
        }
    }
    for (name, (text, secret)) in done {
        if let Some(value) = env.get_mut(&name) {
            (value.value, value.secret) = (text, secret);
        }
    }
    Ok(())
}

/// The value of one that is there, and whether it is secret. `path` leads to it.
fn value_of(
    env: &DeployEnv,
    name: &str,
    path: &mut Vec<String>,
    done: &mut BTreeMap<String, (Secret, bool)>,
) -> Result<(Secret, bool)> {
    let value = &env[name];
    let Some(template) = &value.template else { return Ok((value.value.clone(), value.secret)) };
    if let Some(known) = done.get(name) {
        return Ok(known.clone());
    }
    if let Some(start) = path.iter().position(|one| one == name) {
        let circle = [&path[start..], &[name.to_owned()]].concat().join(", ");
        return Err(Error::conflict(format!(
            "These env vars use each other in a circle: {circle}."
        )));
    }
    if path.len() == DEEPEST {
        return Err(Error::conflict(format!(
            "The env var {} uses others more than {DEEPEST} levels deep.",
            path[0]
        )));
    }
    path.push(name.to_owned());
    let (mut text, mut secret) = (String::new(), value.secret);
    for part in parts(template.expose()) {
        match part {
            Part::Text(part) => text.push_str(part),
            Part::Name(other) if env.contains_key(other) => {
                let (other, hidden) = value_of(env, other, path, done)?;
                text.push_str(other.expose());
                secret |= hidden;
            }
            Part::Name(other) => {
                return Err(Error::conflict(format!(
                    "The env var {name} uses ${{{{{other}}}}}, but there is no env var {other} \
                     here. Add it, or write $${{{{{other}}}}} to keep the text as it is."
                )));
            }
        }
        // Each could double the one before.
        if text.len() >= LONGEST_VALUE {
            return Err(Error::conflict(format!(
                "The env var {name} is longer than 100 KB with the values that it uses."
            )));
        }
    }
    path.pop();
    let result = (Secret::from(text), secret);
    done.insert(name.to_owned(), result.clone());
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::areas::deploys::EnvValue;

    fn env(vars: &[(&str, &str, bool)]) -> DeployEnv {
        let value = |text: &str, secret| EnvValue {
            value: text.into(),
            build_time: true,
            secret,
            store: None,
            database: None,
            template: uses_others(text).then(|| text.into()),
        };
        vars.iter().map(|(name, text, secret)| ((*name).into(), value(text, *secret))).collect()
    }

    fn filled(vars: &[(&str, &str, bool)], name: &str) -> (String, bool) {
        let mut env = env(vars);
        fill(&mut env).unwrap();
        (env[name].value.expose().to_owned(), env[name].secret)
    }

    fn refused(vars: &[(&str, &str, bool)]) -> String {
        fill(&mut env(vars)).unwrap_err().public_message()
    }

    #[test]
    fn a_value_uses_others() {
        let vars = [
            ("HOST", "db", false),
            ("PASSWORD", "x1", true),
            ("URL", "pg://${{HOST}}:${{ PORT }}/", false),
            ("PORT", "54${{LAST}}", false),
            ("LAST", "32", false),
            ("FULL", "${{URL}}?${{PASSWORD}}${{PASSWORD}}", false),
            ("AGAIN", "${{FULL}}", false),
        ];
        assert_eq!(filled(&vars, "URL"), ("pg://db:5432/".into(), false));
        assert_eq!(filled(&vars, "FULL"), ("pg://db:5432/?x1x1".into(), true));
        assert_eq!(filled(&vars, "AGAIN"), ("pg://db:5432/?x1x1".into(), true));
        assert_eq!(filled(&vars, "PASSWORD"), ("x1".into(), true));
    }

    #[test]
    fn everything_else_stays_as_it_is() {
        let others = ["", "$", "${A}", "$A", "${{", "${{A", "${{ }}", "${{a.b}}", "${{a-b}}"];
        for text in others.into_iter().chain([
            "{{A}}",
            "${{A B}}",
            "${{ github.sha }}",
            "${{1A}}",
            "a }} ${{",
            "é${{é}}",
        ]) {
            assert!(!uses_others(text), "{text}");
            assert_eq!(filled(&[("A", "1", false), ("B", text, false)], "B").0, text);
        }
        let kept = |text| filled(&[("A", "1", false), ("B", text, false)], "B").0;
        assert_eq!(kept("$${{A}} ${{A}}$"), "${{A}} 1$");
        assert_eq!(kept("${{x.y}}${{A}}"), "${{x.y}}1");
        assert_eq!(kept("${{ ${{A}}"), "${{ 1");
        // What a value holds is not read again.
        let vars = [("A", "$${{C}}", false), ("B", "${{A}}", false)];
        assert_eq!(filled(&vars, "B").0, "${{C}}");
    }

    #[test]
    fn filling_twice_gives_the_same_and_takes_new_values() {
        let mut env = env(&[("A", "1", false), ("B", "${{A}}", false)]);
        fill(&mut env).unwrap();
        fill(&mut env).unwrap();
        assert_eq!(env["B"].value.expose(), "1");
        env.get_mut("A").unwrap().value = "2".into();
        fill(&mut env).unwrap();
        assert_eq!(env["B"].value.expose(), "2");
    }

    #[test]
    fn what_cannot_be_filled_is_named() {
        let text = refused(&[("URL", "s3cret ${{HOST}}", true)]);
        assert!(text.starts_with("The env var URL uses ${{HOST}}, but there is no"), "{text}");
        assert!(text.contains("write $${{HOST}} to keep") && !text.contains("s3cret"), "{text}");

        let circle = [("X", "${{A}}", false), ("A", "${{B}}", false), ("B", "${{A}}", false)];
        let text = refused(&circle);
        assert_eq!(text, "These env vars use each other in a circle: A, B, A.");
        assert!(refused(&[("A", "${{A}}", false)]).ends_with("circle: A, A."));
    }

    #[test]
    fn a_value_does_not_grow_without_end() {
        let names: Vec<_> = (0..40).map(|at| format!("V{at:02}")).collect();
        let text = |at: usize, times| match at {
            0 => "0123456789".to_owned(),
            at => format!("${{{{V{:02}}}}}", at - 1).repeat(times),
        };
        for (times, count, reason) in [(2, 19, "longer than 100 KB"), (1, 40, "levels deep")] {
            let texts: Vec<_> = (0..count).map(|at| text(at, times)).collect();
            let all = names.iter().zip(&texts).rev();
            // From the last one, which needs all others.
            let mut env =
                env(&all.map(|(name, text)| (&**name, &**text, false)).collect::<Vec<_>>());
            let last = env.remove(&names[count - 1]).unwrap();
            env.insert("A".into(), last);
            let text = fill(&mut env).unwrap_err().public_message();
            assert!(text.contains(reason), "{text}");
        }
    }
}
