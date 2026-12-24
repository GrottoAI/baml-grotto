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

// Track active controllers with their root cancellation tokens (for abort_all_active_operations)
static OPERATION_TRIGGERS: Lazy<DashMap<u32, CancellationToken>> = Lazy::new(DashMap::new);
static NEXT_ID: AtomicU32 = AtomicU32::new(1);

struct AbortControllerInner {
    id: u32,
    token: CancellationToken,
    timeout: Option<Duration>,
    timeout_started: AtomicBool,
}

impl Drop for AbortControllerInner {
    fn drop(&mut self) {
        // Preserve cancel-on-drop behavior: when the Python AbortController is GC'd,
        // cancel any still-running operations bound to it and remove from the global map.
        self.token.cancel();
        OPERATION_TRIGGERS.remove(&self.id);
    }
}

#[pyclass(module = "baml_py.baml_py")]
#[derive(Clone)]
pub struct AbortController {
    inner: Arc<AbortControllerInner>,
}

#[pymethods]
impl AbortController {
    #[new]
    #[pyo3(signature = (timeout_ms=None))]
    fn new(timeout_ms: Option<u64>) -> Self {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let token = CancellationToken::new();
        OPERATION_TRIGGERS.insert(id, token.clone());
        Self {
            inner: Arc::new(AbortControllerInner {
                id,
                token,
                timeout: timeout_ms.map(Duration::from_millis),
                timeout_started: AtomicBool::new(false),
            }),
        }
    }

    fn abort(&self) -> PyResult<()> {
        self.inner.token.cancel();
        OPERATION_TRIGGERS.remove(&self.inner.id);
        Ok(())
    }

    #[getter]
    pub fn aborted(&self) -> bool {
        self.inner.token.is_cancelled()
    }
}

impl AbortController {
    pub fn create_tripwire(&self) -> Arc<baml_runtime::TripWire> {
        // child_token() is atomic with parent cancel():
        // - If already cancelled (or cancelled concurrently), child_token is cancelled
        //   and TripWire::new(Some(child)) cancels the operation immediately.
        // - Multiple operations sharing one AbortController each get a child token
        //   and are all cancelled when abort() is called.
        let child = self.inner.token.child_token();

        if let Some(timeout) = self.inner.timeout {
            if !self.inner.token.is_cancelled()
                && !self.inner.timeout_started.swap(true, Ordering::AcqRel)
            {
                let parent = self.inner.token.clone();
                let id = self.inner.id;
                let _ = std::thread::spawn(move || {
                    std::thread::sleep(timeout);
                    parent.cancel();
                    OPERATION_TRIGGERS.remove(&id);
                });
            }
        }

        TripWire::new(Some(child))
    }
}

/// Abort all currently active operations (used during shutdown/flush)
pub(crate) fn abort_all_active_operations() {
    let ids: Vec<u32> = OPERATION_TRIGGERS
        .iter()
        .map(|entry| *entry.key())
        .collect();
    for id in ids {
        if let Some((_, token)) = OPERATION_TRIGGERS.remove(&id) {
            token.cancel();
        }
    }
}
