//! The SSH connection to one server.

use std::{
    borrow::Cow,
    collections::HashMap,
    future::Future,
    net::{Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket},
    ops::{Deref, DerefMut},
    pin::Pin,
    sync::{
        Arc, LazyLock, Mutex as SyncMutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::{Context, anyhow, bail};
use podnest_core::{Error, OrInternal, Result, Secret};
use russh::{
    Channel, ChannelMsg, ChannelOpenFailure, Disconnect, Preferred,
    client::{self, ChannelOpenHandle, Handle, Msg, Session},
    keys::{
        Algorithm, HashAlg, PrivateKey, PrivateKeyWithHashAlg, PublicKey, PublicKeyOrCertificate,
    },
};
use tokio::{
    io::AsyncWriteExt,
    net::{UnixStream, lookup_host},
    sync::{Mutex, Semaphore, mpsc},
    time::timeout,
};

use crate::host::ExecOutput;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// For anything that a healthy server answers at once.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(10);
/// A connection that was used this recently is not tested again.
const FRESH: Duration = Duration::from_secs(5);
/// SSH servers drop new connections at random when about 10 sign in at the same time.
const SIGN_INS_AT_ONCE: usize = 4;
/// Who connected to a socket there and was not looked at yet.
const VISITORS_WAITING: usize = 64;
/// Of a command that `Link::run` waits for.
const MOST_OUTPUT: usize = 32 * 1024 * 1024;
const KEEPALIVE: Duration = Duration::from_secs(15);

/// How to sign in on a server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Login {
    pub host: String,
    pub port: u16,
    /// `root`, or a user who may use `sudo` without a password.
    pub user: String,
    /// In OpenSSH's format, without a password.
    pub private_key: Secret,
    /// The key the server must have, from `first_contact`. This is what notices another machine
    /// that pretends to be this one.
    pub host_key: String,
    /// Another server, from which this one is reached. Empty means directly.
    pub via: Option<Box<Login>>,
}

/// Asks a server for its own key, such as `ssh-ed25519 AAAA…`, without signing in. Save the answer
/// the first time a server is added, and never replace it unless a person says so.
pub async fn first_contact(host: &str, port: u16) -> Result<String> {
    first_contact_via(None, host, port).await
}

/// The same from another server.
pub(super) async fn first_contact_via(via: Option<Login>, host: &str, port: u16) -> Result<String> {
    let via = via.map(Link::new).transpose()?;
    let via = via.as_ref();
    let seen = Arc::new(SyncMutex::new(None));
    let check = CheckKey { expected: None, seen: seen.clone(), visitors: None };
    let result = dial(via, host, port, check, Preferred::default()).await;
    let key = seen.lock().map_err(|_| anyhow!("a lock is broken"))?.take();
    match (key, result) {
        (Some(key), _) => {
            let mut key: PublicKey = key;
            key.set_comment("");
            Ok(key.to_openssh().internal()?.trim().to_owned())
        }
        (None, Err(error)) => Err(lost(via, host, port, error).await),
        (None, Ok(_)) => Err(anyhow!("the server showed no key").into()),
    }
}

/// One for each machine, because every server behind it has its own link to the one in between.
fn sign_ins(login: &Login) -> Result<Arc<Semaphore>> {
    type Machine = (Option<(String, u16)>, String, u16);
    static ALL: LazyLock<SyncMutex<HashMap<Machine, Weak<Semaphore>>>> =
        LazyLock::new(SyncMutex::default);
    let via = login.via.as_ref().map(|via| (via.host.clone(), via.port));
    let mut all = ALL.lock().map_err(|_| anyhow!("a lock is broken"))?;
    all.retain(|_, one| one.strong_count() > 0);
    let one = all.entry((via, login.host.clone(), login.port)).or_default();
    Ok(one.upgrade().unwrap_or_else(|| {
        let new = Arc::new(Semaphore::new(SIGN_INS_AT_ONCE));
        *one = Arc::downgrade(&new);
        new
    }))
}

struct Connection {
    handle: Handle<CheckKey>,
    /// To the server in between. The way through it is gone without this.
    _via: Option<Box<Connection>>,
}

impl Deref for Connection {
    type Target = Handle<CheckKey>;

    fn deref(&self) -> &Self::Target {
        &self.handle
    }
}

impl DerefMut for Connection {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.handle
    }
}

struct CheckKey {
    /// Empty refuses every key, and only remembers it.
    expected: Option<PublicKey>,
    seen: Arc<SyncMutex<Option<PublicKey>>>,
    /// Who connects to a socket that `Link::listen` opened there. Without it, the server may open
    /// nothing.
    visitors: Option<mpsc::Sender<Channel<Msg>>>,
}

impl client::Handler for CheckKey {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        shown: &PublicKeyOrCertificate,
    ) -> Result<bool, russh::Error> {
        let PublicKeyOrCertificate::PublicKey { key, .. } = shown else { return Ok(false) };
        if let Ok(mut seen) = self.seen.lock() {
            *seen = Some(key.clone());
        }
        Ok(self.expected.as_ref().is_some_and(|expected| expected.key_data() == key.key_data()))
    }

    async fn server_channel_open_forwarded_streamlocal(
        &mut self,
        channel: Channel<Msg>,
        _socket: &str,
        reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), russh::Error> {
        // Too many at once are refused, by dropping `reply`.
        if let Some(visitors) = &self.visitors
            && let Ok(place) = visitors.try_reserve()
        {
            reply.accept().await;
            place.send(channel);
        }
        Ok(())
    }
}

async fn dial(
    via: Option<&Link>,
    host: &str,
    port: u16,
    check: CheckKey,
    preferred: Preferred,
) -> anyhow::Result<Connection> {
    let mut config = client::Config::default();
    config.preferred = preferred;
    // Without it, a server that lost power would look connected for hours.
    config.keepalive_interval = Some(KEEPALIVE);
    config.nodelay = true;
    let config = Arc::new(config);
    let Some(via) = via else {
        let connect = client::connect(config, (host, port), check);
        let handle = timeout(CONNECT_TIMEOUT, connect).await.context("no answer in time")??;
        return Ok(Connection { handle, _via: None });
    };
    // Each way gets a connection of its own. On a shared one, somebody who stops reading would hold
    // up every other server behind it.
    let between = via.connect_between().await?;
    let connect = async {
        let way = between.channel_open_direct_tcpip(host, port.into(), "127.0.0.1", 0).await?;
        client::connect_stream(config, way.into_stream(), check).await
    };
    let handle = timeout(CONNECT_TIMEOUT, connect).await.context("no answer in time")??;
    Ok(Connection { handle, _via: Some(Box::new(between)) })
}

/// Why there is no connection, also when the server in between is the reason.
async fn lost(via: Option<&Link>, host: &str, port: u16, error: anyhow::Error) -> Error {
    let Some(via) = via else { return unreached(host, port, &error).await };
    let between = &via.login.host;
    let error = match error.downcast::<Error>() {
        Ok(error) => {
            return Error::conflict(format!(
                "Podnest reaches {host} through the server {between}. {}",
                error.public_message()
            ));
        }
        Err(error) => error,
    };
    tracing::debug!("SSH to {host}:{port} through {between}: {error:#}");
    let forbidden = ChannelOpenFailure::AdministrativelyProhibited;
    if matches!(error.downcast_ref(), Some(russh::Error::ChannelOpenFailure(why)) if *why == forbidden)
    {
        return Error::conflict(format!(
            "The SSH server on {between} does not let Podnest through to {host}. Set \
             AllowTcpForwarding to yes in its sshd_config."
        ));
    }
    Error::conflict(format!(
        "The server {host} does not answer {between} on port {port}. Is it running, and does its \
         firewall let {between} in?"
    ))
}

fn silent(host: &str, port: u16, error: &anyhow::Error) -> Error {
    tracing::debug!("SSH to {host}:{port}: {error:#}");
    Error::conflict(format!(
        "The server {host} does not answer on port {port}. Is it running, and does its firewall \
         let Podnest in?"
    ))
}

/// Why no connection came about. Without a way out over IPv6, the server itself may be fine.
async fn unreached(host: &str, port: u16, error: &anyhow::Error) -> Error {
    let found = timeout(ANSWER_TIMEOUT, lookup_host((host, port))).await;
    let addresses: Vec<_> = found.ok().and_then(Result::ok).into_iter().flatten().collect();
    if !needs_ipv6(&addresses, has_way) {
        return silent(host, port, error);
    }
    tracing::debug!("SSH to {host}:{port}, without a way over IPv6: {error:#}");
    Error::conflict(format!(
        "The server {host} has only an IPv6 address, and Podnest cannot reach IPv6 addresses from \
         here. Enter the server's IPv4 address instead, or run this on Podnest's own server: \
         podnest-admin ipv6 on"
    ))
}

/// Whether IPv6 is the only way to these addresses, and this machine or container has none.
fn needs_ipv6(addresses: &[SocketAddr], has_way: impl Fn(SocketAddr) -> bool) -> bool {
    !addresses.is_empty() && addresses.iter().all(|to| to.is_ipv6() && !has_way(*to))
}

/// Whether the system knows a way there. This sends nothing.
fn has_way(to: SocketAddr) -> bool {
    let from: SocketAddr = match to {
        SocketAddr::V4(_) => (Ipv4Addr::UNSPECIFIED, 0).into(),
        SocketAddr::V6(_) => (Ipv6Addr::UNSPECIFIED, 0).into(),
    };
    UdpSocket::bind(from).is_ok_and(|socket| socket.connect(to).is_ok())
}

/// One server. It connects when it is needed, and again after the connection was lost.
pub struct Link {
    login: Login,
    key: Arc<PrivateKey>,
    host_key: PublicKey,
    /// The server in between.
    via: Option<Box<Link>>,
    shared: Mutex<Option<Shared>>,
    /// How often the shared connection could not be made, and why it was the last time.
    failed: SyncMutex<(u64, String)>,
    sign_ins: Arc<Semaphore>,
}

struct Shared {
    connection: Arc<Connection>,
    used: Instant,
}

/// A socket on the server that leads here.
pub struct Visitors {
    from: mpsc::Receiver<Channel<Msg>>,
    /// The socket is gone without it.
    _connection: Connection,
}

impl Visitors {
    /// `None` when the connection was lost.
    pub async fn next(&mut self) -> Option<Channel<Msg>> {
        self.from.recv().await
    }
}

/// An open way to a program or socket on the server.
pub struct Way {
    channel: Channel<Msg>,
    connection: Arc<Connection>,
    own: bool,
}

/// An open shell on the server.
pub struct Shell {
    pub channel: Channel<Msg>,
    connection: Connection,
}

impl Shell {
    pub async fn end(self) {
        let goodbye = self.connection.disconnect(Disconnect::ByApplication, "", "");
        timeout(ANSWER_TIMEOUT, goodbye).await.ok();
    }
}

impl Link {
    /// Does not connect yet.
    pub fn new(login: Login) -> Result<Self> {
        let key = PrivateKey::from_openssh(login.private_key.expose()).map_err(|_| {
            Error::invalid("private_key", "This is not a private SSH key in OpenSSH's format.")
        })?;
        if key.is_encrypted() {
            return Err(Error::invalid(
                "private_key",
                "This key has a password. Podnest needs one without, because nobody can type it.",
            ));
        }
        let host_key = PublicKey::from_openssh(&login.host_key)
            .with_context(|| format!("the saved key of {}", login.host))?;
        let via = login.via.as_deref().cloned().map(Self::new).transpose()?.map(Box::new);
        let sign_ins = sign_ins(&login)?;
        Ok(Self {
            login,
            key: Arc::new(key),
            host_key,
            via,
            shared: Mutex::new(None),
            failed: SyncMutex::default(),
            sign_ins,
        })
    }

    pub fn login(&self) -> &Login {
        &self.login
    }

    /// Makes sure that the server answers. The error says what is wrong in plain words.
    pub async fn reach(&self) -> Result<()> {
        self.shared().await.map(drop)
    }

    async fn shared(&self) -> Result<Arc<Connection>> {
        let failed = || self.failed.lock().map_err(|_| anyhow!("a lock is broken"));
        let before = failed()?.0;
        let mut shared = self.shared.lock().await;
        if let Some(now) = &mut *shared
            && !now.connection.is_closed()
        {
            let alive = now.used.elapsed() < FRESH
                || (matches!(timeout(ANSWER_TIMEOUT, now.connection.send_ping()).await, Ok(Ok(())))
                    // A ping also ends when the connection does.
                    && !now.connection.is_closed());
            if alive {
                now.used = Instant::now();
                return Ok(now.connection.clone());
            }
        }
        *shared = None;
        // A try failed while this one waited for its turn. Another would take as long again, and with
        // many in line nobody would hear in time that the server is lost.
        {
            let failed = failed()?;
            if failed.0 > before {
                return Err(Error::conflict(failed.1.clone()));
            }
        }
        let connection = self.connect(None).await.inspect_err(|error| {
            if let (Error::Conflict { message }, Ok(mut failed)) = (error, failed()) {
                *failed = (failed.0 + 1, message.clone());
            }
        })?;
        let connection = Arc::new(connection);
        *shared = Some(Shared { connection: connection.clone(), used: Instant::now() });
        Ok(connection)
    }

    /// `visitors` is explained at `CheckKey`.
    async fn connect(&self, visitors: Option<mpsc::Sender<Channel<Msg>>>) -> Result<Connection> {
        let Login { host, user, .. } = &self.login;
        self.try_connect(visitors).await?.ok_or_else(|| {
            Error::conflict(format!(
                "The server {host} does not let {user} sign in with Podnest's key. Add the key to \
                 the file .ssh/authorized_keys of {user}, and check that SSH allows this user."
            ))
        })
    }

    /// For `dial`, which `connect` calls itself. The type ends that circle.
    fn connect_between(&self) -> Pin<Box<dyn Future<Output = Result<Connection>> + Send + '_>> {
        Box::pin(self.connect(None))
    }

    /// Whether the server takes this key. An error says that it could not be found out.
    pub async fn signs_in(&self) -> Result<bool> {
        let Some(connection) = self.try_connect(None).await? else { return Ok(false) };
        let goodbye = connection.disconnect(Disconnect::ByApplication, "", "");
        timeout(ANSWER_TIMEOUT, goodbye).await.ok();
        Ok(true)
    }

    /// Whether the key may also run commands as the administrator. A line in `authorized_keys` can
    /// let a key in and then do something else.
    pub async fn works(&self) -> Result<bool> {
        if !self.signs_in().await? {
            return Ok(false);
        }
        // The answer is not in the command, so nobody gives it who only repeats that.
        match self.run("echo podnest-$((6 * 7))", &[], ANSWER_TIMEOUT).await {
            Ok(said) => Ok(said.exit_code == 0 && said.out == b"podnest-42\n"),
            // Such as no right to use sudo.
            Err(Error::Conflict { .. }) => Ok(false),
            // A command that never ends, and not a broken connection.
            Err(error) => {
                if self.signs_in().await? {
                    Ok(false)
                } else {
                    Err(error)
                }
            }
        }
    }

    /// `None` if the server does not take the key.
    async fn try_connect(
        &self,
        visitors: Option<mpsc::Sender<Channel<Msg>>>,
    ) -> Result<Option<Connection>> {
        let _turn = self.sign_ins.acquire().await.internal()?;
        let Login { host, port, user, .. } = &self.login;
        let seen = Arc::new(SyncMutex::new(None));
        let check =
            CheckKey { expected: Some(self.host_key.clone()), seen: seen.clone(), visitors };
        let via = self.via.as_deref();
        let dialed = dial(via, host, *port, check, preferring(&self.host_key)).await;
        let mut connection = match dialed {
            Ok(connection) => connection,
            Err(error) if matches!(error.downcast_ref(), Some(russh::Error::UnknownKey)) => {
                let print = |key: &PublicKey| key.fingerprint(HashAlg::Sha256).to_string();
                let new = seen.lock().ok().and_then(|seen| seen.as_ref().map(print));
                return Err(Error::conflict(format!(
                    "The server at {host} now shows another key than before: {} instead of {}. \
                     Either it was installed again, or another machine pretends to be it. Podnest \
                     did not sign in.",
                    new.unwrap_or_default(),
                    print(&self.host_key),
                )));
            }
            Err(error) => return Err(lost(via, host, *port, error).await),
        };
        let sign_in = async {
            let hash = connection.best_supported_rsa_hash().await?.flatten();
            let key = PrivateKeyWithHashAlg::new(self.key.clone(), hash);
            connection.authenticate_publickey(user, key).await
        };
        match timeout(CONNECT_TIMEOUT, sign_in).await {
            Ok(Ok(result)) if result.success() => Ok(Some(connection)),
            Ok(Ok(_)) => Ok(None),
            Ok(Err(error)) => Err(lost(via, host, *port, error.into()).await),
            Err(error) => Err(lost(via, host, *port, error.into()).await),
        }
    }

    /// Runs a shell command as the administrator, and waits for it. Never put a secret in
    /// `command`, because others on the server can see it. `input` is for that.
    pub async fn run(&self, command: &str, input: &[u8], limit: Duration) -> Result<ExecOutput> {
        let connection = self.shared().await?;
        let work = async {
            let mut channel = connection.channel_open_session().await?;
            channel.exec(true, self.as_admin(command)).await?;
            channel.data(input).await?;
            channel.eof().await?;
            let (mut output, mut exit_code) = (ExecOutput::default(), None);
            while let Some(message) = channel.wait().await {
                match message {
                    ChannelMsg::Data { data } => output.out.extend_from_slice(&data),
                    ChannelMsg::ExtendedData { data, .. } => output.err.extend_from_slice(&data),
                    ChannelMsg::ExitStatus { exit_status } => exit_code = Some(exit_status.into()),
                    _ => {}
                }
                if output.out.len() + output.err.len() > MOST_OUTPUT {
                    bail!("the command wrote too much");
                }
            }
            output.exit_code = exit_code.context("the command was cut off")?;
            anyhow::Ok(output)
        };
        let output = timeout(limit, work)
            .await
            .map_err(|_| anyhow!("no answer in {} seconds", limit.as_secs()))
            .flatten()
            .with_context(|| format!("a command on {}", self.login.host))?;
        self.explain_sudo(&output)?;
        Ok(output)
    }

    fn explain_sudo(&self, output: &ExecOutput) -> Result<()> {
        let user = &self.login.user;
        let said = String::from_utf8_lossy(&output.err);
        let refused = said.lines().any(|line| {
            line.starts_with("sudo: ")
                || line.contains("sudo: not found")
                || line.contains("sudo: command not found")
        });
        if user == "root" || output.exit_code == 0 || !refused {
            return Ok(());
        }
        Err(Error::conflict(format!(
            "The user {user} may not use sudo without a password on {}. Allow it, or sign in as \
             root.",
            self.login.host
        )))
    }

    fn as_admin(&self, command: &str) -> String {
        // The user's own shell may be another one, so sh is named.
        let sudo = if self.login.user == "root" { "" } else { "sudo -n " };
        format!("{sudo}sh -c {}", quote(command))
    }

    /// Connects to a Unix socket on the server. With `own`, it gets an SSH connection for itself:
    /// on a shared one, somebody who stops reading would hold up everybody else.
    pub async fn open(&self, socket: &str, own: bool) -> Result<Way> {
        // Checks the shared one in any case, because it explains best what is wrong.
        let shared = self.shared().await?;
        if !own && let Ok(way) = self.open_on(shared, socket, false).await {
            return Ok(way);
        }
        // SSH servers also limit how much one connection may do at once.
        let connection = Arc::new(self.connect(None).await?);
        self.open_on(connection, socket, true).await
    }

    /// Opens a socket on the server, which only its administrator can use. Everybody who connects
    /// to it comes out here. It has an SSH connection of its own.
    pub async fn listen(&self, folder: &str, name: &str) -> Result<Visitors> {
        let (folder, socket) = (quote(folder), format!("{folder}/{name}"));
        let user = quote(&self.login.user);
        // The SSH server opens the socket as the user, and never over an old one.
        let before = format!(
            "mkdir -p {folder} && chown {user} {folder} && chmod 711 {folder} && rm -f {}",
            quote(&socket)
        );
        self.succeed(&before).await?;
        let (to, from) = mpsc::channel(VISITORS_WAITING);
        let connection = self.connect(Some(to)).await?;
        let opened = timeout(ANSWER_TIMEOUT, connection.streamlocal_forward(&*socket)).await;
        match opened {
            Ok(Ok(())) => {}
            Ok(Err(russh::Error::RequestDenied)) => {
                return Err(Error::conflict(format!(
                    "The SSH server on {} does not allow it. Set AllowStreamLocalForwarding to yes \
                     in its sshd_config.",
                    self.login.host
                )));
            }
            Ok(Err(error)) => return Err(anyhow!(error).context("opening a socket").into()),
            Err(_) => return Err(anyhow!("no answer in time").into()),
        }
        // Caddy may not go around the rights of files, although it is root in its container.
        self.succeed(&format!("chown 0:0 {0} && chmod 600 {0}", quote(&socket))).await?;
        Ok(Visitors { from, _connection: connection })
    }

    /// A shell for a person, as the user that Podnest signs in as. It has an SSH connection of its
    /// own, and the server ends it when that is gone.
    pub async fn shell(&self, (columns, rows): (u16, u16)) -> Result<Shell> {
        let connection = self.connect(None).await?;
        let work = async {
            let mut channel = connection.channel_open_session().await?;
            let (columns, rows) = (columns.into(), rows.into());
            channel.request_pty(true, "xterm-256color", columns, rows, 0, 0, &[]).await?;
            channel.request_shell(true).await?;
            // One answer for each. What the shell says only comes after them.
            let mut allowed = 0;
            while allowed < 2 {
                match channel.wait().await {
                    Some(ChannelMsg::Success) => allowed += 1,
                    Some(ChannelMsg::WindowAdjusted { .. }) => {}
                    _ => return anyhow::Ok(None),
                }
            }
            Ok(Some(channel))
        };
        let channel = timeout(ANSWER_TIMEOUT, work)
            .await
            .map_err(|_| anyhow!("no answer in time"))
            .flatten()
            .with_context(|| format!("a shell on {}", self.login.host))?;
        let channel = channel.ok_or_else(|| {
            Error::conflict(format!(
                "The SSH server on {} does not allow a terminal for {}.",
                self.login.host, self.login.user
            ))
        })?;
        Ok(Shell { channel, connection })
    }

    async fn succeed(&self, command: &str) -> Result<()> {
        let output = self.run(command, &[], ANSWER_TIMEOUT).await?;
        if output.exit_code != 0 {
            let said = String::from_utf8_lossy(&output.err).trim().to_owned();
            return Err(anyhow!("a command on {}: {said}", self.login.host).into());
        }
        Ok(())
    }

    async fn open_on(&self, connection: Arc<Connection>, socket: &str, own: bool) -> Result<Way> {
        let work = async {
            // Only the administrator can open these sockets.
            if self.login.user == "root" {
                match connection.channel_open_direct_streamlocal(socket).await {
                    Ok(channel) => return anyhow::Ok(channel),
                    // Many servers have forwarding switched off.
                    Err(russh::Error::ChannelOpenFailure(_)) => {}
                    Err(error) => return Err(error.into()),
                }
            }
            let channel = connection.channel_open_session().await?;
            // Docker's own way of doing this. It works with any socket.
            let relay =
                format!("exec docker -H {} system dial-stdio", quote(&format!("unix://{socket}")));
            channel.exec(true, self.as_admin(&relay)).await?;
            Ok(channel)
        };
        let channel = timeout(ANSWER_TIMEOUT, work)
            .await
            .map_err(|_| anyhow!("no answer in time"))
            .flatten()
            .with_context(|| format!("{socket} on {}", self.login.host))?;
        Ok(Way { channel, connection, own })
    }
}

impl Way {
    /// Carries everything between `here` and the other end, until both are done. `broke` is set when
    /// the way was lost, before `here` ends: a Unix socket cannot say so by itself.
    pub async fn carry(self, here: UnixStream, broke: &AtomicBool) {
        let (mut from, to) = self.channel.split();
        let (mut said, mut tell) = here.into_split();
        let send = async {
            tokio::io::copy(&mut said, &mut to.make_writer()).await.ok();
            to.eof().await.ok();
            // Only the other direction decides when it is over.
            std::future::pending::<()>().await;
        };
        let receive = async {
            while let Some(message) = from.wait().await {
                match message {
                    ChannelMsg::Data { data } => {
                        // Nobody here wants the rest, such as a log that nobody follows any more.
                        if tell.write_all(&data).await.is_err() {
                            return;
                        }
                    }
                    ChannelMsg::Eof => break,
                    ChannelMsg::Close => return,
                    ChannelMsg::ExitStatus { exit_status: 0 } => {}
                    // The program that led to the socket did not end well.
                    ChannelMsg::ExitStatus { .. } | ChannelMsg::ExitSignal { .. } => {
                        broke.store(true, Ordering::SeqCst);
                        return;
                    }
                    _ => {}
                }
            }
            // The other end has nothing more to say. How it ended comes after that.
            to.eof().await.ok();
            let ending = async {
                while let Some(message) = from.wait().await {
                    match message {
                        ChannelMsg::Close => return true,
                        ChannelMsg::ExitStatus { exit_status } if exit_status != 0 => return false,
                        ChannelMsg::ExitSignal { .. } => return false,
                        _ => {}
                    }
                }
                false
            };
            if !timeout(ANSWER_TIMEOUT, ending).await.unwrap_or(false) {
                broke.store(true, Ordering::SeqCst);
            }
        };
        tokio::select! {
            () = send => {}
            () = receive => {}
        }
        if self.own {
            self.connection.disconnect(Disconnect::ByApplication, "", "").await.ok();
        }
    }
}

/// A server has one key of each kind, so the saved kind must be asked for.
fn preferring(key: &PublicKey) -> Preferred {
    let all = Preferred::default();
    let same = |other: &Algorithm| match (key.algorithm(), other) {
        (Algorithm::Rsa { .. }, Algorithm::Rsa { .. }) => true,
        (saved, other) => saved == *other,
    };
    let kinds: Vec<_> = all.key.iter().filter(|kind| same(kind)).cloned().collect();
    Preferred { key: Cow::Owned(kinds), ..all }
}

/// For a shell, so that nothing in it has a meaning.
pub fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_missing_way_over_ipv6_is_called_that() {
        let all = |list: &[&str]| -> Vec<SocketAddr> {
            list.iter().map(|ip| SocketAddr::new(ip.parse().unwrap(), 22)).collect()
        };
        let (old, new) = ("192.0.2.1", "2001:db8::1");
        assert!(needs_ipv6(&all(&[new, "2001:db8::2"]), |_| false));
        // The server is silent for another reason.
        assert!(!needs_ipv6(&all(&[new]), |_| true));
        assert!(!needs_ipv6(&all(&[new, old]), |_| false));
        assert!(!needs_ipv6(&all(&[old]), |_| false));
        // An unknown name.
        assert!(!needs_ipv6(&[], |_| false));
    }

    #[test]
    fn the_system_knows_a_way_to_itself() {
        assert!(has_way((Ipv4Addr::LOCALHOST, 22).into()));
    }

    #[tokio::test]
    async fn a_server_without_a_way_over_ipv6_says_so() {
        let to: SocketAddr = "[2001:db8::1]:22".parse().unwrap();
        let said = unreached("2001:db8::1", 22, &anyhow!("no answer")).await.to_string();
        // A developer's machine may have IPv6.
        assert_eq!(said.contains("only an IPv6 address"), !has_way(to), "{said}");
        let said = unreached("127.0.0.1", 22, &anyhow!("no answer")).await.to_string();
        assert!(said.contains("does its firewall let Podnest in"), "{said}");
    }

    #[test]
    fn a_quoted_text_has_no_meaning() {
        assert_eq!(quote("a b"), "'a b'");
        assert_eq!(quote("it's $(x)"), r"'it'\''s $(x)'");
    }

    /// Otherwise ten servers behind one sign in there all at once, and its SSH server drops some.
    #[test]
    fn all_links_to_one_machine_take_turns() {
        let key =
            PrivateKey::from(russh::keys::ssh_key::private::Ed25519Keypair::from_seed(&[7; 32]));
        let door = Login {
            host: "door".into(),
            port: 22,
            user: "root".into(),
            private_key: Secret::from(key.to_openssh(Default::default()).unwrap().to_string()),
            host_key: key.public_key().to_openssh().unwrap(),
            via: None,
        };
        let behind = |host: &str| {
            let via = Some(Box::new(door.clone()));
            Link::new(Login { host: host.into(), via, ..door.clone() }).unwrap()
        };
        let (one, two) = (behind("10.0.0.2"), behind("10.0.0.3"));
        let turns = |link: &Link| link.via.as_ref().unwrap().sign_ins.clone();
        assert!(Arc::ptr_eq(&turns(&one), &turns(&two)));
        assert!(Arc::ptr_eq(&turns(&one), &Link::new(door.clone()).unwrap().sign_ins));
        assert!(!Arc::ptr_eq(&one.sign_ins, &two.sign_ins));
    }

    /// Otherwise each waits for all before it, and a server without power counts as online for
    /// many minutes.
    #[tokio::test(start_paused = true)]
    async fn those_who_wait_for_a_silent_server_share_one_try() {
        // It takes connections and says nothing.
        let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let key =
            PrivateKey::from(russh::keys::ssh_key::private::Ed25519Keypair::from_seed(&[7; 32]));
        let link = Link::new(Login {
            host: "127.0.0.1".into(),
            port: silent.local_addr().unwrap().port(),
            user: "root".into(),
            private_key: Secret::from(key.to_openssh(Default::default()).unwrap().to_string()),
            host_key: key.public_key().to_openssh().unwrap(),
            via: None,
        })
        .unwrap();

        let start = tokio::time::Instant::now();
        let all = futures_util::future::join_all((0..6).map(|_| link.reach())).await;
        for one in all {
            assert!(matches!(one, Err(Error::Conflict { .. })), "{one:?}");
        }
        let took = start.elapsed();
        assert!(took < CONNECT_TIMEOUT * 2, "{took:?}");

        // Whoever comes later gets a try of their own.
        let start = tokio::time::Instant::now();
        assert!(link.reach().await.is_err());
        assert!(start.elapsed() >= CONNECT_TIMEOUT);
    }
}
