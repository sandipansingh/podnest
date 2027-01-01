//! A long text that hardly anybody asks for. It waits compressed, and is unpacked in small parts
//! while it is sent, so that many at once do not need it many times in memory.

use std::io::{Cursor, Read, Write};

use axum::{
    body::Body,
    http::header,
    response::{IntoResponse, Response},
    routing::{MethodRouter, get},
};
use bytes::Bytes;
use flate2::{Compression, read::GzDecoder, write::GzEncoder};
use futures_util::stream;

const PART: usize = 16 * 1024;

pub fn route<S: Clone + Send + Sync + 'static>(text: &str, kind: &'static str) -> MethodRouter<S> {
    let text = Packed::new(text);
    get(async move || text.answer(kind))
}

#[derive(Clone)]
struct Packed {
    gzip: Bytes,
    length: usize,
}

impl Packed {
    fn new(text: &str) -> Self {
        let mut gzip = GzEncoder::new(Vec::new(), Compression::default());
        gzip.write_all(text.as_bytes()).expect("writing to memory works");
        let gzip = gzip.finish().expect("writing to memory works");
        // Without the room that the list kept for more.
        Self { gzip: Bytes::from(gzip.into_boxed_slice()), length: text.len() }
    }

    fn answer(&self, kind: &'static str) -> Response {
        let parts =
            stream::try_unfold(GzDecoder::new(Cursor::new(self.gzip.clone())), async |mut text| {
                let mut part = vec![0; PART];
                let length = text.read(&mut part)?;
                part.truncate(length);
                Ok::<_, std::io::Error>((length > 0).then(|| (Bytes::from(part), text)))
            });
        let headers = [
            (header::CONTENT_TYPE, kind.to_owned()),
            (header::CONTENT_LENGTH, self.length.to_string()),
        ];
        (headers, Body::from_stream(parts)).into_response()
    }
}

#[cfg(test)]
mod tests {
    use axum::body::to_bytes;

    use super::*;

    #[tokio::test]
    async fn the_description_waits_small_and_arrives_whole() {
        let text = crate::description_text();
        let packed = Packed::new(&text);
        assert!(packed.gzip.len() * 8 < text.len(), "{} of {}", packed.gzip.len(), text.len());
        for _ in 0..2 {
            let answer = packed.answer("application/json");
            assert_eq!(answer.headers()[header::CONTENT_LENGTH], text.len().to_string());
            let body = to_bytes(answer.into_body(), usize::MAX).await.unwrap();
            assert!(body == text.as_bytes());
        }
    }
}
