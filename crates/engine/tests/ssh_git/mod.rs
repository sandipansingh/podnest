//! A stand-in for a Git server that is reached with SSH. It gives out every repository in one folder
//! to the keys that it was told about.

use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};

use podnest_integrations::network::allow_this_machine;
use russh::{
    Channel, ChannelId,
    keys::{PrivateKey, PublicKey, ssh_key::private::Ed25519Keypair},
    server::{self, Auth, ChannelOpenHandle, Msg, Session, VerifiedPublicKey},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    process::Command,
};

/// The name of a repository that the server never sends.
pub const SILENT: &str = "silent";

#[derive(Default)]
pub struct Seen {
    pub connections: usize,
    /// The keys that somebody wanted to sign in with.
    pub keys: BTreeSet<String>,
    /// What was asked for, such as `git-upload-pack '/shop'`.
    pub commands: Vec<String>,
}

struct State {
    root: PathBuf,
    host_key: Mutex<PrivateKey>,
    allowed: Mutex<BTreeSet<String>>,
    seen: Mutex<Seen>,
}

#[derive(Clone)]
pub struct SshGit {
    pub port: u16,
    state: Arc<State>,
}

/// Always the same key for the same number.
fn key(number: u8) -> PrivateKey {
    PrivateKey::new(Ed25519Keypair::from_seed(&[number; 32]).into(), "").unwrap()
}

/// The key itself, without a comment.
fn essence(line: &str) -> String {
    line.split_whitespace().take(2).collect::<Vec<_>>().join(" ")
}

impl SshGit {
    pub async fn start(root: &Path) -> Self {
        allow_this_machine();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let state = Arc::new(State {
            root: root.to_owned(),
            host_key: Mutex::new(key(1)),
            allowed: Mutex::default(),
            seen: Mutex::default(),
        });
        let all = state.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                all.seen.lock().unwrap().connections += 1;
                let mut config = server::Config::default();
                config.keys = vec![all.host_key.lock().unwrap().clone()];
                config.auth_rejection_time = Duration::ZERO;
                let person = Person { state: all.clone(), channel: None, protocol: None };
                tokio::spawn(async move {
                    if let Ok(session) = server::run_stream(Arc::new(config), stream, person).await
                    {
                        let _ = session.await;
                    }
                });
            }
        });
        Self { port, state }
    }

    /// As people write it.
    pub fn url(&self, name: &str) -> String {
        format!("ssh://git@127.0.0.1:{}/{name}", self.port)
    }

    /// What a person does with a deploy key.
    pub fn allow(&self, public_key: &str) {
        self.state.allowed.lock().unwrap().insert(essence(public_key));
    }

    /// As if the server was set up again, or another one answers in its place.
    pub fn change_host_key(&self, number: u8) {
        *self.state.host_key.lock().unwrap() = key(number);
    }

    pub fn host_key(&self) -> String {
        essence(&self.state.host_key.lock().unwrap().public_key().to_openssh().unwrap())
    }

    /// What happened since the last call.
    pub fn seen(&self) -> Seen {
        std::mem::take(&mut *self.state.seen.lock().unwrap())
    }
}

struct Person {
    state: Arc<State>,
    channel: Option<Channel<Msg>>,
    protocol: Option<String>,
}

impl Person {
    fn allows(&self, key: &PublicKey) -> Auth {
        let key = essence(&key.to_openssh().unwrap());
        self.state.seen.lock().unwrap().keys.insert(key.clone());
        let allowed = self.state.allowed.lock().unwrap().contains(&key);
        if allowed { Auth::Accept } else { Auth::reject() }
    }
}

impl server::Handler for Person {
    type Error = russh::Error;

    async fn auth_publickey_offered(
        &mut self,
        _: &str,
        offer: server::PublicKeyOffer<'_>,
    ) -> Result<Auth, russh::Error> {
        Ok(self.allows(offer.public_key))
    }

    async fn auth_publickey(
        &mut self,
        _: &str,
        key: VerifiedPublicKey<'_>,
    ) -> Result<Auth, russh::Error> {
        Ok(self.allows(key.public_key))
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        reply: ChannelOpenHandle,
        _: &mut Session,
    ) -> Result<(), russh::Error> {
        self.channel = Some(channel);
        reply.accept().await;
        Ok(())
    }

    async fn env_request(
        &mut self,
        _: ChannelId,
        name: &str,
        value: &str,
        _: &mut Session,
    ) -> Result<(), russh::Error> {
        if name == "GIT_PROTOCOL" {
            self.protocol = Some(value.to_owned());
        }
        Ok(())
    }

    async fn exec_request(
        &mut self,
        id: ChannelId,
        command: &[u8],
        session: &mut Session,
    ) -> Result<(), russh::Error> {
        let command = String::from_utf8_lossy(command).into_owned();
        self.state.seen.lock().unwrap().commands.push(command.clone());
        session.channel_success(id)?;
        // The connection stays open, and nothing ever comes.
        if command.contains(SILENT) {
            return Ok(());
        }
        let path = command.strip_prefix("git-upload-pack '").and_then(|all| all.strip_suffix('\''));
        let (Some(path), Some(channel)) = (path, self.channel.take()) else { return Ok(()) };
        let folder = self.state.root.join(path.trim_start_matches('/'));
        let (handle, protocol) = (session.handle(), self.protocol.take().unwrap_or_default());
        tokio::spawn(async move {
            let (mut from, mut to) = tokio::io::split(channel.into_stream());
            let mut git = Command::new("git")
                .arg("upload-pack")
                .arg(folder)
                .env("GIT_PROTOCOL", protocol)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            let (mut stdin, mut stdout) = (git.stdin.take().unwrap(), git.stdout.take().unwrap());
            let asked = tokio::spawn(async move {
                let _ = tokio::io::copy(&mut from, &mut stdin).await;
            });
            let _ = tokio::io::copy(&mut stdout, &mut to).await;
            let _ = to.flush().await;
            let mut said = Vec::new();
            let _ = git.stderr.take().unwrap().read_to_end(&mut said).await;
            let _ = handle.extended_data(id, 1, said).await;
            let code = git.wait().await.unwrap().code().unwrap_or(1);
            let _ = handle.exit_status_request(id, code as u32).await;
            let _ = handle.eof(id).await;
            let _ = handle.close(id).await;
            asked.abort();
        });
        Ok(())
    }
}
