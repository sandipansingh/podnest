//! The volumes of a project, and the files next to its Compose file.
//!
//! A path such as `./conf/nginx.conf` lies in one volume that holds the project's folder. A new
//! version replaces a file there only if the file itself is new, so what an app wrote into its own
//! settings stays.

use std::collections::{BTreeMap, BTreeSet};

use podnest_actions::areas::{compose::From, services::Found};
use podnest_core::{ContainerSpec, Extras, Mount, OrInternal, Result, new_id};
use podnest_db::{
    entities::volumes,
    kinds::VolumeKind,
    sea_orm::{ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter},
};

use super::{COMPOSE, version::Version};
use crate::{Engine, deploy::SERVICE, host::HELPER_IMAGE};

/// The name of the volume with the project's folder. No volume in a file has a space.
pub(super) const FOLDER: &str = "project files";
/// The part of that volume that containers see.
pub(super) const LIVE: &str = "files";

/// Reads a tar archive. The arguments are folders that must exist.
const SCRIPT: &str = r#"
set -e
cd /project
rm -rf new
mkdir -p new files applied
tar x -C new
cd new
find . -type f | while IFS= read -r file; do
  if cmp -s "$file" "../applied/$file" && [ -e "../files/$file" ]; then continue; fi
  mkdir -p "../files/${file%/*}" "../applied/${file%/*}"
  if [ -d "../files/$file" ]; then rmdir "../files/$file"; fi
  cp -p "$file" "../files/$file"
  cp -p "$file" "../applied/$file"
done
cd ..
rm -rf new
for folder; do
  if [ ! -e "files/$folder" ]; then mkdir -p "files/$folder"; fi
done
"#;

/// The paths in the project's folder that containers use.
fn used(version: &Version) -> BTreeSet<&str> {
    let mounts = version.project.services.values().flat_map(|service| &service.mounts);
    let paths = mounts.filter_map(|mount| match &mount.from {
        From::Project(path) => Some(path.as_str()),
        _ => None,
    });
    paths.collect()
}

/// The volumes of a version by their name in the file. New ones are added to the database.
pub(super) async fn ensure_volumes(
    engine: &Engine,
    found: &Found,
    version: &Version,
) -> Result<BTreeMap<String, volumes::Model>> {
    let mut wanted: BTreeMap<&str, &str> = BTreeMap::new();
    for mount in version.project.services.values().flat_map(|service| &service.mounts) {
        match &mount.from {
            From::Volume(name) => {
                wanted.entry(name).or_insert(&mount.target);
            }
            From::Project(_) => {
                wanted.insert(FOLDER, "");
            }
            From::Server(_) => {}
        }
    }
    let tx = engine.cx.db.begin_write().await?;
    let rows = volumes::Entity::find()
        .filter(volumes::Column::ServiceId.eq(&found.service.id))
        .filter(volumes::Column::Kind.eq(VolumeKind::Volume))
        .all(&*tx)
        .await?;
    let mut all: BTreeMap<_, _> = rows.into_iter().map(|row| (row.name.clone(), row)).collect();
    all.retain(|name, _| wanted.contains_key(name.as_str()));
    for (name, target) in wanted {
        if all.contains_key(name) {
            continue;
        }
        let row = volumes::Model {
            id: new_id("vol"),
            service_id: found.service.id.clone(),
            name: name.to_owned(),
            mount_path: target.to_owned(),
            kind: VolumeKind::Volume,
            marker_id: None,
            deleted_at: None,
        };
        volumes::Entity::insert(volumes::ActiveModel {
            id: Set(row.id.clone()),
            service_id: Set(row.service_id.clone()),
            name: Set(row.name.clone()),
            mount_path: Set(row.mount_path.clone()),
            kind: Set(row.kind),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await?;
        all.insert(name.to_owned(), row);
    }
    tx.commit().await?;
    Ok(all)
}

/// Puts the files of a version into the volume with the project's folder.
pub(super) async fn put(
    engine: &Engine,
    found: &Found,
    version: &Version,
    volume: &str,
) -> Result<()> {
    let used = used(version);
    let tar = pack(&version.files, &used)?;
    let host = engine.host(&found.service.server_id).await?;
    host.pull_image(HELPER_IMAGE).await?;
    let service_id = &found.service.id;
    let helper = ContainerSpec {
        name: format!("files-{service_id}"),
        image: HELPER_IMAGE.into(),
        command: Some(["sleep", "600"].map(String::from).into()),
        environment_id: found.service.environment_id.clone(),
        mounts: vec![Mount {
            source: volume.to_owned(),
            target: "/project".into(),
            read_only: false,
        }],
        memory_mb: 64,
        // With these, repair finds it if a crash leaves it behind.
        labels: BTreeMap::from([
            (SERVICE.to_owned(), service_id.clone()),
            (COMPOSE.to_owned(), FOLDER.to_owned()),
        ]),
        extras: Extras { init: true, ..Default::default() },
        ..Default::default()
    };
    host.remove(&helper.name).await?;
    let id = host.start(&helper).await?;
    let mut command = ["sh", "-c", SCRIPT, "sh"].map(String::from).to_vec();
    command.extend(
        used.into_iter().filter(|path| !version.files.contains_key(*path)).map(str::to_owned),
    );
    let result = async {
        let input = Box::pin(std::io::Cursor::new(tar));
        let mut output = host.exec_stream(&id, &command, Some(input)).await?;
        // An app can make it say a lot, so nothing of it is kept.
        tokio::io::copy(&mut output, &mut tokio::io::sink()).await.internal()?;
        Ok(())
    }
    .await;
    host.remove(&id).await?;
    result
}

/// Whether a file is at one of these paths or below.
fn belongs(file: &str, path: &str) -> bool {
    path.is_empty()
        || file.strip_prefix(path).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// Changes when a file at this path or below does.
pub(super) fn content<'a>(
    files: &'a BTreeMap<String, Vec<u8>>,
    path: &'a str,
) -> impl Iterator<Item = (&'a String, &'a Vec<u8>)> {
    files.iter().filter(move |(file, _)| belongs(file, path))
}

fn pack(files: &BTreeMap<String, Vec<u8>>, used: &BTreeSet<&str>) -> Result<Vec<u8>> {
    let mut tar = tar::Builder::new(Vec::new());
    for (path, bytes) in files {
        if !used.iter().any(|used| belongs(path, used)) {
            continue;
        }
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Regular);
        header.set_size(bytes.len() as u64);
        header.set_mode(if bytes.starts_with(b"#!") { 0o755 } else { 0o644 });
        header.set_mtime(1);
        tar.append_data(&mut header, path, bytes.as_slice()).internal()?;
    }
    tar.into_inner().internal()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_covers_what_is_below_it() {
        assert!(belongs("a/b", "a") && belongs("a/b", "a/b") && belongs("a/b", ""));
        assert!(!belongs("ab", "a") && !belongs("a", "a/b"));
    }
}
