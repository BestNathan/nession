use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, Instant},
};

use crate::Refusal;

const WINDOW: Duration = Duration::from_secs(300);
const MAX_RECEIPTS: usize = 2048;

type RequestKey = (String, String);

pub(crate) struct Receipts<T> {
    entries: Mutex<HashMap<RequestKey, Entry<T>>>,
}

impl<T> Default for Receipts<T> {
    fn default() -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
        }
    }
}

struct Entry<T> {
    digest: [u8; 32],
    outcome: Result<T, Refusal>,
    finished: Option<Instant>,
}

pub(crate) enum Admission<'a, T> {
    Replay(Result<T, Refusal>),
    Started(Attempt<'a, T>),
}

pub(crate) struct Attempt<'a, T> {
    receipts: &'a Receipts<T>,
    key: RequestKey,
}

impl<T: Clone> Receipts<T> {
    pub(crate) fn admit(
        &self,
        caller: &str,
        request_id: &str,
        digest: [u8; 32],
        indeterminate: T,
    ) -> Result<Admission<'_, T>, Refusal> {
        let key = (caller.to_owned(), request_id.to_owned());
        let now = Instant::now();
        let mut entries = self.entries.lock().map_err(|_| Refusal::BackendError)?;
        entries.retain(|_, entry| entry.finished.is_none_or(|end| now - end < WINDOW));
        if let Some(entry) = entries.get(&key) {
            return if entry.digest == digest {
                Ok(Admission::Replay(entry.outcome.clone()))
            } else {
                Err(Refusal::Conflict)
            };
        }
        if entries.len() >= MAX_RECEIPTS {
            return Err(Refusal::Unavailable);
        }
        entries.insert(
            key.clone(),
            Entry {
                digest,
                outcome: Ok(indeterminate),
                finished: None,
            },
        );
        Ok(Admission::Started(Attempt {
            receipts: self,
            key,
        }))
    }
}

impl<T: Clone> Attempt<'_, T> {
    pub(crate) fn record(&self, outcome: &Result<T, Refusal>) -> Result<(), Refusal> {
        let mut entries = self
            .receipts
            .entries
            .lock()
            .map_err(|_| Refusal::BackendError)?;
        let entry = entries.get_mut(&self.key).ok_or(Refusal::BackendError)?;
        entry.outcome = outcome.clone();
        Ok(())
    }
}

impl<T> Drop for Attempt<'_, T> {
    fn drop(&mut self) {
        if let Ok(mut entries) = self.receipts.entries.lock() {
            if let Some(entry) = entries.get_mut(&self.key) {
                entry.finished = Some(Instant::now());
            }
        }
    }
}
