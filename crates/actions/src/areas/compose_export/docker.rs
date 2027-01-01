//! What an app gets from Docker besides its image: volumes, files, ports of the server and options.

use podnest_db::kinds::VolumeKind;

use super::*;
use crate::areas::{
    ports::{self, PortProtocol},
    services::DockerOptions,
    volumes::{self, server_folder_of},
};

impl Writer<'_> {
    pub(super) async fn storage(
        &mut self,
        service: &services::Model,
        entries: &mut Vec<(String, Yaml)>,
    ) -> Result<()> {
        let mut mounts = Vec::new();
        for row in volumes::of(self.cx.db.read(), &service.id).await? {
            let target = plain(&row.mount_path);
            let shown = self.shown(&row.mount_path);
            match row.kind {
                VolumeKind::Volume => {
                    let wanted = format!("{} {}", service.slug, row.name);
                    let name = slug(&wanted, |name| self.volumes.iter().any(|(it, _)| it == name));
                    mounts.push(format!("{name}:{target}"));
                    let _ =
                        writeln!(self.about, "  - What it saves in `{shown}` starts empty here");
                    self.volumes.push((name, Yaml::Map(Vec::new())));
                }
                VolumeKind::File => {
                    // It can hold a password, and only people who may change it can read it.
                    let own = format!("./{}/{}", service.slug, row.id);
                    mounts.push(format!("{own}:{target}:ro"));
                    let _ = writeln!(
                        self.about,
                        "  - Put its file `{shown}` at `{own}` yourself, before you start it. Its \
                         text is on the page of the app"
                    );
                }
                VolumeKind::Folder => {
                    let Some((path, read_only)) = server_folder_of(&row) else { continue };
                    let end = if read_only { ":ro" } else { "" };
                    mounts.push(format!("{}:{target}{end}", plain(&path)));
                    let path = self.shown(&path);
                    let _ = writeln!(self.about, "  - It uses the folder `{path}` of the server");
                }
                VolumeKind::Database => {
                    let _ = writeln!(
                        self.about,
                        "  - The SQLite database that it has in `{shown}` is not here"
                    );
                }
            }
        }
        if !mounts.is_empty() {
            entries.push(("volumes".to_owned(), Yaml::texts(mounts)));
        }
        Ok(())
    }

    /// The ports that the app opens on the server, as Compose writes them.
    pub(super) async fn open_ports(&mut self, service: &services::Model) -> Result<Vec<String>> {
        let mut all = Vec::new();
        for port in ports::of(self.cx.db.read(), &service.id).await? {
            let end = if port.protocol == PortProtocol::Udp { "/udp" } else { "" };
            let (address, whom) = match port.address {
                Some(address) => (
                    podnest_core::before_port(address),
                    format!("only at the address {address}, which this computer must have"),
                ),
                None if port.local_only => {
                    ("127.0.0.1:".to_owned(), "only to this computer".to_owned())
                }
                None => (String::new(), "to everyone who can reach this computer".to_owned()),
            };
            all.push(format!("{address}{}:{}{end}", port.server, port.container));
            let _ = writeln!(
                self.about,
                "  - It opens port {}{end} {whom}, as in Podnest",
                port.server
            );
        }
        Ok(all)
    }
}

pub(super) fn options(docker: &DockerOptions) -> Vec<(String, Yaml)> {
    let mut all: Vec<(&str, Yaml)> = Vec::new();
    let text = |text: &String| Yaml::text(plain(text));
    let yes = || Yaml::Plain("true".to_owned());
    let map = |map: &BTreeMap<String, String>| {
        Yaml::Map(map.iter().map(|(name, value)| (name.clone(), text(value))).collect())
    };
    all.extend(docker.user.as_ref().map(|user| ("user", text(user))));
    all.extend(docker.working_dir.as_ref().map(|path| ("working_dir", text(path))));
    all.extend(docker.shm_mb.map(|mb| ("shm_size", Yaml::text(format!("{mb}m")))));
    if !docker.tmpfs.is_empty() {
        let one = |(path, mb): (&String, &u32)| format!("{}:size={mb}m", plain(path));
        all.push(("tmpfs", Yaml::texts(docker.tmpfs.iter().map(one))));
    }
    all.extend(docker.read_only.then(|| ("read_only", yes())));
    all.extend(docker.init.then(|| ("init", yes())));
    all.extend(docker.stop_signal.as_ref().map(|signal| ("stop_signal", text(signal))));
    all.extend(
        docker.stop_seconds.map(|time| ("stop_grace_period", Yaml::text(format!("{time}s")))),
    );
    if !docker.ulimits.is_empty() {
        let number = |number: i64| Yaml::Plain(number.to_string());
        let limits = docker.ulimits.iter().map(|(name, limit)| {
            let both = [("soft", limit.soft), ("hard", limit.hard)];
            let both = both.map(|(name, value)| (name.to_owned(), number(value)));
            (name.clone(), Yaml::Map(both.into()))
        });
        all.push(("ulimits", Yaml::Map(limits.collect())));
    }
    if !docker.sysctls.is_empty() {
        all.push(("sysctls", map(&docker.sysctls)));
    }
    if !docker.hosts.is_empty() {
        all.push(("extra_hosts", map(&docker.hosts)));
    }
    if docker.drop_rights && !docker.keep_rights.is_empty() {
        all.push(("cap_add", Yaml::texts(docker.keep_rights.clone())));
    }
    all.into_iter().map(|(name, value)| (name.to_owned(), value)).collect()
}
