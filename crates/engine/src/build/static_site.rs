//! Serves a folder of finished files with Caddy, which the server has anyway.

use std::path::Path;

use podnest_core::Result;

use super::{Recipe, source};

pub const DOCKERFILE: &str = "\
FROM caddy:2-alpine
COPY --from=extra Caddyfile /etc/caddy/Caddyfile
COPY . /site
ENV PORT=8080
";

/// Files such as `.env` and `.git` are never shown, but `.well-known` is a public folder.
const CADDYFILE: &str = r#"
{
	admin off
	auto_https off
	persist_config off
}
:{$PORT} {
	root * /site
	encode
	@hidden {
		path */.*
		not path /.well-known/*
	}
	route {
		error @hidden 404
		try_files {path} {path}.html
	}
	file_server
	handle_errors {
		@page file /{err.status_code}.html
		handle @page {
			rewrite * /{err.status_code}.html
			file_server {
				status {err.status_code}
			}
		}
		handle {
			respond "{err.status_code} {err.status_text}" {err.status_code}
		}
	}
}
"#;

/// With `single_page`, an address without a file shows `index.html`, whose program knows the page.
pub fn caddyfile(single_page: bool) -> String {
    let files = "try_files {path} {path}.html";
    let all = format!("{files} {{path}}/index.html /index.html");
    if single_page { CADDYFILE.replace(files, &all) } else { CADDYFILE.to_owned() }
}

/// For the output of a build, where nobody said whether it is a single page. With a `404.html` it is
/// none, so an address without a file shows that page with its status.
pub fn built_caddyfile() -> String {
    let home = "{path}/index.html /index.html";
    let lost = "{path}/index.html /404.html /index.html\n\t\terror /404.html 404";
    caddyfile(true).replace(home, lost)
}

pub fn recipe(root: &Path, dir: &str, single_page: bool) -> Result<Recipe> {
    Ok(Recipe {
        context: source::folder(root, dir)?,
        extra: vec![
            ("Dockerfile".into(), DOCKERFILE.into()),
            // Takes the place of the app's own, which often leaves out the finished files.
            ("Dockerfile.dockerignore".into(), b".git\n.env*\n".to_vec()),
            ("Caddyfile".into(), caddyfile(single_page).into_bytes()),
        ],
        args: vec![
            "--frontend=dockerfile.v0".into(),
            "--local=context=app".into(),
            "--local=dockerfile=extra".into(),
            "--local=extra=extra".into(),
            "--opt=context:extra=local:extra".into(),
        ],
        asks_for_secrets: false,
    })
}

#[cfg(test)]
mod tests {
    use std::{fs, process::Command, thread::sleep, time::Duration};

    use super::*;

    fn docker(args: &[&str]) -> String {
        let out = Command::new("docker").args(args).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }

    struct Container(String);

    impl Drop for Container {
        fn drop(&mut self) {
            docker(&["rm", "-f", "-v", &self.0]);
        }
    }

    /// The status and the content of each page of a website that was built.
    fn visit(files: &[(&str, &str)], pages: &[&str]) -> Vec<String> {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("Caddyfile"), built_caddyfile()).unwrap();
        for (name, text) in files {
            let path = dir.path().join("site").join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        let id = docker(&["create", "-e", "PORT=8080", "caddy:2-alpine"]);
        let site = Container(id);
        let from = |name: &str| dir.path().join(name).display().to_string();
        docker(&["cp", &from("Caddyfile"), &format!("{}:/etc/caddy/Caddyfile", site.0)]);
        docker(&["cp", &from("site"), &format!("{}:/site", site.0)]);
        docker(&["start", &site.0]);
        let ask = |page: &str| {
            let request = format!("printf 'GET {page} HTTP/1.0\\r\\n\\r\\n' | nc 127.0.0.1 8080");
            let out = Command::new("docker").args(["exec", &site.0, "sh", "-c", &request]).output();
            String::from_utf8(out.unwrap().stdout).unwrap()
        };
        for _ in 0..100 {
            if !ask("/").is_empty() {
                break;
            }
            sleep(Duration::from_millis(100));
        }
        let short = |answer: String| {
            let status = answer.split(' ').nth(1).unwrap_or("none").to_owned();
            format!("{status} {}", answer.rsplit("\r\n").next().unwrap())
        };
        pages.iter().map(|page| short(ask(page))).collect()
    }

    #[test]
    fn a_built_website_shows_its_own_404_page() {
        let mut files =
            vec![("index.html", "home"), ("about.html", "about"), ("docs/index.html", "docs")];
        let pages = ["/", "/about", "/docs", "/nope/7"];
        assert_eq!(visit(&files, &pages), ["200 home", "200 about", "200 docs", "200 home"]);
        files.extend([("404.html", "lost"), (".env", "secret")]);
        let pages = ["/", "/about", "/docs", "/nope/7", "/.env"];
        let wanted = ["200 home", "200 about", "200 docs", "404 lost", "404 lost"];
        assert_eq!(visit(&files, &pages), wanted);
    }
}
