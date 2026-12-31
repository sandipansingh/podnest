//! A Dockerfile that a person pastes. It can hold passwords, so it is sealed in the settings of its
//! app, and each version keeps the one it was made with.

use async_trait::async_trait;
use podnest_core::{Error, OrInternal, Result, Secret};
use podnest_db::{WriteTx, entities::deploys, sea_orm::EntityTrait};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa::ToSchema;

use super::{AppSettings, BuildMethod, BuildPlace, Found};
use crate::{Action, Change, Cx, Risk, Target, Undo, register_action};

/// Its name in the settings. Only the actions here write it.
pub(super) const KEY: &str = "dockerfile";
/// The name of the file that `engine` makes from the text.
pub const FILE: &str = "Dockerfile";
/// Every deploy keeps a copy.
const LONGEST: usize = 64 * 1024;

fn place(service_id: &str) -> String {
    format!("services.dockerfile:{service_id}")
}

pub(crate) fn seal_dockerfile(cx: &Cx, service_id: &str, text: &Secret) -> Result<String> {
    cx.secrets.seal(text.expose().as_bytes(), &place(service_id))
}

/// The text in the settings of an app or of one of its versions.
pub fn open_dockerfile(cx: &Cx, service_id: &str, settings: &Value) -> Result<Option<Secret>> {
    let Some(sealed) = settings[KEY].as_str() else { return Ok(None) };
    let bytes = cx.secrets.open(sealed, &place(service_id))?;
    Ok(Some(String::from_utf8(bytes.to_vec()).internal()?.into()))
}

/// Refuses settings that a pasted Dockerfile cannot have. They would do nothing.
pub(super) fn check_settings(settings: &AppSettings) -> Result<()> {
    let wrong = |name: &str, why: &str| Err(Error::invalid(name, why));
    let fits = match &settings.build {
        BuildMethod::Auto => true,
        BuildMethod::Dockerfile { path, .. } => path.trim_start_matches("./") == FILE,
        _ => false,
    };
    if !fits {
        return wrong(
            "build",
            "This app is built from a pasted Dockerfile. Choose the way to build called \
             Dockerfile, with \"Dockerfile\" as its path, or another source.",
        );
    }
    for (name, value) in [
        ("install_command", &settings.install_command),
        ("build_command", &settings.build_command),
        ("output_dir", &settings.output_dir),
        ("patch", &settings.patch),
    ] {
        if value.is_some() {
            return wrong(
                name,
                "An app from a pasted Dockerfile cannot use this. Change its text.",
            );
        }
    }
    if settings.build_on == BuildPlace::Github {
        return wrong(
            "build_on",
            "GitHub can only build code from a repository. A pasted Dockerfile is built on the \
             server.",
        );
    }
    Ok(())
}

/// Shows the pasted text of an app or of one of its versions, to whoever may change it. It may hold
/// passwords, so this is written down, and an AI needs a person's approval.
#[derive(Serialize, Deserialize)]
pub struct ShowDockerfile {
    /// Of the app.
    pub id: String,
    /// Empty means the text that the next deploy uses.
    pub deploy_id: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub struct ShownDockerfile {
    pub dockerfile: String,
}

register_action!(ShowDockerfile);

impl ShowDockerfile {
    async fn settings(&self, tx: &WriteTx) -> Result<Value> {
        let service = Found::find_active(&**tx, &self.id).await?.service;
        let Some(deploy_id) = &self.deploy_id else { return Ok(service.settings.0) };
        let deploy = deploys::Entity::find_by_id(deploy_id).one(&**tx).await?;
        let deploy = deploy.filter(|deploy| deploy.service_id == service.id);
        Ok(deploy.ok_or_else(|| Error::not_found("deploy"))?.settings.0)
    }
}

#[async_trait]
impl Action for ShowDockerfile {
    const NAME: &'static str = "services.show_dockerfile";
    const PERMISSION: &'static str = "services.update";
    const RISK: Risk = Risk::Risky;
    type Output = ShownDockerfile;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(Found::find_active(&**tx, &self.id).await?.app()?.target())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        if self.settings(tx).await?[KEY].is_null() {
            return Err(Error::conflict(
                "No pasted Dockerfile is saved here. After an import, paste it again.",
            ));
        }
        let now = json!({ "deploy_id": self.deploy_id });
        let warnings = vec!["The Dockerfile is shown with everything in it.".to_owned()];
        Ok(Change { before: now.clone(), after: now, warnings })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(ShownDockerfile, Undo)> {
        let text = open_dockerfile(cx, &self.id, &self.settings(tx).await?)?.unwrap_or_default();
        let shown = ShownDockerfile { dockerfile: text.expose().to_owned() };
        Ok((shown, Undo::Impossible { reason: "Nothing was changed.".to_owned() }))
    }
}

/// What the history and a plan say about a new text, instead of the text.
pub(super) fn about(text: &Secret) -> String {
    format!("A new text with {} lines", text.expose().lines().count())
}

/// Refuses a text that can never be built. There is nothing beside it, so it cannot copy files.
pub(super) fn check(text: &Secret) -> Result<()> {
    check_as(text, |file| format!("\"{file}\""))
}

/// Why this text can never be built, without a word of it. For places that keep it forever.
pub(crate) fn refused_dockerfile(text: &Secret) -> Option<String> {
    check_as(text, |_| "a file".to_owned()).err().map(|error| error.public_message())
}

fn check_as(text: &Secret, shown: impl Fn(&str) -> String) -> Result<()> {
    let text = text.expose();
    let wrong = |message: String| Err(Error::invalid(KEY, message));
    if text.trim().is_empty() {
        return wrong("The Dockerfile is empty.".to_owned());
    }
    if text.len() > LONGEST {
        return wrong("The Dockerfile may have at most 64 KB.".to_owned());
    }
    if text.contains('\0') {
        return wrong("The Dockerfile must be plain text.".to_owned());
    }
    let all = instructions(text);
    if !all.iter().any(|one| one.name == "FROM") {
        return wrong("The Dockerfile has no line that starts with FROM.".to_owned());
    }
    for one in &all {
        if let Some(file) = one.local_file() {
            return wrong(format!(
                "Line {} of the Dockerfile takes {} from a folder, but a pasted Dockerfile \
                 has no files beside it. Get the files with RUN git clone or with ADD and a web \
                 address, write them with COPY <<EOF, or choose a Git repository or your files as \
                 the source.",
                one.line,
                shown(&file)
            ));
        }
    }
    Ok(())
}

struct Instruction {
    line: usize,
    /// In capitals.
    name: String,
    rest: String,
}

/// Reads a Dockerfile only as far as needed to find its instructions: BuildKit does the rest.
fn instructions(text: &str) -> Vec<Instruction> {
    let escape = escape_of(text);
    let is_note = |line: &str| line.trim().is_empty() || line.trim_start().starts_with('#');
    let mut lines = text.lines().enumerate();
    let mut all = Vec::new();
    while let Some((number, first)) = lines.next() {
        if is_note(first) {
            continue;
        }
        let mut whole = String::new();
        let mut line = first;
        loop {
            // Notes and empty lines may stand between the lines of one instruction.
            let end = line.trim_end();
            let more = match end.strip_suffix(escape) {
                _ if !whole.is_empty() && is_note(line) => true,
                Some(part) => {
                    whole += part;
                    whole.push(' ');
                    true
                }
                None => {
                    whole += end;
                    false
                }
            };
            match if more { lines.next() } else { None } {
                Some((_, next)) => line = next,
                None => break,
            }
        }
        let whole = whole.trim();
        let (name, rest) = whole.split_once(char::is_whitespace).unwrap_or((whole, ""));
        let name = name.to_ascii_uppercase();
        if ["RUN", "COPY", "ADD"].contains(&&*name) {
            for (end, tabs) in words(rest).iter().filter_map(|word| here_document(word)) {
                let is_end =
                    |line: &str| end == if tabs { line.trim_start_matches('\t') } else { line };
                lines.by_ref().find(|(_, line)| is_end(line));
            }
        }
        all.push(Instruction { line: number + 1, name, rest: rest.trim().to_owned() });
    }
    all
}

/// The sign that joins lines. A Dockerfile for Windows can choose another one in its first lines.
fn escape_of(text: &str) -> char {
    for line in text.lines() {
        let Some((name, value)) = line.trim().strip_prefix('#').and_then(|it| it.split_once('='))
        else {
            break;
        };
        if name.trim().eq_ignore_ascii_case("escape") {
            return value.trim().chars().next().unwrap_or('\\');
        }
    }
    '\\'
}

/// Splits at spaces, but not inside quotes. The quotes stay.
fn words(text: &str) -> Vec<String> {
    let (mut all, mut word, mut quote) = (Vec::new(), String::new(), None);
    for c in text.chars() {
        if c.is_whitespace() && quote.is_none() {
            all.push(std::mem::take(&mut word));
            continue;
        }
        match quote {
            Some(open) if open == c => quote = None,
            None if c == '"' || c == '\'' => quote = Some(c),
            _ => {}
        }
        word.push(c);
    }
    all.push(word);
    all.retain(|word| !word.is_empty());
    all
}

/// The word that ends a text inside the Dockerfile, for `<<EOF`, and whether tabs before it count
/// as nothing.
fn here_document(word: &str) -> Option<(String, bool)> {
    let after = word.trim_start_matches(|c: char| c.is_ascii_digit()).strip_prefix("<<")?;
    let (end, tabs) = after.strip_prefix('-').map_or((after, false), |end| (end, true));
    let end = end.replace(['"', '\''], "");
    (!end.is_empty() && !end.contains('<')).then_some((end, tabs))
}

impl Instruction {
    /// The first file that this takes from the folder of the Dockerfile.
    fn local_file(&self) -> Option<String> {
        if self.name != "COPY" && self.name != "ADD" {
            return None;
        }
        let mut rest = &*self.rest;
        while rest.starts_with("--") {
            let (flag, after) = rest.split_once(char::is_whitespace)?;
            if flag.starts_with("--from=") {
                return None;
            }
            rest = after.trim_start();
        }
        let mut files = serde_json::from_str::<Vec<String>>(rest).unwrap_or_else(|_| words(rest));
        files.pop();
        let elsewhere = |file: &str| {
            let address = file.contains("://") || (file.contains('@') && file.contains(':'));
            // What a variable holds is known only in the build.
            here_document(file).is_some() || (self.name == "ADD" && (address || file.contains('$')))
        };
        files.into_iter().find(|file| !elsewhere(file)).map(|file| file.replace(['"', '\''], ""))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn why(text: &str) -> String {
        check(&text.into()).unwrap_err().public_message()
    }

    #[test]
    fn a_dockerfile_that_needs_no_files_is_fine() {
        for text in [
            "FROM alpine",
            "# syntax=docker/dockerfile:1\r\nfrom alpine\r\nCMD [\"sh\"]\r\n",
            "ARG V=3\nFROM alpine:$V AS build\nFROM scratch\nCOPY --from=build --chown=1 /a /b /c/",
            "FROM alpine\nCOPY --from=nginx:1 [\"/a b\", \"/c\"]",
            "FROM alpine\nADD https://example.com/a.tgz /a\nADD git@example.com:a/b.git /b",
            "FROM alpine\nADD --checksum=sha256:1 HTTPS://example.com/a \\\n  /a",
            "FROM alpine\nARG URL\nADD $URL /a",
            "FROM alpine\nCOPY <<EOF /a\nCOPY x y\nEOF\nRUN <<-'END' sh\n\tCOPY x y\n\tEND\nCMD a",
            "FROM alpine\nCOPY <<A <<\"B\" /to/\none\nA\nCOPY x y\nB",
            "FROM alpine\nRUN echo \\\n# COPY a note\n\n  COPY x y",
            "# escape=`\nFROM alpine\nRUN echo `\nCOPY x y",
            "FROM alpine\nONBUILD COPY . .",
            "FROM alpine\nRUN cat <<<word && echo $((1<<2))\nCMD a",
        ] {
            assert!(check(&text.into()).is_ok(), "{text}: {}", why(text));
        }
    }

    #[test]
    fn a_copy_of_a_file_names_its_line() {
        for (text, line, file) in [
            ("FROM alpine\nCOPY . .", 2, "."),
            (
                "FROM alpine\n\n# x\n copy --chown=1:1 package.json \\\n  a.json /app/",
                4,
                "package.json",
            ),
            ("FROM alpine\nCOPY [\"a b\", \"/c\"]", 2, "a b"),
            ("FROM alpine\nADD app.tgz /", 2, "app.tgz"),
            ("FROM alpine\nADD https://example.com/a b /c/", 2, "b"),
            ("FROM alpine\nCOPY $FILE /a", 2, "$FILE"),
            ("FROM alpine\nCOPY <<EOF /a\nx\nEOF\nCOPY b /b", 5, "b"),
            ("FROM alpine\nCOPY <<EOF b /to/\nx\nEOF", 2, "b"),
            ("FROM alpine\nCOPY \\\n  # a note\n  a /b", 2, "a"),
        ] {
            let why = why(text);
            let start = format!("Line {line} of the Dockerfile takes \"{file}\"");
            assert!(why.starts_with(&start), "{text}: {why}");
        }
    }

    #[test]
    fn a_text_that_is_no_dockerfile_is_refused() {
        assert!(why("").contains("empty"));
        assert!(why("# only a note\n").contains("FROM"));
        assert!(why("services: { web: { image: nginx } }").contains("FROM"));
        assert!(why("FROM alpine\0").contains("text"));
        assert!(why(&format!("FROM alpine\n#{}", "x".repeat(LONGEST))).contains("64 KB"));
    }
}
