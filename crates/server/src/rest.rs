//! What is left of a request that was refused before it was read. Closing the connection while the client still sends
//! makes it lose the answer: it sees a broken connection, and a proxy turns that into 502. So the rest is read first,
//! without keeping it, and only for so long.
use axum::body::{Body, BodyDataStream, Bytes};
use mindoodb_core::lock::Mutex;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;
use tokio_stream::{Stream, StreamExt};

/// Whoever is slower than this may lose the answer.
const MAX_TIME: Duration = Duration::from_secs(30);

/// A body that somebody else reads, and what they leave of it.
#[derive(Clone)]
pub(crate) struct Rest(Arc<Mutex<BodyDataStream>>);
impl Rest {
    pub fn lend(body: Body) -> (Body, Self) {
        let rest = Self(Arc::new(Mutex::new(body.into_data_stream())));
        (Body::from_stream(rest.clone()), rest)
    }
    /// Reads on to the end, up to `max` bytes.
    pub async fn discard(self, max: usize) {
        self.discard_within(max, MAX_TIME).await
    }
    async fn discard_within(mut self, max: usize, time: Duration) {
        let read = async {
            let mut size = 0;
            while let Some(Ok(part)) = self.next().await {
                size += part.len();
                if size > max {
                    break;
                }
            }
        };
        let _ = tokio::time::timeout(time, read).await;
    }
}
impl Stream for Rest {
    type Item = Result<Bytes, axum::Error>;
    fn poll_next(self: Pin<&mut Self>, cx: &mut Context) -> Poll<Option<Self::Item>> {
        Pin::new(&mut *self.0.lock().unwrap()).poll_next(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    use std::time::Instant;

    #[tokio::test]
    async fn not_forever() {
        let read = Arc::new(AtomicUsize::new(0));
        let count = read.clone();
        let endless = tokio_stream::iter(std::iter::repeat_with(move || {
            count.fetch_add(1000, SeqCst);
            Ok::<_, std::io::Error>(Bytes::from_static(&[0; 1000]))
        }));
        Rest::lend(Body::from_stream(endless)).1.discard(10_000).await;
        assert_eq!(read.load(SeqCst), 11_000);

        let silent = Body::from_stream(tokio_stream::pending::<Result<Bytes, std::io::Error>>());
        let start = Instant::now();
        Rest::lend(silent).1.discard_within(10_000, Duration::from_millis(20)).await;
        assert!(start.elapsed() < Duration::from_secs(10));
    }
}
