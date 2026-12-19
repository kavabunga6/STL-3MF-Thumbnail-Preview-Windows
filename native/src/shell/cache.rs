//! Process-local LRU shared by live COM factories and providers. No paths,
//! file handles, source bytes or GDI objects are retained. The final COM
//! release drops the entries, even if the host never asks DllCanUnloadNow.
use super::Deadline;
use crate::{Preview, mesh::MAX_MODEL_BYTES};
use blake3::Hash;
use std::{
    collections::VecDeque,
    sync::{Arc, Condvar, Mutex, MutexGuard},
    time::Instant,
};

const MAX_BYTES: usize = 32 * 1024 * 1024;
const MAX_ENTRIES: usize = 64;
pub(super) type Pixels = Arc<Vec<u8>>;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Key {
    pub digest: Hash,
    // Cheap negative test for streamed inputs. All hits require a complete
    // digest of the bytes that determine the result.
    pub prefix: Option<Hash>,
}

#[derive(Clone)]
enum Data {
    Model(Arc<Preview>),
    Pixels(Pixels),
}

impl Data {
    fn bytes(&self) -> usize {
        match self {
            Self::Model(model) => model.bytes(),
            Self::Pixels(bytes) => bytes.capacity(),
        }
    }
}

struct Entry {
    key: Key,
    size: usize,
    data: Data,
}
struct Store(VecDeque<Entry>);
impl Store {
    fn get(&mut self, key: Key, size: usize) -> Option<Data> {
        let index = self.0.iter().position(|e| e.key == key && e.size == size)?;
        let entry = self.0.remove(index)?;
        let data = entry.data.clone();
        self.0.push_front(entry);
        Some(data)
    }

    fn insert(&mut self, key: Key, size: usize, data: Data) {
        let cost = data.bytes();
        if cost > MAX_BYTES || (size == 0 && cost > MAX_MODEL_BYTES) {
            return;
        }
        self.0.retain(|e| e.key != key || e.size != size);
        let mut bytes = cost + self.0.iter().map(|e| e.data.bytes()).sum::<usize>();
        while self.0.len() >= MAX_ENTRIES || bytes > MAX_BYTES {
            let Some(old) = self.0.pop_back() else { break };
            bytes -= old.data.bytes();
        }
        self.0.push_front(Entry { key, size, data });
    }
}

static CACHE: Mutex<Store> = Mutex::new(Store(VecDeque::new()));
// Only identical documents share a flight. No mutex is held while
// reading, decoding, rendering, waiting on a process or calling COM.
static ACTIVE: Mutex<Vec<(Key, bool)>> = Mutex::new(Vec::new());
static FINISHED: Condvar = Condvar::new();
struct Flight(Key);
impl Flight {
    fn enter(key: Key, isolated: bool, deadline: Deadline) -> Result<Self, &'static str> {
        let mut active = ACTIVE.lock().unwrap_or_else(|e| e.into_inner());
        while active.iter().any(|entry| entry.0 == key)
            || (isolated && active.iter().filter(|entry| entry.1).count() >= 2)
        {
            deadline.check()?;
            let left = deadline.0.saturating_duration_since(Instant::now());
            active = FINISHED
                .wait_timeout(active, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        deadline.check()?;
        active.push((key, isolated));
        Ok(Self(key))
    }
}
impl Drop for Flight {
    fn drop(&mut self) {
        ACTIVE
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|entry| entry.0 != self.0);
        FINISHED.notify_all();
    }
}

fn store() -> MutexGuard<'static, Store> {
    CACHE.lock().unwrap_or_else(|e| e.into_inner())
}

pub(super) fn clear() {
    *store() = Store(VecDeque::new());
    // Rust statics have no destructor at DLL unload.
    *ACTIVE.lock().unwrap_or_else(|e| e.into_inner()) = Vec::new();
}

#[cfg(test)]
pub(super) fn is_empty() -> bool {
    store().0.is_empty()
}

pub(super) fn has_prefix(prefix: Hash, size: usize) -> bool {
    store()
        .0
        .iter()
        .any(|e| e.key.prefix == Some(prefix) && (e.size == 0 || e.size == size))
}

pub(super) fn save_frame(key: Key, size: usize, bytes: Vec<u8>) -> Pixels {
    let frame = Arc::new(bytes);
    store().insert(key, size, Data::Pixels(frame.clone()));
    frame
}

pub(super) fn isolated(
    key: Key,
    size: usize,
    data: &[u8],
    deadline: Deadline,
) -> Result<Pixels, &'static str> {
    deadline.check()?;
    if let Some(Data::Pixels(frame)) = store().get(key, size) {
        return Ok(frame);
    }
    let _flight = Flight::enter(key, true, deadline)?;
    if let Some(Data::Pixels(frame)) = store().get(key, size) {
        return Ok(frame);
    }
    let bytes = super::worker::render(data, size, deadline)?;
    Ok(save_frame(key, size, bytes))
}

// Size zero denotes the prepared scene. None is a streaming probe miss:
// its first block matched another document but the complete digest differed.
pub(super) fn render(
    key: Key,
    size: usize,
    deadline: Deadline,
    decode: impl FnOnce() -> Result<Option<Preview>, &'static str>,
) -> Result<Option<Pixels>, &'static str> {
    let _flight = Flight::enter(key, false, deadline)?;
    let existing = {
        let mut cache = store();
        if let Some(Data::Pixels(frame)) = cache.get(key, size) {
            return Ok(Some(frame));
        }
        cache.get(key, 0)
    };
    let model = if let Some(Data::Model(model)) = existing {
        model
    } else {
        let Some(model) = decode()? else {
            return Ok(None);
        };
        Arc::new(model)
    };
    deadline.check()?;
    let frame = Arc::new(model.render(size)?);
    deadline.check()?;
    let mut cache = store();
    cache.insert(key, 0, Data::Model(model));
    cache.insert(key, size, Data::Pixels(frame.clone()));
    Ok(Some(frame))
}

#[cfg(test)]
pub(super) fn check_parallel_misses() {
    use std::sync::{
        Barrier,
        atomic::{AtomicUsize, Ordering},
    };
    let data = b"v 0 0 0\nv 2 0 0\nv 0 1 0\nf 1 2 3\n";
    let key = Key {
        digest: blake3::hash(data),
        prefix: None,
    };
    let start = Barrier::new(8);
    let calls = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        let workers: Vec<_> = (0..8)
            .map(|_| {
                scope.spawn(|| {
                    start.wait();
                    render(key, 128, Deadline::new(), || {
                        calls.fetch_add(1, Ordering::Relaxed);
                        crate::document(data)?.prepare().map(Some)
                    })
                    .unwrap()
                    .unwrap()
                })
            })
            .collect();
        let frames: Vec<_> = workers.into_iter().map(|w| w.join().unwrap()).collect();
        assert!(frames.iter().all(|p| Arc::ptr_eq(p, &frames[0])));
    });
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    tests::unrelated_keys_and_timeout_recovery();
}

#[cfg(test)]
mod tests {
    use super::*;
    fn key(i: u8) -> Key {
        Key {
            digest: blake3::hash(&[i]),
            prefix: None,
        }
    }

    pub(super) fn unrelated_keys_and_timeout_recovery() {
        use std::time::Duration;
        // Hold one former stripe and generate distinct keys in the same stripe.
        let first = key(0);
        let gate = Flight::enter(first, true, Deadline::new()).unwrap();
        let short = || Deadline(Instant::now() + Duration::from_millis(100));
        for n in 1..=255 {
            let other = key(n);
            if first.digest.as_bytes()[0] % 16 == other.digest.as_bytes()[0] % 16 {
                let _guard = Flight::enter(other, false, short()).unwrap();
            }
        }
        let second = Flight::enter(key(1), true, short()).unwrap();
        let pixels = save_frame(key(2), 32, vec![42; 32 * 32 * 4]);
        assert!(Arc::ptr_eq(
            &pixels,
            &isolated(key(2), 32, &[], short()).unwrap()
        ));
        assert!(
            Flight::enter(
                first,
                false,
                Deadline(Instant::now() + Duration::from_millis(5))
            )
            .is_err()
        );
        assert!(
            Flight::enter(
                key(2),
                true,
                Deadline(Instant::now() + Duration::from_millis(5))
            )
            .is_err()
        );
        drop(second);
        drop(gate);
        for n in 0..=255 {
            let k = key(n);
            assert!(Flight::enter(k, false, Deadline(Instant::now())).is_err());
            let _guard = Flight::enter(k, true, short()).unwrap();
        }
    }

    #[test]
    fn least_recently_used_is_evicted_by_bytes_and_count() {
        let mut lru = Store(VecDeque::new());
        for i in 0..MAX_ENTRIES as u8 {
            lru.insert(key(i), 32, Data::Pixels(Arc::new(vec![0; 32 * 32 * 4])));
        }
        assert!(lru.get(key(0), 32).is_some());
        lru.insert(key(100), 32, Data::Pixels(Arc::new(vec![0; 32 * 32 * 4])));
        assert!(lru.get(key(0), 32).is_some());
        assert!(lru.get(key(1), 32).is_none());
        for i in 0..9 {
            lru.insert(
                key(i),
                1024,
                Data::Pixels(Arc::new(vec![0; 1024 * 1024 * 4])),
            );
        }
        assert_eq!(lru.0.len(), 8);
        assert!(lru.get(key(0), 1024).is_none());
        assert!(lru.get(key(8), 1024).is_some());
    }
}
