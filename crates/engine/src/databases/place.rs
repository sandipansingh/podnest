//! Whether the data of a database is really in its volume.
//!
//! Some images keep their data in another folder, depending on their version. Docker then makes a
//! volume without a name for it, which is deleted together with the container, and the database
//! comes back empty.

use podnest_actions::areas::databases::Misplaced;
use podnest_core::{ContainerSpec, Error, Result};
use podnest_integrations::databases::DatabaseEngine;

use crate::host::{Folders, Host};

/// The name of the volume that holds the folder that the image names, if it has one. Of two places, the
/// inner one counts.
fn holder<'a>(folders: &'a Folders, name: &str) -> Option<&'a str> {
    let data = folders.env.get(name)?;
    let data = data.trim_end_matches('/');
    let above = |place: &str| {
        let place = place.trim_end_matches('/');
        data.strip_prefix(place).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    };
    let places = folders.volumes.iter().filter(|(place, _)| above(place));
    let inner = places.max_by_key(|(place, _)| place.trim_end_matches('/').len());
    inner?.1.as_deref()
}

fn version(folders: &Folders, name: &str) -> String {
    match folders.env.get(name) {
        Some(version) => format!("version {version}"),
        None => unknown(),
    }
}

fn unknown() -> String {
    "the version that its image has".to_owned()
}

/// Fails if a new container would keep its data outside of the volume. Its image is on the server.
pub async fn check_new(
    host: &dyn Host,
    engine: &dyn DatabaseEngine,
    spec: &ContainerSpec,
    volume: &str,
) -> Result<()> {
    let Some([data, major]) = engine.says_data() else { return Ok(()) };
    let mut folders = host.image_folders(&spec.image, &[data, major]).await?;
    for mount in &spec.mounts {
        folders.volumes.insert(mount.target.clone(), Some(mount.source.clone()));
    }
    if holder(&folders, data) == Some(volume) {
        return Ok(());
    }
    if !folders.env.contains_key(data) {
        return Err(Error::conflict(format!(
            "The database was not started, because its image does not say where it keeps the data \
             ({data}), so the data could be lost. Use an image that is made from the official one.",
        )));
    }
    Err(Error::conflict(format!(
        "The database was not started, because its image keeps the data in another folder than the \
         version that is set here, so the data would be lost. The image is for {}. Create the \
         database with that version, or use an image for the version that is set.",
        version(&folders, major)
    )))
}

/// Whether the data of a container would be deleted together with it, and then the main version of its
/// image, as far as it says where the data is. Any volume with a name stays: after going back to an
/// earlier version, the tables already name the other one. It only looks.
pub async fn is_outside(
    host: &dyn Host,
    engine: &dyn DatabaseEngine,
    container: &str,
) -> Result<Option<Misplaced>> {
    let Some([data, major]) = engine.says_data() else { return Ok(None) };
    let Some(folders) = host.folders(container, &[data, major]).await? else { return Ok(None) };
    if holder(&folders, data).is_some() {
        return Ok(None);
    }
    let version = folders.env.get(major).filter(|_| folders.env.contains_key(data)).cloned();
    Ok(Some(Misplaced { version }))
}

/// Fails if the data of a container would be deleted together with it.
pub async fn check_old(
    host: &dyn Host,
    engine: &dyn DatabaseEngine,
    container: &str,
) -> Result<()> {
    let Some(Misplaced { version }) = is_outside(host, engine, container).await? else {
        return Ok(());
    };
    let version = version.map_or_else(unknown, |version| format!("version {version}"));
    Err(Error::conflict(format!(
        "The database was left as it is, because its data is not in its volume, and would be lost \
         with a new container. Its image keeps it in another folder than the version that is set \
         here. Make a backup now, restore it into a new database with {version} and the same image, \
         and connect your apps to that one."
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_inner_folder_counts() {
        let case = |data: &str, volumes: &[(&str, Option<&str>)]| {
            let volumes = volumes.iter().map(|(at, name)| ((*at).into(), name.map(Into::into)));
            let env = [("PGDATA".to_owned(), data.to_owned())].into();
            holder(&Folders { env, volumes: volumes.collect() }, "PGDATA") == Some("vol_1")
        };
        let (all, old) = ("/var/lib/postgresql", "/var/lib/postgresql/data");
        let new = "/var/lib/postgresql/18/docker";
        assert!(case(old, &[(old, Some("vol_1"))]));
        assert!(case(new, &[(all, Some("vol_1"))]));
        assert!(case(old, &[("/var/lib/postgresql/data/", Some("vol_1"))]));
        assert!(!case(old, &[(all, Some("vol_1")), (old, None)]));
        assert!(!case(new, &[(all, None), (old, Some("vol_1"))]));
        assert!(!case(old, &[(old, Some("vol_2"))]));
        assert!(!case("/var/lib/postgresql/data2", &[(old, Some("vol_1"))]));
        assert!(!case(old, &[]));
        assert_eq!(holder(&Folders::default(), "PGDATA"), None);
    }
}
