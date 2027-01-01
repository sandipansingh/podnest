//! Serves AI apps that run elsewhere, over HTTP. Every request stands for itself, so nothing is kept
//! in memory between two of them.

use std::sync::Arc;

use bytes::Bytes;
use http::{Request, Response};
use http_body::Body;
use http_body_util::combinators::BoxBody;
use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::never::NeverSessionManager,
};

use crate::Server;

impl Server {
    /// Answers one request. Whoever calls this has checked the key already.
    pub async fn answer<B>(
        self,
        request: Request<B>,
    ) -> Response<BoxBody<Bytes, std::convert::Infallible>>
    where
        B: Body + Send + 'static,
        B::Error: std::fmt::Display,
    {
        let server = Arc::new(self);
        let config = StreamableHttpServerConfig::default()
            .with_legacy_session_mode(false)
            .with_json_response(true)
            // That is for servers without a key, on a person's own computer.
            .disable_allowed_hosts();
        let service = StreamableHttpService::new(
            move || Ok(server.clone()),
            Arc::new(NeverSessionManager::default()),
            config,
        );
        service.handle(request).await
    }
}
