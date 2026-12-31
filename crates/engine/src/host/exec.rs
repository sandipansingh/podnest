//! A command that runs inside a container.

use std::{collections::VecDeque, io, pin::Pin, time::Duration};

use anyhow::Context;
use bollard::{Docker, container::LogOutput, errors::Error as DockerError};
use bytes::Bytes;
use futures_util::{Stream, TryStreamExt, stream, stream::BoxStream};
use podnest_core::Result;
use tokio::{
    io::{AsyncReadExt, AsyncWrite, AsyncWriteExt},
    sync::oneshot,
    time::sleep,
};
use tokio_util::{io::StreamReader, task::AbortOnDropHandle};

use super::{
    BoxRead,
    local::{MOST_OUTPUT, container_error},
};

/// How much of the error output is kept for the reason of a failure. The end says the most.
const KEPT_ERRORS: usize = 8 * 1024;

/// How long a command gets to start before its input ends, if there is none. Docker can lose an end
/// that comes earlier, in about 1 of 200 cases, and then the command waits for it forever.
const UNTIL_STARTED: Duration = Duration::from_secs(1);

/// All of an output that is known to be short. The server may be another one, so it is given up when it
/// is not.
pub(crate) async fn whole(
    output: impl Stream<Item = Result<LogOutput, DockerError>> + Unpin,
) -> Result<Vec<u8>, DockerError> {
    up_to(MOST_OUTPUT, output).await
}

/// The same with a limit of its own.
pub(crate) async fn up_to(
    most: usize,
    mut output: impl Stream<Item = Result<LogOutput, DockerError>> + Unpin,
) -> Result<Vec<u8>, DockerError> {
    let mut all = Vec::new();
    while let Some(part) = output.try_next().await? {
        all.extend_from_slice(&part.into_bytes());
        if all.len() > most {
            return Err(io::Error::other("the output is too large").into());
        }
    }
    Ok(all)
}

pub struct Running {
    pub docker: Docker,
    pub id: String,
    pub output: BoxStream<'static, Result<LogOutput, DockerError>>,
    pub input: Pin<Box<dyn AsyncWrite + Send>>,
}

/// What reading the output needs to keep.
struct Reading {
    running: Running,
    errors: VecDeque<u8>,
    /// Ends the copying when nobody reads the output any more.
    copying: Option<AbortOnDropHandle<()>>,
    broken_input: oneshot::Receiver<io::Error>,
}

impl Running {
    /// The next part of the output. A connection that breaks off is an error, because the command
    /// may still end well after that.
    pub async fn next(&mut self) -> Result<Option<LogOutput>, DockerError> {
        match self.output.try_next().await? {
            // Without a terminal, only half a part at the end of the output arrives as this.
            Some(LogOutput::Console { .. }) => {
                Err(io::Error::other("the connection to Docker broke off").into())
            }
            part => Ok(part),
        }
    }

    /// Only after the output has ended.
    pub async fn exit_code(&mut self) -> Result<i64> {
        let ended = self.docker.inspect_exec(&self.id).await.map_err(container_error)?;
        Ok(ended.exit_code.context("the command was cut off")?)
    }

    pub fn into_read(mut self, input: Option<BoxRead>) -> BoxRead {
        let (tell, broken_input) = oneshot::channel();
        let copying = input.map(|input| {
            // Beside the reading, because a command may answer before it has read everything.
            let to = std::mem::replace(&mut self.input, Box::pin(tokio::io::sink()));
            AbortOnDropHandle::new(tokio::spawn(copy(input, to, tell)))
        });
        let reading = Reading { running: self, errors: VecDeque::new(), copying, broken_input };
        let output = stream::try_unfold(reading, async |mut reading| {
            Ok::<_, io::Error>(reading.next().await?.map(|bytes| (bytes, reading)))
        });
        Box::pin(StreamReader::new(Box::pin(output)))
    }
}

impl Reading {
    async fn next(&mut self) -> io::Result<Option<Bytes>> {
        while let Some(part) = self.running.next().await.map_err(io::Error::other)? {
            match part {
                LogOutput::StdErr { message } => {
                    self.errors.extend(message);
                    let extra = self.errors.len().saturating_sub(KEPT_ERRORS);
                    self.errors.drain(..extra);
                }
                part => return Ok(Some(part.into_bytes())),
            }
        }
        self.copying = None;
        if let Ok(error) = self.broken_input.try_recv() {
            return Err(io::Error::other(format!("the input broke off: {error}")));
        }
        match self.running.exit_code().await.map_err(io::Error::other)? {
            0 => Ok(None),
            code => {
                let errors = String::from_utf8_lossy(self.errors.make_contiguous()).into_owned();
                let reason = format!("the command ended with code {code}: {}", errors.trim());
                Err(io::Error::other(reason))
            }
        }
    }
}

/// Copies until either side ends. Only a failure to read is told: a command that stops reading
/// tells why with its exit code.
async fn copy(
    mut from: BoxRead,
    mut to: Pin<Box<dyn AsyncWrite + Send>>,
    tell: oneshot::Sender<io::Error>,
) {
    let mut buffer = vec![0; 64 * 1024];
    let mut empty = true;
    loop {
        match from.read(&mut buffer).await {
            Ok(0) => break,
            Ok(count) => {
                empty = false;
                if to.write_all(&buffer[..count]).await.is_err() {
                    break;
                }
            }
            Err(error) => {
                // Before the input is closed, because the command may end right after that.
                tell.send(error).ok();
                break;
            }
        }
    }
    if empty {
        sleep(UNTIL_STARTED).await;
    }
    to.shutdown().await.ok();
}

#[cfg(test)]
mod tests {
    use tokio::time::Instant;

    use super::*;

    async fn closed_after(input: &'static [u8]) -> Duration {
        let (to, mut command) = tokio::io::duplex(1024);
        let start = Instant::now();
        let copying = tokio::spawn(copy(Box::pin(input), Box::pin(to), oneshot::channel().0));
        let mut read = Vec::new();
        command.read_to_end(&mut read).await.unwrap();
        assert_eq!(read, input);
        copying.await.unwrap();
        start.elapsed()
    }

    #[tokio::test(start_paused = true)]
    async fn an_empty_input_ends_only_after_the_command_has_started() {
        assert_eq!(closed_after(b"").await, UNTIL_STARTED);
        assert_eq!(closed_after(b"data").await, Duration::ZERO);
    }

    #[tokio::test]
    async fn an_output_that_never_ends_is_given_up() {
        let part = |size| Ok(LogOutput::StdOut { message: vec![b'a'; size].into() });
        let short = whole(stream::iter([part(2), part(3)])).await;
        assert_eq!(short.unwrap(), b"aaaaa");
        assert!(whole(stream::repeat_with(|| part(1024 * 1024))).await.is_err());
    }
}
