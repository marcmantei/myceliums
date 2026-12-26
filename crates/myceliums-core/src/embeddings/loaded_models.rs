//! Models stay loaded only while they are needed.
//!
//! The default embedding model takes 1.4 GB of memory, and every agent has a
//! server of its own. Loading the model again takes a quarter of a second, so
//! one that nobody used for [`UNUSED_MODEL_STAYS`] is unloaded (#184).

use crate::error::Result;
use anyhow::anyhow;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::sync::OnceCell;
use tracing::info;

/// How long a loaded model may go unused, at least; at most it is twice that.
const UNUSED_MODEL_STAYS: Duration = match cfg!(test) {
    true => Duration::from_millis(50),
    false => Duration::from_secs(60),
};

/// The loaded models of one kind, by key. Concurrent first uses of a key wait
/// for the same load; those of other keys do not.
pub(super) struct LoadedModels<T> {
    models: Mutex<HashMap<String, Arc<Model<T>>>>,
}

struct Model<T> {
    loaded: OnceCell<Arc<T>>,
    /// Whether anyone asked for it since the last look.
    was_used: AtomicBool,
}

impl<T> Default for Model<T> {
    fn default() -> Self {
        Self {
            loaded: OnceCell::new(),
            was_used: AtomicBool::new(false),
        }
    }
}

impl<T> Default for LoadedModels<T> {
    fn default() -> Self {
        Self {
            models: Default::default(),
        }
    }
}

impl<T: Send + Sync + 'static> LoadedModels<T> {
    /// The model with this key, which `load` loads if it is not there. That
    /// runs on the blocking pool: a first use downloads and hashes hundreds of
    /// megabytes, which must not stall a runtime worker. A failed load is not
    /// kept: the next call tries again.
    pub(super) async fn get(
        &'static self,
        key: &str,
        load: impl FnOnce() -> Result<T> + Send + 'static,
    ) -> Result<Arc<T>> {
        let model = self.models().entry(key.to_string()).or_default().clone();
        model.was_used.store(true, Ordering::Relaxed);
        let loaded = model
            .loaded
            .get_or_try_init(|| async {
                let loaded = tokio::task::spawn_blocking(load)
                    .await
                    .map_err(|e| anyhow!("the model loading task failed: {e}"))??;
                tokio::spawn(self.unload_when_unused(key.to_string()));
                Ok::<_, crate::error::MyceliumError>(Arc::new(loaded))
            })
            .await?;
        Ok(loaded.clone())
    }

    async fn unload_when_unused(&'static self, key: String) {
        loop {
            tokio::time::sleep(UNUSED_MODEL_STAYS).await;
            let mut models = self.models();
            let Some(model) = models.get(&key) else {
                return;
            };
            let was_used = model.was_used.swap(false, Ordering::Relaxed);
            let is_in_use = model
                .loaded
                .get()
                .is_some_and(|loaded| Arc::strong_count(loaded) > 1);
            if !was_used && !is_in_use {
                let unused = models.remove(&key);
                drop(models);
                drop(unused);
                info!("Unloaded a model that was not used for a while: {key}");
                return;
            }
        }
    }

    fn models(&self) -> MutexGuard<'_, HashMap<String, Arc<Model<T>>>> {
        self.models.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::sync::LazyLock;

    static MODELS: LazyLock<LoadedModels<&str>> = LazyLock::new(Default::default);

    /// How often [`load`] ran for each key.
    static LOADS: AtomicUsize = AtomicUsize::new(0);

    async fn load(key: &str) -> Arc<&'static str> {
        let load = || {
            LOADS.fetch_add(1, Ordering::SeqCst);
            Ok("a model")
        };
        MODELS.get(key, load).await.unwrap()
    }

    #[tokio::test]
    async fn a_model_is_loaded_once_and_unloaded_when_nobody_needs_it() {
        let failing = MODELS.get("a", || crate::error::bail!("no network"));
        assert!(failing.await.is_err());
        let (first, second) = tokio::join!(load("a"), load("a"));
        assert!(Arc::ptr_eq(&first, &second));
        assert_eq!(LOADS.load(Ordering::SeqCst), 1);

        // Whoever works with it for long keeps it.
        drop(second);
        tokio::time::sleep(UNUSED_MODEL_STAYS * 4).await;
        assert!(Arc::ptr_eq(&first, &load("a").await));

        let unused = Arc::downgrade(&first);
        drop(first);
        let is_unloaded = async {
            while unused.upgrade().is_some() {
                tokio::time::sleep(UNUSED_MODEL_STAYS).await;
            }
        };
        let limit = Duration::from_secs(20);
        tokio::time::timeout(limit, is_unloaded).await.unwrap();
        load("a").await;
        assert_eq!(LOADS.load(Ordering::SeqCst), 2);
    }
}
