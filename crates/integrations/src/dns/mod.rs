//! Places that hold a domain's DNS records.

use async_trait::async_trait;
use podnest_core::Result;

automod::dir!("src/dns");
crate::integration!(Dns, DnsProvider);

#[async_trait]
pub trait DnsProvider: Send + Sync {
    /// Every domain this account can change, also when there are several pages of them.
    async fn zones(&self) -> Result<Vec<Zone>>;

    /// Makes sure the record exists. Doing it twice changes nothing.
    ///
    /// An A, AAAA or CNAME record replaces all others with the same name and type. A TXT record is
    /// added next to them, because one name can need several: a certificate for `example.com` and
    /// `*.example.com` puts two at `_acme-challenge.example.com`.
    async fn put(&self, zone: &Zone, record: &Record) -> Result<()>;

    /// Removes exactly this record. One with the same name and another value stays. It is no error
    /// if the record is already gone.
    async fn remove(&self, zone: &Zone, record: &Record) -> Result<()>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Zone {
    /// The provider's own id for it.
    pub id: String,
    /// The domain without a dot at the end, such as `example.com`.
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    /// The full name without a dot at the end, such as `shop.example.com` or `*.apps.example.com`.
    pub name: String,
    pub kind: RecordKind,
    /// The plain value, without quotes for TXT and without a dot at the end for CNAME.
    pub value: String,
    /// Empty means the provider's own default.
    pub ttl_seconds: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RecordKind {
    A,
    Aaaa,
    Cname,
    Txt,
}

impl RecordKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::A => "A",
            Self::Aaaa => "AAAA",
            Self::Cname => "CNAME",
            Self::Txt => "TXT",
        }
    }
}
