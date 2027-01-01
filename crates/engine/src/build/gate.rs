//! The only way out for Git: a small SOCKS5 proxy that lives as long as the command it serves.
//!
//! A person types a repository's address, and the repository itself names more, in redirects and
//! submodules. Git asks the gate for every connection. The gate looks up the name, checks where it
//! leads, and connects to exactly that, so no address gets around the check.
//!
//! On a server that reaches the internet only through a web proxy, the gate asks that proxy for the
//! connection. It still looks up and checks the address first, and gives the proxy the address and
//! never the name. Otherwise the proxy would look the name up by itself, and nobody would know where
//! it leads.

use std::{
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use base64::{Engine, prelude::BASE64_STANDARD};
use percent_encoding::percent_decode_str;
use podnest_core::Secret;
use podnest_integrations::network::{Reach, Unreachable};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, copy_bidirectional},
    net::{TcpListener, TcpStream},
    task::{JoinHandle, JoinSet},
};
use url::Url;

const LONGEST_CONNECT: Duration = Duration::from_secs(30);

/// Only who runs the server can set it, because the proxy may be anywhere, also in a private network.
const PROXY: &str = "PODNEST_GIT_PROXY";
/// The longest start of an answer that is read from a proxy.
const LONGEST_ANSWER: usize = 16 << 10;

/// A web proxy that connects to other machines with `CONNECT`.
#[derive(Clone, Debug)]
struct WebProxy {
    host: String,
    port: u16,
    /// The name and password, as the header wants them.
    login: Option<Secret>,
}

impl WebProxy {
    fn from_env() -> io::Result<Option<Self>> {
        match std::env::var(PROXY) {
            Ok(text) if !text.trim().is_empty() => Self::parse(text.trim()).map(Some),
            _ => Ok(None),
        }
    }

    fn parse(text: &str) -> io::Result<Self> {
        // The text is left out, because it can hold a password.
        let wrong = || io::Error::other(format!("{PROXY} must look like http://10.0.0.5:3128"));
        let url = Url::parse(text).map_err(|_| wrong())?;
        let host = url.host_str().filter(|_| url.scheme() == "http" && url.path() == "/");
        let host = host.ok_or_else(wrong)?.trim_matches(['[', ']']).to_owned();
        let login = (!url.username().is_empty()).then(|| {
            let plain = |part| percent_decode_str(part).collect::<Vec<u8>>();
            let password = plain(url.password().unwrap_or_default());
            let both = [plain(url.username()), password].join(&b':');
            Secret::from(BASE64_STANDARD.encode(both))
        });
        Ok(Self { host, port: url.port().unwrap_or(80), login })
    }

    /// A connection to this address, which was checked already.
    async fn connect(&self, to: SocketAddr) -> io::Result<TcpStream> {
        let mut stream = TcpStream::connect((&*self.host, self.port)).await?;
        let mut ask = format!("CONNECT {to} HTTP/1.1\r\nHost: {to}\r\n");
        if let Some(login) = &self.login {
            ask += &format!("Proxy-Authorization: Basic {}\r\n", login.expose());
        }
        ask += "\r\n";
        stream.write_all(ask.as_bytes()).await?;
        // Byte by byte, because what follows already belongs to the other side.
        let mut answer = Vec::new();
        while !answer.ends_with(b"\r\n\r\n") {
            if answer.len() >= LONGEST_ANSWER {
                return Err(io::Error::other("its answer is too long"));
            }
            answer.push(stream.read_u8().await?);
        }
        let first = answer.split(|byte| *byte == b'\r').next().unwrap_or_default();
        let first = String::from_utf8_lossy(first);
        let code = first.strip_prefix("HTTP/1.").and_then(|rest| rest.get(2..5));
        match code {
            Some(code) if code.starts_with('2') => Ok(stream),
            Some("407") => Err(io::Error::other("it wants another name or password")),
            Some(code) => Err(io::Error::other(format!("it answered {code}"))),
            None => Err(io::Error::other("it is no web proxy")),
        }
    }
}

pub struct Gate {
    address: SocketAddr,
    problem: Arc<Mutex<Option<Unreachable>>>,
    serve: JoinHandle<()>,
}

impl Drop for Gate {
    fn drop(&mut self) {
        // Its connections end with it.
        self.serve.abort();
    }
}

impl Gate {
    pub async fn open(reach: Reach) -> io::Result<Self> {
        Self::through(reach, WebProxy::from_env()?.map(Arc::new)).await
    }

    async fn through(reach: Reach, proxy: Option<Arc<WebProxy>>) -> io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let address = listener.local_addr()?;
        let problem = Arc::new(Mutex::new(None));
        let noted = problem.clone();
        let serve = tokio::spawn(async move {
            let mut open = JoinSet::new();
            loop {
                tokio::select! {
                    accepted = listener.accept() => match accepted {
                        Ok((stream, _)) => {
                            open.spawn(serve(stream, reach, proxy.clone(), noted.clone()));
                        }
                        Err(_) => return,
                    },
                    Some(_) = open.join_next() => {}
                }
            }
        });
        Ok(Self { address, problem, serve })
    }

    /// For Git's `http.proxy`. The "h" leaves looking up names to the gate.
    pub fn url(&self) -> String {
        format!("socks5h://{}", self.address)
    }

    /// Why the last connection that did not work was not made.
    pub fn problem(&self) -> Option<Unreachable> {
        *self.problem.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Connects to the first allowed address of a host that answers.
pub async fn connect(reach: Reach, host: &str, port: u16) -> Result<TcpStream, Unreachable> {
    let connect = reach.connect(host, port);
    tokio::time::timeout(LONGEST_CONNECT, connect).await.unwrap_or(Err(Unreachable::Failed))
}

async fn connect_by(
    reach: Reach,
    proxy: Option<&WebProxy>,
    host: &str,
    port: u16,
) -> Result<TcpStream, Unreachable> {
    let Some(proxy) = proxy else { return connect(reach, host, port).await };
    let connect = async {
        let mut addresses = reach.addresses(host, port).await?;
        // A proxy can be on a network without IPv6, and says so only after a while.
        addresses.sort_by_key(SocketAddr::is_ipv6);
        for address in addresses {
            match proxy.connect(address).await {
                Ok(stream) => return Ok(stream),
                Err(error) => {
                    tracing::warn!("the web proxy for Git did not connect to {address}: {error}");
                }
            }
        }
        Err(Unreachable::Failed)
    };
    tokio::time::timeout(LONGEST_CONNECT, connect).await.unwrap_or(Err(Unreachable::Failed))
}

async fn serve(
    mut from: TcpStream,
    reach: Reach,
    proxy: Option<Arc<WebProxy>>,
    problem: Arc<Mutex<Option<Unreachable>>>,
) -> io::Result<()> {
    let (host, port) = read_request(&mut from).await?;
    let answer = |code: u8| [5, code, 0, 1, 0, 0, 0, 0, 0, 0];
    match connect_by(reach, proxy.as_deref(), &host, port).await {
        Ok(mut to) => {
            // Git got through after all, so a later failure has another reason.
            *problem.lock().unwrap_or_else(PoisonError::into_inner) = None;
            from.write_all(&answer(0)).await?;
            copy_bidirectional(&mut from, &mut to).await?;
        }
        Err(error) => {
            *problem.lock().unwrap_or_else(PoisonError::into_inner) = Some(error);
            let refused = matches!(error, Unreachable::Refused(_));
            from.write_all(&answer(if refused { 2 } else { 4 })).await?;
        }
    }
    Ok(())
}

/// What RFC 1928 says a client sends: the ways it can sign in, and then where it wants to go.
async fn read_request(from: &mut TcpStream) -> io::Result<(String, u16)> {
    let wrong = || io::Error::from(io::ErrorKind::InvalidData);
    if from.read_u8().await? != 5 {
        return Err(wrong());
    }
    let mut ways = vec![0; from.read_u8().await?.into()];
    from.read_exact(&mut ways).await?;
    // Nobody has to sign in, because only this machine reaches it.
    from.write_all(&[5, 0]).await?;

    let mut start = [0; 4];
    from.read_exact(&mut start).await?;
    let host = match start {
        [5, 1, 0, 1] => IpAddr::from(Ipv4Addr::from(from.read_u32().await?)).to_string(),
        [5, 1, 0, 4] => IpAddr::from(Ipv6Addr::from(from.read_u128().await?)).to_string(),
        [5, 1, 0, 3] => {
            let mut name = vec![0; from.read_u8().await?.into()];
            from.read_exact(&mut name).await?;
            String::from_utf8(name).map_err(|_| wrong())?
        }
        _ => return Err(wrong()),
    };
    Ok((host, from.read_u16().await?))
}

#[cfg(test)]
mod tests {
    use std::process::Output;

    use tokio::process::Command;
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::path};

    use super::*;

    const COMMIT: &str = "95dcfa3633004da0049d3d0fa03f80589cbcaf31";

    /// A web proxy that lets everybody through who has the login, and notes what it was asked for.
    async fn web_proxy() -> (WebProxy, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let proxy = format!("http://ada:p%40ss@{}", listener.local_addr().unwrap());
        let asked = Arc::new(Mutex::new(Vec::new()));
        let noted = asked.clone();
        tokio::spawn(async move {
            while let Ok((mut from, _)) = listener.accept().await {
                let mut text = Vec::new();
                while !text.ends_with(b"\r\n\r\n") {
                    text.push(from.read_u8().await.unwrap());
                }
                let text = String::from_utf8(text).unwrap();
                let to = text.split(' ').nth(1).unwrap().to_owned();
                noted.lock().unwrap().push(to.clone());
                let login = BASE64_STANDARD.encode("ada:p@ss");
                if !text.contains(&format!("Proxy-Authorization: Basic {login}\r\n")) {
                    from.write_all(b"HTTP/1.1 407 No\r\n\r\n").await.unwrap();
                    continue;
                }
                from.write_all(b"HTTP/1.1 200 OK\r\nVia: test\r\n\r\n").await.unwrap();
                let mut to = TcpStream::connect(to).await.unwrap();
                tokio::spawn(async move { copy_bidirectional(&mut from, &mut to).await });
            }
        });
        (WebProxy::parse(&proxy).unwrap(), asked)
    }

    async fn list(gate: &Gate, url: &str) -> Output {
        let proxy = format!("http.proxy={}", gate.url());
        let mut git = Command::new("git");
        git.env_clear().env("PATH", std::env::var_os("PATH").unwrap());
        git.env("GIT_CONFIG_NOSYSTEM", "1").env("GIT_CONFIG_GLOBAL", "/dev/null");
        git.args(["-c", &proxy, "ls-remote", url]).output().await.unwrap()
    }

    #[tokio::test]
    async fn git_goes_through_the_proxy_of_the_server() {
        podnest_integrations::network::allow_this_machine();
        let host = MockServer::start().await;
        let answer =
            ResponseTemplate::new(200).set_body_string(format!("{COMMIT}\trefs/heads/main\n"));
        Mock::given(path("/shop.git/info/refs")).respond_with(answer).mount(&host).await;
        let (proxy, asked) = web_proxy().await;
        // By a name, which the gate looks up and the proxy never hears.
        let port = host.address().port();
        let url = format!("http://localhost:{port}/shop.git");
        let gate = Gate::through(Reach::new(false), Some(Arc::new(proxy.clone()))).await.unwrap();
        let out = list(&gate, &url).await;
        assert!(String::from_utf8_lossy(&out.stdout).starts_with(COMMIT), "{out:?}");
        let asked = asked.lock().unwrap().clone();
        assert!(asked.iter().all(|to| *to == format!("127.0.0.1:{port}")), "{asked:?}");
        assert!(!asked.is_empty());
        assert_eq!(gate.problem(), None);

        let stranger = WebProxy { login: None, ..proxy };
        let gate = Gate::through(Reach::new(false), Some(Arc::new(stranger))).await.unwrap();
        assert!(!list(&gate, &url).await.status.success());
        assert_eq!(gate.problem(), Some(Unreachable::Failed));
    }

    #[tokio::test]
    async fn a_proxy_does_not_get_around_the_check() {
        let (proxy, asked) = web_proxy().await;
        for (first_team, host) in [
            (false, "10.0.0.1"),
            (false, "[fd12:3456::1]"),
            (true, "169.254.169.254"),
            (true, "[::ffff:169.254.169.254]"),
        ] {
            let proxy = Some(Arc::new(proxy.clone()));
            let gate = Gate::through(Reach::new(first_team), proxy).await.unwrap();
            assert!(!list(&gate, &format!("http://{host}/shop.git")).await.status.success());
            assert!(matches!(gate.problem(), Some(Unreachable::Refused(_))), "{host}");
        }
        assert_eq!(*asked.lock().unwrap(), Vec::<String>::new());
    }

    #[test]
    fn a_wrong_proxy_is_explained_without_its_password() {
        let proxy = WebProxy::parse("http://proxy.example").unwrap();
        assert_eq!((&*proxy.host, proxy.port, proxy.login), ("proxy.example", 80, None));
        assert_eq!(WebProxy::parse("http://[fd00::5]:3128").unwrap().host, "fd00::5");
        for wrong in ["proxy:3128", "https://a:hunter2@proxy", "socks5://proxy", "http://a/b"] {
            let error = WebProxy::parse(wrong).unwrap_err();
            assert!(!format!("{error:?}").contains("hunter2"), "{error:?}");
        }
    }
}
