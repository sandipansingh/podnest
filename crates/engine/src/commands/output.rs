//! Keeps the end of what a command writes, without the values of env vars.

use std::collections::VecDeque;

use crate::hide::Hidden;

/// How much is saved.
const SAVED: usize = 32 * 1024;
const LONGEST_LINE: usize = 8 * 1024;
const CUT: &str = "… (only the end is kept)\n";

pub struct Output {
    hidden: Hidden,
    lines: VecDeque<String>,
    /// Of all lines, with their line breaks.
    bytes: usize,
    cut: bool,
    changed: bool,
}

impl Output {
    pub fn new(hidden: Hidden) -> Self {
        Self { hidden, lines: VecDeque::new(), bytes: 0, cut: false, changed: false }
    }

    pub fn push(&mut self, line: &str) {
        // Hidden before it is cut, or a part of a secret could be left. PostgreSQL refuses a zero.
        let mut line = self.hidden.hide(line).replace('\0', "");
        // A progress bar writes over its own line many times.
        if let Some((_, last)) = line.trim_end_matches('\r').rsplit_once('\r') {
            line = last.to_owned();
        }
        line.truncate(line.trim_end_matches('\r').len());
        if line.len() > LONGEST_LINE {
            line.truncate(line.floor_char_boundary(LONGEST_LINE));
            line.push('…');
        }
        self.bytes += line.len() + 1;
        self.lines.push_back(line);
        while self.bytes > SAVED {
            let Some(first) = self.lines.pop_front() else { break };
            self.bytes -= first.len() + 1;
            self.cut = true;
        }
        self.changed = true;
    }

    /// Everything, if there is something new since the last time.
    pub fn changed(&mut self) -> Option<String> {
        if !std::mem::take(&mut self.changed) {
            return None;
        }
        let mut text = String::with_capacity(self.bytes + CUT.len());
        if self.cut {
            text.push_str(CUT);
        }
        for (number, line) in self.lines.iter().enumerate() {
            if number > 0 {
                text.push('\n');
            }
            text.push_str(line);
        }
        Some(text)
    }
}

#[cfg(test)]
mod tests {
    use podnest_core::Secret;

    use super::*;

    fn output() -> Output {
        Output::new(Hidden::new([Secret::from("hunter2-hunter2")]))
    }

    #[test]
    fn it_says_only_what_is_new_and_no_secret() {
        let mut output = output();
        assert_eq!(output.changed(), None);
        output.push("key=hunter2-hunter2");
        output.push("10%\r50%\r100%");
        assert_eq!(output.changed().as_deref(), Some("key=***\n100%"));
        assert_eq!(output.changed(), None);
    }

    #[test]
    fn a_long_output_keeps_its_end() {
        let mut output = output();
        for number in 0..100_000 {
            output.push(&format!("line {number}"));
            assert!(output.bytes <= SAVED);
        }
        // A secret at the place of the cut is hidden first.
        output.push(&format!("{}hunter2-hunter2", "é".repeat(LONGEST_LINE / 2 - 4)));
        let text = output.changed().unwrap();
        assert!(text.len() <= SAVED + CUT.len(), "{}", text.len());
        assert!(text.starts_with(CUT) && !text.contains("hunter"));
        assert!(text.contains("line 99999\n") && !text.contains("line 0\n"));
    }
}
