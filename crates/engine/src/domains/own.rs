//! The names of Podnest itself: whether new ones lead to this server, and asking the server to use
//! them. engine cannot do that itself, because its own container and `web` start again with them.
//! It writes a file next to its socket, as for an update, see install/README.md.

use std::{fs, path::Path};

use podnest_actions::{
    LOCAL_SERVER,
    areas::system::{ChangeOwnDomains, OwnDomains},
};
use podnest_core::{Config, Error, OrInternal, Result};
use podnest_db::queue::JobKind;
use serde::Serialize;
use serde_json::json;
use tokio::time::timeout;

use super::{LOOK_TIMEOUT, Seen, Server, judge};
use crate::{Engine, routes::Tls, work::Handler};

const REQUEST: &str = "domains-request";
const STATUS: &str = "domains-status.json";
/// No app has this name, so its address only leads here if the record is for all names.
const ANY: &str = "podnest-check.";

/// One of the two names, and what the internet says about it.
#[derive(Debug, Serialize)]
pub struct OwnName {
    /// Such as `deploy.example.com` or `*.apps.example.com`.
    pub name: String,
    /// The kind of DNS record, `A` or `AAAA`. Empty if the server's address is not known.
    pub kind: Option<String>,
    /// What the record must say.
    pub value: Option<String>,
    pub ok: bool,
    /// What is wrong, for people.
    pub problem: Option<String>,
}

inventory::submit! {
    Handler {
        kind: JobKind::Update,
        name: ChangeOwnDomains::HANDLER,
        run: |engine, job, _| Box::pin(async move {
            let to: OwnDomains = serde_json::from_value(job.payload["to"].clone()).internal()?;
            let from: OwnDomains = serde_json::from_value(job.payload["from"].clone()).internal()?;
            let result = match in_use(&engine.config, &from) {
                true => ask_the_server(&engine, &to).await,
                // What the person read and agreed to was about others.
                false => Err(Error::conflict(
                    "Nothing was changed, because Podnest got other domains since this was asked \
                     for. Ask again.",
                )),
            };
            if let Err(error) = &result {
                // The dashboard reads how it went there, and not in the job.
                say_failed(&engine, &to, &error.public_message());
            }
            result
        }),
    }
}

/// Looks at both names, the dashboard's first.
pub async fn check(engine: &Engine, names: &OwnDomains) -> Result<Vec<OwnName>> {
    if matches!(engine.tls(LOCAL_SERVER).await?, Tls::Tunnel { .. }) {
        return Err(Error::conflict(format!(
            "Visitors reach this server through a Cloudflare Tunnel, so the domains can only be \
             changed on the server. Run: podnest-admin change-domain --domain {} --apps-domain {}",
            names.dashboard, names.apps
        )));
    }
    let server = Server::find(engine, LOCAL_SERVER, std::iter::empty(), false).await?;
    let any = format!("{ANY}{}", names.apps);
    let (dashboard, apps) = tokio::join!(server.own(&names.dashboard), server.own(&any));
    Ok(vec![dashboard, apps])
}

/// Looks at one other name that is to lead to this server.
pub(crate) async fn check_name(engine: &Engine, host: &str) -> Result<OwnName> {
    Ok(Server::find(engine, LOCAL_SERVER, std::iter::empty(), false).await?.own(host).await)
}

impl Server<'_> {
    async fn own(&self, host: &str) -> OwnName {
        let brought = self.own.iter().any(|own| own.facts.covers(host));
        let addresses = self.addresses_for(host, brought);
        let late = Seen { silent: true, leads: Vec::new() };
        let seen = timeout(LOOK_TIMEOUT, self.see(host, &addresses)).await.unwrap_or(late);
        let (mut ok, mut problem) = judge(host, seen.silent, &seen.leads, &addresses, self.tunnel);
        // Nobody could open the dashboard to read what is wrong.
        ok &= problem.is_none();
        let zerossl_too = self.engine.config.certificate_email.is_some();
        if ok
            && will_be_public(&self.engine.config)
            && !self.engine.outside.dns.allows_certificate(host, zerossl_too).await
        {
            ok = false;
            problem = Some(format!(
                "{host} has a CAA record that does not allow Let's Encrypt, so there would be no \
                 certificate. Add a CAA record with the value 0 issue \"letsencrypt.org\"."
            ));
        }
        let shown = |text: &str| text.replace(ANY, "*.");
        let record = self.record(host);
        let mut parts = record.as_deref().unwrap_or_default().split(' ');
        let (kind, value) = (parts.next(), parts.next_back());
        OwnName {
            name: shown(host),
            kind: kind.filter(|kind| !kind.is_empty()).map(str::to_owned),
            value: value.map(str::to_owned),
            ok,
            problem: problem.map(|text| shown(&text)),
        }
    }
}

/// A free address may have got no real certificate. `podnest-admin` tries again with other names.
fn will_be_public(config: &Config) -> bool {
    let free = |name: &String| name.ends_with(".sslip.io");
    !config.tls_internal || config.dashboard_domain.as_ref().is_some_and(free)
}

fn in_use(config: &Config, names: &OwnDomains) -> bool {
    config.dashboard_domain.as_ref() == Some(&names.dashboard)
        && config.apps_domain.as_ref() == Some(&names.apps)
}

async fn ask_the_server(engine: &Engine, to: &OwnDomains) -> Result<()> {
    // Time went by since the person looked, and an AI or a script may not have looked at all.
    let problems: Vec<_> =
        check(engine, to).await?.into_iter().filter_map(|name| name.problem).collect();
    if !problems.is_empty() {
        return Err(Error::conflict(format!("Nothing was changed. {}", problems.join(" "))));
    }
    // The server reacts as soon as the file is there, so it must be complete by then.
    put(engine, REQUEST, &format!("{}\n{}\n", to.dashboard, to.apps)).map_err(|error| {
        tracing::error!("could not ask for other domains: {error}");
        Error::conflict(
            "Podnest could not ask the server. Run \"podnest-admin change-domain\" there.",
        )
    })
}

/// In the form in which the server answers too.
fn say_failed(engine: &Engine, to: &OwnDomains, message: &str) {
    let at = engine.cx.clock.now_ms() / 1000;
    let status = json!({ "state": "failed", "tried": to.dashboard, "message": message, "at": at });
    if let Err(error) = put(engine, STATUS, &status.to_string()) {
        tracing::error!("could not say why the domains stay: {error}");
    }
}

fn put(engine: &Engine, name: &str, text: &str) -> std::io::Result<()> {
    let folder = engine.config.engine_socket.parent().unwrap_or(Path::new(""));
    let new = folder.join(format!(".{name}"));
    fs::write(&new, text)?;
    fs::rename(&new, folder.join(name))
}
