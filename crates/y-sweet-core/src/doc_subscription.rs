use std::sync::atomic::{AtomicU64, Ordering};
use yrs::{Doc, Origin, TransactionAcqError, TransactionMut, UpdateEvent};

/// A [Doc::observe_update_v1] callback that is removed when this guard is dropped.
///
/// yrs 0.19 returned such a guard (`yrs::Subscription`). Newer yrs versions register document
/// observers under a caller-chosen key and remove them with [Doc::unobserve_update_v1], which,
/// like subscribing, needs exclusive access to the document store. Drop this guard while no
/// transaction on the document is active (in y-sweet: while holding the awareness write lock),
/// or the callback stays registered.
pub(crate) struct UpdateSubscription {
    doc: Doc,
    key: Origin,
}

fn next_key() -> Origin {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    Origin::from(NEXT.fetch_add(1, Ordering::Relaxed))
}

impl UpdateSubscription {
    #[cfg(feature = "sync")]
    pub fn observe_update_v1<F>(doc: &Doc, f: F) -> Result<Self, TransactionAcqError>
    where
        F: Fn(&TransactionMut, &UpdateEvent) + Send + Sync + 'static,
    {
        let key = next_key();
        doc.observe_update_v1(key.clone(), f)?;
        Ok(Self {
            doc: doc.clone(),
            key,
        })
    }

    #[cfg(not(feature = "sync"))]
    pub fn observe_update_v1<F>(doc: &Doc, f: F) -> Result<Self, TransactionAcqError>
    where
        F: Fn(&TransactionMut, &UpdateEvent) + 'static,
    {
        let key = next_key();
        doc.observe_update_v1(key.clone(), f)?;
        Ok(Self {
            doc: doc.clone(),
            key,
        })
    }
}

impl Drop for UpdateSubscription {
    fn drop(&mut self) {
        if let Err(e) = self.doc.unobserve_update_v1(self.key.clone()) {
            tracing::warn!(?e, "Failed to remove a document update observer");
        }
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use std::sync::{Arc, Mutex};
    use yrs::{Text, Transact};

    #[test]
    fn unsubscribes_on_drop() {
        let doc = Doc::new();
        let text = doc.get_or_insert_text("text");
        let updates = Arc::new(Mutex::new(0));

        let subscription = {
            let updates = updates.clone();
            UpdateSubscription::observe_update_v1(&doc, move |_, _| {
                *updates.lock().unwrap() += 1;
            })
            .unwrap()
        };

        text.push(&mut doc.transact_mut(), "a");
        assert_eq!(*updates.lock().unwrap(), 1);

        drop(subscription);
        text.push(&mut doc.transact_mut(), "b");
        assert_eq!(*updates.lock().unwrap(), 1);
    }
}
