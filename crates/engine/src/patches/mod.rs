//! Changes files of an app's code before the build, for code that is not one's own to change.

use std::{path::Path, process::Stdio, time::Duration};

use anyhow::Context;
use podnest_core::{Error, Result};
use tokio::{io::AsyncWriteExt, process::Command};

const LONGEST: Duration = Duration::from_secs(60);
/// Git keeps all results in memory before it writes the first one, so this limits the disk as well.
/// A few lines that copy a large file would otherwise use up the server.
const LIMITED: &str = "ulimit -v 524288 && exec git \"$@\"";

/// Applies the text of a `git diff` to the files in `code`, all of it or nothing.
///
/// The code can come from strangers. So Git starts in the folder above it, where it does not find
/// a `.git` folder of theirs, whose settings could name programs to run. Git itself refuses paths
/// that lead out of the folder, also through links.
pub async fn apply(code: &Path, patch: &str) -> Result<()> {
    let code = code.canonicalize()?;
    let above = code.parent().context("the code is in no folder")?;
    let name =
        code.file_name().and_then(|name| name.to_str()).context("the folder has a strange name")?;
    let mut command = Command::new("sh");
    command
        .args([
            "-c",
            LIMITED,
            "git",
            "apply",
            "--whitespace=nowarn",
            &format!("--directory={name}"),
            "-",
        ])
        .current_dir(above)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        // Podnest's own folder can be inside a repository, on a developer's machine.
        .env("GIT_CEILING_DIRECTORIES", above.parent().unwrap_or(above))
        .env("LC_ALL", "C")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let steps = async {
        let mut git = command.spawn()?;
        let mut input = git.stdin.take().context("Git does not read")?;
        // Git may stop reading at the first mistake, and says why below.
        let _ = input.write_all(patch.as_bytes()).await;
        let _ = input.write_all(b"\n").await;
        drop(input);
        Ok::<_, Error>(git.wait_with_output().await?)
    };
    let out = tokio::time::timeout(LONGEST, steps)
        .await
        .map_err(|_| wrong("It took over a minute."))??;
    if out.status.success() {
        return Ok(());
    }
    let text = String::from_utf8_lossy(&out.stderr);
    if text.to_lowercase().contains("out of memory") {
        return Err(wrong("It needs too much memory."));
    }
    let text = text.replace(&format!("{name}/"), "");
    let lines: Vec<_> = text.lines().map(|line| line.trim_start_matches("error: ")).collect();
    Err(wrong(&lines[..lines.len().min(5)].join("; ")))
}

fn wrong(why: &str) -> Error {
    Error::invalid("patch", format!("The patch cannot be applied: {why}"))
}

#[cfg(test)]
mod tests {
    use std::{fs, os::unix::fs::symlink};

    use super::*;

    struct Code(tempfile::TempDir);

    impl Code {
        /// With a file `a.txt` in it, and `secret` beside it, like the code of another deploy.
        fn new() -> Self {
            let code = Self(tempfile::tempdir().unwrap());
            fs::create_dir(code.0.path().join("code")).unwrap();
            code.write("code/a.txt", "one\ntwo\nthree\n");
            code.write("secret", "secret\n");
            code
        }

        fn write(&self, path: &str, text: &str) {
            fs::write(self.0.path().join(path), text).unwrap();
        }

        fn read(&self, path: &str) -> Option<String> {
            fs::read_to_string(self.0.path().join(path)).ok()
        }

        async fn apply(&self, patch: &str) -> Result<(), String> {
            let code = self.0.path().join("code");
            apply(&code, patch).await.map_err(|error| error.public_message())
        }
    }

    const CHANGE: &str = "diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n\
                          @@ -1,3 +1,3 @@\n one\n-two\n+2\n three\n";

    fn new_file(path: &str) -> String {
        format!("--- /dev/null\n+++ b/{path}\n@@ -0,0 +1 @@\n+new\n")
    }

    #[tokio::test]
    async fn it_changes_adds_and_deletes_files() {
        let code = Code::new();
        code.write("code/old.txt", "old\n");
        let delete = "--- a/old.txt\n+++ /dev/null\n@@ -1 +0,0 @@\n-old\n";
        let patch = format!("{CHANGE}{}{delete}", new_file("deploy/Dockerfile"));
        // Without the last line break, as it is often pasted.
        code.apply(patch.trim_end()).await.unwrap();
        assert_eq!(code.read("code/a.txt").unwrap(), "one\n2\nthree\n");
        assert_eq!(code.read("code/deploy/Dockerfile").unwrap(), "new\n");
        assert_eq!(code.read("code/old.txt"), None);
    }

    #[tokio::test]
    async fn one_that_does_not_fit_changes_nothing() {
        let code = Code::new();
        let patch = format!("{}{}", new_file("b.txt"), CHANGE.replace("-two", "-zwei"));
        let error = code.apply(&patch).await.unwrap_err();
        assert!(error.contains("a.txt: patch does not apply"), "{error}");
        assert!(!error.contains("code/"), "{error}");
        assert_eq!(code.read("code/b.txt"), None);
        assert!(code.apply("hello").await.unwrap_err().contains("No valid patches"));
    }

    #[tokio::test]
    async fn it_stays_inside_the_code() {
        let code = Code::new();
        symlink("..", code.0.path().join("code/up")).unwrap();
        symlink("../secret", code.0.path().join("code/link")).unwrap();
        let link = "diff --git a/way b/way\nnew file mode 120000\n--- /dev/null\n+++ b/way\n\
                    @@ -0,0 +1 @@\n+..\n\\ No newline at end of file\n";
        let secret = "@@ -1 +1 @@\n-secret\n+changed\n";
        for patch in [
            new_file("../new"),
            new_file("up/new"),
            new_file(".git/new"),
            format!("{link}{}", new_file("way/new")),
            format!("--- a/link\n+++ b/link\n{secret}"),
            format!("--- a/up/secret\n+++ b/up/secret\n{secret}"),
            format!("--- a/../secret\n+++ b/../secret\n{secret}"),
        ] {
            assert!(code.apply(&patch).await.is_err(), "{patch}");
            assert_eq!(code.read("new"), None, "{patch}");
            assert_eq!(code.read("secret").unwrap(), "secret\n", "{patch}");
        }
        let absolute = code.0.path().join("new");
        let _ = code.apply(&new_file(absolute.to_str().unwrap())).await;
        assert_eq!(code.read("new"), None);
    }

    /// Git keeps every result in memory, so a few lines could use up the whole server.
    #[tokio::test]
    async fn a_small_patch_cannot_use_up_the_server() {
        let code = Code::new();
        code.write("code/big", &"0123456789abcde\n".repeat(4 << 20));
        let copy = |n| {
            format!("diff --git a/big b/c{n}\nsimilarity index 100%\ncopy from big\ncopy to c{n}\n")
        };
        let patch: String = (0..20).map(copy).collect();
        let error = code.apply(&patch).await.unwrap_err();
        assert!(error.contains("too much memory"), "{error}");
        assert_eq!(code.read("code/c0"), None);
    }

    /// An upload can hold a `.git` folder, whose settings can name programs to run.
    #[tokio::test]
    async fn settings_of_git_in_the_code_do_not_count() {
        let code = Code::new();
        let git = |args: &[&str]| {
            let folder = code.0.path().join("code");
            let done = std::process::Command::new("git").args(args).current_dir(folder).status();
            assert!(done.unwrap().success());
        };
        git(&["init", "-q"]);
        let ran = code.0.path().join("ran");
        git(&["config", "filter.bad.clean", &format!("touch {}; cat", ran.display())]);
        git(&["config", "filter.bad.smudge", &format!("touch {}; cat", ran.display())]);
        code.write("code/.gitattributes", "* filter=bad\n");
        code.apply(CHANGE).await.unwrap();
        assert_eq!(code.read("code/a.txt").unwrap(), "one\n2\nthree\n");
        assert!(!ran.exists());
    }
}
