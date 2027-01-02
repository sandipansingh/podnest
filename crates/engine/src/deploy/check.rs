//! Waits until a new container works, and explains why if it does not. A website has to answer. An
//! app that opens no port has to keep running.

use std::time::Duration;

use futures_util::future::join_all;
use podnest_actions::areas::services::{AppSettings, Reach};
use podnest_core::{Error, Result};
use podnest_db::entities::deploys;
use tokio::time::{Instant, sleep};

use super::copies;
use crate::{
    Engine,
    host::{ContainerState, ExecOutput, Host, KILLED, logs::newest_lines},
};

const LOOK_EVERY: Duration = Duration::from_millis(250);
/// Some apps crash until their database is ready.
const CRASHES_ALLOWED: u32 = 3;
/// How the reason begins if a new version does not keep running.
pub(super) const CRASHED: &str = "The app stopped right after it started";
const LAST_LINES: usize = 10;
/// An app without a port works if it ran for this long without a break.
const STEADY: Duration = Duration::from_secs(10);

/// Asks for a page again and again until the answer is below 500 or the time is over. Prints the
/// last status, then what the container listens on. The address is not 127.0.0.1, because visitors
/// do not come from there. With a fourth value, an open port is enough if it does not speak HTTP.
/// If that value is `guess`, it also says whether the port answers with something else.
pub(crate) const SCRIPT: &str = r#"
port=$1 path=$2 end=$(($(date +%s) + $3)) status=
ip=$(ip -4 -o addr show eth0 | awk '{ sub("/.*", "", $4); print $4; exit }')
while :; do
  answer=$(timeout 10 wget -S -O /dev/null "http://$ip:$port$path" 2>&1 |
    sed -n 's|^ *HTTP/[0-9.]* \([0-9][0-9]*\).*|\1|p' | head -n 1)
  [ -z "$answer" ] || status=$answer
  if [ -n "$answer" ] && [ "$answer" -lt 500 ]; then break; fi
  if [ -z "$status" ] && [ -n "$4" ] && nc -z -w 5 "$ip" "$port"; then break; fi
  [ "$(date +%s)" -lt "$end" ] || break
  sleep 0.3
done
if [ "$4" = guess ] && [ -z "$status" ]; then
  said=$(printf 'GET %s HTTP/1.0\r\n\r\n' "$path" | timeout 5 nc -w 3 "$ip" "$port" 2>/dev/null |
    head -c 5 | tr '\000' 0)
  case "$said" in "" | HTTP/) ;; *) echo other ;; esac
fi
echo "status $status"
cat /proc/net/tcp /proc/net/tcp6 2>/dev/null
"#;

/// Runs a script beside a container, which asks it for a page with `wget`. The script is the third
/// part of the command. An app that speaks only HTTPS is asked over HTTPS.
pub(crate) async fn ask_beside(
    host: &dyn Host,
    container: &str,
    https: bool,
    command: &[String],
) -> Result<ExecOutput> {
    if !https {
        return host.run_beside(container, command).await;
    }
    let mut command = command.to_vec();
    if let Some(script) = command.get_mut(2) {
        *script = over_https(script);
    }
    host.run_beside_with_https(container, &command).await
}

fn over_https(script: &str) -> String {
    script.replace("wget ", "wget --no-check-certificate ").replace("http://", "https://")
}

/// Says hello in HTTP/2 without TLS, again and again until the app does the same or the time is over.
/// Prints what `SCRIPT` prints, with the status 200 for a yes. The app's first words are always a
/// frame of the kind 4, after three bytes with its length. Nobody asks for a page, because a gRPC
/// server has none.
pub(crate) const GRPC_SCRIPT: &str = r#"
port=$1 end=$(($(date +%s) + $2)) status=
ip=$(ip -4 -o addr show eth0 | awk '{ sub("/.*", "", $4); print $4; exit }')
hello() {
  printf 'PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n\000\000\000\004\000\000\000\000\000'
  sleep 1
}
while :; do
  kind=$(hello | timeout 5 nc "$ip" "$port" 2>/dev/null | head -c 4 | od -An -tx1)
  case $kind in *' 04') status=200; break;; esac
  [ "$(date +%s)" -lt "$end" ] || break
  sleep 0.3
done
echo "status $status"
cat /proc/net/tcp /proc/net/tcp6 2>/dev/null
"#;

/// Looks at the first copy. Fails with the reason a person should read.
pub async fn check(host: &dyn Host, row: &deploys::Model) -> Result<()> {
    check_one(host, row, &row.id).await
}

/// Looks at all copies that have to run.
pub(crate) async fn check_wanted(
    engine: &Engine,
    host: &dyn Host,
    row: &deploys::Model,
) -> Result<()> {
    check_all(host, row, &copies::wanted(engine, row).await?).await
}

/// Looks at several copies at the same time.
pub(crate) async fn check_all(
    host: &dyn Host,
    row: &deploys::Model,
    names: &[String],
) -> Result<()> {
    let checks = names.iter().map(async |name| {
        let result = check_one(host, row, name).await;
        let Some(copy) = name.strip_prefix(&format!("{}-", row.id)) else { return result };
        result.map_err(|error| match error {
            Error::Internal(_) => error,
            error => Error::conflict(format!("Copy {copy}: {}", error.public_message())),
        })
    });
    join_all(checks).await.into_iter().collect()
}

async fn check_one(host: &dyn Host, row: &deploys::Model, name: &str) -> Result<()> {
    let settings = AppSettings::read(&row.settings.0)?;
    if settings.reach == Reach::Nobody {
        return keeps_running(host, name, &settings).await;
    }
    let port = super::port(row);
    let end = Instant::now() + Duration::from_secs(settings.health_timeout_seconds.into());
    let mut problem = None;
    loop {
        let gone = || Error::conflict("The container of the new version is gone.");
        let state = host.state(name).await?.ok_or_else(gone)?;
        let over = Instant::now() >= end;
        if state.out_of_memory || state.restarts >= CRASHES_ALLOWED || (over && crashed(&state)) {
            return Err(explain_crash(host, &state, settings.memory_mb).await);
        }
        if over {
            return Err(
                problem.unwrap_or_else(|| Error::conflict("The app did not start in time."))
            );
        }
        if !state.running {
            sleep(LOOK_EVERY).await;
            continue;
        }
        let left = (end - Instant::now()).as_secs().max(1);
        let (port_text, left) = (port.to_string(), left.to_string());
        let mut command = match settings.grpc {
            true => vec!["sh", "-c", GRPC_SCRIPT, "sh", &port_text, &left],
            false => vec!["sh", "-c", SCRIPT, "sh", &port_text, &settings.health_path, &left],
        };
        if settings.reach == Reach::Private && !settings.grpc {
            command.push("open");
        }
        let command: Vec<String> = command.into_iter().map(str::to_owned).collect();
        // The app may crash at any time, and then its network is gone.
        let crashes = async {
            loop {
                sleep(LOOK_EVERY).await;
                match host.state(name).await {
                    Ok(Some(now)) if now.running && now.restarts == state.restarts => {}
                    _ => return,
                }
            }
        };
        let asked = tokio::select! {
            asked = ask_beside(host, name, settings.https_inside, &command) => asked,
            () = crashes => continue,
        };
        match asked {
            Ok(output) => {
                let seen = Seen::read(&String::from_utf8_lossy(&output.out));
                match seen.problem(port, &settings) {
                    None => return Ok(()),
                    Some(found) => problem = Some(Error::conflict(found)),
                }
            }
            Err(error) => {
                problem = Some(error);
                sleep(LOOK_EVERY).await;
            }
        }
    }
}

async fn keeps_running(host: &dyn Host, name: &str, settings: &AppSettings) -> Result<()> {
    let wanted = Duration::from_secs(settings.health_timeout_seconds.into());
    let end = Instant::now() + wanted.max(STEADY * 2);
    // Since when, and how often it had crashed by then.
    let mut steady: Option<(Instant, u32)> = None;
    loop {
        let gone = || Error::conflict("The container of the new version is gone.");
        let state = host.state(name).await?.ok_or_else(gone)?;
        let runs = state.running && !state.restarting;
        steady = steady.filter(|(_, crashes)| runs && *crashes == state.restarts);
        if runs {
            let (since, _) = steady.get_or_insert((Instant::now(), state.restarts));
            if since.elapsed() >= STEADY {
                return Ok(());
            }
        }
        if state.out_of_memory || state.restarts >= CRASHES_ALLOWED || Instant::now() >= end {
            let error = explain_crash(host, &state, settings.memory_mb).await;
            let ended = host.state(name).await?.is_some_and(|now| now.exit_code == Some(0));
            return Err(if ended && !state.out_of_memory {
                Error::conflict(format!(
                    "{} An app without a port must keep running. Use a scheduled job for something \
                     that ends.",
                    error.public_message()
                ))
            } else {
                error
            });
        }
        sleep(LOOK_EVERY).await;
    }
}

fn crashed(state: &ContainerState) -> bool {
    state.restarts > 0 || !state.running
}

pub(crate) async fn explain_crash(
    host: &dyn Host,
    state: &ContainerState,
    memory_mb: u64,
) -> Error {
    if state.out_of_memory {
        return Error::conflict(format!(
            "The app used more than its {memory_mb} MB of memory. Raise the limit in its settings."
        ));
    }
    // Docker may have started it again already, and then the code is known at its next end.
    let mut code = state.exit_code;
    for _ in 0..20 {
        if code.is_some() {
            break;
        }
        sleep(LOOK_EVERY / 2).await;
        code = host.state(&state.id).await.ok().flatten().and_then(|now| now.exit_code);
    }
    let killed = code == Some(KILLED);
    let code = code.map_or_else(String::new, |code| format!(" with exit code {code}"));
    let mut reason = format!("{CRASHED}{code}.");
    if killed {
        // Docker does not always say why.
        reason.push_str(&format!(
            " It was killed, most likely because it used more than its {memory_mb} MB of memory. \
             You can raise the limit in its settings."
        ));
    }
    let lines = newest_lines(host, &state.id, LAST_LINES).await;
    if !lines.is_empty() {
        reason.push_str(" Its last lines:");
        for line in &lines {
            reason.push('\n');
            reason.extend(line.text.chars().take(500));
        }
    }
    Error::conflict(reason)
}

/// What the script printed.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Seen {
    /// The port answered, but not in HTTP.
    pub is_other: bool,
    pub status: Option<u16>,
    /// Open to visitors.
    pub open: Vec<u16>,
    /// Open only inside the container.
    pub inside: Vec<u16>,
}

impl Seen {
    pub fn read(text: &str) -> Self {
        let mut seen = Self::default();
        for line in text.lines() {
            if line == "other" {
                seen.is_other = true;
                continue;
            }
            if let Some(status) = line.strip_prefix("status ") {
                seen.status = status.trim().parse().ok();
                continue;
            }
            // `sl local_address remote_address st …`, where the state 0A means "listens".
            let mut parts = line.split_whitespace().skip(1);
            let (Some(local), Some("0A")) = (parts.next(), parts.nth(1)) else { continue };
            let Some((address, port)) = local.split_once(':') else { continue };
            let Ok(port) = u16::from_str_radix(port, 16) else { continue };
            // Numbers are written with the last byte first, so 127.0.0.1 is 0100007F.
            let own = match address.len() {
                8 => address.ends_with("7F"),
                _ => address == "00000000000000000000000001000000",
            };
            // Docker's own name server.
            if address == "0B00007F" {
                continue;
            }
            let list = if own { &mut seen.inside } else { &mut seen.open };
            if !list.contains(&port) {
                list.push(port);
            }
        }
        seen
    }

    /// `None` means that the app works.
    fn problem(&self, port: u16, settings: &AppSettings) -> Option<String> {
        let path = &settings.health_path;
        let seconds = settings.health_timeout_seconds;
        if settings.grpc && self.status.is_none() && self.open.contains(&port) {
            return Some(format!(
                "The app opened port {port}, but does not speak HTTP/2 without TLS there, as gRPC \
                 needs it. Switch gRPC off in its settings if it is a normal website."
            ));
        }
        if settings.reach == Reach::Private && self.status.is_none() && self.open.contains(&port) {
            return None;
        }
        if let Some(status) = self.status {
            return (status >= 500).then(|| {
                format!("The app answered {path} with the error {status} for {seconds} seconds.")
            });
        }
        let set = format!("PORT was {port}");
        Some(if self.open.contains(&port) {
            format!("The app opened port {port}, but did not answer {path} in {seconds} seconds.")
        } else if self.inside.contains(&port) {
            format!(
                "The app listens only on 127.0.0.1, where visitors cannot reach it. Make it listen \
                 on 0.0.0.0, port {port}."
            )
        } else if let Some(other) = self.open.first().or(self.inside.first()) {
            format!(
                "The app listens on port {other}, but {set}. Make it use PORT, or change the port \
                 in its settings to {other}."
            )
        } else {
            format!(
                "The app did not open a port in {seconds} seconds. It must listen on the port in \
                 PORT. {set}."
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TABLE: &str = "status \n  sl  local_address rem_address   st tx_queue\n   \
        0: 0100007F:1F90 00000000:0000 0A 00000000:00000000\n   \
        1: 0B00007F:9C4D 00000000:0000 0A 00000000:00000000\n   \
        2: 050011AC:C350 0A0011AC:1538 01 00000000:00000000\n   \
        0: 00000000000000000000000000000000:270F 00000000000000000000000000000000:0000 0A 0\n   \
        1: 00000000000000000000000001000000:0050 00000000000000000000000000000000:0000 0A 0\n";

    #[test]
    fn the_script_also_asks_over_https() {
        let asked = over_https(SCRIPT);
        assert!(
            asked.contains("wget --no-check-certificate -S -O /dev/null \"https://$ip:$port$path")
        );
        assert!(!asked.contains("http://"));
    }

    #[test]
    fn finds_what_an_app_listens_on() {
        let seen = Seen { is_other: false, status: None, open: vec![9999], inside: vec![8080, 80] };
        assert_eq!(Seen::read(TABLE), seen);
        assert_eq!(Seen::read("status 404\n").status, Some(404));
    }

    #[test]
    fn explains_what_is_wrong() {
        let settings = AppSettings::default();
        let problem = |seen: Seen| seen.problem(8080, &settings);
        let with = |status| Seen { status: Some(status), ..Default::default() };
        assert_eq!(problem(with(404)), None);
        assert!(problem(with(503)).unwrap().contains("503"));
        assert!(problem(Seen::read(TABLE)).unwrap().contains("0.0.0.0"));
        let open = |port| Seen { open: vec![port], ..Default::default() };
        assert!(problem(open(8080)).unwrap().contains("did not answer"));
        assert!(problem(open(9999)).unwrap().contains("9999, but PORT was 8080"));
        assert!(problem(Seen::default()).unwrap().contains("did not open"));
    }

    #[test]
    fn an_app_with_grpc_has_to_speak_it() {
        let settings = AppSettings { grpc: true, reach: Reach::Private, ..AppSettings::default() };
        let open = Seen { open: vec![8080], ..Default::default() };
        assert!(open.problem(8080, &settings).unwrap().contains("HTTP/2"));
        assert_eq!(Seen { status: Some(200), ..open }.problem(8080, &settings), None);
    }

    #[test]
    fn an_app_for_other_apps_needs_no_http() {
        let settings = AppSettings { reach: Reach::Private, ..AppSettings::default() };
        let open = Seen { open: vec![8080], ..Default::default() };
        assert_eq!(open.problem(8080, &settings), None);
        assert!(Seen { status: Some(500), ..open }.problem(8080, &settings).is_some());
        assert!(Seen::read(TABLE).problem(8080, &settings).unwrap().contains("0.0.0.0"));
    }
}
