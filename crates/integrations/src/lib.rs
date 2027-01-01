//! One folder per kind of integration, one file per provider.
//!
//! # Adding a provider
//!
//! Add one file to the folder of its kind, and change nothing else. It is found by itself.
//!
//! 1. Copy the example of that kind, such as `dns/cloudflare.rs`, and register the provider with
//!    `inventory::submit!`. Label it `Experimental` until it was tried with a real account.
//! 2. Do what the trait's comments in `mod.rs` ask. They are what the callers rely on.
//! 3. Send requests with `Http`. It names the provider in errors, keeps secrets out of them, and
//!    does not connect to this server itself. Whoever connects without it must use
//!    `Reach::connect`, and may repeat the other side's words only if `Reach::first_team` is set.
//! 4. Test it in the same file against a stand-in: one test that it works, one that it explains a
//!    refusal. For that, keep the provider's address in a value the test can set.
//!
//! `tests/providers.rs` checks the rest.

pub mod ai;
mod aws;
pub mod backup_stores;
pub mod clouds;
pub mod databases;
pub mod dns;
pub mod git;
mod http;
pub mod log_sinks;
pub mod network;
pub mod notifications;
pub mod registries;
pub mod secret_stores;
mod settings;
pub mod sign_in;
mod signature;

use podnest_core::{Error, Result};
use serde::Serialize;

pub use http::at_most;
pub use settings::Settings;

/// The kinds of integration. In JSON they have the names of their folders.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Ai,
    BackupStores,
    Clouds,
    Databases,
    Dns,
    Git,
    LogSinks,
    Notifications,
    Registries,
    SecretStores,
    SignIn,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Label {
    Stable,
    /// Tested against a stand-in only, not yet with a real account.
    Experimental,
}

/// One field of the form that the dashboard shows for a provider.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct Field {
    pub id: &'static str,
    pub name: &'static str,
    /// Says in one or two sentences what to fill in and where to find it.
    pub help: &'static str,
    /// Never shown again after it was saved.
    pub secret: bool,
    pub required: bool,
}

impl Field {
    /// A required field that may be shown.
    pub const fn text(id: &'static str, name: &'static str, help: &'static str) -> Self {
        Self { id, name, help, secret: false, required: true }
    }

    /// A required field that is never shown again.
    pub const fn secret(id: &'static str, name: &'static str, help: &'static str) -> Self {
        Self { id, name, help, secret: true, required: true }
    }

    pub const fn optional(self) -> Self {
        Self { required: false, ..self }
    }
}

/// One provider of the kind `T`, such as `Provider<dyn DnsProvider>`.
pub struct Provider<T: ?Sized + 'static> {
    pub id: &'static str,
    pub name: &'static str,
    pub label: Label,
    pub fields: &'static [Field],
    /// Only reads the settings. It does not connect, because it also runs when a form is saved.
    pub open: fn(Settings) -> Result<Box<T>>,
}

/// What `GET /providers` returns for one provider.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct ProviderInfo {
    pub kind: Kind,
    pub id: &'static str,
    pub name: &'static str,
    pub label: Label,
    pub fields: &'static [Field],
}

/// Ties the trait of a kind to its `Kind`.
pub trait Integration: 'static {
    const KIND: Kind;
}

/// Every provider of one kind, in no fixed order.
pub fn providers<T>() -> impl Iterator<Item = &'static Provider<T>>
where
    T: ?Sized + Integration,
    Provider<T>: inventory::Collect,
{
    inventory::iter::<Provider<T>>.into_iter()
}

/// Opens a provider with a person's settings: `open::<dyn DnsProvider>("cloudflare", settings)`.
///
/// An empty value counts as not filled in. A setting the provider does not know is ignored, so
/// that settings saved by an older version still open.
///
/// It treats the settings as those of any team. For what may belong to the first team, use
/// `open_with`.
pub fn open<T>(id: &str, mut settings: Settings) -> Result<Box<T>>
where
    T: ?Sized + Integration,
    Provider<T>: inventory::Collect,
{
    let provider =
        providers::<T>().find(|p| p.id == id).ok_or_else(|| Error::not_found("provider"))?;
    settings.retain(|_, value| !value.expose().trim().is_empty());
    for field in provider.fields {
        if field.required && !settings.contains_key(field.id) {
            let message = format!("{} needs the field \"{}\".", provider.name, field.name);
            return Err(Error::invalid(field.id, message));
        }
    }
    (provider.open)(settings)
}

/// Like `open`, and says whether the settings belong to the first team, the one that owns the
/// install (`podnest_actions::instance_team`). Only for that team does Podnest connect to private
/// networks, and only that team sees in errors what the other side answered.
pub fn open_with<T>(id: &str, mut settings: Settings, first_team: bool) -> Result<Box<T>>
where
    T: ?Sized + Integration,
    Provider<T>: inventory::Collect,
{
    settings.reach = network::Reach::new(first_team);
    open(id, settings)
}

/// Describes every provider, sorted by kind and name.
pub fn all() -> Vec<ProviderInfo> {
    let mut all = Vec::new();
    describe::<dyn ai::AiProvider>(&mut all);
    describe::<dyn backup_stores::BackupStore>(&mut all);
    describe::<dyn clouds::CloudProvider>(&mut all);
    describe::<dyn databases::DatabaseEngine>(&mut all);
    describe::<dyn dns::DnsProvider>(&mut all);
    describe::<dyn git::GitHost>(&mut all);
    describe::<dyn log_sinks::LogSink>(&mut all);
    describe::<dyn notifications::Notifier>(&mut all);
    describe::<dyn registries::ImageRegistry>(&mut all);
    describe::<dyn secret_stores::SecretStore>(&mut all);
    describe::<dyn sign_in::SignInProvider>(&mut all);
    all.sort_by_key(|info| (info.kind, info.name));
    all
}

fn describe<T>(all: &mut Vec<ProviderInfo>)
where
    T: ?Sized + Integration,
    Provider<T>: inventory::Collect,
{
    all.extend(providers::<T>().map(|p| ProviderInfo {
        kind: T::KIND,
        id: p.id,
        name: p.name,
        label: p.label,
        fields: p.fields,
    }));
}

/// Registers the trait of a kind. Called once, in each `mod.rs`.
macro_rules! integration {
    ($kind:ident, $interface:ident) => {
        impl crate::Integration for dyn $interface {
            const KIND: crate::Kind = crate::Kind::$kind;
        }
        inventory::collect!(crate::Provider<dyn $interface>);
    };
}
use integration;
