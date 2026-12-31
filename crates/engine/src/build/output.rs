//! What comes out of a build: its log and its image.

use std::{
    collections::{BTreeMap, HashMap},
    io::Read,
};

use base64::{Engine, prelude::BASE64_STANDARD};
use podnest_core::{Clock, LogLine, Secret, Stream, SystemClock};
use serde::Deserialize;

use super::LogSender;

/// Shorter values are not hidden in the log. Hiding every "1" or "true" would make it unreadable.
const SHORTEST_HIDDEN: usize = 8;

/// Sends lines to whoever follows the build, with the values of the env vars taken out.
pub struct BuildLog {
    to: LogSender,
    hidden: Vec<String>,
}

impl BuildLog {
    pub fn new(to: LogSender, env: &BTreeMap<String, Secret>) -> Self {
        // A log line never holds a line break, so each line of a value is hidden by itself.
        let mut hidden: Vec<String> = env
            .values()
            .flat_map(|value| value.expose().lines())
            .map(str::trim)
            .filter(|line| line.len() >= SHORTEST_HIDDEN)
            .map(str::to_owned)
            .collect();
        // The longest first, in case one value is a part of another.
        hidden.sort_by_key(|line| std::cmp::Reverse(line.len()));
        Self { to, hidden }
    }

    pub fn hide(&self, text: &str) -> String {
        self.hidden.iter().fold(text.to_owned(), |text, secret| text.replace(secret, "***"))
    }

    /// A line from Podnest itself.
    pub async fn say(&self, text: &str) {
        self.line("build", Stream::Podnest, text).await;
    }

    pub async fn line(&self, source: &str, stream: Stream, text: &str) {
        let line = LogLine {
            at_ms: SystemClock.now_ms(),
            source: self.hide(source),
            stream,
            text: self.hide(text),
        };
        // Nobody listening is no reason to stop a build.
        self.to.send(line).await.ok();
    }
}

/// Cuts a stream of bytes into lines.
#[derive(Default)]
pub struct Lines(Vec<u8>);

impl Lines {
    pub fn push(&mut self, bytes: &[u8]) -> Vec<String> {
        self.0.extend_from_slice(bytes);
        let Some(end) = self.0.iter().rposition(|byte| *byte == b'\n') else { return vec![] };
        let rest = self.0.split_off(end + 1);
        let whole = std::mem::replace(&mut self.0, rest);
        String::from_utf8_lossy(&whole[..end]).split('\n').map(tidy).collect()
    }

    /// The last line, if it had no line break.
    pub fn rest(&mut self) -> Option<String> {
        let rest = std::mem::take(&mut self.0);
        (!rest.is_empty()).then(|| tidy(&String::from_utf8_lossy(&rest)))
    }
}

/// A progress bar writes over its own line many times. Only the last state is kept.
fn tidy(line: &str) -> String {
    let line = line.trim_end_matches('\r');
    line.rsplit('\r').next().unwrap_or(line).to_owned()
}

/// Reads what `buildctl --progress=rawjson` writes.
#[derive(Default)]
pub struct Progress {
    steps: HashMap<String, Step>,
    /// The last line that is not progress, which is how `buildctl` says what went wrong.
    pub error: Option<String>,
}

#[derive(Default)]
struct Step {
    name: String,
    announced: bool,
    out: Lines,
    err: Lines,
}

#[derive(Deserialize)]
struct Status {
    #[serde(default)]
    vertexes: Vec<Vertex>,
    #[serde(default)]
    logs: Vec<Log>,
}

#[derive(Deserialize)]
struct Vertex {
    digest: String,
    #[serde(default)]
    name: String,
    started: Option<String>,
    completed: Option<String>,
    #[serde(default)]
    cached: bool,
}

#[derive(Deserialize)]
struct Log {
    vertex: String,
    #[serde(default)]
    stream: i64,
    data: String,
}

pub type Said = (String, Stream, String);

impl Progress {
    pub fn read(&mut self, line: &str) -> Vec<Said> {
        let Ok(status) = serde_json::from_str::<Status>(line) else {
            if !line.trim().is_empty() {
                self.error = Some(line.trim().to_owned());
            }
            return vec![];
        };
        let mut said = vec![];
        for vertex in status.vertexes {
            let step = self.steps.entry(vertex.digest).or_default();
            step.name = vertex.name;
            // BuildKit's own small steps are of no interest.
            let own = step.name.starts_with("[internal]");
            if vertex.started.is_some() && !step.announced && !own {
                step.announced = true;
                let cached = if vertex.cached { " (from the cache)" } else { "" };
                said.push(("build".into(), Stream::Podnest, format!("{}{cached}", step.name)));
            }
            if vertex.completed.is_some() {
                step.finish(&mut said);
            }
        }
        for log in status.logs {
            let step = self.steps.entry(log.vertex).or_default();
            let bytes = BASE64_STANDARD.decode(log.data).unwrap_or_default();
            let (lines, stream) = match log.stream {
                2 => (step.err.push(&bytes), Stream::Err),
                _ => (step.out.push(&bytes), Stream::Out),
            };
            said.extend(lines.into_iter().map(|text| (step.name.clone(), stream, text)));
        }
        said
    }

    pub fn finish(&mut self) -> Vec<Said> {
        let mut said = vec![];
        for step in self.steps.values_mut() {
            step.finish(&mut said);
        }
        said
    }
}

impl Step {
    fn finish(&mut self, said: &mut Vec<Said>) {
        for (lines, stream) in [(&mut self.out, Stream::Out), (&mut self.err, Stream::Err)] {
            said.extend(lines.rest().map(|text| (self.name.clone(), stream, text)));
        }
    }
}

/// Finds the port in an image that is being saved as a tar archive. Reads it to the end.
pub fn port_of_image(tar: impl Read) -> std::io::Result<Option<u16>> {
    #[derive(Deserialize)]
    struct Manifest {
        #[serde(rename = "Config")]
        config: String,
    }
    // The configuration may come before the list that says which file it is.
    let mut small = HashMap::new();
    for entry in tar::Archive::new(tar).entries()? {
        let mut entry = entry?;
        if entry.size() > 1024 * 1024 {
            continue;
        }
        let name = entry.path()?.to_string_lossy().into_owned();
        let mut bytes = vec![];
        entry.read_to_end(&mut bytes)?;
        if matches!(bytes.first(), Some(b'{' | b'[')) {
            small.insert(name, bytes);
        }
    }
    Ok(small
        .get("manifest.json")
        .and_then(|list| serde_json::from_slice::<Vec<Manifest>>(list).ok())
        .and_then(|list| small.get(&list.first()?.config))
        .and_then(|config| port_of_config(config)))
}

fn port_of_config(json: &[u8]) -> Option<u16> {
    #[derive(Deserialize)]
    struct Image {
        config: Config,
    }
    #[derive(Deserialize)]
    struct Config {
        #[serde(rename = "Env", default)]
        env: Option<Vec<String>>,
        #[serde(rename = "ExposedPorts", default)]
        ports: Option<BTreeMap<String, serde_json::Value>>,
    }
    let config = serde_json::from_slice::<Image>(json).ok()?.config;
    let ports = config.ports.unwrap_or_default();
    port_of(&config.env.unwrap_or_default(), ports.keys())
}

/// The port an image says it listens on: its `PORT`, or else its only `EXPOSE`.
pub(crate) fn port_of<'a>(
    env: &[String],
    exposed: impl IntoIterator<Item = &'a String>,
) -> Option<u16> {
    let from_env = env.iter().find_map(|line| line.strip_prefix("PORT="));
    if let Some(port) = from_env.and_then(|port| port.parse().ok()) {
        return Some(port);
    }
    let mut ports = exposed.into_iter().filter_map(|port| port.strip_suffix("/tcp")?.parse().ok());
    match (ports.next(), ports.next()) {
        (Some(port), None) => Some(port),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_are_hidden_in_the_log() {
        let env =
            [("A", "hunter2-hunter2"), ("B", "first line\nx\nhunter2-hunter2-more"), ("C", "1")];
        let env = env.map(|(name, value)| (name.to_owned(), Secret::from(value)));
        let log = BuildLog::new(tokio::sync::mpsc::channel(1).0, &env.into());
        assert_eq!(log.hide("a hunter2-hunter2-more b"), "a *** b");
        assert_eq!(log.hide("hunter2-hunter2, first line, 1"), "***, ***, 1");
    }

    #[test]
    fn lines_can_arrive_in_pieces() {
        let mut lines = Lines::default();
        assert!(lines.push("caf\u{e9}".as_bytes()[..4].as_ref()).is_empty());
        assert_eq!(lines.push(b"\xa9\r\n 10%\r 99%\nend"), ["café", " 99%"]);
        assert_eq!(lines.rest().unwrap(), "end");
        assert_eq!(lines.rest(), None);
    }

    #[test]
    fn progress_becomes_lines_with_the_name_of_their_step() {
        let mut progress = Progress::default();
        let start = r#"{"vertexes":[{"digest":"d1","name":"[2/2] RUN x","started":"t"},
            {"digest":"d2","name":"[internal] load","started":"t"}]}"#;
        let step = "[2/2] RUN x".to_owned();
        assert_eq!(progress.read(start), [("build".into(), Stream::Podnest, step.clone())]);
        let log = format!(
            r#"{{"logs":[{{"vertex":"d1","stream":2,"data":"{}"}}]}}"#,
            BASE64_STANDARD.encode("one\ntwo")
        );
        assert_eq!(progress.read(&log), [(step.clone(), Stream::Err, "one".into())]);
        let done =
            r#"{"vertexes":[{"digest":"d1","name":"[2/2] RUN x","started":"t","completed":"t"}]}"#;
        assert_eq!(progress.read(done), [(step, Stream::Err, "two".into())]);
        assert!(progress.read("error: failed to solve: no").is_empty());
        assert_eq!(progress.error.unwrap(), "error: failed to solve: no");
    }

    #[test]
    fn the_port_comes_from_the_image() {
        let port = |config: &str| port_of_config(format!(r#"{{"config":{config}}}"#).as_bytes());
        assert_eq!(port(r#"{"Env":["PORT=5000"],"ExposedPorts":{"80/tcp":{}}}"#), Some(5000));
        assert_eq!(port(r#"{"Env":["PORT=x"],"ExposedPorts":{"80/tcp":{}}}"#), Some(80));
        assert_eq!(port(r#"{"ExposedPorts":{"53/udp":{},"80/tcp":{}}}"#), Some(80));
        assert_eq!(port(r#"{"ExposedPorts":{"80/tcp":{},"443/tcp":{}}}"#), None);
        assert_eq!(port(r#"{"Env":null}"#), None);
    }
}
