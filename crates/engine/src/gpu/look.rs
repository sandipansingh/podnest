//! Which NVIDIA cards a server has, and whether its Docker can give them to an app.
//!
//! Every container may read what the kernel says about cards and their driver, so a small one
//! without any right is enough. Only if there is a card, a second one asks Docker for all cards.

use std::{collections::HashMap, time::Duration};

use anyhow::Context;
use bollard::{
    Docker,
    errors::Error as DockerError,
    models::{ContainerCreateBody, DeviceRequest, HostConfig},
    query_parameters::{
        CreateContainerOptionsBuilder, LogsOptionsBuilder, RemoveContainerOptionsBuilder,
        WaitContainerOptions,
    },
};
use futures_util::TryStreamExt;
use podnest_actions::areas::gpu::{GpuCard, ServerGpus};
use podnest_core::{OrInternal, Result, new_id};

/// Has a shell.
pub(crate) use crate::host::HELPER_IMAGE as IMAGE;

/// 0x10de is NVIDIA. The classes are for screens and for computing only, so a card's sound chip
/// does not count.
const LOOK: &str = r#"
for card in /sys/bus/pci/devices/*; do
  [ "$(cat "$card/vendor" 2>/dev/null)" = 0x10de ] || continue
  case "$(cat "$card/class")" in 0x0300*|0x0302*) echo "card ${card##*/}" ;; esac
done
echo "driver $(head -1 /proc/driver/nvidia/version 2>/dev/null)"
for info in /proc/driver/nvidia/gpus/*/information; do
  [ -r "$info" ] && cat "$info"
done
true"#;

const NO_CARD: &str = "This server has no NVIDIA card.";
const NO_DRIVER: &str = "NVIDIA's driver is missing on the server. Install it there, restart the \
                         server and look again: https://docs.nvidia.com/datacenter/tesla/driver-installation-guide/";
const NO_TOOLKIT: &str = "NVIDIA's container toolkit is missing on the server, so Docker cannot \
                          give a card to an app. Install it there, restart Docker and look again: \
                          https://docs.nvidia.com/datacenter/cloud-native/container-toolkit/latest/install-guide.html";
const HANGS: &str = "The graphics cards of this server do not answer. One of them or the driver may \
                     be broken. Restarting the server can help.";
/// The longest reason of Docker that is shown.
const MOST_LETTERS: usize = 500;
const LONGEST: Duration = Duration::from_secs(60);

/// What an app asks Docker for.
pub fn request(cards: &[String]) -> DeviceRequest {
    DeviceRequest {
        driver: Some("nvidia".into()),
        device_ids: Some(cards.to_vec()),
        capabilities: Some(vec![vec!["gpu".into()]]),
        ..Default::default()
    }
}

/// Needs `IMAGE`.
pub async fn look(docker: &Docker) -> Result<ServerGpus> {
    let mut found = match run(docker, None).await {
        Err(DockerError::RequestTimeoutError) => {
            return Ok(ServerGpus { problem: Some(HANGS.to_owned()), ..ServerGpus::default() });
        }
        text => read(&text.internal()?),
    };
    if found.cards.is_empty() || found.driver.is_none() {
        return Ok(found);
    }
    let all = DeviceRequest { device_ids: None, count: Some(-1), ..request(&[]) };
    match run(docker, Some(all)).await {
        // The driver only knows the cards' names once somebody used them, which was now.
        Ok(text) => found = read(&text),
        Err(error) => found.problem = Some(why(error)?),
    }
    Ok(found)
}

/// Why Docker could not give the cards to a container.
fn why(error: DockerError) -> Result<String> {
    if matches!(error, DockerError::RequestTimeoutError) {
        return Ok(HANGS.to_owned());
    }
    let DockerError::DockerResponseServerError { message, .. } = &error else {
        return Err(error).internal();
    };
    if message.contains("could not select device driver") {
        return Ok(NO_TOOLKIT.to_owned());
    }
    let reason: String = message.chars().take(MOST_LETTERS).collect();
    Ok(format!("Docker cannot give this server's cards to an app: {reason}"))
}

fn read(text: &str) -> ServerGpus {
    let mut found = ServerGpus::default();
    let mut now = GpuCard::default();
    let mut known = Vec::new();
    for line in text.lines() {
        if let Some(bus) = line.strip_prefix("card ") {
            let name = "NVIDIA card".to_owned();
            found.cards.push(GpuCard { id: None, name, bus: bus.trim().to_lowercase() });
        } else if let Some(version) = line.strip_prefix("driver ") {
            let number = |word: &&str| {
                word.contains('.') && word.chars().all(|c| c.is_ascii_digit() || c == '.')
            };
            found.driver = version.split_whitespace().find(number).map(str::to_owned);
        } else if let Some((name, value)) = line.split_once(':') {
            let value = value.trim().to_owned();
            match name.trim() {
                "Model" => now = GpuCard { name: value, ..GpuCard::default() },
                // All question marks until the driver talked to the card.
                "GPU UUID" => now.id = Some(value).filter(|id| is_card_id(id)),
                "Bus Location" => known.push(GpuCard { bus: value.to_lowercase(), ..now.clone() }),
                _ => {}
            }
        }
    }
    for card in &mut found.cards {
        if let Some(known) = known.iter().find(|known| known.bus == card.bus) {
            *card = known.clone();
        }
    }
    found.problem = match (found.cards.is_empty(), &found.driver) {
        (true, _) => Some(NO_CARD.to_owned()),
        (_, None) => Some(NO_DRIVER.to_owned()),
        _ => None,
    };
    found
}

/// Docker also takes `all` here, which would be every card.
pub fn is_card_id(id: &str) -> bool {
    id.strip_prefix("GPU-").is_some_and(|rest| {
        rest.len() == 36 && rest.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
    })
}

/// Runs `LOOK`, with cards if some are asked for. A broken card can keep it waiting for ever.
async fn run(docker: &Docker, cards: Option<DeviceRequest>) -> Result<String, DockerError> {
    let result = tokio::time::timeout(LONGEST, run_to_end(docker, cards)).await;
    result.unwrap_or(Err(DockerError::RequestTimeoutError))
}

async fn run_to_end(docker: &Docker, cards: Option<DeviceRequest>) -> Result<String, DockerError> {
    let one = One { docker: docker.clone(), name: new_id("podnest-gpu") };
    let body = ContainerCreateBody {
        image: Some(IMAGE.into()),
        cmd: Some(["sh", "-c", LOOK].map(str::to_owned).into()),
        labels: Some(HashMap::from([("dev.podnest.part".into(), "gpu".into())])),
        host_config: Some(HostConfig {
            network_mode: Some("none".into()),
            memory: Some(64 * 1024 * 1024),
            pids_limit: Some(64),
            cap_drop: Some(vec!["ALL".into()]),
            security_opt: Some(vec!["no-new-privileges".into()]),
            device_requests: cards.map(|cards| vec![cards]),
            ..Default::default()
        }),
        ..Default::default()
    };
    let options = CreateContainerOptionsBuilder::default().name(&one.name).build();
    docker.create_container(Some(options), body).await?;
    docker.start_container(&one.name, None).await?;
    let mut ended = docker.wait_container(&one.name, None::<WaitContainerOptions>);
    // An exit code above 0 is an error here, but what it wrote is still there.
    ended.try_next().await.ok();
    let options = LogsOptionsBuilder::default().stdout(true).build();
    let parts: Vec<_> = docker.logs(&one.name, Some(options)).try_collect().await?;
    let bytes: Vec<u8> = parts.into_iter().flat_map(|part| part.into_bytes()).collect();
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// Removes the container, also when nobody waits for it any more.
struct One {
    docker: Docker,
    name: String,
}

impl Drop for One {
    fn drop(&mut self) {
        let (docker, name) = (self.docker.clone(), std::mem::take(&mut self.name));
        tokio::spawn(async move {
            let options = RemoveContainerOptionsBuilder::default().force(true).v(true).build();
            docker.remove_container(&name, Some(options)).await.context("gpu").ok();
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const INFO: &str = "Model: \t\t NVIDIA GeForce RTX 3090\nIRQ:   \t\t 154\n\
        GPU UUID: \t GPU-18a3e86f-4c0e-cd9f-59c3-55488c4b0c24\nVideo BIOS: \t 94.02.42.00.a9\n\
        Bus Type: \t PCIe\nBus Location: \t 0000:0A:00.0\nDevice Minor: \t 0\n";
    const DRIVER: &str = "driver NVRM version: NVIDIA UNIX x86_64 Kernel Module  535.104.05  Sat \
        Aug 19 01:15:15 UTC 2023\n";
    const OPEN: &str = "driver NVRM version: NVIDIA UNIX Open Kernel Module for x86_64  \
        545.29.06  Release Build  (dvs-builder@U16)\n";

    #[test]
    fn a_card_is_read_with_its_driver() {
        for (driver, version) in [(DRIVER, "535.104.05"), (OPEN, "545.29.06")] {
            let found = read(&format!("card 0000:0a:00.0\n{driver}{INFO}"));
            assert_eq!(found.driver.as_deref(), Some(version));
            assert_eq!(found.problem, None);
            let card = GpuCard {
                id: Some("GPU-18a3e86f-4c0e-cd9f-59c3-55488c4b0c24".into()),
                name: "NVIDIA GeForce RTX 3090".into(),
                bus: "0000:0a:00.0".into(),
            };
            assert_eq!(found.cards, [card]);
        }
    }

    #[test]
    fn what_is_missing_is_named() {
        assert_eq!(read("driver \n").problem.as_deref(), Some(NO_CARD));
        let found = read("card 0000:0a:00.0\ncard 0000:0b:00.0\ndriver \n");
        assert_eq!((found.cards.len(), found.problem.as_deref()), (2, Some(NO_DRIVER)));
        assert_eq!(found.cards[1].id, None);

        let answer = |message: &str| DockerError::DockerResponseServerError {
            status_code: 500,
            message: message.into(),
        };
        let toolkit =
            answer("could not select device driver \"nvidia\" with capabilities: [[gpu]]");
        assert_eq!(why(toolkit).unwrap(), NO_TOOLKIT);
        let other = why(answer("nvml error: driver/library version mismatch")).unwrap();
        assert!(other.contains("version mismatch"), "{other}");
        assert_eq!(why(DockerError::RequestTimeoutError).unwrap(), HANGS);
    }

    #[test]
    fn a_card_without_a_name_yet_has_no_id() {
        let unknown = INFO.replace("18a3e86f-4c0e-cd9f-59c3-55488c4b0c24", "????????-????");
        let found = read(&format!("card 0000:0a:00.0\n{DRIVER}{unknown}"));
        assert_eq!((found.cards[0].id.as_ref(), found.problem), (None, None));
        for id in ["all", "0", "GPU-all", "", "GPU-????????-????-????-????-????????????"] {
            assert!(!is_card_id(id), "{id}");
        }
    }
}
