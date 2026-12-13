// Each batch has a finite lifetime. A process-global work-stealing queue
// can leave retired allocations behind when the Shell unloads the DLL.
// The mutex protects only the job cursor. Workers own disjoint result slots
// and run the original SolidCore panic guard outside the lock.
pub(crate) fn map<T: Sync, R: Send>(
    what: &'static str,
    items: &[T],
    parallel: bool,
    f: impl Fn(&T) -> Result<R> + Sync,
) -> Vec<Result<R>> {
    let one = |item: &T| guard(what, || f(item));
    if !parallel || items.len() <= 1 || guarded() {
        return items.iter().map(one).collect();
    }
    let count = std::thread::available_parallelism()
        .map_or(2, |n| n.get())
        .min(4)
        .min(items.len());
    if count == 1 {
        return items.iter().map(one).collect();
    }
    let mut results: Vec<_> = (0..items.len())
        .map(|_| Err(TessError::Internal(String::new())))
        .collect();
    let pending = std::sync::Mutex::new(items.iter().zip(&mut results));
    let work = || loop {
        let job = pending.lock().unwrap_or_else(|e| e.into_inner()).next();
        let Some((item, slot)) = job else { break };
        *slot = one(item);
    };
    std::thread::scope(|scope| {
        for _ in 1..count {
            let builder = std::thread::Builder::new().stack_size(STACK);
            if builder.spawn_scoped(scope, work).is_err() {
                break;
            }
        }
        // On systems under load the calling worker can drain the entire queue.
        work();
    });
    results
}
