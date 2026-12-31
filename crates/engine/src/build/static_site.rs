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
