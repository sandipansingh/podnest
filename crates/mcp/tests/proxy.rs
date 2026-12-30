//! Alone in its file, because it changes the environment of the whole program.

mod common;

use axum::{Router, http::HeaderMap};
use common::serve;
use podnest_mcp::Server;
use tokio::sync::mpsc;

#[test]
fn a_proxy_never_sees_the_key() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let (saw, mut seen) = mpsc::unbounded_channel();
    let proxy = runtime.block_on(serve(Router::new().fallback(async move |headers: HeaderMap| {
        saw.send(headers.contains_key("authorization")).unwrap();
    })));
    for name in ["NO_PROXY", "no_proxy", "HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy"] {
        // SAFETY: this is the only test here, and nothing else reads the environment meanwhile.
        unsafe {
            if name.to_lowercase() == "no_proxy" {
                std::env::remove_var(name);
            } else {
                std::env::set_var(name, &proxy);
            }
        }
    }
    let answer = runtime.block_on(Server::connect("http://localhost:1", "pod_test".into()));
    assert!(answer.is_err());
    assert!(seen.try_recv().is_err(), "the request went to the proxy, unencrypted");
}
