//! What transfers keep in memory: a common budget, and messages that are taken apart while they arrive.
use crate::http::{too_large, unreadable, Fail, R};
use axum::body::{Body, BodyDataStream, Bytes};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{oneshot, Semaphore};
use tokio_stream::StreamExt;

/// The budget makes transfers wait for each other. It must not stop them: after this time one goes on without a place.
const MAX_WAIT: Duration = Duration::from_secs(5);
/// A client with a slow connection gives its place back then, so that it does not hold up the others.
const MAX_HOLD: Duration = Duration::from_secs(30);

/// Memory for large transfers, in kilobytes.
pub(crate) struct Budget {
    free: Arc<Semaphore>,
    all: usize,
}
/// Part of the budget until it is dropped.
pub(crate) struct Place(#[allow(dead_code)] oneshot::Sender<()>);

impl Budget {
    pub fn new(bytes: usize) -> Self {
        let all = bytes.div_ceil(1024).min(u32::MAX as usize).min(Semaphore::MAX_PERMITS);
        Self { free: Arc::new(Semaphore::new(all)), all }
    }
    /// Waits until there is room. None: it took too long.
    pub async fn take(&self, bytes: usize) -> Option<Place> {
        // Whatever is larger than everything has it for itself.
        let n = bytes.div_ceil(1024).min(self.all) as u32;
        let permit = tokio::time::timeout(MAX_WAIT, self.free.clone().acquire_many_owned(n)).await.ok()?.ok()?;
        let (place, dropped) = oneshot::channel();
        tokio::spawn(async move {
            let _ = tokio::time::timeout(MAX_HOLD, dropped).await;
            drop(permit);
        });
        Some(Place(place))
    }
}

/// The chunks of a message, each with its length before it, see [`mindoodb_core::framing`].
pub(crate) struct Chunks {
    from: BodyDataStream,
    /// Arrived, but not used yet.
    rest: Bytes,
    /// How many bytes may still come.
    left: usize,
}
impl Chunks {
    pub fn new(body: Body, max: usize) -> Self {
        Self { from: body.into_data_stream(), rest: Bytes::new(), left: max }
    }
    /// Whether there is more.
    async fn fill(&mut self) -> R<bool> {
        while self.rest.is_empty() {
            let Some(part) = self.from.next().await else { return Ok(false) };
            self.rest = part.map_err(|_| unreadable())?;
            self.left = self.left.checked_sub(self.rest.len()).ok_or_else(too_large)?;
        }
        Ok(true)
    }
    async fn exactly(&mut self, n: usize) -> R<Vec<u8>> {
        // The length is only what the client says.
        let mut out = Vec::with_capacity(n.min(self.rest.len() + self.left));
        while out.len() < n {
            if !self.fill().await? {
                return Err(Fail::invalid("Truncated binary message"));
            }
            let part = self.rest.split_to(self.rest.len().min(n - out.len()));
            out.extend_from_slice(&part);
        }
        Ok(out)
    }
    /// None: the message ends here.
    pub async fn next(&mut self) -> R<Option<Vec<u8>>> {
        if !self.fill().await? {
            return Ok(None);
        }
        let n = self.exactly(4).await?;
        Ok(Some(self.exactly(u32::from_be_bytes([n[0], n[1], n[2], n[3]]) as usize).await?))
    }
    pub async fn require(&mut self) -> R<Vec<u8>> {
        self.next().await?.ok_or_else(|| Fail::invalid("Truncated binary message"))
    }
    /// Reads the rest without keeping it.
    pub async fn discard(&mut self) {
        loop {
            self.rest.clear();
            if !matches!(self.fill().await, Ok(true)) {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::convert::Infallible;
    use tokio::time::Instant;

    #[tokio::test(start_paused = true)]
    async fn transfers_wait_for_each_other() {
        let budget = Arc::new(Budget::new(1_000_000));
        let (one, two) = (budget.take(600_000).await.unwrap(), budget.take(300_000).await.unwrap());
        let start = Instant::now();
        let b = budget.clone();
        let third = tokio::spawn(async move { b.take(600_000).await });
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(!third.is_finished());
        drop(one);
        let third = third.await.unwrap();
        assert!(third.is_some() && start.elapsed() < Duration::from_secs(2));
        // Nobody waits forever, and a slow one loses its place.
        assert!(budget.take(600_000).await.is_none());
        tokio::time::sleep(MAX_HOLD).await;
        assert!(budget.take(5_000_000).await.is_some());
        drop((two, third));
    }

    fn chunks(message: &[u8], size: usize, max: usize) -> Chunks {
        let parts: Vec<_> = message.chunks(size).map(|p| Ok::<_, Infallible>(Bytes::copy_from_slice(p))).collect();
        Chunks::new(Body::from_stream(tokio_stream::iter(parts)), max)
    }
    async fn all(mut c: Chunks) -> Result<Vec<Vec<u8>>, String> {
        let mut out = vec![];
        while let Some(chunk) = c.next().await.map_err(|f| f.2)? {
            out.push(chunk);
        }
        Ok(out)
    }

    #[tokio::test]
    async fn chunks_in_any_parts() {
        let want = vec![b"one".to_vec(), vec![], vec![7; 1000]];
        let mut message = vec![];
        want.iter().for_each(|c| mindoodb_core::framing::put_chunk(&mut message, c));
        let n = message.len();
        for size in [1, 3, 5, 8, 100, n] {
            assert_eq!(all(chunks(&message, size, n)).await.unwrap(), want);
            assert!(all(chunks(&message, size, n - 1)).await.unwrap_err().contains("too large"));
            for cut in [n - 1, 5, 3] {
                assert!(all(chunks(&message[..cut], size, n)).await.unwrap_err().contains("Truncated"));
            }
        }
        assert!(all(chunks(&[255; 4], 4, n)).await.unwrap_err().contains("Truncated"));
        assert!(all(chunks(&[], 4, n)).await.unwrap().is_empty());
    }
}
