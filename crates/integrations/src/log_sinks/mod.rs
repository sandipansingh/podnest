//! Places that Podnest copies app logs to.

use async_trait::async_trait;
use podnest_core::{LogLine, Result};

automod::dir!("src/log_sinks");
crate::integration!(LogSinks, LogSink);

#[async_trait]
pub trait LogSink: Send + Sync {
    /// Sends a batch of lines, oldest first. `Ok` means that the provider took all of them.
    ///
    /// After an error the caller may send the same batch again, so some lines can arrive twice.
    /// Without lines, nothing is sent.
    async fn send(&self, lines: &[LogLine]) -> Result<()>;
}
