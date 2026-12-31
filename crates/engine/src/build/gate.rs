//! The only way out for Git: a small SOCKS5 proxy that lives as long as the command it serves.
//!
//! A person types a repository's address, and the repository itself names more, in redirects and
//! submodules. Git asks the gate for every connection. The gate looks up the name, checks where it
//! leads, and connects to exactly that, so no address gets around the check.

use std::{
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use podnest_integrations::network::{Reach, Unreachable};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, copy_bidirectional},
    net::{TcpListener, TcpStream},
    task::{JoinHandle, JoinSet},
};

const LONGEST_CONNECT: Duration = Duration::from_secs(30);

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
                            open.spawn(serve(stream, reach, noted.clone()));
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

async fn serve(
    mut from: TcpStream,
    reach: Reach,
    problem: Arc<Mutex<Option<Unreachable>>>,
) -> io::Result<()> {
    let (host, port) = read_request(&mut from).await?;
    let answer = |code: u8| [5, code, 0, 1, 0, 0, 0, 0, 0, 0];
    match connect(reach, &host, port).await {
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
