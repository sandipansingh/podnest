//! A proxy from the environment is not used, because it would look up names by itself.
//!
//! It is alone in this file, because the environment belongs to the whole test program.

use podnest_core::Secret;
use podnest_integrations::{
    Settings,
    notifications::{Level, Notice, Notifier},
    open,
};
use wiremock::{Mock, MockServer, ResponseTemplate, matchers::any};

#[tokio::test]
async fn a_proxy_does_not_get_around_the_check() {
    let proxy = MockServer::start().await;
    Mock::given(any()).respond_with(ResponseTemplate::new(200)).mount(&proxy).await;
    for name in ["HTTP_PROXY", "http_proxy", "ALL_PROXY"] {
        // SAFETY: nothing else runs in this program yet that reads the environment.
        unsafe { std::env::set_var(name, proxy.uri()) };
    }
    let url = Secret::from("http://nobody.invalid/hook");
    let webhook = open::<dyn Notifier>("webhook", Settings::from([("url".into(), url)])).unwrap();
    let notice = Notice {
        event: "test".into(),
        level: Level::Info,
        title: "Test".into(),
        text: String::new(),
        facts: Vec::new(),
        url: None,
        at_ms: 0,
    };
    assert!(webhook.send(&notice).await.is_err());
    assert!(proxy.received_requests().await.unwrap().is_empty());
}
