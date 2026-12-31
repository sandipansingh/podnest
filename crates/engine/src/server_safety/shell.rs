//! Runs a script as the administrator of a server itself, not in a container.

use std::{sync::Arc, time::Duration};

use anyhow::anyhow;
use podnest_core::{Error, OrInternal, Result, new_id};
use tokio::{io::AsyncReadExt, time::timeout};

use crate::{
    host::{ExecOutput, Host, Task, kept_out},
    servers::{Login, SshHost},
};

/// More than any script here writes.
const MOST_OUTPUT: u64 = 16 * 1024 * 1024;
/// Runs the script `$1`. After its output come the mark `$2`, how it ended and what it complained
/// about, because a command on Podnest's own server returns only one text.
const TELL_THE_END: &str = r#"exec 3>&1
said=$(sh -c "$1" 2>&1 >&3 3>&-)
code=$?
printf '\n%s %s\n%s' "$2" "$code" "$said""#;

pub enum Shell {
    /// The server Podnest runs on. `engine` has no rights there, only Docker, so it takes the way
    /// through `Task`. Only the fixed scripts of this folder go there.
    Here(Arc<dyn Host>),
    /// Another one, over SSH.
    There(Arc<SshHost>),
}

fn command(script: &str, mark: &str) -> Vec<String> {
    ["sh", "-c", TELL_THE_END, "podnest", script, mark].map(str::to_owned).to_vec()
}

/// Nothing if the end is missing.
fn read(said: &[u8], mark: &str) -> Option<ExecOutput> {
    let mark = format!("\n{mark} ");
    let at = said.windows(mark.len()).position(|part| part == mark.as_bytes())?;
    let end = String::from_utf8_lossy(&said[at + mark.len()..]).into_owned();
    let (code, err) = end.split_once('\n')?;
    Some(ExecOutput { exit_code: code.parse().ok()?, out: said[..at].to_vec(), err: err.into() })
}

async fn run_here(host: &dyn Host, script: &str) -> Result<ExecOutput> {
    // A new one each time, so nothing in the output of a script looks like the end by chance.
    let mark = new_id("end");
    let output = host.run_on_server(Task::Safety, &command(script, &mark)).await?;
    let mut said = Vec::new();
    output.take(MOST_OUTPUT).read_to_end(&mut said).await.internal()?;
    read(&said, &mark).ok_or_else(|| {
        if let Some(why) = kept_out(&said) {
            return why;
        }
        let said = String::from_utf8_lossy(&said[..said.len().min(1000)]).into_owned();
        anyhow!("a script on Podnest's own server was cut off: {said}").into()
    })
}

impl Shell {
    /// What the script printed. It must end well.
    pub async fn run(&self, script: &str, limit: Duration) -> Result<String> {
        let output = match self {
            Self::Here(host) => timeout(limit, run_here(&**host, script))
                .await
                .map_err(|_| Error::from(anyhow!("no answer in {} seconds", limit.as_secs())))?,
            Self::There(host) => host.run_as_admin("exec sh -s", script.as_bytes(), limit).await,
        }?;
        if output.exit_code != 0 {
            let said = String::from_utf8_lossy(&output.err).trim().to_owned();
            return Err(anyhow!("a script ended with {}: {said}", output.exit_code).into());
        }
        Ok(String::from_utf8_lossy(&output.out).into_owned())
    }

    pub fn login(&self) -> Option<&Login> {
        match self {
            Self::Here(_) => None,
            Self::There(host) => Some(host.login()),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use super::*;

    fn run(script: &str) -> Vec<u8> {
        let command = command(script, "end_1");
        Command::new(&command[0]).args(&command[1..]).output().unwrap().stdout
    }

    #[test]
    fn output_complaints_and_the_end_are_told_apart() {
        let output = read(&run("echo one; echo bad >&2; printf two; exit 64"), "end_1").unwrap();
        assert_eq!((output.exit_code, &output.out[..]), (64, &b"one\ntwo"[..]));
        assert_eq!(output.err, b"bad");
        let quiet = read(&run("true"), "end_1").unwrap();
        assert_eq!((quiet.exit_code, quiet.out.len(), quiet.err.len()), (0, 0, 0));
    }

    #[test]
    fn a_script_that_was_cut_off_has_no_end() {
        assert!(read(b"0\n", "end_1").is_none());
        assert!(read(b"0\nend_2 0\n", "end_1").is_none());
    }
}
