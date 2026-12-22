use crate::kvstore::{DocOps, KVEntry, KVStore};
use crate::store::Store;
use anyhow::{Context, Result};
use std::{
    collections::BTreeMap,
    convert::Infallible,
    ops::Bound,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
};

// Snapshots in the store were written by bincode 1's `bincode::serialize`. bincode 2's
// `config::legacy()` (little-endian, fixed-width ints) reads and writes the same bytes.
// `test::snapshot_fixture` pins this.
fn encode_snapshot(
    data: &BTreeMap<Vec<u8>, Vec<u8>>,
) -> Result<Vec<u8>, bincode::error::EncodeError> {
    bincode::serde::encode_to_vec(data, bincode::config::legacy())
}

fn decode_snapshot(
    snapshot: &[u8],
) -> Result<BTreeMap<Vec<u8>, Vec<u8>>, bincode::error::DecodeError> {
    let (data, _) = bincode::serde::decode_from_slice(snapshot, bincode::config::legacy())?;
    Ok(data)
}

pub struct SyncKv {
    data: Arc<Mutex<BTreeMap<Vec<u8>, Vec<u8>>>>,
    store: Option<Arc<Box<dyn Store>>>,
    key: String,
    /// Whether the document has changed since the last snapshot.
    dirty: AtomicBool,
    /// Whether the store has the last snapshot. A new document isn't stored yet, so it is saved
    /// even without edits. Otherwise it would be gone once the server unloads it or restarts.
    stored: AtomicBool,
    /// Whether the last save failed.
    save_failed: AtomicBool,
    /// Whether the save of an older snapshot failed, and no save has succeeded since then.
    old_save_failed: AtomicBool,
    dirty_callback: Box<dyn Fn() + Send + Sync>,
    shutdown: AtomicBool,
}

impl SyncKv {
    pub async fn new<Callback: Fn() + Send + Sync + 'static>(
        store: Option<Arc<Box<dyn Store>>>,
        key: &str,
        callback: Callback,
    ) -> Result<Self> {
        let key = format!("{}/data.ysweet", key);

        let mut stored = false;
        let data = if let Some(store) = &store {
            if let Some(snapshot) = store.get(&key).await.context("Failed to get from store.")? {
                tracing::info!(size=?snapshot.len(), "Loaded snapshot");
                stored = true;
                decode_snapshot(&snapshot).context("Failed to deserialize.")?
            } else {
                BTreeMap::new()
            }
        } else {
            BTreeMap::new()
        };

        Ok(Self {
            data: Arc::new(Mutex::new(data)),
            store,
            key,
            dirty: AtomicBool::new(false),
            stored: AtomicBool::new(stored),
            save_failed: AtomicBool::new(false),
            old_save_failed: AtomicBool::new(false),
            dirty_callback: Box::new(callback),
            shutdown: AtomicBool::new(false),
        })
    }

    fn mark_dirty(&self) {
        if !self.shutdown.load(Ordering::SeqCst) {
            let was_updated = !self.dirty.swap(true, Ordering::SeqCst);
            if was_updated {
                (self.dirty_callback)();
            }
        }
    }

    pub async fn persist(&self) -> Result<(), Box<dyn std::error::Error>> {
        // Clear `dirty` before taking the snapshot, so that an edit made while the snapshot is
        // being saved sets it again. Clear `stored` before that, so that `is_saved` is false
        // during the whole save.
        if self.dirty.load(Ordering::SeqCst) {
            self.stored.store(false, Ordering::SeqCst);
            self.dirty.store(false, Ordering::SeqCst);
            if self.save_failed.load(Ordering::SeqCst) {
                self.old_save_failed.store(true, Ordering::SeqCst);
            }
        }

        // Only persist if the document has changed or is new, or if the last save failed.
        if self.stored.load(Ordering::SeqCst) {
            tracing::info!("Not persisting, no changes detected");
            return Ok(());
        }

        if let Some(store) = &self.store {
            let snapshot = {
                let data = self.data.lock().unwrap();
                encode_snapshot(&data)?
            };

            tracing::info!(size=?snapshot.len(), "Persisting snapshot");
            let result = store.set(&self.key, snapshot).await;
            self.save_failed.store(result.is_err(), Ordering::SeqCst);
            result?;

            // A store that didn't answer may still carry out the failed save, and replace this
            // snapshot with the older one. Another save later makes up for that.
            if self.old_save_failed.swap(false, Ordering::SeqCst) {
                self.mark_dirty();
            }
        }
        self.stored.store(true, Ordering::SeqCst);
        Ok(())
    }

    /// Whether nothing is left to save.
    pub fn is_saved(&self) -> bool {
        // The order matters, because `persist` changes `stored` first.
        !self.dirty.load(Ordering::SeqCst) && self.stored.load(Ordering::SeqCst)
    }

    #[cfg(test)]
    fn get(&self, key: &[u8]) -> Option<Vec<u8>> {
        let map = self.data.lock().unwrap();
        map.get(key).cloned()
    }

    #[cfg(test)]
    fn set(&self, key: &[u8], value: &[u8]) {
        let mut map = self.data.lock().unwrap();
        map.insert(key.to_vec(), value.to_vec());
        self.mark_dirty();
    }

    pub fn len(&self) -> usize {
        self.data.lock().unwrap().len()
    }

    pub fn is_empty(&self) -> bool {
        self.data.lock().unwrap().is_empty()
    }

    pub fn is_shutdown(&self) -> bool {
        self.shutdown.load(Ordering::SeqCst)
    }

    pub fn shutdown(&self) {
        self.shutdown.store(true, Ordering::SeqCst);
        // Call the callback one last time to wake up the persistence worker
        (self.dirty_callback)();
    }
}

impl<'d> DocOps<'d> for SyncKv {}

pub struct SyncKvEntry {
    key: Vec<u8>,
    value: Vec<u8>,
}

impl KVEntry for SyncKvEntry {
    fn key(&self) -> &[u8] {
        &self.key
    }

    fn value(&self) -> &[u8] {
        &self.value
    }
}

pub struct SyncKvCursor {
    data: Arc<Mutex<BTreeMap<Vec<u8>, Vec<u8>>>>,
    next_key: Bound<Vec<u8>>,
    to: Vec<u8>,
}

impl Iterator for SyncKvCursor {
    type Item = SyncKvEntry;

    fn next(&mut self) -> Option<Self::Item> {
        let map = self.data.lock().unwrap();
        let next = map
            .range((self.next_key.clone(), Bound::Excluded(self.to.clone())))
            .next()?;
        self.next_key = Bound::Excluded(next.0.clone());
        Some(SyncKvEntry {
            key: next.0.clone(),
            value: next.1.clone(),
        })
    }
}

impl<'a> KVStore<'a> for SyncKv {
    type Error = std::convert::Infallible;
    type Cursor = SyncKvCursor;
    type Entry = SyncKvEntry;
    type Return = Vec<u8>;

    fn get(&self, key: &[u8]) -> Result<Option<Vec<u8>>, Infallible> {
        let map = self.data.lock().unwrap();
        Ok(map.get(key).cloned())
    }

    fn remove(&self, key: &[u8]) -> Result<(), Self::Error> {
        let mut map = self.data.lock().unwrap();
        map.remove(key);
        self.mark_dirty();
        Ok(())
    }

    fn iter_range(&self, from: &[u8], to: &[u8]) -> Result<Self::Cursor, Self::Error> {
        Ok(SyncKvCursor {
            data: self.data.clone(),
            next_key: Bound::Included(from.to_vec()),
            to: to.to_vec(),
        })
    }

    fn peek_back(&self, key: &[u8]) -> Result<Option<Self::Entry>, Self::Error> {
        let map = self.data.lock().unwrap();
        let prev = map.range(..key.to_vec()).next_back();
        Ok(prev.map(|(k, v)| SyncKvEntry {
            key: k.clone(),
            value: v.clone(),
        }))
    }

    fn upsert(&self, key: &[u8], value: &[u8]) -> Result<(), Self::Error> {
        let mut map = self.data.lock().unwrap();
        map.insert(key.to_vec(), value.to_vec());
        self.mark_dirty();
        Ok(())
    }

    fn remove_range(&self, from: &[u8], to: &[u8]) -> Result<(), Self::Error> {
        for entry in self.iter_range(from, to)? {
            let mut map = self.data.lock().unwrap();
            map.remove(&entry.key);
        }
        self.mark_dirty();
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod test {
    use super::*;
    use crate::store::{Result, StoreError};
    use async_trait::async_trait;
    use dashmap::DashMap;
    use std::sync::atomic::AtomicUsize;
    use tokio;

    #[derive(Default, Clone)]
    pub(crate) struct MemoryStore {
        pub(crate) data: Arc<DashMap<String, Vec<u8>>>,
        fail: Arc<AtomicBool>,
    }

    #[cfg_attr(not(feature = "single-threaded"), async_trait)]
    #[cfg_attr(feature = "single-threaded", async_trait(?Send))]
    impl Store for MemoryStore {
        async fn init(&self) -> Result<()> {
            Ok(())
        }

        async fn check(&self) -> Result<()> {
            Ok(())
        }

        async fn get(&self, key: &str) -> Result<Option<Vec<u8>>> {
            Ok(self.data.get(key).map(|v| v.clone()))
        }

        async fn set(&self, key: &str, value: Vec<u8>) -> Result<()> {
            // Let other tasks run during a save, like a store that saves over a network.
            tokio::task::yield_now().await;
            if self.fail.load(Ordering::SeqCst) {
                return Err(StoreError::ConnectionError("Test failure".to_string()));
            }
            self.data.insert(key.to_owned(), value);
            Ok(())
        }

        async fn remove(&self, key: &str) -> Result<()> {
            self.data.remove(key);
            Ok(())
        }

        async fn exists(&self, key: &str) -> Result<bool> {
            Ok(self.data.contains_key(key))
        }
    }

    #[derive(Default, Clone)]
    struct CallbackCounter {
        data: Arc<AtomicUsize>,
    }

    impl CallbackCounter {
        fn callback(&self) -> Box<dyn Fn() + Send + Sync> {
            let data = self.data.clone();
            Box::new(move || {
                data.fetch_add(1, Ordering::Relaxed);
            })
        }

        fn count(&self) -> usize {
            self.data.load(Ordering::Relaxed)
        }
    }

    /// A snapshot written by bincode 1 (y-sweet <= 0.9.1).
    #[test]
    fn snapshot_fixture() {
        let fixture =
            "030000000000000000000000000000000300000000000000ffffff03000000000000000102030000\
                       00000000000004000000000000006b657931060000000000000076616c756531";
        let bytes: Vec<u8> = (0..fixture.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&fixture[i..i + 2], 16).unwrap())
            .collect();

        let mut expected = BTreeMap::new();
        expected.insert(b"key1".to_vec(), b"value1".to_vec());
        expected.insert(vec![], vec![0xff; 3]);
        expected.insert(vec![1, 2, 3], vec![]);

        assert_eq!(decode_snapshot(&bytes).unwrap(), expected);
        assert_eq!(encode_snapshot(&expected).unwrap(), bytes);
    }

    #[tokio::test]
    async fn calls_sync_callback() {
        let store = MemoryStore::default();
        let c = CallbackCounter::default();
        let sync_kv = SyncKv::new(Some(Arc::new(Box::new(store.clone()))), "foo", c.callback())
            .await
            .unwrap();

        assert_eq!(c.count(), 0);
        sync_kv.set(b"foo", b"bar");
        assert_eq!(sync_kv.get(b"foo"), Some(b"bar".to_vec()));

        assert!(store.data.is_empty());

        // We should have received a dirty callback.
        assert_eq!(c.count(), 1);

        sync_kv.set(b"abc", b"def");

        // We should not receive a dirty callback.
        assert_eq!(c.count(), 1);
    }

    #[tokio::test]
    async fn persists_to_store() {
        let store = MemoryStore::default();

        {
            let sync_kv = SyncKv::new(Some(Arc::new(Box::new(store.clone()))), "foo", || ())
                .await
                .unwrap();

            sync_kv.set(b"foo", b"bar");
            assert_eq!(sync_kv.get(b"foo"), Some(b"bar".to_vec()));

            assert!(store.data.is_empty());

            sync_kv.persist().await.unwrap();
        }

        {
            let sync_kv = SyncKv::new(Some(Arc::new(Box::new(store.clone()))), "foo", || ())
                .await
                .unwrap();

            assert_eq!(sync_kv.get(b"foo"), Some(b"bar".to_vec()));
        }
    }

    #[tokio::test]
    async fn only_persists_when_dirty() {
        let store = MemoryStore::default();
        let sync_kv = SyncKv::new(Some(Arc::new(Box::new(store.clone()))), "foo", || ())
            .await
            .unwrap();

        assert!(!sync_kv.dirty.load(Ordering::SeqCst));

        sync_kv.set(b"foo", b"bar");
        assert!(sync_kv.dirty.load(Ordering::SeqCst));

        sync_kv.persist().await.unwrap();
        assert!(!sync_kv.dirty.load(Ordering::SeqCst));
        assert_eq!(store.data.len(), 1);

        store.data.clear();

        assert!(!sync_kv.dirty.load(Ordering::SeqCst));
        sync_kv.persist().await.unwrap();

        // Should not persist when not dirty
        assert!(store.data.is_empty());
    }

    #[tokio::test]
    async fn persists_a_new_document_without_edits() {
        let store = MemoryStore::default();
        let sync_kv = SyncKv::new(Some(Arc::new(Box::new(store.clone()))), "foo", || ())
            .await
            .unwrap();

        store.fail.store(true, Ordering::SeqCst);
        assert!(sync_kv.persist().await.is_err());
        store.fail.store(false, Ordering::SeqCst);
        sync_kv.persist().await.unwrap();
        assert_eq!(store.data.len(), 1);

        // It isn't new anymore, neither here nor after it is loaded again.
        let loaded = SyncKv::new(Some(Arc::new(Box::new(store.clone()))), "foo", || ())
            .await
            .unwrap();
        store.data.clear();
        sync_kv.persist().await.unwrap();
        loaded.persist().await.unwrap();
        assert!(store.data.is_empty());
    }

    #[tokio::test]
    async fn persists_an_edit_made_during_a_save() {
        let store = MemoryStore::default();
        let c = CallbackCounter::default();
        let sync_kv = SyncKv::new(Some(Arc::new(Box::new(store.clone()))), "foo", c.callback())
            .await
            .unwrap();

        sync_kv.set(b"first", b"1");
        let (result, ()) = tokio::join!(sync_kv.persist(), async {
            assert!(store.data.is_empty(), "The save is already done");
            sync_kv.set(b"second", b"2");
        });
        result.unwrap();

        // The second edit should ask for another save.
        assert_eq!(c.count(), 2);
        sync_kv.persist().await.unwrap();

        let sync_kv = SyncKv::new(Some(Arc::new(Box::new(store))), "foo", || ())
            .await
            .unwrap();
        assert_eq!(sync_kv.get(b"first"), Some(b"1".to_vec()));
        assert_eq!(sync_kv.get(b"second"), Some(b"2".to_vec()));
    }

    #[tokio::test]
    async fn is_saved_once_the_store_has_every_edit() {
        let store = MemoryStore::default();
        let sync_kv = SyncKv::new(Some(Arc::new(Box::new(store.clone()))), "foo", || ())
            .await
            .unwrap();
        assert!(!sync_kv.is_saved(), "A new document");
        sync_kv.persist().await.unwrap();
        assert!(sync_kv.is_saved());

        store.data.clear();
        sync_kv.set(b"foo", b"bar");
        assert!(!sync_kv.is_saved(), "Before the save");
        let (result, ()) = tokio::join!(sync_kv.persist(), async {
            assert!(store.data.is_empty(), "The save is already done");
            assert!(!sync_kv.is_saved(), "During the save");
        });
        result.unwrap();
        assert!(sync_kv.is_saved());

        sync_kv.set(b"foo", b"baz");
        store.fail.store(true, Ordering::SeqCst);
        assert!(sync_kv.persist().await.is_err());
        assert!(!sync_kv.is_saved(), "After a failed save");
    }

    #[tokio::test]
    async fn persists_again_after_a_failed_save() {
        let store = MemoryStore::default();
        let sync_kv = SyncKv::new(Some(Arc::new(Box::new(store.clone()))), "foo", || ())
            .await
            .unwrap();
        // The document isn't new when the save fails.
        sync_kv.persist().await.unwrap();
        store.data.clear();

        sync_kv.set(b"foo", b"bar");
        store.fail.store(true, Ordering::SeqCst);
        assert!(sync_kv.persist().await.is_err());
        assert!(store.data.is_empty());

        store.fail.store(false, Ordering::SeqCst);
        sync_kv.persist().await.unwrap();
        assert_eq!(store.data.len(), 1);
        assert!(sync_kv.is_saved());
    }

    #[tokio::test]
    async fn persists_twice_after_an_older_version_failed() {
        let store = MemoryStore::default();
        let c = CallbackCounter::default();
        let sync_kv = SyncKv::new(Some(Arc::new(Box::new(store.clone()))), "foo", c.callback())
            .await
            .unwrap();
        sync_kv.persist().await.unwrap();

        store.fail.store(true, Ordering::SeqCst);
        sync_kv.set(b"foo", b"old");
        assert!(sync_kv.persist().await.is_err());
        sync_kv.set(b"foo", b"new");
        assert!(sync_kv.persist().await.is_err());
        assert!(sync_kv.persist().await.is_err());
        store.fail.store(false, Ordering::SeqCst);
        sync_kv.persist().await.unwrap();
        assert_eq!(c.count(), 3);
        assert!(!sync_kv.is_saved());

        // One more save is enough, even if it doesn't succeed at first.
        store.fail.store(true, Ordering::SeqCst);
        assert!(sync_kv.persist().await.is_err());
        store.fail.store(false, Ordering::SeqCst);
        store.data.clear();
        sync_kv.persist().await.unwrap();
        assert_eq!(store.data.len(), 1);
        assert_eq!(c.count(), 3);
        assert!(sync_kv.is_saved());
    }
}
