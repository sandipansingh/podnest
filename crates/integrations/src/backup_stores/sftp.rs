//! A folder on another server, reached over SSH. Many NAS and storage boxes offer this.

use std::{
    io,
    pin::Pin,
    sync::{Arc, OnceLock},
    task::{Context, Poll},
    time::Duration,
};

use async_trait::async_trait;
use podnest_core::{Error, Result, Secret};
use russh::{
    client::{self, AuthResult, Handle},
    keys::{
        HashAlg, PrivateKey, PrivateKeyWithHashAlg, PublicKeyOrCertificate, decode_secret_key,
        ssh_key::Fingerprint,
    },
};
use russh_sftp::{
    client::{Config, SftpSession, error::Error as SftpError, fs::File},
    protocol::StatusCode,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt, ReadBuf},
    time::timeout,
};

use super::{BackupStore, BoxRead, StoredFile, check_name};
use crate::{Field, Label, Provider, Settings, network::Reach, settings::Read};

inventory::submit! {
    Provider::<dyn BackupStore> {
        id: "sftp",
        name: "SFTP",
        label: Label::Experimental,
        fields: &[
            Field::text("host", "Server", "The name or IP address, such as backup.example.com."),
            Field::text("port", "Port", "Leave it empty for 22.").optional(),
            Field::text(
                "host_fingerprint",
                "Server fingerprint",
                "Proves that it is the right server. Your storage provider lists it, or run \
                 ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub on the server. It starts with \
                 SHA256:.",
            ),
            Field::text("username", "User name", "The user that Podnest signs in as."),
            Field::secret("password", "Password", "Leave it empty if you use a private key.")
                .optional(),
            Field::secret(
                "private_key",
                "Private key",
                "The whole text of the key file, instead of a password.",
            )
            .optional(),
            Field::secret(
                "private_key_password",
                "Password of the private key",
                "Only if the key file has one.",
            )
            .optional(),
            Field::text(
                "folder",
                "Folder",
                "A folder that is already there, such as /backups. Without the first / it is \
                 inside the user's own folder.",
            ),
        ],
        open: |settings| Ok(Box::new(Sftp::new(settings)?)),
    }
}

/// A file has this ending until it is complete.
const PART: &str = ".part";
/// The older file with the same name has this ending while it is replaced.
const OLD: &str = ".old.part";
const CONNECT_TIME: Duration = Duration::from_secs(30);
/// For one answer. The last one of a large upload waits until the server's disk is done.
const ANSWER_SECONDS: u64 = 300;

enum Login {
    Password(Secret),
    Key(Arc<PrivateKey>),
}

struct Sftp {
    host: String,
    port: u16,
    fingerprint: Fingerprint,
    username: String,
    login: Login,
    folder: String,
    reach: Reach,
}

struct Paths {
    file: String,
    part: String,
    old: String,
}

impl Sftp {
    fn new(settings: Settings) -> Result<Self> {
        let text = |id| settings.need(id).map(|value| value.expose().trim().to_owned());
        let port = match settings.optional("port") {
            None => 22,
            Some(port) => (port.expose().trim().parse().ok())
                .filter(|port| *port != 0)
                .ok_or_else(|| Error::invalid("port", "The port must be a number up to 65535."))?,
        };
        let fingerprint = (text("host_fingerprint")?.trim_end_matches('=').parse().ok())
            .filter(|fingerprint: &Fingerprint| fingerprint.algorithm() == HashAlg::Sha256)
            .ok_or_else(|| {
                Error::invalid("host_fingerprint", "The fingerprint must start with SHA256:.")
            })?;
        let login = if let Some(key) = settings.optional("private_key") {
            let password = settings.optional("private_key_password");
            let key = decode_secret_key(key.expose(), password.as_ref().map(Secret::expose))
                .map_err(|_| {
                    Error::invalid(
                        "private_key",
                        "This private key could not be read. Paste the whole file, and fill in \
                         its password if it has one.",
                    )
                })?;
            Login::Key(Arc::new(key))
        } else if let Some(password) = settings.optional("password") {
            Login::Password(password)
        } else {
            return Err(Error::invalid("password", "SFTP needs a password or a private key."));
        };
        let (host, username, folder) = (text("host")?, text("username")?, text("folder")?);
        let reach = settings.reach;
        Ok(Self { host, port, fingerprint, username, login, folder, reach })
    }

    fn paths(&self, name: &str) -> Result<Paths> {
        check_name(name)?;
        if name.ends_with(PART) {
            return Err(Error::invalid("name", "This backup name is not allowed."));
        }
        let file = self.path(name);
        Ok(Paths { part: format!("{file}{PART}"), old: format!("{file}{OLD}"), file })
    }

    fn path(&self, name: &str) -> String {
        format!("{}/{name}", self.folder.trim_end_matches('/'))
    }

    async fn connect(&self) -> Result<Connection> {
        timeout(CONNECT_TIME, self.sign_in()).await.map_err(|_| no_answer())?
    }

    async fn sign_in(&self) -> Result<Connection> {
        let reach = self.reach;
        let mut config = client::Config::default();
        // Ends the connection when the server is gone, instead of waiting forever.
        config.keepalive_interval = Some(Duration::from_secs(15));
        let refused = Arc::new(OnceLock::new());
        let check = HostCheck { expected: self.fingerprint, refused: refused.clone() };
        let unreachable = || {
            Error::conflict(
                "The SFTP server could not be reached. Check the address and the network.",
            )
        };
        let stream = reach
            .connect(&self.host, self.port)
            .await
            .map_err(|error| error.refusal("The SFTP server").unwrap_or_else(unreachable))?;
        stream.set_nodelay(true).ok();
        let ssh = client::connect_stream(Arc::new(config), stream, check);
        let mut ssh = ssh.await.map_err(|error| match (refused.get(), error) {
            (Some(_), _) if !reach.first_team => Error::invalid(
                "host_fingerprint",
                "This server has another fingerprint than the one you entered, so Podnest \
                     did not sign in. Ask the server's owner for the right one.",
            ),
            (Some(shown), _) => Error::invalid(
                "host_fingerprint",
                format!(
                    "This is not the server you entered, so Podnest did not sign in. It \
                             showed the fingerprint {shown}. Use that one only if the server's \
                             owner confirms it."
                ),
            ),
            (None, russh::Error::IO(_)) => unreachable(),
            (None, error) => lost(error),
        })?;

        let answer = match &self.login {
            Login::Password(password) => {
                ssh.authenticate_password(&self.username, password.expose()).await
            }
            Login::Key(key) => {
                let hash = if key.algorithm().is_rsa() {
                    ssh.best_supported_rsa_hash().await.map_err(lost)?.flatten()
                } else {
                    None
                };
                let key = PrivateKeyWithHashAlg::new(key.clone(), hash);
                ssh.authenticate_publickey(&self.username, key).await
            }
        };
        if !matches!(answer.map_err(lost)?, AuthResult::Success) {
            return Err(Error::invalid(
                "connection",
                "The SFTP server refused the sign-in details. Check that they are right.",
            ));
        }

        let channel = ssh.channel_open_session().await.map_err(lost)?;
        channel.request_subsystem(true, "sftp").await.map_err(lost)?;
        let config = Config { request_timeout_secs: ANSWER_SECONDS, ..Config::default() };
        let files = SftpSession::new_with_config(channel.into_stream(), config)
            .await
            .map_err(|error| failed(reach, error))?;
        Ok(Connection { files, _ssh: ssh })
    }

    /// The folder is never made here. If its disk is not mounted, backups would land elsewhere.
    async fn check_folder(&self, files: &SftpSession) -> Result<()> {
        let reach = self.reach;
        match files.metadata(&self.folder).await {
            Err(error) if !is_missing(&error) => Err(failed(reach, error)),
            Ok(found) if found.is_dir() => Ok(()),
            _ => Err(Error::invalid("folder", "The backup folder is not there.")),
        }
    }

    /// Makes the folders that a name has in it.
    async fn make_folders(&self, files: &SftpSession, name: &str) -> Result<()> {
        let reach = self.reach;
        for (end, _) in name.match_indices('/') {
            let folder = self.path(&name[..end]);
            if files.try_exists(&folder).await.map_err(|error| failed(reach, error))? {
                continue;
            }
            if let Err(error) = files.create_dir(&folder).await {
                // Another backup can have made it just now.
                if !files.try_exists(&folder).await.map_err(|error| failed(reach, error))? {
                    return Err(failed(reach, error));
                }
            }
        }
        Ok(())
    }
}

/// The connection ends when this is dropped.
struct Connection {
    files: SftpSession,
    _ssh: Handle<HostCheck>,
}

/// Runs before Podnest signs in, so a wrong server never sees the password.
struct HostCheck {
    expected: Fingerprint,
    /// What another server showed.
    refused: Arc<OnceLock<Fingerprint>>,
}

impl client::Handler for HostCheck {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        shown: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        // Certificates are never asked for.
        let PublicKeyOrCertificate::PublicKey { key, .. } = shown else { return Ok(false) };
        let shown = key.fingerprint(HashAlg::Sha256);
        if shown != self.expected {
            self.refused.set(shown).ok();
        }
        Ok(shown == self.expected)
    }
}

fn is_missing(error: &SftpError) -> bool {
    matches!(error, SftpError::Status(status) if status.status_code == StatusCode::NoSuchFile)
}

fn no_answer() -> Error {
    Error::conflict("The SFTP server did not answer in time.")
}

fn lost(_: russh::Error) -> Error {
    Error::conflict("The connection to the SFTP server failed.")
}

fn answered(reach: Reach, text: &str) -> Error {
    if !reach.first_team {
        return Error::conflict("The SFTP server answered with an error.");
    }
    let text: String = text.chars().take(300).collect();
    Error::conflict(format!("The SFTP server answered: {text}"))
}

fn failed(reach: Reach, error: SftpError) -> Error {
    match error {
        SftpError::Status(status) if status.status_code == StatusCode::PermissionDenied => {
            Error::conflict("The SFTP server does not allow this. Check the rights of the folder.")
        }
        SftpError::Status(status) => answered(reach, &status.error_message),
        SftpError::Timeout => no_answer(),
        _ => Error::conflict("The connection to the SFTP server was lost."),
    }
}

/// `File` hides the server's answers in errors of this type.
fn write_failed(reach: Reach, error: io::Error) -> Error {
    match error.downcast::<SftpError>() {
        Ok(error) => failed(reach, error),
        Err(error) => answered(reach, &error.to_string()),
    }
}

async fn upload(reach: Reach, files: &SftpSession, path: &str, mut data: BoxRead) -> Result<u64> {
    let mut file = files.create(path).await.map_err(|error| failed(reach, error))?;
    let mut piece = vec![0; 32 * 1024];
    let mut size = 0;
    loop {
        let read = data.read(&mut piece).await?;
        if read == 0 {
            break;
        }
        file.write_all(&piece[..read]).await.map_err(|error| write_failed(reach, error))?;
        size += read as u64;
    }
    // Waits until the server has it on its disk, if the server can tell.
    file.flush().await.map_err(|error| write_failed(reach, error))?;
    file.shutdown().await.map_err(|error| write_failed(reach, error))?;
    let saved = files.metadata(path).await.map_err(|error| failed(reach, error))?.size;
    if saved != Some(size) {
        return Err(Error::conflict("The SFTP server did not save the whole backup."));
    }
    Ok(size)
}

/// Gives a complete upload its name.
async fn finish(reach: Reach, files: &SftpSession, paths: &Paths) -> Result<()> {
    if files.posix_rename(&paths.part, &paths.file).await.map_err(|error| failed(reach, error))? {
        return Ok(());
    }
    // This server cannot replace a file in one step, so the older one is moved away first.
    let replaces = files.try_exists(&paths.file).await.map_err(|error| failed(reach, error))?;
    if replaces {
        remove_if_there(reach, files, &paths.old).await?;
        files.rename(&paths.file, &paths.old).await.map_err(|error| failed(reach, error))?;
    }
    if let Err(error) = files.rename(&paths.part, &paths.file).await {
        if replaces {
            files.rename(&paths.old, &paths.file).await.ok();
        }
        return Err(failed(reach, error));
    }
    // The new backup is safe. What is left of the older one goes when the backup is removed.
    files.remove_file(&paths.old).await.ok();
    Ok(())
}

async fn remove_if_there(reach: Reach, files: &SftpSession, path: &str) -> Result<()> {
    match files.remove_file(path).await {
        Err(error) if !is_missing(&error) => Err(failed(reach, error)),
        _ => Ok(()),
    }
}

#[async_trait]
impl BackupStore for Sftp {
    async fn put(&self, name: &str, data: BoxRead) -> Result<u64> {
        let reach = self.reach;
        let paths = self.paths(name)?;
        let Connection { files, _ssh } = &self.connect().await?;
        self.check_folder(files).await?;
        self.make_folders(files, name).await?;
        let result = async {
            let size = upload(reach, files, &paths.part, data).await?;
            finish(reach, files, &paths).await?;
            Ok(size)
        }
        .await;
        if result.is_err() {
            // If this fails too, `list` still leaves the file out.
            timeout(CONNECT_TIME, files.remove_file(&paths.part)).await.ok();
        }
        result
    }

    async fn get(&self, name: &str) -> Result<BoxRead> {
        let reach = self.reach;
        let paths = self.paths(name)?;
        let connection = self.connect().await?;
        match connection.files.open(&paths.file).await {
            Ok(file) => Ok(Box::pin(Download { file, _connection: connection })),
            Err(error) if is_missing(&error) => Err(Error::not_found("backup")),
            Err(error) => Err(failed(reach, error)),
        }
    }

    async fn remove(&self, name: &str) -> Result<()> {
        let reach = self.reach;
        let paths = self.paths(name)?;
        let Connection { files, _ssh } = &self.connect().await?;
        for path in [&paths.file, &paths.part, &paths.old] {
            remove_if_there(reach, files, path).await?;
        }
        Ok(())
    }

    async fn list(&self) -> Result<Vec<StoredFile>> {
        let reach = self.reach;
        let Connection { files, _ssh } = &self.connect().await?;
        self.check_folder(files).await?;
        let mut found = Vec::new();
        let mut folders = vec![String::new()];
        while let Some(folder) = folders.pop() {
            for entry in
                files.read_dir(self.path(&folder)).await.map_err(|error| failed(reach, error))?
            {
                // Files that Podnest did not put there can have any name, and are left out.
                let name = format!("{folder}{}", entry.file_name());
                if check_name(&name).is_err() || name.ends_with(PART) {
                    continue;
                }
                let about = entry.metadata();
                if about.is_dir() {
                    folders.push(format!("{name}/"));
                } else if about.is_regular() {
                    let (Some(size), Some(modified)) = (about.size, about.mtime) else {
                        return Err(Error::conflict(
                            "The SFTP server does not tell the size and time of its files.",
                        ));
                    };
                    let modified_ms = i64::from(modified) * 1000;
                    found.push(StoredFile { name, size, modified_ms });
                }
            }
        }
        Ok(found)
    }
}

/// Keeps the connection open while the file is read.
struct Download {
    file: File,
    _connection: Connection,
}

impl AsyncRead for Download {
    fn poll_read(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.file).poll_read(context, buffer)
    }
}

#[cfg(test)]
mod tests {
    use std::{
        collections::HashMap,
        fs, io,
        os::unix::fs::FileExt,
        path::PathBuf,
        sync::atomic::{AtomicUsize, Ordering},
    };

    use podnest_core::Secret;
    use russh::{
        Channel, ChannelId,
        keys::{
            HashAlg, PrivateKey,
            ssh_key::{LineEnding, private::Ed25519Keypair},
        },
        server::{self, Auth, ChannelOpenHandle, Msg, Session, VerifiedPublicKey},
    };
    use russh_sftp::protocol::{
        self, Attrs, Data, FileAttributes, Name, OpenFlags, Packet, SftpHandle, Status, Version,
    };
    use tokio::{
        io::AsyncReadExt,
        net::{TcpListener, TcpStream},
    };

    use super::*;
    use crate::{open, open_with};

    const POSIX_RENAME: &str = "posix-rename@openssh.com";

    fn key(seed: u8) -> PrivateKey {
        PrivateKey::from(Ed25519Keypair::from_seed(&[seed; 32]))
    }

    /// An SFTP server for the folder `root`. It lets in the password "hunter2" and `key(2)`.
    #[derive(Clone)]
    struct StandIn {
        root: PathBuf,
        /// Whether it can replace a file in one step, as OpenSSH can.
        posix_rename: bool,
        /// How many bytes fit on its disk.
        room: u64,
        /// Says that it saved everything, but keeps only what fits.
        lies: bool,
        connections: Arc<AtomicUsize>,
    }

    impl StandIn {
        fn new(root: &std::path::Path) -> Self {
            let connections = Arc::default();
            Self { root: root.into(), posix_rename: true, room: u64::MAX, lies: false, connections }
        }

        async fn start(&self) -> u16 {
            let mut config = server::Config::default();
            config.keys = vec![key(1)];
            config.auth_rejection_time = Duration::ZERO;
            let config = Arc::new(config);
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let stand_in = self.clone();
            tokio::spawn(async move {
                while let Ok((socket, _)) = listener.accept().await {
                    let (config, stand_in) = (config.clone(), stand_in.clone());
                    tokio::spawn(async move {
                        stand_in.connections.fetch_add(1, Ordering::SeqCst);
                        let ssh = Ssh { stand_in: stand_in.clone(), channels: HashMap::new() };
                        if let Ok(session) = server::run_stream(config, socket, ssh).await {
                            session.await.ok();
                        }
                        stand_in.connections.fetch_sub(1, Ordering::SeqCst);
                    });
                }
            });
            port
        }
    }

    struct Ssh {
        stand_in: StandIn,
        channels: HashMap<ChannelId, Channel<Msg>>,
    }

    fn verdict(good: bool) -> Result<Auth, russh::Error> {
        Ok(if good { Auth::Accept } else { Auth::reject() })
    }

    impl server::Handler for Ssh {
        type Error = russh::Error;

        async fn auth_password(
            &mut self,
            user: &str,
            password: &str,
        ) -> Result<Auth, russh::Error> {
            verdict(user == "backup" && password == "hunter2")
        }

        async fn auth_publickey(
            &mut self,
            user: &str,
            shown: VerifiedPublicKey<'_>,
        ) -> Result<Auth, russh::Error> {
            verdict(
                user == "backup" && shown.public_key.key_data() == key(2).public_key().key_data(),
            )
        }

        async fn channel_open_session(
            &mut self,
            channel: Channel<Msg>,
            reply: ChannelOpenHandle,
            _: &mut Session,
        ) -> Result<(), russh::Error> {
            self.channels.insert(channel.id(), channel);
            reply.accept().await;
            Ok(())
        }

        async fn subsystem_request(
            &mut self,
            id: ChannelId,
            name: &str,
            session: &mut Session,
        ) -> Result<(), russh::Error> {
            assert_eq!(name, "sftp");
            session.channel_success(id)?;
            let files = Files { stand_in: self.stand_in.clone(), open: HashMap::new(), next: 0 };
            let channel = self.channels.remove(&id).unwrap();
            russh_sftp::server::run(channel.into_stream(), files).await;
            Ok(())
        }
    }

    enum Open {
        File(fs::File),
        Folder(Option<Vec<protocol::File>>),
    }

    struct Files {
        stand_in: StandIn,
        open: HashMap<Vec<u8>, Open>,
        next: u32,
    }

    fn code(error: io::Error) -> StatusCode {
        match error.kind() {
            io::ErrorKind::NotFound => StatusCode::NoSuchFile,
            io::ErrorKind::PermissionDenied => StatusCode::PermissionDenied,
            _ => StatusCode::Failure,
        }
    }

    fn done(id: u32) -> Result<Status, StatusCode> {
        let (error_message, language_tag) = ("Ok".into(), "en".into());
        Ok(Status { id, status_code: StatusCode::Ok, error_message, language_tag })
    }

    impl Files {
        fn path(&self, path: &String) -> PathBuf {
            self.stand_in.root.join(path)
        }

        fn add(&mut self, id: u32, open: Open) -> Result<protocol::Handle, StatusCode> {
            self.next += 1;
            let handle = self.next.to_string();
            self.open.insert(handle.clone().into_bytes(), open);
            Ok(protocol::Handle { id, handle: handle.as_str().into() })
        }

        fn file(&self, handle: &SftpHandle) -> Result<&fs::File, StatusCode> {
            match self.open.get(handle.as_bytes()) {
                Some(Open::File(file)) => Ok(file),
                _ => Err(StatusCode::BadMessage),
            }
        }
    }

    impl russh_sftp::server::Handler for Files {
        type Error = StatusCode;

        fn unimplemented(&self) -> StatusCode {
            StatusCode::OpUnsupported
        }

        async fn init(
            &mut self,
            _: u32,
            _: HashMap<String, String>,
        ) -> Result<Version, StatusCode> {
            let mut version = Version::new();
            if self.stand_in.posix_rename {
                version.extensions.insert(POSIX_RENAME.into(), "1".into());
            }
            Ok(version)
        }

        async fn open(
            &mut self,
            id: u32,
            name: String,
            flags: OpenFlags,
            _: FileAttributes,
        ) -> Result<protocol::Handle, StatusCode> {
            let file = fs::OpenOptions::new()
                .read(flags.contains(OpenFlags::READ))
                .write(flags.contains(OpenFlags::WRITE))
                .create(flags.contains(OpenFlags::CREATE))
                .truncate(flags.contains(OpenFlags::TRUNCATE))
                .open(self.path(&name))
                .map_err(code)?;
            self.add(id, Open::File(file))
        }

        async fn close(&mut self, id: u32, handle: SftpHandle) -> Result<Status, StatusCode> {
            self.open.remove(handle.as_bytes()).ok_or(StatusCode::BadMessage)?;
            done(id)
        }

        async fn read(
            &mut self,
            id: u32,
            handle: SftpHandle,
            offset: u64,
            len: u32,
        ) -> Result<Data, StatusCode> {
            let mut data = vec![0; len as usize];
            let size = self.file(&handle)?.read_at(&mut data, offset).map_err(code)?;
            data.truncate(size);
            if data.is_empty() { Err(StatusCode::Eof) } else { Ok(Data { id, data }) }
        }

        async fn write(
            &mut self,
            id: u32,
            handle: SftpHandle,
            offset: u64,
            data: Vec<u8>,
        ) -> Result<Status, StatusCode> {
            if offset + data.len() as u64 > self.stand_in.room {
                return if self.stand_in.lies { done(id) } else { Err(StatusCode::Failure) };
            }
            self.file(&handle)?.write_all_at(&data, offset).map_err(code)?;
            done(id)
        }

        async fn stat(&mut self, id: u32, path: String) -> Result<Attrs, StatusCode> {
            let attrs = (&fs::metadata(self.path(&path)).map_err(code)?).into();
            Ok(Attrs { id, attrs })
        }

        async fn opendir(&mut self, id: u32, path: String) -> Result<protocol::Handle, StatusCode> {
            let mut files = Vec::new();
            for entry in fs::read_dir(self.path(&path)).map_err(code)? {
                let entry = entry.map_err(code)?;
                let name = entry.file_name().into_string().unwrap();
                let about = entry.metadata().map_err(code)?;
                files.push(protocol::File::new(name, (&about).into()));
            }
            self.add(id, Open::Folder(Some(files)))
        }

        async fn readdir(&mut self, id: u32, handle: SftpHandle) -> Result<Name, StatusCode> {
            match self.open.get_mut(handle.as_bytes()) {
                Some(Open::Folder(files)) => {
                    files.take().map(|files| Name { id, files }).ok_or(StatusCode::Eof)
                }
                _ => Err(StatusCode::BadMessage),
            }
        }

        async fn mkdir(
            &mut self,
            id: u32,
            path: String,
            _: FileAttributes,
        ) -> Result<Status, StatusCode> {
            fs::create_dir(self.path(&path)).map_err(code)?;
            done(id)
        }

        async fn remove(&mut self, id: u32, path: String) -> Result<Status, StatusCode> {
            fs::remove_file(self.path(&path)).map_err(code)?;
            done(id)
        }

        /// As the standard says, this does not replace a file.
        async fn rename(
            &mut self,
            id: u32,
            from: String,
            to: String,
        ) -> Result<Status, StatusCode> {
            if self.path(&to).exists() {
                return Err(StatusCode::Failure);
            }
            fs::rename(self.path(&from), self.path(&to)).map_err(code)?;
            done(id)
        }

        async fn extended(
            &mut self,
            id: u32,
            request: String,
            data: Vec<u8>,
        ) -> Result<Packet, StatusCode> {
            assert_eq!(request, POSIX_RENAME);
            let (from, rest) = text(&data);
            let (to, _) = text(rest);
            fs::rename(self.stand_in.root.join(from), self.stand_in.root.join(to)).map_err(code)?;
            Ok(Packet::Status(done(id)?))
        }
    }

    /// Reads a length and that many bytes.
    fn text(data: &[u8]) -> (&str, &[u8]) {
        let (size, rest) = data.split_first_chunk().unwrap();
        let (text, rest) = rest.split_at(u32::from_be_bytes(*size) as usize);
        (std::str::from_utf8(text).unwrap(), rest)
    }

    /// Passes a connection on until so many bytes came through, then cuts it.
    async fn cut_after(port: u16, up: u64, down: u64) -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let cut_port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut client, _) = listener.accept().await.unwrap();
            let mut server = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
            let (from_client, mut to_client) = client.split();
            let (from_server, mut to_server) = server.split();
            let (mut from_client, mut from_server) = (from_client.take(up), from_server.take(down));
            tokio::select! {
                _ = tokio::io::copy(&mut from_client, &mut to_server) => {}
                _ = tokio::io::copy(&mut from_server, &mut to_client) => {}
            }
        });
        cut_port
    }

    fn settings(port: u16) -> Settings {
        let fingerprint = key(1).public_key().fingerprint(HashAlg::Sha256).to_string();
        [
            ("host", "127.0.0.1".to_owned()),
            ("port", port.to_string()),
            ("username", "backup".into()),
            ("password", "hunter2".into()),
            ("host_fingerprint", fingerprint),
            ("folder", "backups".into()),
        ]
        .map(|(id, value)| (id.to_owned(), Secret::from(value)))
        .into()
    }

    fn sftp(port: u16) -> Box<dyn BackupStore> {
        open("sftp", settings(port)).unwrap()
    }

    /// A folder for a stand-in, with an empty folder `backups` in it.
    fn root() -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join("backups")).unwrap();
        root
    }

    async fn read(store: &dyn BackupStore, name: &str) -> Vec<u8> {
        let mut bytes = Vec::new();
        store.get(name).await.unwrap().read_to_end(&mut bytes).await.unwrap();
        bytes
    }

    fn data(bytes: impl Into<Vec<u8>>) -> BoxRead {
        Box::pin(io::Cursor::new(bytes.into()))
    }

    fn large() -> Vec<u8> {
        (0..3_000_000u32).map(|n| (n / 7) as u8).collect()
    }

    fn files_in(root: &tempfile::TempDir) -> Vec<String> {
        let entries = fs::read_dir(root.path().join("backups")).unwrap();
        entries.map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect()
    }

    #[tokio::test]
    async fn sftp_works() {
        // Not every server can replace a file in one step.
        for posix_rename in [true, false] {
            let root = root();
            let stand_in = StandIn { posix_rename, ..StandIn::new(root.path()) };
            let store = sftp(stand_in.start().await);
            assert_eq!(store.put("shop/db/1.dump", data("old")).await.unwrap(), 3);
            assert_eq!(store.put("shop/db/1.dump", data(large())).await.unwrap(), 3_000_000);
            store.put("2.dump", data("")).await.unwrap();
            assert!(read(&*store, "shop/db/1.dump").await == large());

            let mut files = store.list().await.unwrap();
            files.sort_by(|a, b| a.name.cmp(&b.name));
            let found: Vec<_> = files.iter().map(|f| (f.name.as_str(), f.size)).collect();
            assert_eq!(found, [("2.dump", 0), ("shop/db/1.dump", 3_000_000)]);
            assert!(files[0].modified_ms > 1_767_225_600_000);
            assert_eq!(fs::read_dir(root.path().join("backups/shop/db")).unwrap().count(), 1);

            store.remove("shop/db/1.dump").await.unwrap();
            store.remove("shop/db/1.dump").await.unwrap();
            assert_eq!(store.get("shop/db/1.dump").await.err().unwrap().code(), "not_found");

            for _ in 0..100 {
                if stand_in.connections.load(Ordering::SeqCst) == 0 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            assert_eq!(stand_in.connections.load(Ordering::SeqCst), 0, "a connection stayed open");
        }
    }

    #[tokio::test]
    async fn a_private_key_signs_in_too() {
        let root = root();
        let port = StandIn::new(root.path()).start().await;
        let mut settings = settings(port);
        settings.remove("password");
        let text = key(2).to_openssh(LineEnding::LF).unwrap();
        settings.insert("private_key".into(), Secret::from(text.as_str()));
        let store = open::<dyn BackupStore>("sftp", settings.clone()).unwrap();
        assert!(store.list().await.unwrap().is_empty());

        settings.insert("private_key".into(), Secret::from("ssh-ed25519 AAAA"));
        let error = open::<dyn BackupStore>("sftp", settings.clone()).err().unwrap();
        assert!(matches!(&error, Error::Invalid { field, .. } if field == "private_key"));

        settings.remove("private_key");
        let error = open::<dyn BackupStore>("sftp", settings).err().unwrap();
        assert!(matches!(&error, Error::Invalid { field, .. } if field == "password"), "{error}");
    }

    #[tokio::test]
    async fn another_server_gets_neither_password_nor_backup() {
        let root = root();
        let port = StandIn::new(root.path()).start().await;
        let mut settings = settings(port);
        let other = key(9).public_key().fingerprint(HashAlg::Sha256).to_string();
        settings.insert("host_fingerprint".into(), Secret::from(other));
        // With a wrong password, the answer shows that the server was refused before signing in.
        settings.insert("password".into(), Secret::from("wrong"));
        let store = open::<dyn BackupStore>("sftp", settings.clone()).unwrap();
        for error in
            [store.put("1.dump", data("x")).await.unwrap_err(), store.list().await.unwrap_err()]
        {
            assert!(matches!(&error, Error::Invalid { field, .. } if field == "host_fingerprint"));
            let shown = key(1).public_key().fingerprint(HashAlg::Sha256).to_string();
            assert!(error.public_message().contains(&shown), "{error}");
        }

        settings.insert("host_fingerprint".into(), Secret::from("MD5:00:11"));
        let error = open::<dyn BackupStore>("sftp", settings).err().unwrap();
        assert!(matches!(&error, Error::Invalid { field, .. } if field == "host_fingerprint"));
    }

    #[tokio::test]
    async fn sftp_explains_a_refusal() {
        let root = root();
        let port = StandIn::new(root.path()).start().await;
        let mut wrong = settings(port);
        wrong.insert("password".into(), Secret::from("not-hunter2"));
        let error = open::<dyn BackupStore>("sftp", wrong).unwrap().list().await.unwrap_err();
        assert_eq!(error.code(), "invalid");
        assert!(error.public_message().contains("sign-in"), "{error}");
        assert!(!format!("{error:?}").contains("hunter2"));

        let nobody = TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap().port();
        let error = sftp(nobody).list().await.unwrap_err();
        assert!(error.public_message().contains("could not be reached"), "{error}");

        // A disk that is not mounted must not look like a store without backups.
        fs::remove_dir(root.path().join("backups")).unwrap();
        for error in [
            sftp(port).put("1.dump", data("x")).await.unwrap_err(),
            sftp(port).list().await.unwrap_err(),
        ] {
            assert!(matches!(&error, Error::Invalid { field, .. } if field == "folder"), "{error}");
        }
        assert!(!root.path().join("backups").exists());
    }

    #[tokio::test]
    async fn this_server_is_never_the_backup_store() {
        let root = root();
        let stand_in = StandIn::new(root.path());
        let port = stand_in.start().await;
        for host in ["127.0.0.1", "localhost", "127.1", "::1", "::ffff:127.0.0.1", "0.0.0.0"] {
            let mut settings = settings(port).real(true);
            settings.insert("host".into(), Secret::from(host));
            let error = open::<dyn BackupStore>("sftp", settings).unwrap().list().await;
            let error = error.unwrap_err();
            assert!(error.public_message().contains("itself"), "{host}: {error}");
        }
        let mut settings = settings(port).real(false);
        settings.insert("host".into(), Secret::from("10.0.0.5"));
        let error = open::<dyn BackupStore>("sftp", settings).unwrap().list().await.unwrap_err();
        assert!(error.public_message().contains("private network"), "{error}");
    }

    #[tokio::test]
    async fn other_teams_do_not_see_what_the_server_said() {
        let root = root();
        let port = StandIn::new(root.path()).start().await;
        let mut settings = settings(port);
        let other = key(9).public_key().fingerprint(HashAlg::Sha256).to_string();
        settings.insert("host_fingerprint".into(), Secret::from(other));
        let store = open_with::<dyn BackupStore>("sftp", settings, false).unwrap();
        let error = store.list().await.unwrap_err();
        let shown = key(1).public_key().fingerprint(HashAlg::Sha256).to_string();
        assert!(!format!("{error:?}").contains(&shown), "{error:?}");

        let said = |first_team| {
            let reach = Reach::real(first_team);
            answered(reach, "inside").public_message().contains("inside")
        };
        assert!(said(true) && !said(false));
    }

    #[tokio::test]
    async fn an_upload_that_fails_leaves_the_old_backup() {
        let root = root();
        let good = StandIn::new(root.path());
        let store = sftp(good.start().await);
        store.put("1.dump", data("old")).await.unwrap();

        let source = tokio_util::io::StreamReader::new(futures_util::stream::iter([
            Ok(&b"half"[..]),
            Err(io::Error::other("the database went away")),
        ]));
        let error = store.put("1.dump", Box::pin(source)).await.unwrap_err();
        assert!(error.to_string().contains("the database went away"), "{error}");
        assert_eq!(files_in(&root), ["1.dump"]);

        for lies in [false, true] {
            let full = StandIn { room: 1_000_000, lies, ..good.clone() };
            assert!(sftp(full.start().await).put("1.dump", data(large())).await.is_err());
            assert_eq!(files_in(&root), ["1.dump"], "lies: {lies}");
        }
        assert_eq!(read(&*store, "1.dump").await, b"old");
    }

    #[tokio::test]
    async fn a_lost_connection_never_looks_like_a_finished_file() {
        let root = root();
        let port = StandIn::new(root.path()).start().await;
        let store = sftp(port);

        let cut = sftp(cut_after(port, 1_000_000, u64::MAX).await);
        assert!(cut.put("1.dump", data(large())).await.is_err());
        assert_eq!(files_in(&root), ["1.dump.part"], "it could not be cleaned up");
        assert!(store.list().await.unwrap().is_empty());
        assert_eq!(store.get("1.dump").await.err().unwrap().code(), "not_found");
        store.remove("1.dump").await.unwrap();
        assert!(files_in(&root).is_empty());

        store.put("2.dump", data(large())).await.unwrap();
        let cut = sftp(cut_after(port, u64::MAX, 1_000_000).await);
        let mut bytes = Vec::new();
        assert!(cut.get("2.dump").await.unwrap().read_to_end(&mut bytes).await.is_err());
    }

    #[tokio::test]
    async fn names_cannot_leave_the_folder() {
        // Refused before connecting, so no server is needed.
        let store = sftp(1);
        assert!(matches!(store.put("../x", data("x")).await, Err(Error::Invalid { .. })));
        assert!(matches!(store.get("../x").await, Err(Error::Invalid { .. })));
        assert!(matches!(store.remove("/etc/hostname").await, Err(Error::Invalid { .. })));
        assert!(matches!(store.put("x.part", data("x")).await, Err(Error::Invalid { .. })));
    }
}
