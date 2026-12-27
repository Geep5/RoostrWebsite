//! Shared by the tests that drive the native engine.
#![allow(dead_code)]

use std::time::{Duration, Instant};

use parking_lot::Mutex;

/// The native engine's receive session is process-global: tests that run
/// a replica take turns.
pub static ENGINE_TURN: Mutex<()> = Mutex::new(());

pub fn block_on<T>(future: impl Future<Output = T>) -> T {
    async_io::block_on(future)
}

/// Poll `check` until it holds or `limit` passes.
pub async fn eventually(limit: Duration, mut check: impl AsyncFnMut() -> bool) -> bool {
    let start = Instant::now();
    loop {
        if check().await {
            return true;
        }
        if start.elapsed() > limit {
            return false;
        }
        roostr_nostr::sleep(Duration::from_millis(50)).await;
    }
}
