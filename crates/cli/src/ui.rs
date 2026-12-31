//! Talking to the person at the terminal.

use std::io::{self, BufRead, IsTerminal, Read, Write};

use anyhow::{Result, bail};

/// Prints a line. Ends quietly when nobody reads any more, as in `podnest list | head -1`.
pub fn say(text: impl AsRef<str>) {
    if writeln!(io::stdout().lock(), "{}", text.as_ref()).is_err() {
        std::process::exit(0);
    }
}

/// For what is not the result itself.
pub fn note(text: impl AsRef<str>) {
    let _ = writeln!(io::stderr().lock(), "{}", text.as_ref());
}

pub fn is_person() -> bool {
    io::stdin().is_terminal() && io::stderr().is_terminal()
}

/// Goes on only if `--yes` was given or the person says yes.
pub fn confirm(yes: bool, question: &str) -> Result<()> {
    if yes {
        return Ok(());
    }
    if !is_person() {
        bail!("{question}\nNothing was changed. Add --yes to go on.");
    }
    let _ = write!(io::stderr(), "{question} [y/N] ");
    let mut answer = String::new();
    io::stdin().lock().read_line(&mut answer)?;
    if !matches!(answer.trim().to_lowercase().as_str(), "y" | "yes") {
        bail!("Nothing was changed.");
    }
    Ok(())
}

/// Asks without showing what is typed. In a script, reads all of its input.
pub fn secret(question: &str) -> Result<String> {
    if is_person() {
        return Ok(rpassword::prompt_password(format!("{question}: "))?);
    }
    let mut text = String::new();
    io::stdin().read_to_string(&mut text)?;
    let text = text.strip_suffix('\n').unwrap_or(&text);
    Ok(text.strip_suffix('\r').unwrap_or(text).to_owned())
}

/// Rows with columns of equal width.
pub fn table(rows: &[Vec<String>]) {
    let columns = rows.iter().map(Vec::len).max().unwrap_or_default();
    let width = |column: usize| {
        rows.iter().filter_map(|row| row.get(column)).map(|text| text.chars().count()).max()
    };
    let widths: Vec<_> = (0..columns).map(|column| width(column).unwrap_or_default()).collect();
    for row in rows {
        let cells = row.iter().zip(&widths);
        let line: Vec<_> = cells.map(|(text, width)| format!("{text:<width$}")).collect();
        say(line.join("  ").trim_end());
    }
}
