//! How the start command of an app is run.

/// What the shell gets for a start command.
///
/// The shell of Debian and Ubuntu images stays in front of the program that it starts, and keeps
/// the signal to stop for itself. So the app is killed when its time is up, in the middle of its
/// work. `exec` puts the program in the shell's place. It is added only where nothing else changes:
/// to one command, or to the last one of `a && b`. All others stay as they are.
pub fn start_line(command: &str) -> String {
    match last_program(command) {
        Some(at) => format!("{}exec {}", &command[..at], &command[at..]),
        None => command.to_owned(),
    }
}

/// Words that only the shell itself knows, or that it knows better than the program of that name.
#[rustfmt::skip]
const OF_THE_SHELL: &[&str] = &[
    ".", ":", "alias", "bg", "bind", "break", "builtin", "caller", "case", "cd", "chdir", "command",
    "compgen", "complete", "compopt", "continue", "coproc", "declare", "dirs", "disown", "do", "done",
    "echo", "elif", "else", "enable", "esac", "eval", "exec", "exit", "export", "false", "fc", "fg",
    "fi", "for", "function", "getopts", "hash", "help", "history", "if", "in", "jobs", "kill", "let",
    "local", "logout", "mapfile", "popd", "printf", "pushd", "pwd", "read", "readarray", "readonly",
    "return", "select", "set", "shift", "shopt", "source", "suspend", "test", "then", "time", "times",
    "trap", "true", "type", "typeset", "ulimit", "umask", "unalias", "unset", "until", "wait", "while",
];

/// Where the program begins that runs last, and until the app ends. None if that is not certain.
fn last_program(command: &str) -> Option<usize> {
    let parts = parts(command)?;
    let (last, before) = parts.split_last()?;
    for part in before {
        let (_, word) = program(command, part)?;
        // `exec` and `trap` change what comes after them, and a file can have functions, which only
        // the shell can start.
        if ["exec", "trap", "eval", ".", "source", "command", "builtin"].contains(&word) {
            return None;
        }
    }
    let (at, word) = program(command, last)?;
    let is_path = word.contains('/');
    let is_name = word.chars().all(|c| c.is_ascii_alphanumeric() || "_.+-".contains(c))
        && !OF_THE_SHELL.contains(&word);
    (!word.starts_with('-') && (is_path || is_name)).then_some(at)
}

/// The first word of a command that is not an env var for it.
fn program<'a>(command: &'a str, words: &[(usize, usize)]) -> Option<(usize, &'a str)> {
    let words = words.iter().map(|&(from, to)| (from, &command[from..to]));
    let (at, word) = words.into_iter().find(|(_, word)| !is_env_var(word))?;
    (!word.contains(['<', '>'])).then_some((at, word))
}

fn is_env_var(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        !name.is_empty()
            && !name.starts_with(|c: char| c.is_ascii_digit())
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

/// The commands between `&&`, each as the places of its words. None if there is anything else that
/// joins, groups or hides commands.
fn parts(command: &str) -> Option<Vec<Vec<(usize, usize)>>> {
    let (mut parts, mut words, mut word) = (Vec::new(), Vec::new(), None);
    let mut quote = None;
    let mut before = ' ';
    let end = command.trim_end().len();
    let mut chars = command[..end].char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        let next = chars.peek().map(|(_, next)| *next);
        match (quote, c) {
            (Some('\''), '\'') | (Some('"'), '"') => quote = None,
            (Some('\''), _) => {}
            (_, '`') => return None,
            (_, '$') if matches!(next, Some('(' | '\'' | '"')) => return None,
            (_, '$') if next == Some('{') => {
                word.get_or_insert(at);
                // Such as `${PORT:-3000}`. Others can hold whole commands.
                let simple = |c: char| c.is_ascii_alphanumeric() || "_{:-+=?./,%#@".contains(c);
                while chars.next_if(|(_, c)| simple(*c)).is_some() {}
                chars.next_if(|(_, c)| *c == '}')?;
            }
            (_, '\\') => {
                chars.next()?;
                word.get_or_insert(at);
            }
            (Some(_), _) => {}
            (None, '\'' | '"') => {
                quote = Some(c);
                word.get_or_insert(at);
            }
            (None, ';' | '|' | '(' | ')' | '\n' | '\r') => return None,
            (None, '#') if word.is_none() => return None,
            (None, '&') if matches!(before, '<' | '>') => {}
            (None, '&') => {
                if next != Some('&') {
                    return None;
                }
                chars.next();
                words.extend(word.take().map(|from| (from, at)));
                parts.push(std::mem::take(&mut words));
            }
            (None, ' ' | '\t') => words.extend(word.take().map(|from| (from, at))),
            (None, _) => drop(word.get_or_insert(at)),
        }
        before = c;
    }
    if quote.is_some() {
        return None;
    }
    words.extend(word.map(|from| (from, end)));
    parts.push(words);
    Some(parts)
}

#[cfg(test)]
mod tests {
    use super::start_line;

    #[test]
    fn a_program_takes_the_place_of_the_shell() {
        for (command, wanted) in [
            ("node server.js", "exec node server.js"),
            ("  npm start \n", "  exec npm start \n"),
            ("./start.sh --port $PORT", "exec ./start.sh --port $PORT"),
            ("$HOME/bin/run", "exec $HOME/bin/run"),
            ("\"/my app/run\" a", "exec \"/my app/run\" a"),
            ("sh -c 'a; b | c && d'", "exec sh -c 'a; b | c && d'"),
            ("java -jar \"a;b.jar\" > /tmp/log 2>&1", "exec java -jar \"a;b.jar\" > /tmp/log 2>&1"),
            ("A=1 B='x y' C=\"$A\" node x", "A=1 B='x y' C=\"$A\" exec node x"),
            ("cd app && node x.js", "cd app && exec node x.js"),
            ("migrate&&A=1 serve", "migrate&&A=1 exec serve"),
            ("echo é && serve", "echo é && exec serve"),
            ("serve \\\n  --port 80", "exec serve \\\n  --port 80"),
            ("serve -p ${PORT:-3000} \"${HOST}\"", "exec serve -p ${PORT:-3000} \"${HOST}\""),
            ("serve a\\;b", "exec serve a\\;b"),
        ] {
            assert_eq!(start_line(command), wanted);
        }
    }

    #[test]
    fn what_is_not_certain_stays_as_it_is() {
        for command in [
            "a; b",
            "a | b",
            "a || b",
            "a & b",
            "a &",
            "a\nb",
            "(a)",
            "{ a; }",
            "exec node x",
            "cd x && exec node x",
            "if a; then b; fi",
            "while true",
            ". ./env && serve",
            "trap 'bye' EXIT && serve",
            "cd app",
            "A=1",
            "A=1 && B=2",
            "$START",
            "\"$START\" x",
            "echo `a && b`",
            "echo \"$(a && b)\" && c",
            "serve ${A:-a && b}",
            "# a",
            "serve # it's here",
            "serve 'a",
            "serve \\",
            "> /tmp/log serve",
            "-a b",
            "a && ",
            "&& a",
            "! serve",
            "[ -e x ]",
            "",
        ] {
            assert_eq!(start_line(command), command);
        }
    }
}
