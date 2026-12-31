//! Rules that every provider follows. A new provider is checked here without changing this file.

use std::collections::BTreeSet;

use podnest_core::{Error, Secret};
use podnest_integrations::{
    Kind, ProviderInfo, Settings, all, dns::DnsProvider, notifications::Notifier, open,
};

fn name(info: &ProviderInfo) -> String {
    format!("{:?}/{}", info.kind, info.id)
}

#[test]
fn every_provider_is_well_formed() {
    let mut seen = BTreeSet::new();
    for info in all() {
        let name = name(&info);
        assert!(seen.insert(name.clone()), "{name} is there twice");
        assert!(is_id(info.id), "{name}: the id has other characters than a-z, 0-9 and _");
        assert!(!info.name.trim().is_empty(), "{name} has no name");
        let mut fields = BTreeSet::new();
        for field in info.fields {
            assert!(fields.insert(field.id), "{name}: the field {} is there twice", field.id);
            assert!(is_id(field.id), "{name}: the field id {:?} is not allowed", field.id);
            assert!(!field.name.trim().is_empty(), "{name}: {} has no name", field.id);
            assert!(!field.help.trim().is_empty(), "{name}: {} has no help text", field.id);
        }
    }
}

fn is_id(id: &str) -> bool {
    !id.is_empty() && id.bytes().all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_'))
}

#[test]
fn secret_fields_are_marked() {
    for info in all() {
        for field in info.fields {
            let sounds_secret =
                ["token", "password", "secret", "key"].iter().any(|word| field.id.contains(word));
            assert!(!sounds_secret || field.secret, "{}: {} is a secret", name(&info), field.id);
        }
    }
}

#[test]
fn every_kind_has_its_example() {
    let found: BTreeSet<_> = all().iter().map(|info| (info.kind, info.id)).collect();
    for example in [
        (Kind::Notifications, "webhook"),
        (Kind::Dns, "cloudflare"),
        (Kind::SecretStores, "vault"),
        (Kind::LogSinks, "loki"),
        (Kind::Databases, "postgres"),
        (Kind::Git, "plain"),
        (Kind::BackupStores, "local"),
        (Kind::Clouds, "hetzner"),
        (Kind::SignIn, "oidc"),
        (Kind::Registries, "plain"),
        (Kind::Ai, "compatible"),
    ] {
        assert!(found.contains(&example), "{example:?} is missing");
    }
}

#[test]
fn a_provider_is_described_as_json() {
    let info = all().into_iter().find(|info| info.id == "cloudflare").unwrap();
    let json = serde_json::to_value(info).unwrap();
    assert_eq!(json["kind"], "dns");
    assert_eq!(json["label"], "experimental");
    assert_eq!(json["fields"][0]["id"], "api_token");
    assert_eq!(json["fields"][0]["secret"], true);
    assert_eq!(json["fields"][0]["required"], true);
}

#[test]
fn a_missing_setting_is_named() {
    let blank = Settings::from([("api_token".into(), Secret::from("  "))]);
    for settings in [Settings::new(), blank] {
        let error = open::<dyn DnsProvider>("cloudflare", settings).err().unwrap();
        assert!(matches!(&error, Error::Invalid { field, .. } if field == "api_token"), "{error}");
        assert!(error.public_message().contains("Cloudflare"), "{error}");
    }
}

#[test]
fn an_unknown_provider_is_not_found() {
    let error = open::<dyn Notifier>("pigeon", Settings::new()).err().unwrap();
    assert_eq!(error.code(), "not_found");
}
