//! Finds the newest version of Podnest where `podnest-admin update` would download it, without
//! downloading it: the registry of the image says which version is behind `latest`. Nobody signs in,
//! and nothing about this install is sent.

use std::time::Duration;

use podnest_core::{OrInternal, Result};
use podnest_integrations::network::Reach;
use reqwest::{Client, Response, StatusCode, Url, header, redirect::Policy};
use serde_json::Value;

use crate::image_updates::digest::{Asker, Challenge, KINDS, challenge, place};

const LABEL: &str = "org.opencontainers.image.version";
/// What describes an image is some kilobytes long.
const MOST_BYTES: usize = 1024 * 1024;

pub(super) async fn newest(image: &str) -> Result<String> {
    // The owner chose the image during the install, so it may be in their own network.
    let reach = Reach::new(true);
    let client = Client::builder()
        // Without a version, because that would say what runs here.
        .user_agent("Podnest")
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(15))
        .redirect(Policy::none());
    let asker = Asker { client: reach.guard(client).build().internal()?, reach, image };
    let place = place(image)?;

    let ask = || asker.client.get(place.url.clone()).header(header::ACCEPT, KINDS);
    let mut found = asker.send(ask()).await?;
    let mut token = None;
    if found.status() == StatusCode::UNAUTHORIZED {
        let Some(Challenge::Bearer { realm, service }) = challenge(&found) else {
            return Err(asker.refused());
        };
        let new = asker.token(&place, &realm, service.as_deref(), None).await?;
        found = asker.send(ask().bearer_auth(new.expose())).await?;
        token = Some(new);
    }
    let get = async |kind: &str, digest: &Value| {
        let digest = digest.as_str().filter(|digest| digest.starts_with("sha256:"));
        let base = place.url.join(&format!("../{kind}/{}", digest.ok_or_else(|| asker.odd())?));
        let mut ask = asker.client.get(base.internal()?).header(header::ACCEPT, KINDS);
        if let Some(token) = &token {
            ask = ask.bearer_auth(token.expose());
        }
        let answer = asker.send(ask).await?;
        if !answer.status().is_redirection() {
            return read(&asker, answer).await;
        }
        // Registries keep the contents elsewhere. The token does not go there.
        let to = answer.headers().get(header::LOCATION).and_then(|to| to.to_str().ok());
        let to = to.and_then(|to| Url::parse(to).ok()).filter(|to| to.scheme() == "https");
        let to = to.ok_or_else(|| asker.odd())?;
        read(&asker, asker.send(asker.client.get(to)).await?).await
    };

    let mut image = read(&asker, found).await?;
    // A list for several kinds of computers. All of them are the same version.
    if let Some(one) = image["manifests"].get(0) {
        image = get("manifests", &one["digest"]).await?;
    }
    let about = get("blobs", &image["config"]["digest"]).await?;
    let version = about["config"]["Labels"][LABEL].as_str().map(str::to_owned);
    version.ok_or_else(|| asker.odd())
}

async fn read(asker: &Asker<'_>, mut answer: Response) -> Result<Value> {
    if answer.status() != StatusCode::OK {
        return Err(asker.odd());
    }
    let mut body = Vec::new();
    while let Some(part) = answer.chunk().await.map_err(|_| asker.odd())? {
        if body.len() + part.len() > MOST_BYTES {
            return Err(asker.odd());
        }
        body.extend_from_slice(&part);
    }
    serde_json::from_slice(&body).map_err(|_| asker.odd())
}
