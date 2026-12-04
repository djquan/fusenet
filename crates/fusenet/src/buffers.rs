//! The small buffers an article passes through on its way to its file.
//!
//! A connection decodes an article straight off the socket into a chunk and hands each full
//! chunk to the file's writer. The writer drops a chunk once it is written, and that sends it
//! back to its connection. A connection owns [`CHUNKS_PER_CONNECTION`] chunks and makes them
//! only when it first needs them, so memory does not grow with article size: while its chunks
//! are with the writer a connection reads nothing, and the server's sending waits on the
//! socket. The writer is the one place a file's bytes are written, and keeps up with many
//! connections because each piece is a large, aligned write.
//!
//! ```text
//!   socket ──decode──▶ chunk ──▶ writer ──pwrite──▶ file
//!                        ▲                  │
//!                        └──── dropped ─────┘
//! ```

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use tokio::sync::mpsc;

/// The largest decoded article the engine accepts (PLAN 7.4).
pub(crate) const MAX_ARTICLE: usize = 16 * 1024 * 1024;

/// Bytes of one chunk. Each chunk costs a hand-off to the writer and back, and over loopback
/// at 2 GB/s 128 KiB chunks cost a quarter more CPU than whole articles did, 256 KiB ones
/// 15 percent, 512 KiB ones no less; 64 KiB writes also slowed the writer by a fifth.
pub(crate) const CHUNK: usize = 256 * 1024;

/// Chunks one connection owns. A second one, for the connection to fill while the writer
/// writes the first, bought neither speed nor CPU: the writer, not the connections, sets the
/// pace, and 20 connections keep it busy.
pub(crate) const CHUNKS_PER_CONNECTION: usize = 1;

/// A buffer of [`CHUNK`] bytes. Dropping it sends it back to the connection that made it.
#[derive(Debug)]
pub(crate) struct Chunk {
    bytes: Box<[u8]>,
    home: mpsc::Sender<Box<[u8]>>,
}

impl Chunk {
    pub(crate) fn as_mut_slice(&mut self) -> &mut [u8] {
        &mut self.bytes
    }

    pub(crate) fn as_slice(&self) -> &[u8] {
        &self.bytes
    }

    /// A chunk that holds `bytes` and goes nowhere when dropped.
    #[cfg(test)]
    pub(crate) fn holding(bytes: &[u8]) -> Self {
        let (home, _) = mpsc::channel(1);
        Self {
            bytes: bytes.into(),
            home,
        }
    }
}

impl Drop for Chunk {
    fn drop(&mut self) {
        let bytes = std::mem::take(&mut self.bytes);
        // The connection holds a receiver with room for every chunk it made, unless it has
        // stopped, and then the chunk is freed instead.
        let _ = self.home.try_send(bytes);
    }
}

/// One connection's chunks.
#[derive(Debug)]
pub(crate) struct Chunks {
    free: mpsc::Receiver<Box<[u8]>>,
    home: mpsc::Sender<Box<[u8]>>,
    made: usize,
    /// Chunks every connection of the job made.
    made_by_job: Arc<AtomicU32>,
}

impl Chunks {
    pub(crate) fn new(made_by_job: Arc<AtomicU32>) -> Self {
        let (home, free) = mpsc::channel(CHUNKS_PER_CONNECTION);
        Self {
            free,
            home,
            made: 0,
            made_by_job,
        }
    }

    /// A free chunk, made if this connection has made fewer than it may, or else the next one
    /// the writer gives back.
    pub(crate) async fn take(&mut self) -> Chunk {
        let bytes = match self.free.try_recv() {
            Ok(bytes) => bytes,
            Err(_) if self.made < CHUNKS_PER_CONNECTION => self.make(),
            // `self.home` keeps the channel open, so `recv` waits rather than ends.
            Err(_) => match self.free.recv().await {
                Some(bytes) => bytes,
                None => self.make(),
            },
        };
        Chunk {
            bytes,
            home: self.home.clone(),
        }
    }

    fn make(&mut self) -> Box<[u8]> {
        self.made += 1;
        self.made_by_job.fetch_add(1, Ordering::Relaxed);
        vec![0; CHUNK].into_boxed_slice()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every chunk the connection may have, taken.
    async fn all_of(chunks: &mut Chunks) -> Vec<Chunk> {
        let mut out = Vec::new();
        for _ in 0..CHUNKS_PER_CONNECTION {
            out.push(chunks.take().await);
        }
        out
    }

    #[tokio::test]
    async fn a_connection_makes_its_chunks_once_and_reuses_them() {
        let made = Arc::new(AtomicU32::new(0));
        let mut chunks = Chunks::new(Arc::clone(&made));
        for _ in 0..100 {
            let taken = all_of(&mut chunks).await;
            assert!(taken.iter().all(|chunk| chunk.as_slice().len() == CHUNK));
        }
        assert_eq!(made.load(Ordering::Relaxed), CHUNKS_PER_CONNECTION as u32);
    }

    #[tokio::test]
    async fn a_connection_whose_chunks_are_all_out_waits_for_one_to_come_back() {
        let made = Arc::new(AtomicU32::new(0));
        let mut chunks = Chunks::new(Arc::clone(&made));
        let mut taken = all_of(&mut chunks).await;
        let mut first = taken.remove(0);
        first.as_mut_slice()[0] = 7;
        let waiting = tokio::time::timeout(std::time::Duration::from_millis(50), chunks.take());
        assert!(waiting.await.is_err(), "a chunk past the limit was made");
        let writer = std::thread::spawn(move || drop(first));
        let back = chunks.take().await;
        writer.join().unwrap();
        assert_eq!(back.as_slice()[0], 7, "the chunk that came back, as it was");
        assert_eq!(made.load(Ordering::Relaxed), CHUNKS_PER_CONNECTION as u32);
    }

    #[tokio::test]
    async fn the_chunks_of_different_connections_are_counted_together() {
        let made = Arc::new(AtomicU32::new(0));
        let mut a = Chunks::new(Arc::clone(&made));
        let mut b = Chunks::new(Arc::clone(&made));
        let _held = (a.take().await, b.take().await);
        assert_eq!(made.load(Ordering::Relaxed), 2);
    }

    #[tokio::test]
    async fn a_chunk_outliving_its_connection_is_freed() {
        let mut chunks = Chunks::new(Arc::new(AtomicU32::new(0)));
        let chunk = chunks.take().await;
        drop(chunks);
        drop(chunk);
    }
}
