use std::{
    sync::{
        atomic::{AtomicBool, AtomicU32, Ordering},
        Arc,
    },
    time::Duration,
};

use baml_runtime::TripWire;
use dashmap::DashMap;
use once_cell::sync::Lazy;
use pyo3::prelude::*;
use tokio_util::sync::CancellationToken;

// Track active operations with their cancellation tokens
static OPERATION_TRIGGERS: Lazy<DashMap<u32, CancellationToken>> = Lazy::new(DashMap::new);
static NEXT_ID: AtomicU32 = AtomicU32::new(1);

#[pyclass(module = "baml_py.baml_py")]
#[derive(Clone)]
pub struct AbortController {
    id: u32,
    aborted: Arc<AtomicBool>,
    timeout: Option<Duration>,
}

#[pymethods]
impl AbortController {
    #[new]
    #[pyo3(signature = (timeout_ms=None))]
    fn new(timeout_ms: Option<u64>) -> Self {
        Self {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            aborted: Arc::new(AtomicBool::new(false)),
            timeout: timeout_ms.map(Duration::from_millis),
        }
    }

    fn abort(&self) -> PyResult<()> {
        self.aborted.store(true, Ordering::SeqCst);
        abort(self.id);
        Ok(())
    }

    #[getter]
    pub fn aborted(&self) -> bool {
        self.aborted.load(Ordering::SeqCst)
    }
}

impl AbortController {
    pub fn create_tripwire(&self) -> Arc<baml_runtime::TripWire> {
        if self.aborted.load(Ordering::SeqCst) {
            // Already aborted, return None to signal immediate cancellation
            return TripWire::new(None);
        }

        let token = CancellationToken::new();
        OPERATION_TRIGGERS.insert(self.id, token.clone());
        // Re-check after registration with SeqCst ordering so a concurrent
        // abort() on free-threaded Python can never race past registration.
        if self.aborted.load(Ordering::SeqCst) {
            abort(self.id);
            token.cancel();
            return TripWire::new(None);
        }

        let id = self.id;
        if let Some(timeout) = &self.timeout {
            let timeout = *timeout;
            let aborted = self.aborted.clone();
            let _ = std::thread::spawn(move || {
                std::thread::sleep(timeout);
                aborted.store(true, Ordering::SeqCst);
                abort(id);
            });
        }

        TripWire::new_with_on_drop(
            Some(token),
            Box::new(move || {
                OPERATION_TRIGGERS.remove(&id);
            }),
        )
    }
}

impl Drop for AbortController {
    fn drop(&mut self) {
        // Preserve the previous cancel-on-drop behavior: dropping the controller
        // (e.g. when Python GCs it) cancels any still-running operation. A bare
        // `CancellationToken` drop does not cancel, so cancel explicitly.
        if let Some((_, token)) = OPERATION_TRIGGERS.remove(&self.id) {
            token.cancel();
        }
    }
}

fn abort(id: u32) {
    if let Some((_, token)) = OPERATION_TRIGGERS.remove(&id) {
        token.cancel();
    }
}

/// Abort all currently active operations (used during shutdown/flush)
pub(crate) fn abort_all_active_operations() {
    let ids: Vec<u32> = OPERATION_TRIGGERS
        .iter()
        .map(|entry| *entry.key())
        .collect();
    for id in ids {
        abort(id);
    }
}
