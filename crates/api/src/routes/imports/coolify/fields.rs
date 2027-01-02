//! Reads JSON and keeps only what an import uses. Coolify answers with much more, and the other side
//! can be anything, where a few bytes of JSON can become many bytes in memory.

use std::{
    fmt,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use serde::de::{DeserializeSeed, Deserializer, Error, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Value};

/// What all answers of one install may hold. An object counts as `OBJECT` values, because an empty
/// one already takes as much memory.
const MOST: usize = 300_000;
const OBJECT: usize = 10;

pub fn room() -> Arc<AtomicUsize> {
    Arc::new(AtomicUsize::new(MOST))
}

/// Every field that is read anywhere, sorted. `Row` checks this in tests.
pub const FIELDS: &[&str] = &[
    "applications",
    "backup_configs",
    "base_directory",
    "build_command",
    "build_pack",
    "clickhouse_admin_password",
    "clickhouse_admin_user",
    "clickhouse_db",
    "command",
    "container",
    "content",
    "custom_docker_run_options",
    "custom_internal_name",
    "custom_labels",
    "custom_network_aliases",
    "custom_nginx_configuration",
    "database_type",
    "databases",
    "docker_compose_custom_build_command",
    "docker_compose_custom_start_command",
    "docker_compose_domains",
    "docker_compose_location",
    "docker_compose_raw",
    "docker_registry_image_name",
    "docker_registry_image_tag",
    "dockerfile",
    "dockerfile_location",
    "dockerfile_target_build",
    "dragonfly_password",
    "enable_ssl",
    "enabled",
    "environment_id",
    "environments",
    "envs",
    "file_storages",
    "fqdn",
    "frequency",
    "fs_path",
    "git_branch",
    "git_commit_sha",
    "git_https_username",
    "git_repository",
    "health_check_enabled",
    "health_check_path",
    "health_check_type",
    "host_path",
    "html_url",
    "id",
    "image",
    "init_scripts",
    "install_command",
    "internal_db_url",
    "is_auto_deploy_enabled",
    "is_build_time",
    "is_buildtime",
    "is_directory",
    "is_git_submodules_enabled",
    "is_gpu_enabled",
    "is_http_basic_auth_enabled",
    "is_literal",
    "is_multiline",
    "is_preview",
    "is_preview_deployments_enabled",
    "is_public",
    "is_runtime",
    "is_shown_once",
    "is_spa",
    "is_static",
    "is_stripprefix_enabled",
    "key",
    "keydb_password",
    "kind",
    "limits_cpus",
    "limits_memory",
    "mariadb_database",
    "mariadb_password",
    "mariadb_root_password",
    "mariadb_user",
    "mongo_initdb_database",
    "mongo_initdb_root_password",
    "mongo_initdb_root_username",
    "mount_path",
    "mysql_database",
    "mysql_password",
    "mysql_root_password",
    "mysql_user",
    "name",
    "persistent_storages",
    "ports_exposes",
    "ports_mappings",
    "post_deployment_command",
    "postgres_db",
    "postgres_password",
    "postgres_user",
    "pre_deployment_command",
    "private_key_id",
    "publish_directory",
    "real_value",
    "redirect",
    "redis_password",
    "server_timezone",
    "service_type",
    "settings",
    "source_id",
    "source_type",
    "start_command",
    "storages",
    "swarm_replicas",
    "tasks",
    "timeout",
    "type",
    "use_shell",
    "uuid",
    "value",
    "watch_paths",
];

/// Null where there was a list inside a list, or something else that nobody reads.
pub fn read(json: &[u8], room: &AtomicUsize) -> serde_json::Result<Value> {
    let mut from = serde_json::Deserializer::from_slice(json);
    let value = Pruned { room, in_list: false }.deserialize(&mut from)?;
    from.end()?;
    Ok(value.unwrap_or_default())
}

#[derive(Clone, Copy)]
struct Pruned<'a> {
    room: &'a AtomicUsize,
    /// Of a list only the objects count.
    in_list: bool,
}

impl Pruned<'_> {
    fn take<E: Error>(self, count: usize) -> Result<(), E> {
        let take = |left: usize| Some(left.saturating_sub(count));
        let left = self.room.try_update(Ordering::Relaxed, Ordering::Relaxed, take);
        if left.unwrap_or_default() > count { Ok(()) } else { Err(E::custom("too much")) }
    }

    fn one<E: Error>(self, value: impl FnOnce() -> Value) -> Result<Option<Value>, E> {
        if self.in_list {
            return Ok(None);
        }
        self.take(1)?;
        Ok(Some(value()))
    }
}

impl<'de> DeserializeSeed<'de> for Pruned<'_> {
    type Value = Option<Value>;

    fn deserialize<D: Deserializer<'de>>(self, from: D) -> Result<Self::Value, D::Error> {
        from.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for Pruned<'_> {
    type Value = Option<Value>;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("JSON")
    }

    fn visit_unit<E: Error>(self) -> Result<Self::Value, E> {
        self.one(|| Value::Null)
    }

    fn visit_bool<E: Error>(self, value: bool) -> Result<Self::Value, E> {
        self.one(|| value.into())
    }

    fn visit_i64<E: Error>(self, value: i64) -> Result<Self::Value, E> {
        self.one(|| value.into())
    }

    fn visit_u64<E: Error>(self, value: u64) -> Result<Self::Value, E> {
        self.one(|| value.into())
    }

    fn visit_f64<E: Error>(self, value: f64) -> Result<Self::Value, E> {
        self.one(|| value.into())
    }

    fn visit_str<E: Error>(self, value: &str) -> Result<Self::Value, E> {
        self.one(|| value.into())
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut all: A) -> Result<Self::Value, A::Error> {
        if self.in_list {
            while all.next_element::<IgnoredAny>()?.is_some() {}
            return Ok(None);
        }
        self.take(1)?;
        let mut found = Vec::new();
        while let Some(value) = all.next_element_seed(Self { in_list: true, ..self })? {
            found.extend(value);
        }
        Ok(Some(found.into()))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut all: A) -> Result<Self::Value, A::Error> {
        self.take(OBJECT)?;
        let mut found = Map::new();
        while let Some(name) = all.next_key_seed(Name)? {
            if let Some(name) = name {
                let value = all.next_value_seed(Self { in_list: false, ..self })?;
                found.insert(name, value.unwrap_or_default());
            } else {
                all.next_value::<IgnoredAny>()?;
            }
        }
        Ok(Some(found.into()))
    }
}

/// The name of a field, if it is used.
struct Name;

impl<'de> DeserializeSeed<'de> for Name {
    type Value = Option<String>;

    fn deserialize<D: Deserializer<'de>>(self, from: D) -> Result<Self::Value, D::Error> {
        from.deserialize_str(self)
    }
}

impl Visitor<'_> for Name {
    type Value = Option<String>;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a name")
    }

    fn visit_str<E: Error>(self, name: &str) -> Result<Self::Value, E> {
        // PHP writes a list whose numbers have gaps as an object.
        let used = FIELDS.binary_search(&name).is_ok()
            || name.parse::<u32>().is_ok()
            // The settings files of databases.
            || (name.len() < 40 && name.ends_with("_conf"))
            || name == "postgres_initdb_args";
        Ok(used.then(|| name.to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn only_what_is_used_is_kept() {
        let answer = json!([
            { "uuid": "a", "server": { "name": "x" }, "envs": { "3": { "key": "A", "value": 1.5 } } },
            [{ "uuid": "b" }], 7, "c", null,
            { "is_static": true, "postgres_conf": "x", "id": -1, "dockerfile": null },
        ]);
        let expected = json!([
            { "uuid": "a", "envs": { "3": { "key": "A", "value": 1.5 } } },
            { "is_static": true, "postgres_conf": "x", "id": -1, "dockerfile": null },
        ]);
        assert_eq!(read(answer.to_string().as_bytes(), &room()).unwrap(), expected);
        assert!(FIELDS.is_sorted());
    }

    #[test]
    fn many_small_things_are_refused() {
        for (item, count) in [("{}", MOST / OBJECT), (r#"{"id":0}"#, MOST / (OBJECT + 1))] {
            let list = |count: usize| format!("[{}]", vec![item; count].join(","));
            assert!(read(list(count + 1).as_bytes(), &room()).is_err(), "{item}");
            assert!(read(list(count - 1).as_bytes(), &room()).is_ok(), "{item}");
        }
        // Both together are too much.
        let (room, half) = (room(), format!("[{}]", vec!["{}"; MOST / OBJECT * 2 / 3].join(",")));
        assert!(read(half.as_bytes(), &room).is_ok() && read(half.as_bytes(), &room).is_err());
        // Nobody reads these, so they take no room.
        read(format!("[{}0]", "[0],".repeat(MOST)).as_bytes(), &self::room()).unwrap();
    }

    #[test]
    fn broken_answers_are_errors() {
        for text in ["", "[", "<html>", r#"{"uuid":}"#, "[] []"] {
            assert!(read(text.as_bytes(), &room()).is_err(), "{text}");
        }
    }
}
