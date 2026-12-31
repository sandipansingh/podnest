//! Keeps the answers of another server within bounds. The library for Docker holds some of them
//! whole in memory, and on this side that memory is everybody's.
//!
//! Every request goes through a small server here, which asks the other one. What comes out was
//! written again by our side, so there is only one way to read it.

use std::{
    io,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll, ready},
};

use anyhow::bail;
use bytes::BytesMut;
use hyper::{
    Method, Request, Response, StatusCode, Uri,
    body::{Body, Bytes, Frame, Incoming},
    client::conn::http1 as client,
    header::{CONTENT_TYPE, HeaderMap},
    server::conn::http1 as server,
    service::service_fn,
    upgrade::{self, OnUpgrade},
};
use hyper_util::rt::TokioIo;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::UnixStream,
    sync::Mutex,
};

const MB: usize = 1024 * 1024;
/// An answer that is read as a whole, such as a list of all containers.
const LARGEST_WHOLE: usize = 32 * MB;
/// How many values it may hold. A value of 2 bytes can take hundreds in memory. A container in a list
/// has about 100.
const MOST_VALUES: usize = 300_000;
/// One piece of what a command or an app writes. Docker's own are at most 1 MB.
const LARGEST_PIECE: usize = 16 * MB;
/// One value of a list that goes on, such as the progress of a download.
const LARGEST_VALUE: usize = MB / 4;
/// Since this version, Docker says whether an output comes in pieces.
const SAYS_PIECES: (u32, u32) = (1, 42);

/// Passes requests from `here` to `there`, and the answers back. `broke` is set before `here` ends
/// if one was too large, because half an answer may not pass for a whole one.
pub async fn within_bounds(here: UnixStream, there: UnixStream, broke: Arc<AtomicBool>) {
    let (sender, connection) = match client::handshake::<_, Incoming>(TokioIo::new(there)).await {
        Ok(both) => both,
        Err(error) => return tracing::debug!("a request to another server: {error}"),
    };
    tokio::spawn(connection.with_upgrades());
    let sender = Mutex::new(sender);
    let answer = service_fn(async |mut request: Request<Incoming>| {
        let limit = Limit::of(&request);
        let here = upgrade::on(&mut request);
        let mut sender = sender.lock().await;
        sender.ready().await?;
        let answer = sender.send_request(request).await?;
        pass(answer, limit, here, &broke)
    });
    let mut server = server::Builder::new();
    // The library keeps a connection for its next question, however long that takes.
    server.header_read_timeout(None);
    if let Err(error) = server.serve_connection(TokioIo::new(here), answer).with_upgrades().await {
        tracing::debug!("a request to another server: {error}");
    }
}

fn pass(
    mut answer: Response<Incoming>,
    limit: Limit,
    here: OnUpgrade,
    broke: &Arc<AtomicBool>,
) -> anyhow::Result<Response<Bounded>> {
    let limit = limit.after(&answer);
    if answer.status() != StatusCode::SWITCHING_PROTOCOLS {
        return Ok(answer.map(|body| Bounded { body: Some(body), limit, broke: broke.clone() }));
    }
    if !matches!(limit, Limit::Pieces(_) | Limit::None) {
        bail!("the other server answered another question");
    }
    let nothing = Bounded { body: None, limit: Limit::None, broke: broke.clone() };
    let (there, broke) = (upgrade::on(&mut answer), broke.clone());
    tokio::spawn(async move {
        if let Ok((here, there)) = tokio::try_join!(here, there) {
            carry(TokioIo::new(here), TokioIo::new(there), limit, &broke).await;
        }
    });
    Ok(answer.map(|_| nothing))
}

/// The input and output of a command, until the output ends.
async fn carry(
    here: impl AsyncRead + AsyncWrite,
    there: impl AsyncRead + AsyncWrite,
    mut limit: Limit,
    broke: &AtomicBool,
) {
    let (mut input, mut to_here) = tokio::io::split(here);
    let (mut output, mut to_there) = tokio::io::split(there);
    let send = async {
        tokio::io::copy(&mut input, &mut to_there).await.ok();
        to_there.shutdown().await.ok();
        // Only the output decides when it is over.
        std::future::pending::<()>().await;
    };
    let receive = async {
        let mut buffer = BytesMut::new();
        loop {
            buffer.reserve(16 * 1024);
            if !matches!(output.read_buf(&mut buffer).await, Ok(1..)) {
                break;
            }
            let Ok(part) = limit.pass(buffer.split().freeze(), broke) else { return };
            if to_here.write_all(&part).await.is_err() {
                return;
            }
        }
        to_here.shutdown().await.ok();
    };
    tokio::select! {
        () = send => {}
        () = receive => {}
    }
}

/// What an answer may hold.
enum Limit {
    /// Nothing here keeps it.
    None,
    Whole(Whole),
    Pieces(Pieces),
    Values(Values),
}

impl Limit {
    /// The path comes from this side, so it can be trusted.
    fn of<T>(request: &Request<T>) -> Self {
        let path: Vec<&str> = request.uri().path().split('/').skip(1).collect();
        let path = if version(request.uri()).is_some() { &path[1..] } else { &path };
        match (request.method(), path) {
            (&Method::GET, ["images", .., "get"]) => Self::None,
            (&Method::POST, ["exec", _, "start"] | ["containers", _, "attach"])
            | (&Method::GET, ["containers", _, "logs"]) => {
                let says = version(request.uri()).is_some_and(|version| version >= SAYS_PIECES);
                Self::Pieces(Pieces { says, ..Default::default() })
            }
            (&Method::POST, ["images", "create" | "load"] | ["containers", _, "wait"])
            | (&Method::GET, ["events"] | ["containers", _, "stats"]) => {
                Self::Values(Values::default())
            }
            // Also the files of a container, which nobody asks another server for. Whoever does needs
            // a limit of their own here.
            _ => Self::Whole(Whole::default()),
        }
    }

    fn after<T>(self, answer: &Response<T>) -> Self {
        let status = answer.status();
        match self {
            // First, because the library reads an error as a whole, whatever its type is.
            _ if !status.is_success() && status != StatusCode::SWITCHING_PROTOCOLS => {
                Self::Whole(Whole::default())
            }
            Self::Pieces(pieces) if pieces.says && is_raw(answer.headers()) => Self::None,
            limit => limit,
        }
    }

    /// What of this part may go on now.
    fn pass(&mut self, part: Bytes, broke: &AtomicBool) -> io::Result<Bytes> {
        let passed = match self {
            Self::None => Some(part),
            Self::Whole(whole) => whole.fits(&part).then_some(part),
            Self::Pieces(pieces) => pieces.fit(&part).then_some(part),
            Self::Values(values) => values.pass(&part),
        };
        passed.ok_or_else(|| {
            tracing::warn!("another server sent more at once than Podnest takes");
            broke.store(true, Ordering::SeqCst);
            io::Error::other("the answer is too large")
        })
    }

    /// What was held back until the end.
    fn rest(&mut self) -> Bytes {
        match self {
            Self::Values(values) => std::mem::take(&mut values.held).into(),
            _ => Bytes::new(),
        }
    }
}

/// `/v1.44/…` is `(1, 44)`.
fn version(uri: &Uri) -> Option<(u32, u32)> {
    let (major, minor) = uri.path().strip_prefix("/v")?.split('/').next()?.split_once('.')?;
    Some((major.parse().ok()?, minor.parse().ok()?))
}

fn is_raw(headers: &HeaderMap) -> bool {
    let kind = headers.get(CONTENT_TYPE).and_then(|kind| kind.to_str().ok()).unwrap_or_default();
    kind.starts_with("application/vnd.docker.raw-stream")
}

/// What came of an answer that is kept until its end.
#[derive(Default)]
struct Whole {
    bytes: usize,
    values: usize,
}

impl Whole {
    fn fits(&mut self, part: &[u8]) -> bool {
        self.bytes += part.len();
        // Those inside a text count too, which only makes it stricter.
        self.values += part.iter().filter(|byte| matches!(byte, b',' | b'{' | b'[')).count();
        self.bytes <= LARGEST_WHOLE && self.values <= MOST_VALUES
    }
}

/// An output in pieces: where it comes from in 4 bytes, its size in 4 more, and then the piece. The
/// library waits until it has all of a piece.
#[derive(Default)]
struct Pieces {
    /// Whether this Docker says when an output does not come in pieces.
    says: bool,
    head: Vec<u8>,
    left: usize,
    /// It does not look like pieces, so it is the screen of a terminal. The library either knows
    /// that too, or gives up at the same place.
    screen: bool,
}

impl Pieces {
    fn fit(&mut self, mut part: &[u8]) -> bool {
        while !part.is_empty() && !self.screen {
            let inside = self.left.min(part.len());
            self.left -= inside;
            part = &part[inside..];
            let head = part.len().min(8 - self.head.len());
            self.head.extend_from_slice(&part[..head]);
            part = &part[head..];
            if let [from, a, b, c, size @ ..] = &*self.head
                && let Ok(size) = <[u8; 4]>::try_from(size)
            {
                self.screen = *from > 2 || [*a, *b, *c] != [0; 3];
                self.left = u32::from_be_bytes(size) as usize;
                self.head.clear();
                if !self.screen && self.left > LARGEST_PIECE {
                    return false;
                }
            }
        }
        true
    }
}

/// JSON values, one after the other. The library reads an unfinished one again from its start
/// whenever more of it comes, so only whole ones go on.
#[derive(Default)]
struct Values {
    held: Vec<u8>,
    depth: usize,
    text: bool,
    escaped: bool,
}

impl Values {
    fn pass(&mut self, part: &[u8]) -> Option<Bytes> {
        let mut whole = 0;
        for (at, byte) in part.iter().enumerate() {
            if self.text {
                match byte {
                    _ if self.escaped => self.escaped = false,
                    b'\\' => self.escaped = true,
                    b'"' => self.text = false,
                    _ => {}
                }
                continue;
            }
            match byte {
                b'"' => self.text = true,
                b'{' | b'[' => self.depth += 1,
                b'}' | b']' => self.depth = self.depth.saturating_sub(1),
                _ if byte.is_ascii_whitespace() => {}
                _ => continue,
            }
            if self.depth == 0 && !self.text {
                whole = at + 1;
            }
        }
        let mut passed = vec![];
        if whole > 0 {
            passed = std::mem::take(&mut self.held);
            passed.extend_from_slice(&part[..whole]);
        }
        self.held.extend_from_slice(&part[whole..]);
        (self.held.len() <= LARGEST_VALUE).then(|| passed.into())
    }
}

/// The body of an answer within its limit.
struct Bounded {
    /// Empty if the connection became the input and output of a command.
    body: Option<Incoming>,
    limit: Limit,
    broke: Arc<AtomicBool>,
}

impl Body for Bounded {
    type Data = Bytes;
    type Error = anyhow::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, anyhow::Error>>> {
        let Self { body, limit, broke } = self.get_mut();
        let Some(body) = body else { return Poll::Ready(None) };
        loop {
            let part = match ready!(Pin::new(&mut *body).poll_frame(cx)) {
                Some(Ok(frame)) => {
                    let Ok(part) = frame.into_data() else { continue };
                    limit.pass(part, broke)?
                }
                Some(Err(error)) => return Poll::Ready(Some(Err(error.into()))),
                None => {
                    let rest = limit.rest();
                    return Poll::Ready((!rest.is_empty()).then(|| Ok(Frame::data(rest))));
                }
            };
            if !part.is_empty() {
                return Poll::Ready(Some(Ok(Frame::data(part))));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{sync::atomic::AtomicUsize, time::Duration};

    use bollard::{
        API_DEFAULT_VERSION, ClientVersion, Docker,
        container::LogOutput,
        exec::{StartExecOptions, StartExecResults},
        query_parameters::{
            CreateImageOptionsBuilder, ExportImageOptions, ListContainersOptions,
            LogsOptionsBuilder,
        },
    };
    use futures_util::TryStreamExt;
    use tempfile::TempDir;
    use tokio::{net::UnixListener, time::timeout};

    use super::*;

    const PIECES: &str = "application/vnd.docker.multiplexed-stream";
    const RAW: &str = "application/vnd.docker.raw-stream";
    /// More than any limit here.
    const ENDLESS: usize = 100 * MB;

    /// Docker on another server, which answers every request with the same.
    struct Other {
        docker: Docker,
        sent: Arc<AtomicUsize>,
        broke: Arc<AtomicBool>,
        _folder: TempDir,
    }

    impl Other {
        fn new(head: String, start: Vec<u8>, repeat: Vec<u8>, upto: usize) -> Self {
            Self::with_version(API_DEFAULT_VERSION, head, start, repeat, upto)
        }

        /// It sends `head` and `start`, and then `repeat` until it sent `upto` bytes.
        fn with_version(
            version: &ClientVersion,
            head: String,
            start: Vec<u8>,
            repeat: Vec<u8>,
            upto: usize,
        ) -> Self {
            let folder = tempfile::tempdir().unwrap();
            let path = folder.path().join("socket");
            let listener = UnixListener::bind(&path).unwrap();
            let (sent, broke) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicBool::new(false)));
            let (count, broken) = (sent.clone(), broke.clone());
            tokio::spawn(async move {
                while let Ok((here, _)) = listener.accept().await {
                    let (there, mut docker) = UnixStream::pair().unwrap();
                    tokio::spawn(within_bounds(here, there, broken.clone()));
                    let (first, repeat) = ([head.as_bytes(), &start].concat(), repeat.clone());
                    let count = count.clone();
                    tokio::spawn(async move {
                        let mut asked = vec![0; 64 * 1024];
                        assert!(docker.read(&mut asked).await.unwrap() > 0);
                        docker.write_all(&first).await.unwrap();
                        while !repeat.is_empty() && count.load(Ordering::SeqCst) < upto {
                            if docker.write_all(&repeat).await.is_err() {
                                return;
                            }
                            count.fetch_add(repeat.len(), Ordering::SeqCst);
                        }
                    });
                }
            });
            let docker = Docker::connect_with_unix(path.to_str().unwrap(), 60, version).unwrap();
            Self { docker, sent, broke, _folder: folder }
        }

        /// It was stopped long before it had sent everything.
        fn assert_stopped(&self, limit: usize) {
            let sent = self.sent.load(Ordering::SeqCst);
            assert!(sent <= limit + 2 * MB, "{sent} bytes were taken");
            assert!(self.broke.load(Ordering::SeqCst), "nobody is told");
        }
    }

    fn ok(kind: &str) -> String {
        format!("HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nConnection: close\r\n\r\n")
    }

    fn upgraded(kind: &str) -> String {
        format!(
            "HTTP/1.1 101 UPGRADED\r\nContent-Type: {kind}\r\nConnection: Upgrade\r\nUpgrade: \
             tcp\r\n\r\n"
        )
    }

    fn piece(from: u8, size: u32) -> Vec<u8> {
        [&[from, 0, 0, 0][..], &size.to_be_bytes()].concat()
    }

    /// Everything a command writes, or an error.
    async fn output(docker: &Docker, tty: bool) -> Result<Vec<u8>, bollard::errors::Error> {
        let options = StartExecOptions { tty, ..Default::default() };
        let work = async {
            let StartExecResults::Attached { output, .. } =
                docker.start_exec("one", Some(options)).await?
            else {
                panic!("not attached")
            };
            output.map_ok(LogOutput::into_bytes).try_concat_bytes().await
        };
        timeout(Duration::from_secs(20), work).await.expect("it ends")
    }

    trait Concat {
        async fn try_concat_bytes(self) -> Result<Vec<u8>, bollard::errors::Error>;
    }

    impl<S: futures_util::Stream<Item = Result<Bytes, bollard::errors::Error>>> Concat for S {
        async fn try_concat_bytes(self) -> Result<Vec<u8>, bollard::errors::Error> {
            self.try_fold(vec![], async |mut all, part| {
                all.extend_from_slice(&part);
                Ok(all)
            })
            .await
        }
    }

    #[tokio::test]
    async fn a_list_that_never_ends_is_given_up() {
        let other = Other::new(ok("application/json"), b"[".into(), vec![b' '; 64 * 1024], ENDLESS);
        let list = other.docker.list_containers(None::<ListContainersOptions>).await;
        assert!(list.is_err());
        other.assert_stopped(LARGEST_WHOLE);
    }

    /// Each `{}` is 3 bytes here and hundreds of bytes in memory.
    #[tokio::test]
    async fn a_list_of_too_many_values_is_given_up() {
        let list = async |count: usize| {
            let body = format!("[{}{{}}]", "{},".repeat(count - 1));
            let other = Other::new(ok("application/json"), body.into(), vec![], 0);
            let list = other.docker.list_containers(None::<ListContainersOptions>).await;
            (list.map(|list| list.len()).ok(), other.broke.load(Ordering::SeqCst))
        };
        assert_eq!(list(100_000).await, (Some(100_000), false));
        assert_eq!(list(1_000_000).await, (None, true));
    }

    #[tokio::test]
    async fn an_error_that_never_ends_is_given_up() {
        let asked = ["logs", "exec", "save"];
        for (path, kind) in
            asked.iter().flat_map(|path| [PIECES, RAW, ""].map(|kind| (*path, kind)))
        {
            let head = ok(kind).replace("200 OK", "500 Internal Server Error");
            let other = Other::new(head, vec![], vec![b'x'; 64 * 1024], ENDLESS);
            let failed = match path {
                "logs" => {
                    let options = LogsOptionsBuilder::default().stdout(true).build();
                    other.docker.logs("one", Some(options)).try_collect::<Vec<_>>().await.is_err()
                }
                "exec" => output(&other.docker, false).await.is_err(),
                _ => other
                    .docker
                    .export_image("one", None::<ExportImageOptions>)
                    .try_collect::<Vec<_>>()
                    .await
                    .is_err(),
            };
            assert!(failed, "{path} {kind}");
            other.assert_stopped(LARGEST_WHOLE);
        }
    }

    #[tokio::test]
    async fn a_piece_that_is_too_large_is_given_up() {
        // Before version 1.42, Docker does not say that an output comes in pieces.
        let old = ClientVersion { major_version: 1, minor_version: 41 };
        for (version, kind) in [(API_DEFAULT_VERSION, PIECES), (&old, RAW), (&old, "")] {
            let start = [piece(1, 2), b"hi".into(), piece(1, u32::MAX)].concat();
            let zeros = vec![0; 64 * 1024];
            let other = Other::with_version(version, upgraded(kind), start.clone(), zeros, ENDLESS);
            output(&other.docker, false).await.ok();
            other.assert_stopped(0);
        }
        let start = piece(2, u32::MAX);
        let other = Other::new(ok(PIECES), start, vec![0; 64 * 1024], ENDLESS);
        let options = LogsOptionsBuilder::default().stdout(true).build();
        let logs = other.docker.logs("one", Some(options)).try_collect::<Vec<_>>().await;
        assert!(logs.is_err());
        other.assert_stopped(0);
    }

    #[tokio::test]
    async fn a_value_that_never_ends_is_given_up() {
        for start in [r#"{"status":"a"} {"status":""#, r#"{"a":[[{"b":"}]\"""#, "1"] {
            let other =
                Other::new(ok("application/json"), start.into(), vec![b'1'; 64 * 1024], ENDLESS);
            let options = CreateImageOptionsBuilder::default().from_image("one").build();
            let pull = other.docker.create_image(Some(options), None, None);
            assert!(pull.try_collect::<Vec<_>>().await.is_err());
            other.assert_stopped(LARGEST_VALUE);
        }
    }

    #[tokio::test]
    async fn a_long_output_passes() {
        let part = [piece(1, 65_536), vec![7; 65_536]].concat();
        let other = Other::new(upgraded(PIECES), vec![], part, ENDLESS);
        assert!(output(&other.docker, false).await.unwrap().len() >= ENDLESS / 65_544 * 65_536);
        // The screen of a terminal does not come in pieces, whatever it looks like.
        let other = Other::new(upgraded(RAW), piece(1, u32::MAX), vec![7; 65_536], ENDLESS);
        assert!(output(&other.docker, true).await.unwrap().len() >= ENDLESS);
        // Also from an old Docker, which does not say so.
        let old = ClientVersion { major_version: 1, minor_version: 41 };
        let start = b"$ ls".to_vec();
        let other = Other::with_version(&old, upgraded(RAW), start, vec![7; 65_536], ENDLESS);
        assert!(output(&other.docker, true).await.unwrap().len() >= ENDLESS);
        assert!(!other.broke.load(Ordering::SeqCst));

        let other = Other::new(ok("application/x-tar"), vec![], vec![7; 65_536], ENDLESS);
        let image = other
            .docker
            .export_image("ghcr.io/some/one:1", None::<ExportImageOptions>)
            .try_concat_bytes()
            .await;
        assert!(image.unwrap().len() >= ENDLESS);

        let value = format!("{{\"status\":\"{}\\\"]\"}}\r\n", "a".repeat(1000));
        let other = Other::new(ok("application/json"), vec![], value.into(), 4 * MB);
        let options = CreateImageOptionsBuilder::default().from_image("one").build();
        let pull = other.docker.create_image(Some(options), None, None);
        assert!(pull.try_collect::<Vec<_>>().await.unwrap().len() > 4000);
        assert!(!other.broke.load(Ordering::SeqCst));
    }
}
