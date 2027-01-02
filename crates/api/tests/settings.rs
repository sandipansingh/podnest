//! Settings of the install.

mod common;

use base64::{Engine, prelude::BASE64_STANDARD};
use common::{Web, request};
use http_body_util::BodyExt;
use podnest_db::testing::both;
use serde_json::{Value, json};
use tower::ServiceExt;

const PNG: &[u8] = b"\x89PNG\r\n\x1a\nthe rest of the picture";
const JPEG: &[u8] = b"\xff\xd8\xff\xe0the rest of the picture";
const WEBP: &[u8] = b"RIFF\x10\x00\x00\x00WEBPthe rest of the picture";

fn picture(kind: &str, bytes: &[u8]) -> String {
    format!("data:{kind};base64,{}", BASE64_STANDARD.encode(bytes))
}

fn edit(name: &str, value: impl Into<Value>) -> Value {
    json!({ "values": { name: value.into() } })
}

#[tokio::test]
async fn switches_take_only_true_and_false() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        for name in ["address.look", "monitoring.enabled", "metrics.enabled", "updates.automatic"] {
            for wrong in [json!("true"), json!(1), json!([true]), json!({})] {
                let edit = json!({ "values": { name: wrong } });
                web.call(&owner, "PATCH /settings", edit).await.fails(400, "invalid");
            }
            for value in [true, false] {
                let edit = json!({ "values": { name: value } });
                web.call(&owner, "PATCH /settings", edit).await.is(200);
                let settings = web.call(&owner, "GET /settings", Value::Null).await.is(200);
                assert_eq!(settings["values"], json!({ name: value }));
            }
            let edit = json!({ "values": { name: null } });
            web.call(&owner, "PATCH /settings", edit).await.is(200);
        }
    })
    .await;
}

#[tokio::test]
async fn every_setting_can_be_read_changed_and_undone() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        for (name, first, second) in [
            ("name", json!("Acme"), json!("Acme Cloud")),
            ("logo", json!(picture("image/png", PNG)), json!(picture("image/jpeg", JPEG))),
            (
                "colors",
                json!({ "button": "#ff5500" }),
                json!({ "button": "#0055ff", "button_text": "#ffffff", "focus": "#0055ff" }),
            ),
            ("mcp.allowed_actions", json!(["projects.delete"]), json!([])),
            ("address.look", json!(false), json!(true)),
            ("monitoring.enabled", json!(true), json!(false)),
            ("metrics.enabled", json!(true), json!(false)),
            ("updates.automatic", json!(true), json!(false)),
        ] {
            web.call(&owner, "PATCH /settings", edit(name, first.clone())).await.is(200);
            let done =
                web.call(&owner, "PATCH /settings", edit(name, second.clone())).await.is(200);
            let settings = web.call(&owner, "GET /settings", Value::Null).await.is(200);
            assert_eq!(settings["values"][name], second, "{name}");

            let undo = done["audit_event_id"].as_str().unwrap();
            let undo = format!("POST /audit-events/{undo}/undo");
            web.call(&owner, &undo, Value::Null).await.is(200);
            let settings = web.call(&owner, "GET /settings", Value::Null).await.is(200);
            assert_eq!(settings["values"][name], first, "{name}");
        }
    })
    .await;
}

#[tokio::test]
async fn the_name_is_checked_and_cleaned() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        for wrong in ["", "  ", "a\nb", &"a".repeat(201)] {
            web.call(&owner, "PATCH /settings", edit("name", wrong)).await.fails(400, "invalid");
        }
        web.call(&owner, "PATCH /settings", edit("name", "  Acme ")).await.is(200);
        let settings = web.call(&owner, "GET /settings", Value::Null).await.is(200);
        assert_eq!(settings["values"]["name"], "Acme");
    })
    .await;
}

#[tokio::test]
async fn a_logo_that_could_run_scripts_is_refused() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let svg = b"<svg xmlns='http://www.w3.org/2000/svg'><script>alert(1)</script></svg>";
        for wrong in [
            picture("image/svg+xml", svg),
            // Says it is a picture, but is not.
            picture("image/png", svg),
            picture("image/png", b"<html><script>alert(1)</script>"),
            // A picture, but the browser would be told something else.
            picture("text/html", PNG),
            picture("image/png", JPEG),
            picture("image/png", b""),
            "data:image/png;base64,***".to_owned(),
            "https://example.com/logo.png".to_owned(),
            "javascript:alert(1)".to_owned(),
        ] {
            let reply = web.call(&owner, "PATCH /settings", edit("logo", wrong.clone())).await;
            let body = reply.is(400);
            assert_eq!(body["error"]["field"], "logo", "{wrong}: {body}");
        }
    })
    .await;
}

#[tokio::test]
async fn a_logo_that_is_too_large_is_refused() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let of_size = |size: usize| {
            let mut bytes = PNG.to_vec();
            bytes.resize(size, 0);
            edit("logo", picture("image/png", &bytes))
        };
        web.call(&owner, "PATCH /settings", of_size(256 * 1024)).await.is(200);
        let reply = web.call(&owner, "PATCH /settings", of_size(256 * 1024 + 1)).await;
        assert!(reply.fails(400, "invalid").contains("256 KB"));
    })
    .await;
}

#[tokio::test]
async fn the_audit_log_describes_a_logo_without_the_whole_picture() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let logo = picture("image/png", PNG);
        web.call(&owner, "PATCH /settings", edit("logo", logo.clone())).await.is(200);
        let list = web.call(&owner, "GET /audit-events", Value::Null).await.is(200);
        assert!(!list.to_string().contains(&logo), "{list}");
        assert!(list.to_string().contains("image/png"), "{list}");
    })
    .await;
}

#[tokio::test]
async fn only_known_colors_written_as_hex_are_taken() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        for wrong in [
            json!("#ffffff"),
            json!({ "failed": "#ffffff" }),
            json!({ "button": "red" }),
            json!({ "button": "#fff" }),
            json!({ "button": "#gggggg" }),
            json!({ "button": "#ffffff;background:url(//evil.example)" }),
            json!({ "button": null }),
        ] {
            let reply = web.call(&owner, "PATCH /settings", edit("colors", wrong)).await;
            reply.fails(400, "invalid");
        }
    })
    .await;
}

#[tokio::test]
async fn everyone_sees_the_branding_but_no_other_setting() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        // The sign-in page needs it, so it works without a session, and before anything is set.
        let branding = web.call("", "GET /branding", Value::Null).await.is(200);
        assert_eq!(branding, json!({ "name": null, "logo": null, "colors": {} }));
        web.call("", "GET /branding/logo", Value::Null).await.fails(404, "not_found");

        let owner = web.session(&team.owner).await;
        for (kind, bytes) in [("image/jpeg", JPEG), ("image/webp", WEBP), ("image/png", PNG)] {
            let values = json!({
                "name": "Acme",
                "logo": picture(kind, bytes),
                "colors": { "button": "#ff5500" },
                "mcp.allowed_actions": ["projects.delete"],
            });
            web.call(&owner, "PATCH /settings", json!({ "values": values })).await.is(200);
            let branding = web.call("", "GET /branding", Value::Null).await.is(200);
            let logo = branding["logo"].as_str().unwrap().to_owned();
            let shown = json!({ "name": "Acme", "logo": logo, "colors": { "button": "#ff5500" } });
            assert_eq!(branding, shown);

            let line = format!("GET {}", logo.strip_prefix("/api/v1").unwrap());
            let request = request("", &line, Value::Null);
            let answer = web.router.clone().oneshot(request).await.unwrap();
            assert_eq!(answer.status(), 200);
            let headers = answer.headers().clone();
            assert_eq!(headers["content-type"], kind);
            assert_eq!(headers["x-content-type-options"], "nosniff");
            assert_eq!(headers["content-security-policy"], "default-src 'none'; sandbox");
            assert_eq!(answer.into_body().collect().await.unwrap().to_bytes(), bytes);
        }
    })
    .await;
}
