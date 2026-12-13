//! Process-local LRU shared by live COM factories and providers. No paths,
//! file handles, source bytes or GDI objects are retained. The final COM
//! release drops the entries, even if the host never asks DllCanUnloadNow.
use crate::{Preview, mesh::MAX_MODEL_BYTES};
use blake3::Hash;
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, MutexGuard},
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
// Only serialize decoding of colliding requests, never calls into Shell IStream.
static WORK: [Mutex<()>; 16] = [const { Mutex::new(()) }; 16];

fn store() -> MutexGuard<'static, Store> {
    CACHE.lock().unwrap_or_else(|e| e.into_inner())
}

pub(super) fn clear() {
    *store() = Store(VecDeque::new());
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

#[cfg(not(feature = "reference"))]
pub(super) fn save_frame(key: Key, size: usize, bytes: Vec<u8>) -> Pixels {
    let frame = Arc::new(bytes);
    store().insert(key, size, Data::Pixels(frame.clone()));
    frame
}

// Size zero denotes the prepared scene. None is a streaming probe miss:
// its first block matched another document but the complete digest differed.
pub(super) fn render(
    key: Key,
    size: usize,
    decode: impl FnOnce() -> Result<Option<Preview>, &'static str>,
) -> Result<Option<Pixels>, &'static str> {
    let stripe = usize::from(key.digest.as_bytes()[0]) % WORK.len();
    let _guard = WORK[stripe].lock().unwrap_or_else(|e| e.into_inner());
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
    let frame = Arc::new(model.render(size)?);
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
                    render(key, 128, || {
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
