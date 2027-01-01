//! Sends the files of the dashboard, which are part of the program.

use std::fmt::Write;

use axum::{
    Router,
    body::{Body, Bytes},
    http::{HeaderMap, HeaderValue, StatusCode, Uri, header},
    response::{IntoResponse, Response},
    routing::get,
};
use rust_embed::{EmbeddedFile, RustEmbed};

/// `npm run build` writes them. A debug build reads them from this folder on each request, and a
/// release build holds them.
#[derive(RustEmbed)]
#[folder = "../../dashboard/dist"]
#[allow_missing = true]
pub struct Files;

/// The dashboard finds its pages by itself in the browser, so every address that is no file gets
/// `index.html`.
const PAGE: &str = "index.html";

/// Only the dashboard's own code may run in it, and no other site may show it in a frame.
const POLICY: &str = "default-src 'self'; img-src 'self' data:; object-src 'none'; \
    base-uri 'none'; form-action 'self' https://github.com/settings/apps/new \
    https://github.com/organizations/; frame-ancestors 'none'";

pub fn router<F: RustEmbed + 'static>() -> Router {
    Router::new().fallback(get(answer::<F>))
}

/// In API-only mode. Somebody who expects the dashboard here learns why there is none.
pub fn left_out() -> Router {
    let text = "This Podnest runs without the dashboard. Its API is at /api/v1, and the podnest \
        program works with it.\n\
        To switch the dashboard on, set PODNEST_DASHBOARD=on in /opt/podnest/.env on the server, \
        then run: podnest-admin start\n";
    let nosniff = [(header::X_CONTENT_TYPE_OPTIONS, "nosniff")];
    Router::new().fallback(move || async move { (StatusCode::NOT_FOUND, nosniff, text) })
}

async fn answer<F: RustEmbed>(uri: Uri, headers: HeaderMap) -> Response {
    let path = uri.path().trim_start_matches('/');
    let mut answer = match F::get(path) {
        Some(file) => send(path, file, &headers),
        // A page in their place would hide what is wrong.
        None if path == "api" || path.starts_with("api/") || path.starts_with("assets/") => {
            (StatusCode::NOT_FOUND, "There is nothing at this address.\n").into_response()
        }
        None => match F::get(PAGE) {
            Some(file) => send(PAGE, file, &headers),
            None => (
                StatusCode::NOT_FOUND,
                "This build has no dashboard. Run: npm --prefix dashboard run build\n",
            )
                .into_response(),
        },
    };
    let headers = answer.headers_mut();
    let mut set = |name, value| headers.insert(name, HeaderValue::from_static(value));
    set(header::CONTENT_SECURITY_POLICY, POLICY);
    set(header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    // The setup link holds a token.
    set(header::REFERRER_POLICY, "same-origin");
    answer
}

fn send(path: &str, file: EmbeddedFile, asked: &HeaderMap) -> Response {
    let mut tag = String::from("\"");
    for byte in &file.metadata.sha256_hash()[..16] {
        let _ = write!(tag, "{byte:02x}");
    }
    tag.push('"');
    // Vite puts a hash of the content in the names of these files.
    let forever = path.starts_with("assets/");
    let cache = if forever { "public, max-age=31536000, immutable" } else { "no-cache" };
    let known = asked.get(header::IF_NONE_MATCH).and_then(|value| value.to_str().ok());
    // Caddy adds `W/` when it compresses an answer.
    let same = known.is_some_and(|tags| {
        tags.split(',').any(|known| known.trim().trim_start_matches("W/") == tag)
    });
    let headers = [(header::CACHE_CONTROL, cache.to_owned()), (header::ETAG, tag)];
    if same {
        return (StatusCode::NOT_MODIFIED, headers).into_response();
    }
    let body = Body::from(match file.data {
        std::borrow::Cow::Borrowed(data) => Bytes::from_static(data),
        std::borrow::Cow::Owned(data) => data.into(),
    });
    (headers, [(header::CONTENT_TYPE, kind(path))], body).into_response()
}

fn kind(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or_default() {
        "html" => "text/html; charset=utf-8",
        "js" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "txt" => "text/plain; charset=utf-8",
        "json" => "application/json",
        // Says how a phone shows the dashboard as an app of its own.
        "webmanifest" => "application/manifest+json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "webp" => "image/webp",
        "woff2" => "font/woff2",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;

    use axum::{
        body::Body,
        http::{Request, Response, StatusCode, header},
    };
    use http_body_util::BodyExt;
    use rust_embed::{EmbeddedFile, Filenames};
    use tower::ServiceExt;

    use super::*;

    struct Built;
    impl RustEmbed for Built {
        fn get(path: &str) -> Option<EmbeddedFile> {
            let text: &[u8] = match path {
                "index.html" => b"<title>Podnest</title>",
                "assets/app-1a2b.js" => b"start()",
                "favicon.svg" => b"<svg/>",
                "manifest.webmanifest" => b"{}",
                _ => return None,
            };
            Some(EmbeddedFile {
                data: Cow::Borrowed(text),
                metadata: rust_embed::Metadata::__rust_embed_new([7; 32], None, None),
            })
        }

        #[allow(refining_impl_trait)]
        fn iter() -> Filenames {
            unreachable!()
        }
    }

    struct Missing;
    impl RustEmbed for Missing {
        fn get(_: &str) -> Option<EmbeddedFile> {
            None
        }

        #[allow(refining_impl_trait)]
        fn iter() -> Filenames {
            unreachable!()
        }
    }

    async fn ask<F: RustEmbed + 'static>(request: Request<Body>) -> (Response<()>, String) {
        let answer = router::<F>().oneshot(request).await.unwrap();
        let (parts, body) = answer.into_parts();
        let body = body.collect().await.unwrap().to_bytes();
        (Response::from_parts(parts, ()), String::from_utf8(body.to_vec()).unwrap())
    }

    fn get(path: &str) -> Request<Body> {
        Request::get(path).body(Body::empty()).unwrap()
    }

    #[tokio::test]
    async fn every_page_gets_the_dashboard() {
        for path in ["/", "/projects", "/projects/1/deploys", "/index.html"] {
            let (answer, body) = ask::<Built>(get(path)).await;
            assert_eq!(answer.status(), StatusCode::OK, "{path}");
            assert_eq!(answer.headers()[header::CONTENT_TYPE], "text/html; charset=utf-8");
            // Otherwise a browser would keep asking for files that an update has removed.
            assert_eq!(answer.headers()[header::CACHE_CONTROL], "no-cache");
            assert!(body.contains("Podnest"));
        }
    }

    #[tokio::test]
    async fn files_keep_their_type_and_named_ones_are_kept_forever() {
        let (answer, body) = ask::<Built>(get("/assets/app-1a2b.js")).await;
        assert_eq!(body, "start()");
        assert!(answer.headers()[header::CONTENT_TYPE].to_str().unwrap().contains("javascript"));
        assert!(answer.headers()[header::CACHE_CONTROL].to_str().unwrap().contains("immutable"));
        let (answer, _) = ask::<Built>(get("/favicon.svg")).await;
        assert_eq!(answer.headers()[header::CONTENT_TYPE], "image/svg+xml");
        assert_eq!(answer.headers()[header::CACHE_CONTROL], "no-cache");
        let (answer, _) = ask::<Built>(get("/manifest.webmanifest")).await;
        assert_eq!(answer.headers()[header::CONTENT_TYPE], "application/manifest+json");
    }

    #[tokio::test]
    async fn a_file_that_did_not_change_is_not_sent_again() {
        let (answer, _) = ask::<Built>(get("/")).await;
        let tag = answer.headers()[header::ETAG].clone();
        let request = Request::get("/").header(header::IF_NONE_MATCH, tag).body(Body::empty());
        let (answer, body) = ask::<Built>(request.unwrap()).await;
        assert_eq!((answer.status(), body.as_str()), (StatusCode::NOT_MODIFIED, ""));
    }

    #[tokio::test]
    async fn a_missing_file_is_not_answered_with_a_page() {
        for path in ["/assets/gone.js", "/api/v2/projects", "/api"] {
            let (answer, _) = ask::<Built>(get(path)).await;
            assert_eq!(answer.status(), StatusCode::NOT_FOUND, "{path}");
        }
        let post = Request::post("/projects").body(Body::empty()).unwrap();
        assert_eq!(ask::<Built>(post).await.0.status(), StatusCode::METHOD_NOT_ALLOWED);
    }

    #[tokio::test]
    async fn no_other_site_can_run_code_in_it_or_frame_it() {
        let (answer, _) = ask::<Built>(get("/")).await;
        let policy = answer.headers()[header::CONTENT_SECURITY_POLICY].to_str().unwrap();
        assert!(policy.contains("default-src 'self'") && policy.contains("frame-ancestors 'none'"));
        assert!(!policy.contains("unsafe"));
        // "Connect GitHub" sends a form there.
        assert!(policy.contains("form-action 'self' https://github.com/settings/apps/new "));
        assert_eq!(answer.headers()[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
        // The setup link holds a token, which no other site may see.
        assert_eq!(answer.headers()[header::REFERRER_POLICY], "same-origin");
    }

    #[tokio::test]
    async fn without_a_dashboard_every_page_says_where_the_api_is() {
        for path in ["/", "/projects", "/index.html", "/assets/app-1a2b.js"] {
            let answer = left_out().oneshot(get(path)).await.unwrap();
            assert_eq!(answer.status(), StatusCode::NOT_FOUND, "{path}");
            assert_eq!(answer.headers()[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
            let body = answer.into_body().collect().await.unwrap().to_bytes();
            let body = String::from_utf8(body.to_vec()).unwrap();
            assert!(body.contains("without the dashboard") && body.contains("/api/v1"), "{body}");
        }
    }

    #[tokio::test]
    async fn a_build_without_the_dashboard_says_so() {
        let (answer, body) = ask::<Missing>(get("/")).await;
        assert_eq!(answer.status(), StatusCode::NOT_FOUND);
        assert!(body.contains("npm --prefix dashboard run build"), "{body}");
    }
}
