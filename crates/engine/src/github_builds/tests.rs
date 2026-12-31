use std::io::Write as _;

use flate2::{Compression, write::GzEncoder};
use tar::{Builder, EntryType, Header};

use super::{image::rewritten, quote};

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
    assert_eq!(names, ["manifest.json", "blobs/sha256/a", "blobs/sha256/c"]);
    let manifest: serde_json::Value = serde_json::from_str(&parts[0].1).unwrap();
    assert_eq!(manifest[0]["RepoTags"], serde_json::json!([NAME]));
    assert_eq!(manifest[0]["Layers"].as_array().unwrap().len(), 2);
}

#[test]
fn files_that_are_no_image_are_refused() {
    let one = |config: &str, layer: &str| {
        serde_json::json!([{ "Config": config, "Layers": [layer] }]).to_string()
    };
    let good = one("c", "a");
    let two = good.replace("}]", "}, {\"Config\":\"c\",\"Layers\":[]}]");
    let (out, root) = (one("c", "../a"), one("/c", "a"));
    let again = one("manifest.json", "a");
    for (what, entries) in [
        ("empty", vec![]),
        ("without a list", vec![("c", "{}", None), ("a", "", None)]),
        ("two images", vec![("manifest.json", &*two, None), ("c", "{}", None), ("a", "", None)]),
        ("no list", vec![("manifest.json", "hello", None)]),
        ("a missing layer", vec![("manifest.json", &*good, None), ("c", "{}", None)]),
        ("a path that leads out", vec![("manifest.json", &*out, None), ("c", "{}", None)]),
        ("a path from the root", vec![("manifest.json", &*root, None), ("a", "", None)]),
        ("the list as a part", vec![("manifest.json", &*again, None), ("a", "", None)]),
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
