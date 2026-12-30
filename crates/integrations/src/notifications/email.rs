//! Sends the message as an email through an SMTP server.

use std::{net::IpAddr, time::Duration};

use async_trait::async_trait;
use lettre::{
    AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor,
    message::{Mailbox, header::ContentType},
    transport::smtp::{self, authentication::Credentials},
};
use podnest_core::{Error, OrInternal, Result, Secret};

use super::{Notice, Notifier};
use crate::{Field, Label, Provider, Settings, settings::Read};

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
        // Only to this machine may a password travel without encryption.
        if security == Security::None && login.is_some() && !is_this_machine(&host) {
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
        })
    }

    fn transport(&self) -> Result<AsyncSmtpTransport<Tokio1Executor>> {
        type Transport = AsyncSmtpTransport<Tokio1Executor>;
        let builder = match self.security {
            Security::Starttls => Transport::starttls_relay(&self.host),
            Security::Tls => Transport::relay(&self.host),
            Security::None => Ok(Transport::builder_dangerous(&self.host)),
        };
        let mut builder = builder.map_err(|error| self.failed(&error))?.port(self.port);
        if let Some((username, password)) = &self.login {
            let credentials =
                Credentials::new(username.expose().to_owned(), password.expose().to_owned());
            builder = builder.credentials(credentials);
        }
        Ok(builder.build())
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
            "Email could not be reached. Check the server, the port and the security."
        })
    }
}

#[async_trait]
impl Notifier for Email {
    async fn send(&self, notice: &Notice) -> Result<()> {
        let mut message = Message::builder().from(self.from.clone()).subject(subject(notice));
        for to in &self.to {
            message = message.to(to.clone());
        }
        let message = message.header(ContentType::TEXT_PLAIN).body(body(notice)).internal()?;
        match tokio::time::timeout(TIMEOUT, self.transport()?.send(message)).await {
            Ok(Ok(_)) => Ok(()),
            Ok(Err(error)) => Err(self.failed(&error)),
            Err(_) => Err(Error::conflict("Email did not answer in time.")),
        }
    }
}

fn is_this_machine(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost")
        || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

fn address(field: &str, text: &str) -> Result<Mailbox> {
    text.trim().parse().map_err(|_| {
        Error::invalid(field, "This must be an email address, such as name@example.com.")
    })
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
    use crate::{Settings, open};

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
                    "EHLO" => "250-stand-in\r\n250 AUTH PLAIN",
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
