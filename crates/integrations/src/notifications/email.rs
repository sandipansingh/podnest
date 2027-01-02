//! Sends the message as an email through an SMTP server.

use std::{
    net::{IpAddr, SocketAddr},
    time::Duration,
};

use async_trait::async_trait;
use lettre::{
    Message,
    message::{Mailbox, header::ContentType},
    transport::smtp::{
        self,
        authentication::{Credentials, DEFAULT_MECHANISMS},
        client::{AsyncSmtpConnection, TlsParameters},
        extension::ClientId,
    },
};
use podnest_core::{Error, OrInternal, Result, Secret, new_id};
use url::Host;

use super::{Notice, Notifier};
use crate::{Field, Label, Provider, Settings, network::Reach, settings::Read};

inventory::submit! {
    Provider::<dyn Notifier> {
        id: "email",
        name: "Email",
        label: Label::Experimental,
        fields: &[
            Field::text("host", "Server", "The SMTP server, such as smtp.example.com."),
            Field::text(
                "port",
                "Port",
                "Leave empty for the usual one: 587 with starttls, 465 with tls, 25 with none.",
            )
            .optional(),
            Field::text(
                "security",
                "Security",
                "starttls, tls or none. Leave empty for starttls, or for tls on port 465.",
            )
            .optional(),
            Field::text("username", "User name", "Leave empty if the server needs no sign-in.")
                .optional(),
            Field::secret("password", "Password", "The password or app password of that user.")
                .optional(),
            Field::text("from", "From", "Such as Podnest <podnest@example.com>."),
            Field::text("to", "To", "One address, or several with commas between them."),
        ],
        open: |settings| Ok(Box::new(Email::new(settings)?)),
    }
}

const UNREACHABLE: &str =
    "Email could not be reached. Check the server, the port and the security.";
/// For the whole conversation with the server.
const TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, PartialEq)]
enum Security {
    Starttls,
    Tls,
    None,
}

struct Email {
    host: String,
    port: u16,
    security: Security,
    login: Option<(Secret, Secret)>,
    from: Mailbox,
    to: Vec<Mailbox>,
    reach: Reach,
}

impl Email {
    fn new(settings: Settings) -> Result<Self> {
        let host = settings.need("host")?.expose().trim().to_owned();
        if host.contains(['/', '@']) || host.contains(char::is_whitespace) {
            return Err(Error::invalid("host", "Enter only the server's name or IP address."));
        }
        let port =
            match settings.optional("port") {
                Some(port) => Some(
                    port.expose().trim().parse::<u16>().ok().filter(|port| *port > 0).ok_or_else(
                        || Error::invalid("port", "This must be a number up to 65535."),
                    )?,
                ),
                None => None,
            };
        let security = settings.optional("security");
        let security = match security.as_ref().map(|s| s.expose().trim().to_ascii_lowercase()) {
            None if port == Some(465) => Security::Tls,
            None => Security::Starttls,
            Some(s) if s == "starttls" => Security::Starttls,
            Some(s) if s == "tls" => Security::Tls,
            Some(s) if s == "none" => Security::None,
            Some(_) => {
                return Err(Error::invalid("security", "This must be starttls, tls or none."));
            }
        };
        let login = match (settings.optional("username"), settings.optional("password")) {
            (Some(username), Some(password)) => Some((username, password)),
            (None, None) => None,
            (Some(_), None) => {
                return Err(Error::invalid("password", "Enter the password of this user."));
            }
            (None, Some(_)) => {
                return Err(Error::invalid("username", "Enter the user of this password."));
            }
        };
        // Only a stand-in in a test may get a password without encryption.
        let is_stand_in = || host.parse().is_ok_and(|ip| settings.reach.allows_this_machine(ip));
        if security == Security::None && login.is_some() && !is_stand_in() {
            return Err(Error::invalid(
                "security",
                "Podnest does not send a password without encryption. Choose starttls or tls.",
            ));
        }
        Ok(Self {
            port: port.unwrap_or(match security {
                Security::Starttls => 587,
                Security::Tls => 465,
                Security::None => 25,
            }),
            host,
            security,
            login,
            from: address("from", settings.need("from")?.expose())?,
            to: recipients(&settings)?,
            reach: settings.reach,
        })
    }

    async fn deliver(&self, message: &Message) -> Result<()> {
        let addresses = self.reach.addresses(&self.host, self.port).await.map_err(|error| {
            error.refusal("Email").unwrap_or_else(|| Error::conflict(UNREACHABLE))
        })?;
        self.converse(&addresses, message).await.map_err(|error| self.failed(&error))
    }

    /// What lettre's `AsyncSmtpTransport` does, but that one looks up the name by itself. Here the
    /// name is only what the certificate must say.
    async fn converse(
        &self,
        addresses: &[SocketAddr],
        message: &Message,
    ) -> Result<(), smtp::Error> {
        let tls = || TlsParameters::new(self.host.clone());
        let from_the_start = if self.security == Security::Tls { Some(tls()?) } else { None };
        let hello = sender_name(&self.from);
        let mut server =
            AsyncSmtpConnection::connect_tokio1(addresses, None, &hello, from_the_start, None)
                .await?;
        if self.security == Security::Starttls {
            server.starttls(tls()?, &hello).await?;
        }
        if let Some((username, password)) = &self.login {
            let login =
                Credentials::new(username.expose().to_owned(), password.expose().to_owned());
            server.auth(DEFAULT_MECHANISMS, &login).await?;
        }
        server.send(message.envelope(), &message.formatted()).await?;
        // The server has the message, so it does not matter how this ends.
        server.quit().await.ok();
        Ok(())
    }

    /// An error that a person can read, without the sign-in details.
    fn failed(&self, error: &smtp::Error) -> Error {
        if let Some(code) = error.status() {
            if matches!(u16::from(code), 530 | 534 | 535) {
                return Error::invalid(
                    "connection",
                    "Email refused the sign-in details. Check that they are right and allow this.",
                );
            }
            let mut words = std::error::Error::source(error).map(ToString::to_string);
            if let (Some(words), Some((username, password))) = (&mut words, &self.login) {
                // The password first, in case the user name is a part of it.
                for secret in [password, username] {
                    *words = words.replace(secret.expose(), "***");
                }
            }
            if !self.reach.first_team {
                return Error::conflict(format!("Email answered with the error {code}."));
            }
            let words: String = words.unwrap_or_default().chars().take(300).collect();
            return Error::conflict(format!("Email answered: {code} {words}"));
        }
        Error::conflict(if error.is_timeout() {
            "Email did not answer in time."
        } else if error.is_tls() {
            "Email could not set up an encrypted connection. Check the port and the security."
        } else if error.is_client() {
            "Email could not use this server. Check the security setting."
        } else {
            UNREACHABLE
        })
    }
}

#[async_trait]
impl Notifier for Email {
    async fn send(&self, notice: &Notice) -> Result<()> {
        let id = format!("<{}@{}>", new_id("mail"), sender_name(&self.from));
        let mut message = Message::builder()
            .message_id(Some(id))
            .from(self.from.clone())
            .subject(subject(notice));
        for to in &self.to {
            message = message.to(to.clone());
        }
        let message = message.header(ContentType::TEXT_PLAIN).body(body(notice)).internal()?;
        match tokio::time::timeout(TIMEOUT, self.deliver(&message)).await {
            Ok(result) => result,
            Err(_) => Err(Error::conflict("Email did not answer in time.")),
        }
    }
}

fn address(field: &str, text: &str) -> Result<Mailbox> {
    text.trim().parse().map_err(|_| {
        Error::invalid(field, "This must be an email address, such as name@example.com.")
    })
}

/// Who Podnest says it is: the domain of the sender, in plain ASCII. The name of this machine is only
/// a container's ID, and some mail servers refuse that.
fn sender_name(from: &Mailbox) -> ClientId {
    let domain = from.email.domain();
    // An address can also end in an IP address, such as [192.0.2.7] or [IPv6:2001:db8::7].
    let ip = domain.trim_start_matches('[').trim_end_matches(']');
    match ip.strip_prefix("IPv6:").unwrap_or(ip).parse() {
        Ok(IpAddr::V4(ip)) => ClientId::Ipv4(ip),
        Ok(IpAddr::V6(ip)) => ClientId::Ipv6(ip),
        Err(_) => ClientId::Domain(
            Host::parse(domain).map_or_else(|_| domain.to_owned(), |host| host.to_string()),
        ),
    }
}

/// The addresses in the field `to`.
pub(super) fn recipients(settings: &Settings) -> Result<Vec<Mailbox>> {
    let to = settings.need("to")?;
    let to: Vec<_> = to
        .expose()
        .split(',')
        .filter(|part| !part.trim().is_empty())
        .map(|part| address("to", part))
        .collect::<Result<_>>()?;
    if to.is_empty() {
        return Err(Error::invalid("to", "Enter at least one email address."));
    }
    Ok(to)
}

/// The title as one short line, so that it cannot add headers of its own.
pub(super) fn subject(notice: &Notice) -> String {
    let line: String =
        notice.title.chars().map(|c| if c.is_control() { ' ' } else { c }).take(200).collect();
    line.trim().to_owned()
}

/// The text, the facts and the link, as plain text. Only a very long text is cut.
pub(super) fn body(notice: &Notice) -> String {
    let text: String = notice.text.chars().take(50_000).collect();
    let facts: Vec<_> =
        notice.facts.iter().take(50).map(|fact| format!("{}: {}", fact.name, fact.value)).collect();
    let parts = [text, facts.join("\n"), notice.url.clone().unwrap_or_default()];
    let body: Vec<_> = parts.into_iter().filter(|part| !part.is_empty()).collect();
    if body.is_empty() { subject(notice) } else { body.join("\n\n") }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use podnest_core::Secret;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::TcpListener;

    use super::super::{Notifier, sample};
    use crate::{Settings, open, open_with};

    /// A mail server for one message. It keeps what it was sent.
    async fn stand_in(sign_in: &'static str) -> (u16, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let lines = Arc::new(Mutex::new(Vec::new()));
        let heard = lines.clone();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let (read, mut write) = socket.split();
            let mut read = BufReader::new(read).lines();
            write.write_all(b"220 stand-in\r\n").await.unwrap();
            let mut in_message = false;
            while let Ok(Some(line)) = read.next_line().await {
                heard.lock().unwrap().push(line.clone());
                let answer = match line.split(' ').next().unwrap_or_default() {
                    "." if in_message => {
                        in_message = false;
                        "250 kept"
                    }
                    _ if in_message => continue,
                    "EHLO" => "250-stand-in\r\n250-SMTPUTF8\r\n250-8BITMIME\r\n250 AUTH PLAIN",
                    "AUTH" => sign_in,
                    "DATA" => {
                        in_message = true;
                        "354 go on"
                    }
                    "QUIT" => "221 bye",
                    _ => "250 ok",
                };
                write.write_all(format!("{answer}\r\n").as_bytes()).await.unwrap();
            }
        });
        (port, lines)
    }

    fn settings(changes: &[(&str, &str)]) -> Settings {
        let mut settings: Settings = [
            ("host", "127.0.0.1"),
            ("security", "none"),
            ("from", "Podnest <podnest@example.com>"),
            ("to", "ops@example.com, Dev <dev@example.com>"),
        ]
        .into_iter()
        .map(|(id, value)| (id.to_owned(), Secret::from(value)))
        .collect();
        for (id, value) in changes {
            settings.insert((*id).to_owned(), Secret::from(*value));
        }
        settings
    }

    fn email(port: u16, changes: &[(&str, &str)]) -> Box<dyn Notifier> {
        let mut settings = settings(changes);
        settings.insert("port".into(), Secret::from(port.to_string()));
        open("email", settings).unwrap()
    }

    #[tokio::test]
    async fn email_works_against_a_stand_in() {
        let (port, lines) = stand_in("235 welcome").await;
        let notifier = email(port, &[("username", "bot"), ("password", "hunter2")]);
        notifier.send(&sample()).await.unwrap();

        let lines = lines.lock().unwrap().join("\n");
        for expected in [
            "AUTH PLAIN AGJvdABodW50ZXIy",
            "MAIL FROM:<podnest@example.com>",
            "RCPT TO:<ops@example.com>",
            "RCPT TO:<dev@example.com>",
            "Subject: my-shop did not deploy",
            "Content-Type: text/plain; charset=utf-8",
            "Fix <cart> & \"checkout\"",
            "The app never opened its port.",
            "Branch: main",
            "https://deploy.example.com/deploys/dpl_1",
        ] {
            assert!(lines.contains(expected), "{expected} is missing in:\n{lines}");
        }
    }

    #[tokio::test]
    async fn the_greeting_and_the_message_id_name_the_senders_domain() {
        let long = format!("{}.{}.example.com", "a".repeat(60), "b".repeat(60));
        for (from, name) in [
            ("Podnest <podnest@example.com>", "example.com"),
            // Greetings and IDs are plain ASCII, whatever the address looks like.
            ("podnest@b\u{fc}cher.example", "xn--bcher-kva.example"),
            ("podnest@192.0.2.7", "[192.0.2.7]"),
            ("podnest@[192.0.2.7]", "[192.0.2.7]"),
            ("podnest@[IPv6:2001:db8::7]", "[IPv6:2001:db8::7]"),
            (&format!("podnest@{long}"), &long),
        ] {
            let mut ids = Vec::new();
            for _ in 0..2 {
                let (port, lines) = stand_in("235 welcome").await;
                email(port, &[("from", from)]).send(&sample()).await.unwrap();
                let lines = lines.lock().unwrap();
                assert_eq!(lines[0], format!("EHLO {name}"), "{from}");
                let found: Vec<_> =
                    lines.iter().filter_map(|line| line.strip_prefix("Message-ID: ")).collect();
                let [id] = found[..] else { panic!("{from}: {lines:?}") };
                assert!(id.starts_with('<') && id.ends_with(&format!("@{name}>")), "{from}: {id}");
                ids.push(id.to_owned());
            }
            assert_ne!(ids[0], ids[1], "every email has an ID of its own");
        }
    }

    #[tokio::test]
    async fn email_explains_a_refused_sign_in() {
        let (port, _) = stand_in("535 5.7.8 wrong password hunter2").await;
        let notifier = email(port, &[("username", "bot"), ("password", "hunter2")]);
        let error = notifier.send(&sample()).await.unwrap_err();
        assert_eq!(error.code(), "invalid");
        assert!(error.public_message().contains("Email"), "{error}");
        assert!(!format!("{error:?}").contains("hunter2"), "{error:?}");
    }

    #[tokio::test]
    async fn email_passes_on_the_servers_words_without_secrets() {
        let (port, _) = stand_in("554 5.7.1 hunter2 is not allowed to relay").await;
        let notifier = email(port, &[("username", "bot"), ("password", "hunter2")]);
        let error = notifier.send(&sample()).await.unwrap_err();
        assert!(error.public_message().contains("*** is not allowed to relay"), "{error}");
        assert!(!format!("{error:?}").contains("hunter2"), "{error:?}");
    }

    #[tokio::test]
    async fn an_unreachable_server_and_a_missing_encryption_are_explained() {
        let error = email(1, &[]).send(&sample()).await.unwrap_err();
        assert!(error.public_message().contains("could not be reached"), "{error}");
        // The stand-in offers no STARTTLS, so nothing may be sent.
        let (port, lines) = stand_in("235 welcome").await;
        let error = email(port, &[("security", "starttls")]).send(&sample()).await.unwrap_err();
        assert!(error.public_message().contains("Email"), "{error}");
        assert!(!lines.lock().unwrap().iter().any(|line| line.starts_with("MAIL")));
        // Encryption from the start, against a server that does not speak it.
        let (port, _) = stand_in("235 welcome").await;
        let error = email(port, &[("security", "tls")]).send(&sample()).await.unwrap_err();
        assert!(error.public_message().contains("security"), "{error}");
    }

    #[tokio::test]
    async fn a_title_cannot_add_headers_and_long_texts_are_cut() {
        let (port, lines) = stand_in("235 welcome").await;
        let mut notice = sample();
        notice.title = format!("shop\r\nBcc: thief@example.com {}", "x".repeat(2_000));
        notice.text = "y".repeat(500_000);
        email(port, &[]).send(&notice).await.unwrap();

        let lines = lines.lock().unwrap();
        assert!(!lines.iter().any(|line| line.starts_with("Bcc:")), "{lines:?}");
        assert!(lines.iter().map(String::len).sum::<usize>() < 80_000);
        assert!(lines.iter().any(|line| line.contains("deploys/dpl_1")));
    }

    #[tokio::test]
    async fn this_server_gets_no_mail() {
        let (port, lines) = stand_in("235 welcome").await;
        for host in ["127.0.0.1", "localhost", "127.1", "::1", "::ffff:127.0.0.1", "0.0.0.0"] {
            let port = port.to_string();
            let settings = settings(&[("host", host), ("port", &port)]).real(true);
            let email = open::<dyn Notifier>("email", settings).unwrap();
            let error = email.send(&sample()).await.unwrap_err();
            assert!(error.public_message().contains("itself"), "{host}: {error}");
        }
        assert!(lines.lock().unwrap().is_empty());

        let settings = settings(&[("host", "10.0.0.5")]).real(false);
        let error = open::<dyn Notifier>("email", settings).unwrap().send(&sample()).await;
        let error = error.unwrap_err();
        assert!(error.public_message().contains("private network"), "{error}");

        // Outside of tests, no password travels without encryption at all.
        let login = settings_with_login().real(true);
        let error = open::<dyn Notifier>("email", login).err().unwrap();
        assert!(error.public_message().contains("without encryption"), "{error}");
    }

    fn settings_with_login() -> Settings {
        settings(&[("username", "bot"), ("password", "hunter2")])
    }

    #[tokio::test]
    async fn other_teams_do_not_see_what_the_mail_server_said() {
        let (port, _) = stand_in("554 5.7.1 inside").await;
        let mut settings = settings_with_login();
        settings.insert("port".into(), Secret::from(port.to_string()));
        let email = open_with::<dyn Notifier>("email", settings, false).unwrap();
        let error = email.send(&sample()).await.unwrap_err();
        assert!(error.public_message().contains("554"), "{error}");
        assert!(!format!("{error:?}").contains("inside"), "{error:?}");
    }

    #[test]
    fn settings_that_cannot_work_are_named() {
        for (field, changes) in [
            ("host", &[("host", "smtp://mail.example.com")][..]),
            ("port", &[("port", "lots")]),
            ("security", &[("security", "maybe")]),
            ("password", &[("username", "bot")]),
            ("username", &[("password", "hunter2")]),
            ("from", &[("from", "nobody")]),
            ("to", &[("to", "ops@example.com, nobody")]),
            ("to", &[("to", " , ")]),
            // A password would travel where others can read it.
            (
                "security",
                &[("host", "mail.example.com"), ("username", "bot"), ("password", "hunter2")],
            ),
        ] {
            let error = open::<dyn Notifier>("email", settings(changes)).err().unwrap();
            assert!(
                matches!(&error, podnest_core::Error::Invalid { field: f, .. } if f == field),
                "{changes:?}: {error}"
            );
            assert!(!format!("{error:?}").contains("hunter2"), "{error:?}");
        }
    }
}
