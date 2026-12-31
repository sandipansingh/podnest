use std::io::Write as _;

use flate2::{Compression, write::GzEncoder};
use tar::{Builder, EntryType, Header};

use super::{image::rewritten, is_possible, quote};
use crate::host::{Host, LocalHost};
use podnest_actions::areas::services::SourceSpec;
use podnest_db::kinds::SourceKind;

const NAME: &str = "podnest-app/svc_1:dep_1";

/// A gzipped tar with these entries. A target makes one a link.
fn archive(entries: &[(&str, &str, Option<&str>)]) -> tempfile::NamedTempFile {
    let file = tempfile::NamedTempFile::new().unwrap();
    let mut tar = Builder::new(GzEncoder::new(file.reopen().unwrap(), Compression::fast()));
    for (name, content, target) in entries {
        let mut header = Header::new_gnu();
        header.set_size(content.len() as u64);
        header.set_mode(0o644);
        match target {
            Some(target) => {
                header.set_entry_type(EntryType::Symlink);
                tar.append_link(&mut header, name, target).unwrap();
            }
            None => tar.append_data(&mut header, name, content.as_bytes()).unwrap(),
        }
    }
    tar.into_inner().unwrap().finish().unwrap().flush().unwrap();
    file
}

fn list(tar: &[u8]) -> Vec<(String, String)> {
    let mut tar = tar::Archive::new(tar);
    let read = |entry: std::io::Result<tar::Entry<&[u8]>>| {
        let mut entry = entry.unwrap();
        let name = entry.path().unwrap().display().to_string();
        let mut text = String::new();
        std::io::Read::read_to_string(&mut entry, &mut text).unwrap();
        (name, text)
    };
    tar.entries().unwrap().map(read).collect()
}

#[test]
fn an_image_cannot_choose_its_own_name() {
    let theirs = r#"[{"Config":"blobs/sha256/c","RepoTags":["podnest-app/svc_other:dep_9","caddy:2-alpine"],"Layers":["blobs/sha256/a","blobs/sha256/a"]}]"#;
    let index = r#"{"manifests":[{"annotations":{"io.containerd.image.name":"caddy:2-alpine"}}]}"#;
    let file = archive(&[
        ("blobs/sha256/a", "a layer", None),
        ("blobs/sha256/c", r#"{"config":{"Env":["PORT=3000"]}}"#, None),
        ("blobs/sha256/more", "not a part of it", None),
        ("index.json", index, None),
        ("repositories", r#"{"caddy":{"2-alpine":"a"}}"#, None),
        ("manifest.json", theirs, None),
    ]);
    let (tar, port) = rewritten(file.path(), NAME).unwrap();
    assert_eq!(port, Some(3000));
    let parts = list(&tar);
    let names: Vec<_> = parts.iter().map(|(name, _)| &**name).collect();
    assert_eq!(names, ["manifest.json", "layer-1.tar", "config.json"]);
    let manifest: serde_json::Value = serde_json::from_str(&parts[0].1).unwrap();
    assert_eq!(manifest[0]["RepoTags"], serde_json::json!([NAME]));
    assert_eq!(manifest[0]["Layers"], serde_json::json!(["layer-1.tar", "layer-1.tar"]));
}

#[test]
fn long_names_are_not_read() {
    // The first entry gives the second one its name, and could be many GB long.
    let mut tar = Builder::new(Vec::new());
    let list = r#"[{"Config":"c","Layers":[]}]"#;
    for (kind, name, content) in [
        (EntryType::GNULongName, "././@LongLink", "manifest.json\0"),
        (EntryType::Regular, "x", list),
    ] {
        let mut header = Header::new_gnu();
        header.set_entry_type(kind);
        header.set_size(content.len() as u64);
        header.set_mode(0o644);
        tar.append_data(&mut header, name, content.as_bytes()).unwrap();
    }
    let mut file = tempfile::NamedTempFile::new().unwrap();
    let mut zip = GzEncoder::new(&mut file, Compression::fast());
    zip.write_all(&tar.into_inner().unwrap()).unwrap();
    zip.finish().unwrap();
    let error = rewritten(file.path(), NAME).unwrap_err().public_message();
    assert!(error.contains("It has no manifest.json"), "{error}");
}

/// Docker itself reads the file, because only it knows which names it believes.
#[tokio::test]
async fn docker_uses_only_our_name() {
    let id = podnest_core::new_id("t");
    let (ours, theirs) = (format!("podnest-app/{id}:ours"), format!("podnest-test/{id}:theirs"));
    let sha = |text: &str| {
        hex::encode(aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, text.as_bytes()))
    };
    let layer = String::from_utf8(Builder::new(Vec::new()).into_inner().unwrap()).unwrap();
    let config = serde_json::json!({
        "architecture": "amd64", "os": "linux", "config": {},
        "rootfs": { "type": "layers", "diff_ids": [format!("sha256:{}", sha(&layer))] },
    })
    .to_string();
    let part = |kind: &str, text: &str| {
        serde_json::json!({
            "mediaType": format!("application/vnd.oci.image.{kind}"),
            "digest": format!("sha256:{}", sha(text)), "size": text.len(),
        })
    };
    let blob = |text: &str| format!("blobs/sha256/{}", sha(text));
    let image = serde_json::json!({
        "schemaVersion": 2, "mediaType": "application/vnd.oci.image.manifest.v1+json",
        "config": part("config.v1+json", &config), "layers": [part("layer.v1.tar", &layer)],
    })
    .to_string();
    let mut named = part("manifest.v1+json", &image);
    named["annotations"] =
        serde_json::json!({ "io.containerd.image.name": format!("docker.io/{theirs}") });
    let index = serde_json::json!({ "schemaVersion": 2, "manifests": [named] }).to_string();
    let (layout, layout_text) = ("oci-layout", r#"{"imageLayoutVersion":"1.0.0"}"#);
    let list = serde_json::json!([{
        "Config": blob(&config), "RepoTags": [theirs],
        "Layers": [blob(&layer), "index.json", layout, blob(&image)],
    }])
    .to_string();
    let file = archive(&[
        (&blob(&layer), &layer, None),
        (&blob(&config), &config, None),
        (&blob(&image), &image, None),
        ("index.json", &index, None),
        (layout, layout_text, None),
        ("manifest.json", &list, None),
    ]);
    let host = LocalHost::new("/var/run/docker.sock".into(), &Default::default());
    // As it is, Docker believes it. An older one without containerd's image store refuses the file.
    let whole = tokio::fs::File::open(file.path()).await.unwrap();
    if host.load_image(Box::pin(whole)).await.is_ok() {
        assert!(host.image_id(&theirs).await.unwrap().is_some());
    }
    host.remove_image(&theirs).await.unwrap();

    // Whether Docker takes such an odd file does not matter, only what it calls it.
    let _ = super::image::load(&host, file.path().to_owned(), &ours).await;
    let known = host.image_id(&theirs).await.unwrap();
    host.remove_image(&ours).await.unwrap();
    host.remove_image(&theirs).await.unwrap();
    assert_eq!(known, None);
}

#[test]
fn files_that_are_no_image_are_refused() {
    let one = |config: &str, layer: &str| {
        serde_json::json!([{ "Config": config, "Layers": [layer] }]).to_string()
    };
    let good = one("c", "a");
    let two = good.replace("}]", "}, {\"Config\":\"c\",\"Layers\":[]}]");
    let again = one("a", "a");
    for (what, entries) in [
        ("empty", vec![]),
        ("without a list", vec![("c", "{}", None), ("a", "", None)]),
        ("two images", vec![("manifest.json", &*two, None), ("c", "{}", None), ("a", "", None)]),
        ("no list", vec![("manifest.json", "hello", None)]),
        ("a missing layer", vec![("manifest.json", &*good, None), ("c", "{}", None)]),
        ("one part as both", vec![("manifest.json", &*again, None), ("a", "{}", None)]),
        (
            "a link as a layer",
            vec![
                ("manifest.json", &*good, None),
                ("c", "{}", None),
                ("a", "", Some("/etc/passwd")),
            ],
        ),
    ] {
        let error = rewritten(archive(&entries).path(), NAME).expect_err(what);
        assert_eq!(error.code(), "conflict", "{what}: {error}");
    }
    let mut file = tempfile::NamedTempFile::new().unwrap();
    file.write_all(b"not a gzip file").unwrap();
    assert_eq!(rewritten(file.path(), NAME).unwrap_err().code(), "conflict");
}

#[test]
fn the_script_gets_every_setting_as_it_is() {
    for odd in ["it's", "$(id)", "`id`", "a\nb", "\\", "\"", ""] {
        let out = std::process::Command::new("bash")
            .args(["-c", &format!("x={}\nprintf %s \"$x\"", quote(odd))])
            .output()
            .unwrap();
        assert_eq!(String::from_utf8(out.stdout).unwrap(), odd);
    }
}

#[test]
fn only_a_branch_of_the_repository_is_built_there() {
    let source = |branch: Option<&str>, tag: Option<&str>| SourceSpec {
        branch: branch.map(Into::into),
        tag_pattern: tag.map(Into::into),
        ..SourceSpec::of(SourceKind::Github)
    };
    assert!(is_possible(&source(None, None)) && is_possible(&source(Some("next"), None)));
    assert!(!is_possible(&source(Some("refs/pull/7/head"), None)));
    assert!(
        !is_possible(&source(None, Some("v*"))) && !is_possible(&source(Some("main"), Some("v*")))
    );
}
