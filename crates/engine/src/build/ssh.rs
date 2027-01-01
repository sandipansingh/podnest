//! What Git needs to read a repository over SSH: the deploy key of the app, and the key of the
//! server, which was remembered when Podnest first met it.

use std::{
    io::Write,
    net::IpAddr,
    path::Path,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use podnest_core::{Error, OrInternal, Result, Secret};
use podnest_integrations::network::Reach;
use russh::{
    client,
    keys::{PublicKey, PublicKeyOrCertificate},
};
use tempfile::NamedTempFile;

use super::{
    gate,
    source::{Remote, unreachable},
};

const LONGEST_GREETING: Duration = Duration::from_secs(30);

/// The name of the server in the file of known servers. There is only one in it.
const ALIAS: &str = "podnest-git";

/// What signs in at one Git server.
#[derive(Clone, Debug)]
pub struct SshKey {
    /// In OpenSSH's format.
    pub private: Secret,
    /// The only key that the server may show, such as `ssh-ed25519 AAAA…`.
    pub host_key: String,
}

/// The key that the Git server of an SSH address shows. It does not sign in there.
pub async fn host_key(url: &Secret, reach: Reach) -> Result<String> {
    host_key_within(url, reach, LONGEST_GREETING).await
}

async fn host_key_within(url: &Secret, reach: Reach, longest: Duration) -> Result<String> {
    let no_ssh = || Error::invalid("source", "This is not an SSH address.");
    let (host, port) = Remote::parse(url)?.ssh.ok_or_else(no_ssh)?;
    let mut stream = gate::connect(reach, &host, port).await.map_err(unreachable)?;
    let seen = Arc::new(Mutex::new(None));
    // `russh` goes on in a task of its own when nobody waits for it any more, for as long as the
    // server wants. So it gets only a pipe, and the connection itself closes here.
    let (pipe, mut other_end) = tokio::io::duplex(64 << 10);
    let carry = async move {
        let _ = tokio::io::copy_bidirectional(&mut stream, &mut other_end).await;
    };
    let greeting = async {
        let greeting = client::connect_stream(Arc::default(), pipe, Meet(seen.clone()));
        tokio::pin!(greeting);
        tokio::select! {
            _ = &mut greeting => {}
            // The server hung up, but what it said before still counts.
            () = carry => drop(greeting.await),
        }
    };
    // It always ends with an error, because `Meet` accepts no key.
    let _ = tokio::time::timeout(longest, greeting).await;
    let seen = seen.lock().unwrap_or_else(PoisonError::into_inner).take();
    let mut key = seen.ok_or_else(|| {
        Error::invalid("source", "The Git server does not speak SSH there. Check the address.")
    })?;
    key.set_comment("");
    Ok(key.to_openssh().internal()?.trim().to_owned())
}

/// Remembers the key and ends the connection.
struct Meet(Arc<Mutex<Option<PublicKey>>>);

impl client::Handler for Meet {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        shown: &PublicKeyOrCertificate,
    ) -> Result<bool, russh::Error> {
        if let PublicKeyOrCertificate::PublicKey { key, .. } = shown {
            *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(key.clone());
        }
        Ok(false)
    }
}

/// The command that Git runs for SSH, and the files that it reads. They go with it.
pub(super) struct Ssh {
    pub command: String,
    _files: [NamedTempFile; 2],
}

impl Ssh {
    /// `ip` is the one address that was checked. Every connection goes there, whatever host is asked
    /// for.
    pub fn new(key: &SshKey, port: u16, ip: IpAddr) -> Result<Self> {
        // Only Podnest's own user can read such a file, which SSH wants to see too.
        let (mut private, mut known) = (NamedTempFile::new()?, NamedTempFile::new()?);
        writeln!(private, "{}", key.private.expose().trim_end())?;
        writeln!(known, "{ALIAS} {}", key.host_key)?;
        let command = command(private.path(), known.path(), port, ip);
        Ok(Self { command, _files: [private, known] })
    }
}

/// Nothing of the user that Podnest runs as is used: no settings, keys or known servers.
fn command(private: &Path, known: &Path, port: u16, ip: IpAddr) -> String {
    let (private, known) = (private.display(), known.display());
    format!(
        "ssh -F none -a -x -o BatchMode=yes -o HostName={ip} -o Port={port} \
         -o HostKeyAlias={ALIAS} -o StrictHostKeyChecking=yes -o UpdateHostKeys=no \
         -o GlobalKnownHostsFile=/dev/null -o 'UserKnownHostsFile=\"{known}\"' \
         -o IdentitiesOnly=yes -o IdentityAgent=none -o 'IdentityFile=\"{private}\"' \
         -o PreferredAuthentications=publickey -o ConnectTimeout=30 \
         -o ServerAliveInterval=30 -o ServerAliveCountMax=4"
    )
}

/// Why Git could not read over SSH, if SSH itself said it.
pub(super) fn explain(text: &str) -> Option<Error> {
    let text = text.to_lowercase();
    let any = |parts: &[&str]| parts.iter().any(|part| text.contains(part));
    // It never got as far as the key.
    let away = ["connect to host", "timed out", "connection closed", "connection reset"];
    let message = if any(&["host key verification failed"]) {
        "The Git server shows another key than before, so Podnest did not connect. Either the \
         server was set up again, or somebody is between it and Podnest. Ask whoever runs it. If \
         the new key is right, choose \"Accept a new server key\" under Deploy key in the settings."
    } else if any(&["permission denied", "not found", "does not exist", "access denied"])
        || (any(&["could not read from remote repository"]) && !any(&away))
    {
        "The Git server does not give out the repository for the deploy key. Add the public key \
         there, as the settings show it under Deploy key, and check the address."
    } else {
        return None;
    };
    Some(Error::invalid("source", message))
}

#[cfg(test)]
mod tests {
    use podnest_integrations::network::allow_this_machine;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    use super::*;

    #[tokio::test]
    async fn a_server_that_falls_silent_is_left_at_the_time_limit() {
        allow_this_machine();
        let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ssh://git@{}/a.git", server.local_addr().unwrap()).into();
        let serve = async {
            let (mut stream, _) = server.accept().await.unwrap();
            stream.write_all(b"SSH-2.0-silent\r\n").await.unwrap();
            // Until Podnest hangs up.
            stream.read_to_end(&mut Vec::new()).await.ok();
        };
        let limit = Duration::from_millis(300);
        let all = async { tokio::join!(serve, host_key_within(&url, Reach::new(true), limit)).1 };
        let result = tokio::time::timeout(Duration::from_secs(5), all).await;
        result.expect("the connection stays open").unwrap_err();
    }

    #[test]
    fn ssh_goes_only_to_the_address_that_was_checked() {
        let ip = "1.2.3.4".parse().unwrap();
        let command = command(Path::new("/tmp/a b"), Path::new("/tmp/c"), 2222, ip);
        for part in [
            "ssh -F none ",
            "HostName=1.2.3.4 ",
            "Port=2222 ",
            "StrictHostKeyChecking=yes ",
            "IdentitiesOnly=yes ",
            "'IdentityFile=\"/tmp/a b\"'",
            "'UserKnownHostsFile=\"/tmp/c\"'",
        ] {
            assert!(command.contains(part), "{part}: {command}");
        }
    }
}
