//! Forgejo, such as Codeberg: <https://forgejo.org/docs/latest/user/webhooks/>
//!
//! It speaks like Gitea, so the code is in `gitea.rs`. Its webhooks have headers of their own.

use super::{GitHost, gitea::Gitea};
use crate::{Field, Label, Provider};

inventory::submit! {
    Provider::<dyn GitHost> {
        id: "forgejo",
        name: "Forgejo",
        label: Label::Experimental,
        fields: &[
            Field::text("url", "Address", "Where it runs, such as https://codeberg.org."),
            Field::secret(
                "token",
                "Access token",
                "Create one in Forgejo under Settings, Applications. It needs to read your user \
                 and to read and write repositories. For comments about previews, also to write issues.",
            ),
            Field::secret(
                "hook_secret",
                "Hook secret",
                "Needed to deploy on a push. Enter the same text as the Secret of a Forgejo \
                 webhook, which sends JSON for push and pull request events.",
            )
            .optional(),
        ],
        open: |settings| Ok(Box::new(Gitea::new("Forgejo", "forgejo", settings)?)),
    }
}

#[cfg(test)]
mod tests {
    use http::HeaderMap;
    use podnest_core::Secret;
    use serde_json::json;
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::*};

    use super::*;
    use crate::{Settings, open, signature::sign};

    fn forgejo(address: &str) -> Box<dyn GitHost> {
        let settings = Settings::from([
            ("url".into(), Secret::from(address)),
            ("token".into(), Secret::from("hunter2")),
            ("hook_secret".into(), Secret::from("s3cret")),
        ]);
        open("forgejo", settings).unwrap()
    }

    #[tokio::test]
    async fn forgejo_works_against_a_stand_in() {
        let server = MockServer::start().await;
        for (page, repos) in [
            ("1", json!([{ "full_name": "acme/shop", "default_branch": "main" }])),
            ("2", json!([])),
        ] {
            Mock::given(path("/api/v1/user/repos"))
                .and(query_param("page", page))
                .and(header("authorization", "token hunter2"))
                .respond_with(ResponseTemplate::new(200).set_body_json(repos))
                .mount(&server)
                .await;
        }
        assert_eq!(forgejo(&server.uri()).repos().await.unwrap()[0].name, "acme/shop");

        let body = json!({
            "ref": "refs/heads/main", "after": "95dcfa3633004da0049d3d0fa03f80589cbcaf31",
            "repository": { "full_name": "acme/shop" },
        })
        .to_string();
        let signature = sign(&Secret::from("s3cret"), body.as_bytes()).replace("sha256=", "");
        let mut headers = HeaderMap::new();
        headers.insert("x-forgejo-event", "push".parse().unwrap());
        headers.insert("x-forgejo-signature", signature.parse().unwrap());
        let git = forgejo("https://codeberg.org");
        assert!(git.read_hook(&headers, body.as_bytes()).await.unwrap().is_some());
        assert!(git.read_hook(&headers, b"{}").await.is_err(), "signed for another body");
    }

    #[tokio::test]
    async fn forgejo_explains_a_refusal() {
        let server = MockServer::start().await;
        Mock::given(any()).respond_with(ResponseTemplate::new(403)).mount(&server).await;
        let error = forgejo(&server.uri()).repos().await.unwrap_err();
        assert!(error.public_message().contains("Forgejo"), "{error}");
        assert!(!format!("{error:?}").contains("hunter2"));
    }
}
