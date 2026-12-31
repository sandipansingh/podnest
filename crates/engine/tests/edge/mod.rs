//! A stand-in for Cloudflare's network, for the real tunnel program to connect to.
//!
//! The program opens one TLS connection. After that the roles are turned around: Cloudflare sends
//! HTTP/2 requests over it, and the program answers. The first request carries the sign-in, the
//! second one the settings, and all others are visitors.

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use base64::{Engine, engine::general_purpose::STANDARD_NO_PAD};
use bytes::Bytes;
use h2::{
    RecvStream, SendStream,
    client::{ResponseFuture, SendRequest},
};
use reqwest::{Method, header::HeaderMap};
use serde_json::{Value, json};
use tokio::{
    net::{TcpListener, TcpStream},
    time::sleep,
};
use tokio_rustls::{
    TlsAcceptor,
    rustls::{ServerConfig, pki_types::PrivateKeyDer},
};

/// Tells the program which kind of request this is.
const KIND: &str = "cf-cloudflared-proxy-connection-upgrade";
const NAME: &str = "h2.cftunnel.com";

/// What Cloudflare answers during sign-in, in its own format, Cap'n Proto. Recorded from
/// `tunnelrpc.NewRegistrationServer` in github.com/cloudflare/cloudflared, version 2026.12.2.
/// Each answer names the number of its question, see `answer_to`.
/// First: "here is the interface for signing in".
const INTERFACE: &str = "000000000b00000000000000010001000300000000000000000000000200010000000000010000000000000000000000000000000000020003000000000000000100000017000000040000000100010001000000000000000000000000000000";
/// Second: "welcome, you are connected at the place `test`".
const WELCOME: &str = "00000000120000000000000001000100030000000000000000000000020001000100000001000000000000000000000000000000000002000400000000000100250000000700000000000000010001000100000000000000000000000100020001000000000000000500000082000000090000002a0000000000000000004000800000000000000174657374000000000000000001000100";
/// Third: "goodbye".
const GOODBYE: &str = "0000000009000000000000000100010003000000000000000000000002000100010000000100000000000000000000000000000000000200fcffffff0000000001000000070000000000000001000100";

/// The kinds of messages the program sends while it signs in and out.
const CALLS: u8 = 2;
const FINISHES: u8 = 4;
const ASKS_FOR_INTERFACE: u8 = 8;

pub struct Edge {
    pub port: u16,
    /// The certificate to trust.
    pub certificate: String,
    state: Arc<State>,
}

#[derive(Default)]
struct State {
    /// The newest connection.
    program: Mutex<Option<SendRequest<Bytes>>>,
    /// The sign-in messages, which hold the account and the tunnel's secret.
    signed_in_with: Mutex<Vec<Vec<u8>>>,
    /// Whoever signs in with this secret is sent away.
    refused: Mutex<Option<Vec<u8>>>,
}

pub struct Answer {
    pub status: u16,
    pub headers: BTreeMap<String, String>,
    pub body: String,
}

impl Edge {
    /// `origin` is where the settings at Cloudflare send all visitors.
    pub async fn start(origin: &str) -> Self {
        let key = rcgen::generate_simple_self_signed([NAME.to_owned()]).unwrap();
        let private = PrivateKeyDer::Pkcs8(key.signing_key.serialize_der().into());
        let provider = Arc::new(tokio_rustls::rustls::crypto::aws_lc_rs::default_provider());
        let mut tls = ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![key.cert.der().clone()], private)
            .unwrap();
        tls.alpn_protocols = vec![b"h2".to_vec()];
        let tls = TlsAcceptor::from(Arc::new(tls));

        let listener = TcpListener::bind("0.0.0.0:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let state = Arc::new(State::default());
        let settings = json!({ "version": 1, "config": { "ingress": [{ "service": origin }] } });
        let shared = state.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let (tls, state, settings) = (tls.clone(), shared.clone(), settings.clone());
                tokio::spawn(async move {
                    if let Err(error) = serve(stream, tls, &state, &settings).await {
                        eprintln!("edge: {error}");
                    }
                });
            }
        });
        Self { port, certificate: key.cert.pem(), state }
    }

    /// Visits a site, as a browser would through Cloudflare.
    pub async fn visit(&self, host: &str, path: &str, headers: &[(&str, &str)]) -> Answer {
        let program = self.connected().await;
        let mut all = vec![("cf-connecting-ip", "203.0.113.7")];
        if !headers.iter().any(|(name, _)| *name == "x-forwarded-proto") {
            all.push(("x-forwarded-proto", "https"));
        }
        all.extend(headers);
        let (answer, _) = ask(program, Method::GET, host, path, &all, true).await.unwrap();
        let answer = answer.await.unwrap();
        let headers = unpack(answer.headers());
        let status = answer.status().as_u16();
        let body = String::from_utf8(read(answer.into_body()).await.unwrap()).unwrap();
        Answer { status, headers, body }
    }

    /// The tunnel says that it is ready a moment before its connection is noted here.
    async fn connected(&self) -> SendRequest<Bytes> {
        for _ in 0..100 {
            let program = self.state.program.lock().unwrap().clone();
            if let Some(program) = program {
                return program;
            }
            sleep(Duration::from_millis(50)).await;
        }
        panic!("no tunnel connected within 5 seconds");
    }

    pub fn signed_in_with(&self, secret: &[u8]) -> bool {
        let messages = self.state.signed_in_with.lock().unwrap();
        messages.iter().any(|message| holds(message, secret))
    }

    /// As if this secret was made invalid at Cloudflare.
    pub fn refuse(&self, secret: Option<&[u8]>) {
        *self.state.refused.lock().unwrap() = secret.map(<[u8]>::to_vec);
    }
}

fn holds(message: &[u8], secret: &[u8]) -> bool {
    message.windows(secret.len()).any(|part| part == secret)
}

type Failure = Box<dyn std::error::Error + Send + Sync>;

async fn serve(
    stream: TcpStream,
    tls: TlsAcceptor,
    state: &State,
    settings: &Value,
) -> Result<(), Failure> {
    let (program, connection) = h2::client::handshake(tls.accept(stream).await?).await?;
    let connection = tokio::spawn(connection);
    // The one before has ended, so no visitor may be sent over it while this one signs in.
    *state.program.lock().unwrap() = None;

    let control = [(KIND, "control-stream")];
    let (answer, mut send) = ask(program.clone(), Method::GET, NAME, "/", &control, false).await?;
    let mut receive = answer.await?.into_body();
    let mut waiting = Vec::new();
    let (mut sign_in, mut has_interface, mut welcomed) = (None, false, false);
    while let Some(part) = receive.data().await {
        let part = part?;
        receive.flow_control().release_capacity(part.len())?;
        waiting.extend_from_slice(&part);
        while let Some(message) = take_message(&mut waiting) {
            match message[16] {
                ASKS_FOR_INTERFACE => send.send_data(hex(INTERFACE), false)?,
                CALLS if sign_in.is_none() => sign_in = Some(message),
                CALLS => {
                    send.send_data(answer_to(&message, GOODBYE), false)?;
                    // Lets the answer arrive before the connection ends.
                    sleep(Duration::from_millis(100)).await;
                    connection.abort();
                    return Ok(());
                }
                FINISHES => has_interface = true,
                _ => {}
            }
            // It may sign in before or after it has taken in the interface. It can miss a welcome
            // that arrives before both.
            let Some(message) = sign_in.as_ref().filter(|_| has_interface && !welcomed) else {
                continue;
            };
            welcomed = true;
            let refused = state.refused.lock().unwrap().clone();
            if refused.is_some_and(|secret| holds(message, &secret)) {
                connection.abort();
                return Ok(());
            }
            state.signed_in_with.lock().unwrap().push(message.clone());
            send.send_data(answer_to(message, WELCOME), false)?;
            send_settings(&program, settings).await?;
            *state.program.lock().unwrap() = Some(program.clone());
        }
    }
    Ok(())
}

async fn send_settings(program: &SendRequest<Bytes>, settings: &Value) -> Result<(), Failure> {
    let update = [(KIND, "update-configuration")];
    let (answer, mut body) = ask(program.clone(), Method::PUT, NAME, "/", &update, false).await?;
    body.send_data(settings.to_string().into(), true)?;
    let said = String::from_utf8(read(answer.await?.into_body()).await?)?;
    assert!(said.contains(r#""lastAppliedVersion":1"#), "settings refused: {said}");
    Ok(())
}

async fn ask(
    program: SendRequest<Bytes>,
    method: Method,
    host: &str,
    path: &str,
    headers: &[(&str, &str)],
    end: bool,
) -> Result<(ResponseFuture, SendStream<Bytes>), Failure> {
    let mut request = http::Request::builder().method(method).uri(format!("https://{host}{path}"));
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    Ok(program.ready().await?.send_request(request.body(())?, end)?)
}

async fn read(mut body: RecvStream) -> Result<Vec<u8>, h2::Error> {
    let mut all = Vec::new();
    while let Some(part) = body.data().await {
        let part = part?;
        body.flow_control().release_capacity(part.len())?;
        all.extend_from_slice(&part);
    }
    Ok(all)
}

/// The site's own headers travel in one header, as `name:value;…` in base64.
fn unpack(headers: &HeaderMap) -> BTreeMap<String, String> {
    let Some(all) = headers.get("cf-cloudflared-response-headers") else { return BTreeMap::new() };
    let text = |part| String::from_utf8(STANDARD_NO_PAD.decode(part).unwrap()).unwrap();
    let pairs = all.to_str().unwrap().split(';').filter_map(|pair| pair.split_once(':'));
    pairs.map(|(name, value)| (text(name).to_lowercase(), text(value))).collect()
}

/// One whole message of one segment: 4 bytes of zeros, its length in words of 8 bytes, the words.
fn take_message(waiting: &mut Vec<u8>) -> Option<Vec<u8>> {
    let words = u32::from_le_bytes(waiting.get(4..8)?.try_into().unwrap()) as usize;
    let size = 8 + words * 8;
    (waiting.len() >= size).then(|| waiting.drain(..size).collect())
}

/// Puts the number of the question into a recorded answer. The program uses a number again once its
/// question is done, so signing in is question 1, or 0 if it was slower than the first answer.
fn answer_to(question: &[u8], answer: &str) -> Bytes {
    let mut answer = hex(answer).to_vec();
    answer[32..36].copy_from_slice(&question[32..36]);
    answer.into()
}

fn hex(text: &str) -> Bytes {
    let digits = |at| u8::from_str_radix(&text[at..at + 2], 16).unwrap();
    (0..text.len()).step_by(2).map(digits).collect()
}
