//! Keeps the end of what a command writes, and takes secrets out of it.

use std::collections::BTreeMap;

use podnest_core::Secret;
use tokio::sync::mpsc;

use crate::build::output::BuildLog;

/// A command that writes without end must not fill the memory.
const MOST_HELD: usize = 1024 * 1024;
/// How much is saved.
const SAVED: usize = 32 * 1024;
const CUT: &str = "… (only the end is kept)\n";

pub struct Output {
    held: Vec<u8>,
    cut: bool,
    /// The start of this line is gone, so the rest of it goes too.
    skip_line: bool,
    /// Whether something came since it was shown.
    changed: bool,
    /// Written after the command has ended, followed by its exit code.
    end: String,
}

impl Output {
    pub fn new(run_id: &str) -> Self {
        let end = format!("\n{run_id} ");
        Self { held: Vec::new(), cut: false, skip_line: false, changed: false, end }
    }

    /// Returns the exit code once the command has ended.
    pub fn push(&mut self, bytes: &[u8]) -> Option<i64> {
        let mut bytes = bytes;
        if self.skip_line {
            let line = bytes.iter().position(|byte| *byte == b'\n')?;
            bytes = &bytes[line..];
            self.skip_line = false;
        }
        self.held.extend_from_slice(bytes);
        self.changed = true;
        if let Some(code) = self.take_end() {
            return Some(code);
        }
        if self.held.len() > MOST_HELD {
            // Only between two lines, because half a secret would not be found.
            let half = self.held.len() - MOST_HELD / 2;
            // The line break stays, because the end mark starts with one and arrives in pieces.
            match self.held[half..].iter().position(|byte| *byte == b'\n') {
                Some(line) => drop(self.held.drain(..half + line)),
                None => {
                    self.held.clear();
                    self.skip_line = true;
                }
            }
            self.cut = true;
        }
        None
    }

    fn take_end(&mut self) -> Option<i64> {
        // It is the last line, so it does not matter how much was written before.
        let from = self.held.len().saturating_sub(self.end.len() + 8);
        let last = String::from_utf8_lossy(&self.held[from..]).into_owned();
        let (_, code) = last.rsplit_once(&self.end)?;
        let code = code.strip_suffix('\n')?.parse().ok()?;
        let end = self.end.as_bytes();
        let at = self.held.windows(end.len()).rposition(|part| part == end)?;
        self.held.truncate(at);
        Some(code)
    }

    /// What to show while the command goes on, if there is something new. The last line waits until
    /// it is whole, because half a secret or half an end mark would not be found.
    pub fn so_far(&mut self, hidden: &BTreeMap<String, Secret>) -> Option<String> {
        if !std::mem::take(&mut self.changed) {
            return None;
        }
        let whole = self.held.iter().rposition(|byte| *byte == b'\n')?;
        Some(self.show(&self.held[..whole], hidden))
    }

    /// For people, without the values of `hidden`.
    pub fn finish(self, hidden: &BTreeMap<String, Secret>) -> String {
        self.show(&self.held, hidden)
    }

    fn show(&self, held: &[u8], hidden: &BTreeMap<String, Secret>) -> String {
        // PostgreSQL refuses this character.
        let text = String::from_utf8_lossy(held).replace('\0', "");
        let text = BuildLog::new(mpsc::channel(1).0, hidden).hide(&text);
        let mut text = text.trim_matches('\n');
        let mut cut = self.cut;
        if text.len() > SAVED {
            text = &text[text.ceil_char_boundary(text.len() - SAVED)..];
            text = text.split_once('\n').map_or(text, |(_, rest)| rest);
            cut = true;
        }
        if cut { format!("{CUT}{text}") } else { text.to_owned() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secret() -> BTreeMap<String, Secret> {
        BTreeMap::from([("KEY".to_owned(), Secret::from("hunter2-hunter2"))])
    }

    #[test]
    fn the_exit_code_is_found_and_not_shown() {
        let mut output = Output::new("run_1");
        assert_eq!(output.push(b"one\ntwo\n"), None);
        assert_eq!(output.push(b"\nrun_"), None);
        assert_eq!(output.push(b"1 12"), None);
        assert_eq!(output.push(b"7\n"), Some(127));
        assert_eq!(output.finish(&secret()), "one\ntwo");
    }

    #[test]
    fn a_secret_is_hidden_also_when_it_arrives_in_pieces() {
        let mut output = Output::new("run_1");
        output.push(b"key=hunter2-");
        output.push(b"hunter2 caf\xc3");
        output.push(b"\xa9\0");
        assert_eq!(output.finish(&secret()), "key=*** café");
    }

    #[test]
    fn what_it_wrote_so_far_has_only_whole_lines_and_no_secret() {
        let mut output = Output::new("run_1");
        assert_eq!(output.so_far(&secret()), None);
        output.push(b"one\nkey=hunter2-");
        assert_eq!(output.so_far(&secret()).as_deref(), Some("one"));
        assert_eq!(output.so_far(&secret()), None);
        output.push(b"hunter2\n");
        assert_eq!(output.so_far(&secret()).as_deref(), Some("one\nkey=***"));
        assert_eq!(output.push(b"\nrun_"), None);
        assert_eq!(output.so_far(&secret()).as_deref(), Some("one\nkey=***"));
        assert_eq!(output.push(b"1 0\n"), Some(0));
        assert_eq!(output.finish(&secret()), "one\nkey=***");
    }

    #[test]
    fn a_long_output_keeps_its_end_and_no_part_of_a_secret() {
        let mut output = Output::new("run_1");
        for _ in 0..200_000 {
            output.push(b"hunter2-hunter2 hunter2-hunter2\n");
            assert!(output.held.len() <= MOST_HELD + 32);
        }
        assert_eq!(output.push(b"last\n\nrun_1 0\n"), Some(0));
        let text = output.finish(&secret());
        assert!(text.len() <= SAVED + CUT.len() && text.starts_with(CUT), "{}", text.len());
        assert!(text.ends_with("*** ***\nlast") && !text.contains("hunter"));

        // One line without an end is not worth showing half a secret for.
        let mut output = Output::new("run_1");
        while !output.cut {
            output.push(b"hunter2-hunter2 hunt");
            output.push(b"er2-hunter2 ");
        }
        output.push(b"er2-hunter2 rest\nnext");
        assert_eq!(output.push(b"\nrun_1 0\n"), Some(0));
        assert_eq!(output.finish(&secret()), format!("{CUT}next"));
    }
}
