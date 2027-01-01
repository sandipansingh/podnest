//! Puts the small files that people write in Podnest into the volumes that the app sees.

use std::collections::BTreeMap;

use podnest_actions::areas::{services::Found, volumes::file_content};
use podnest_core::{ContainerSpec, Extras, Mount, OrInternal, Result, VolumePart};
use podnest_db::{entities::volumes, kinds::VolumeKind};

use crate::{
    Engine,
    host::{HELPER_IMAGE, Host},
};

/// The name of the file in its volume.
const FILE: &str = "file";
/// A running version keeps the text it started with, because the old file is replaced, not changed.
const SCRIPT: &str =
    "set -e; tar x -C /files; for id; do mv -f /files/$id/new /files/$id/file; done";

/// How a container sees such a file.
pub(super) fn part(row: volumes::Model) -> VolumePart {
    VolumePart { volume: row.id, path: FILE.into(), target: row.mount_path, read_only: true }
}

/// Writes the files of an app as they are now.
pub(crate) async fn put(
    engine: &Engine,
    host: &dyn Host,
    found: &Found,
    rows: &[volumes::Model],
) -> Result<()> {
    let mut tar = tar::Builder::new(Vec::new());
    let mut ids = Vec::new();
    for row in rows.iter().filter(|row| row.kind == VolumeKind::File) {
        let text = file_content(&engine.cx, engine.cx.db.read(), &row.id).await?;
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Regular);
        header.set_size(text.expose().len() as u64);
        // Apps run as any user, and nobody else sees the volume. A script can be the start command.
        header.set_mode(if text.expose().starts_with("#!") { 0o755 } else { 0o644 });
        header.set_mtime(1);
        tar.append_data(&mut header, format!("{}/new", row.id), text.expose().as_bytes())
            .internal()?;
        ids.push(row.id.clone());
    }
    if ids.is_empty() {
        return Ok(());
    }
    let tar = tar.into_inner().internal()?;
    host.pull_image(HELPER_IMAGE).await?;
    let mount = |id: &String| Mount {
        source: id.clone(),
        target: format!("/files/{id}"),
        read_only: false,
    };
    let helper = ContainerSpec {
        // No person can give a database a name with a "_".
        name: format!("files_{}", found.service.id),
        image: HELPER_IMAGE.into(),
        command: Some(["sleep", "600"].map(String::from).into()),
        environment_id: found.service.environment_id.clone(),
        mounts: ids.iter().map(mount).collect(),
        memory_mb: 64,
        labels: BTreeMap::new(),
        extras: Extras { init: true, ..Default::default() },
        ..Default::default()
    };
    // Left behind if engine was killed meanwhile.
    host.remove(&helper.name).await?;
    let id = host.start(&helper).await?;
    let mut command = ["sh", "-c", SCRIPT, "sh"].map(String::from).to_vec();
    command.extend(ids);
    let result = async {
        let input = Box::pin(std::io::Cursor::new(tar));
        let mut output = host.exec_stream(&id, &command, Some(input)).await?;
        tokio::io::copy(&mut output, &mut tokio::io::sink()).await.internal()?;
        Ok(())
    }
    .await;
    host.remove(&id).await?;
    result
}
