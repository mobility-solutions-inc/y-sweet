use crate::{
    doc_connection::DOC_NAME, doc_subscription::UpdateSubscription, kvstore::DocOps, store::Store,
    sync::awareness::Awareness, sync_kv::SyncKv,
};
use anyhow::{anyhow, Context, Result};
use std::sync::{Arc, RwLock};
use yrs::{updates::decoder::Decode, ReadTxn, StateVector, Transact, Update};

pub struct DocWithSyncKv {
    awareness: Arc<RwLock<Awareness>>,
    sync_kv: Arc<SyncKv>,
    /// Removed in `Drop`, while holding the awareness write lock.
    subscription: Option<UpdateSubscription>,
}

impl Drop for DocWithSyncKv {
    fn drop(&mut self) {
        // Every doc transaction happens under the awareness lock, so none is active here and
        // the doc observer can be removed.
        let _awareness = self.awareness.write();
        self.subscription.take();
    }
}

impl DocWithSyncKv {
    pub fn awareness(&self) -> Arc<RwLock<Awareness>> {
        self.awareness.clone()
    }

    pub fn sync_kv(&self) -> Arc<SyncKv> {
        self.sync_kv.clone()
    }

    /// Whether no connection uses the document and nothing is left to save.
    pub fn can_unload(&self) -> bool {
        Arc::strong_count(&self.awareness) == 1 && self.sync_kv.is_saved()
    }

    pub async fn new<F>(
        key: &str,
        store: Option<Arc<Box<dyn Store>>>,
        dirty_callback: F,
        skip_gc: bool,
    ) -> Result<Self>
    where
        F: Fn() + Send + Sync + 'static,
    {
        let sync_kv = SyncKv::new(store, key, dirty_callback)
            .await
            .context("Failed to create SyncKv")?;

        let sync_kv = Arc::new(sync_kv);
        let doc = yrs::Doc::with_options(yrs::Options {
            skip_gc,
            ..yrs::Options::default()
        });

        {
            let mut txn = doc.transact_mut();
            sync_kv
                .load_doc(DOC_NAME, &mut txn)
                .map_err(|e| anyhow!("Failed to load doc: {e}"))?;
        }

        let subscription = {
            let sync_kv = sync_kv.clone();
            UpdateSubscription::observe_update_v1(&doc, move |_, event| {
                sync_kv.push_update(DOC_NAME, &event.update).unwrap();
                sync_kv
                    .flush_doc_with(DOC_NAME, Default::default())
                    .unwrap();
            })
            .map_err(|_| anyhow!("Failed to subscribe to updates"))?
        };

        let awareness = Arc::new(RwLock::new(Awareness::new(doc)));
        Ok(Self {
            awareness,
            sync_kv,
            subscription: Some(subscription),
        })
    }

    pub fn as_update(&self) -> Vec<u8> {
        let awareness_guard = self.awareness.read().unwrap();
        let doc = &awareness_guard.doc;

        let txn = doc.transact();

        txn.encode_state_as_update_v1(&StateVector::default())
    }

    pub fn apply_update(&self, update: &[u8]) -> Result<()> {
        let awareness_guard = self.awareness.write().unwrap();
        let doc = &awareness_guard.doc;

        let update: Update =
            Update::decode_v1(update).map_err(|_| anyhow!("Failed to decode update"))?;

        let mut txn = doc.transact_mut();
        txn.apply_update(update)
            .map_err(|e| anyhow!("Failed to apply update: {e}"))?;

        Ok(())
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::sync_kv::test::MemoryStore;
    use yrs::{Array, Doc, GetString, Map, Out, Text, Transact};

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    /// `doc1/data.ysweet` as written by y-sweet 0.9.1 (yrs 0.19, yrs-kvstore 0.3.0) after
    /// applying the two updates from [updates], then persisting.
    const SNAPSHOT_0_9_1: &str = "030000000000000006000000000000000000646f630004000000000000000000\
        0001070000000000000000010000000100360000000000000001050100040104746578740568656c6c6f8101\
        04062801036d6170016b017701760801056172726179017d2a84010a01210101010506070000000000000000\
        010000000101030000000000000001010e";

    /// Two v1 updates from client 1: insert "hello world", `map.k = "v"` and `array = [42]`,
    /// then replace " world" with "!".
    fn updates() -> (Vec<u8>, Vec<u8>) {
        let client = Doc::with_client_id(1);
        let text = client.get_or_insert_text("text");
        let map = client.get_or_insert_map("map");
        let array = client.get_or_insert_array("array");
        let first = {
            let mut txn = client.transact_mut();
            text.push(&mut txn, "hello world");
            map.insert(&mut txn, "k", "v");
            array.push_back(&mut txn, 42);
            txn.encode_update_v1()
        };
        let second = {
            let mut txn = client.transact_mut();
            text.remove_range(&mut txn, 5, 6);
            text.push(&mut txn, "!");
            txn.encode_update_v1()
        };
        (first, second)
    }

    fn assert_content(doc: &DocWithSyncKv) {
        let client = Doc::new();
        let update = Update::decode_v1(&doc.as_update()).unwrap();
        client.transact_mut().apply_update(update).unwrap();
        let txn = client.transact();
        assert_eq!(txn.get_text("text").unwrap().get_string(&txn), "hello!");
        assert_eq!(
            txn.get_map("map").unwrap().get(&txn, "k"),
            Some(Out::from("v"))
        );
        assert_eq!(
            txn.get_array("array").unwrap().get(&txn, 0),
            Some(Out::from(42))
        );
    }

    fn store_with(snapshot: Vec<u8>) -> MemoryStore {
        let store = MemoryStore::default();
        store.data.insert("doc1/data.ysweet".to_owned(), snapshot);
        store
    }

    #[tokio::test]
    async fn loads_snapshot_from_0_9_1() {
        let store = store_with(hex(SNAPSHOT_0_9_1));
        let doc = DocWithSyncKv::new("doc1", Some(Arc::new(Box::new(store))), || (), false)
            .await
            .unwrap();
        assert_content(&doc);
    }

    #[tokio::test]
    async fn writes_snapshot_like_0_9_1() {
        let store = MemoryStore::default();
        let doc = DocWithSyncKv::new(
            "doc1",
            Some(Arc::new(Box::new(store.clone()))),
            || (),
            false,
        )
        .await
        .unwrap();
        let (first, second) = updates();
        doc.apply_update(&first).unwrap();
        doc.apply_update(&second).unwrap();
        doc.sync_kv().persist().await.unwrap();
        assert_content(&doc);

        let snapshot = store.data.get("doc1/data.ysweet").unwrap().clone();
        assert_eq!(snapshot, hex(SNAPSHOT_0_9_1));
    }

    #[tokio::test]
    async fn can_unload_once_unused_and_saved() {
        let store = MemoryStore::default();
        let doc = DocWithSyncKv::new("doc1", Some(Arc::new(Box::new(store))), || (), false)
            .await
            .unwrap();
        doc.apply_update(&updates().0).unwrap();
        assert!(!doc.can_unload());
        doc.sync_kv().persist().await.unwrap();
        assert!(doc.can_unload());

        let connection = doc.awareness();
        assert!(!doc.can_unload());
        drop(connection);
        assert!(doc.can_unload());
    }
}
