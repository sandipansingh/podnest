//! Brings the images of a project to the servers of a Swarm.
//!
//! Podnest downloads or builds an image once, with all its checks, on the project's own server. The
//! others get a copy of exactly that one.

use std::{
    collections::{BTreeMap, HashMap},
    io,
};

use bollard::query_parameters::{ExportImageOptions, InspectImageOptions};
use futures_util::StreamExt;
use podnest_core::{Error, Result};
use tokio_util::io::StreamReader;

use super::{
    cluster::{Cluster, Member},
    gone,
    network::{explain, status},
};
use crate::compose::Planned;

pub(super) struct Image {
    /// Podnest's own name for it.
    pub name: String,
    pub id: String,
    pub labels: HashMap<String, String>,
    /// The place in the list of members of one that has it.
    from: usize,
}

/// The image of each service in the file. The project's own server comes first, but any that still
/// has them will do.
pub(super) async fn find(
    cluster: &Cluster,
    planned: &[Planned],
) -> Result<BTreeMap<String, Image>> {
    let mut all = BTreeMap::new();
    for plan in planned {
        let name = &plan.spec.image;
        for (from, member) in cluster.members.iter().enumerate() {
            let Some((id, labels)) = inspect(member, name).await? else { continue };
            all.insert(plan.name.clone(), Image { name: name.clone(), id, labels, from });
            break;
        }
        if !all.contains_key(&plan.name) {
            return Err(gone(&plan.name));
        }
    }
    Ok(all)
}

async fn inspect(member: &Member, name: &str) -> Result<Option<(String, HashMap<String, String>)>> {
    match member.docker.inspect_image(name, None::<InspectImageOptions>).await {
        Ok(image) => {
            let labels = image.config.and_then(|config| config.labels).unwrap_or_default();
            Ok(image.id.map(|id| (id, labels)))
        }
        Err(error) if status(&error) == Some(404) => Ok(None),
        Err(error) => Err(explain(error)),
    }
}

/// Copies what a server does not have.
pub(super) async fn bring(
    cluster: &Cluster,
    member: &Member,
    images: &BTreeMap<String, Image>,
) -> Result<()> {
    for image in images.values() {
        let has = async || Ok::<_, Error>(inspect(member, &image.name).await?.map(|(id, _)| id));
        if has().await?.as_ref() == Some(&image.id) {
            continue;
        }
        let from = cluster.members.get(image.from).ok_or_else(|| gone(&image.name))?;
        let tar = from.docker.export_image(&image.name, None::<ExportImageOptions>);
        let tar = tar.map(|part| part.map_err(io::Error::other)).boxed();
        member.host.load_image(Box::pin(StreamReader::new(tar))).await?;
        if has().await?.as_ref() != Some(&image.id) {
            // Docker's two ways to keep images give the same image two IDs.
            return Err(Error::conflict(
                "its Docker keeps images in another way than the project's own server. Set up both \
                 with the same version and storage",
            ));
        }
    }
    Ok(())
}
