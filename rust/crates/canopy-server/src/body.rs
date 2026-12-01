//! A request's body, read no further than a cap (`src/server/body.ts`).
//!
//! A route that checks `content-length` and then reads the body whole trusts a
//! header that a request sent in chunks does not carry. `body_up_to` refuses a
//! declared length over the cap unread, and stops streaming immediately once
//! accumulated bytes exceed `max`.

use axum::body::Body;
use axum::http::HeaderMap;
use futures_util::StreamExt as _;

/// The body's bytes, or `None` once it passes `max`: a `content-length` over
/// the cap is refused unread, and a read that passes it stops there and drops
/// the stream so the rest is never pulled. No body reads as no bytes.
pub async fn body_up_to(headers: &HeaderMap, body: Body, max: usize) -> Option<Vec<u8>> {
    if let Some(raw) = headers.get("content-length").and_then(|v| v.to_str().ok())
        && canopy_core::js::number_of(raw) > max as f64
    {
        return None;
    }
    let mut stream = body.into_data_stream();
    let mut out = Vec::new();
    while let Some(chunk) = stream.next().await {
        let bytes = chunk.ok()?;
        let next = out.len().saturating_add(bytes.len());
        if next > max {
            drop(stream);
            return None;
        }
        out.extend_from_slice(&bytes);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Bytes;
    use axum::http::{HeaderValue, Request};
    use futures_util::stream::Stream;
    use std::pin::Pin;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::task::{Context, Poll};

    struct ChunkStats {
        sent: AtomicUsize,
        cancelled: AtomicBool,
    }

    struct ChunkStream {
        size: usize,
        most: usize,
        stats: Arc<ChunkStats>,
        done: bool,
    }

    impl Stream for ChunkStream {
        type Item = Result<Bytes, std::io::Error>;

        fn poll_next(mut self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
            let sent = self.stats.sent.load(Ordering::SeqCst);
            if sent >= self.most {
                self.done = true;
                return Poll::Ready(None);
            }
            let next = sent + 1;
            self.stats.sent.store(next, Ordering::SeqCst);
            Poll::Ready(Some(Ok(Bytes::from(vec![next as u8; self.size]))))
        }
    }

    impl Drop for ChunkStream {
        fn drop(&mut self) {
            if !self.done {
                self.stats.cancelled.store(true, Ordering::SeqCst);
            }
        }
    }

    fn chunks(size: usize, most: usize) -> (Body, Arc<ChunkStats>) {
        let stats = Arc::new(ChunkStats {
            sent: AtomicUsize::new(0),
            cancelled: AtomicBool::new(false),
        });
        let stream = ChunkStream {
            size,
            most,
            stats: stats.clone(),
            done: false,
        };
        (Body::from_stream(stream), stats)
    }

    async fn read_req(req: Request<Body>, max: usize) -> Option<Vec<u8>> {
        let (parts, body) = req.into_parts();
        body_up_to(&parts.headers, body, max).await
    }

    #[tokio::test]
    async fn a_body_under_the_cap_comes_back_whole_in_order() {
        let (body, _) = chunks(4, 3);
        let req = Request::post("http://x/api/clips/file").body(body).unwrap();
        let got = read_req(req, 12).await.unwrap();
        assert_eq!(got, vec![1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3]);

        let req = Request::post("http://x/api/clips/file")
            .body(Body::from("hello"))
            .unwrap();
        assert_eq!(read_req(req, 5).await.unwrap().len(), 5);
    }

    #[tokio::test]
    async fn no_body_is_no_bytes() {
        let req = Request::post("http://x/api/clips/file")
            .body(Body::empty())
            .unwrap();
        assert_eq!(read_req(req, 10).await.unwrap().len(), 0);
    }

    #[tokio::test]
    async fn a_length_over_the_cap_is_refused_before_a_byte_is_read() {
        let (body, seen) = chunks(4, 3);
        let mut req = Request::post("http://x/api/clips/file").body(body).unwrap();
        req.headers_mut()
            .insert("content-length", HeaderValue::from_static("11"));
        assert_eq!(read_req(req, 10).await, None);
        assert!(seen.sent.load(Ordering::SeqCst) <= 1);
    }

    #[tokio::test]
    async fn a_body_in_chunks_which_names_no_length_is_read_no_further_than_the_cap() {
        let (body, seen) = chunks(1024, 1000);
        let req = Request::post("http://x/api/clips/file").body(body).unwrap();
        assert_eq!(read_req(req, 10 * 1024).await, None);
        assert!(seen.cancelled.load(Ordering::SeqCst));
        assert!(seen.sent.load(Ordering::SeqCst) < 20);
    }
}
