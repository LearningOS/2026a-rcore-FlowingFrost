//! Banker's-algorithm state used for optional deadlock detection.

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

/// Per-process resource accounting for deadlock detection.
///
/// Mutex ownership is kept in the mutex objects themselves (so it follows
/// handoff and condition-variable operations). Semaphores are counting
/// resources, so their availability, allocations and outstanding requests are
/// recorded here as three matrices suggested by the Banker's algorithm.
pub struct DeadlockDetector {
    enabled: bool,
    semaphore_available: Vec<usize>,
    semaphore_allocation: BTreeMap<usize, Vec<usize>>,
    semaphore_need: BTreeMap<usize, Vec<usize>>,
    mutex_wait: BTreeMap<usize, usize>,
}

impl DeadlockDetector {
    /// Create an empty detector with detection disabled.
    pub fn new() -> Self {
        Self {
            enabled: false,
            semaphore_available: Vec::new(),
            semaphore_allocation: BTreeMap::new(),
            semaphore_need: BTreeMap::new(),
            mutex_wait: BTreeMap::new(),
        }
    }

    /// Return whether deadlock detection is currently enabled.
    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// Enable or disable deadlock detection for this process.
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    fn ensure_row(
        map: &mut BTreeMap<usize, Vec<usize>>,
        tid: usize,
        len: usize,
    ) -> &mut Vec<usize> {
        let row = map.entry(tid).or_insert_with(Vec::new);
        if row.len() < len {
            row.resize(len, 0);
        }
        row
    }

    /// Register a newly-created semaphore with its initial number of permits.
    pub fn add_semaphore(&mut self, sem_id: usize, count: usize) {
        let len = self.semaphore_available.len().max(sem_id + 1);
        self.semaphore_available.resize(len, 0);
        for row in self.semaphore_allocation.values_mut() {
            if row.len() < len {
                row.resize(len, 0);
            }
        }
        for row in self.semaphore_need.values_mut() {
            if row.len() < len {
                row.resize(len, 0);
            }
        }
        self.semaphore_available[sem_id] = count;
    }

    /// Record that `tid` is about to wait for `mutex_id`.
    pub fn mutex_wait_start(&mut self, tid: usize, mutex_id: usize) {
        self.mutex_wait.insert(tid, mutex_id);
    }

    /// Record that `tid` is no longer waiting for a mutex.
    pub fn mutex_wait_end(&mut self, tid: usize) {
        self.mutex_wait.remove(&tid);
    }

    /// Return the mutex currently awaited by `tid`, if any.
    pub fn mutex_waiting_on(&self, tid: usize) -> Option<usize> {
        self.mutex_wait.get(&tid).copied()
    }

    /// Record a semaphore acquisition that succeeded without blocking.
    pub fn semaphore_acquired(&mut self, tid: usize, sem_id: usize, available: usize) {
        let len = self.semaphore_available.len().max(sem_id + 1);
        self.semaphore_available.resize(len, 0);
        self.semaphore_available[sem_id] = available;
        Self::ensure_row(&mut self.semaphore_allocation, tid, len)[sem_id] += 1;
    }

    /// Record a semaphore request that is about to block.
    pub fn semaphore_wait_start(&mut self, tid: usize, sem_id: usize, available: usize) {
        let len = self.semaphore_available.len().max(sem_id + 1);
        self.semaphore_available.resize(len, 0);
        self.semaphore_available[sem_id] = available;
        Self::ensure_row(&mut self.semaphore_need, tid, len)[sem_id] += 1;
    }

    /// Update accounting for an `up` operation by `tid`.
    ///
    /// `woken` is the thread that received the permit directly from the
    /// semaphore's wait queue, if any. The caller's allocation is released
    /// when it owns one; a directly woken waiter changes its request into an
    /// allocation.
    pub fn semaphore_released(
        &mut self,
        tid: usize,
        sem_id: usize,
        woken: Option<usize>,
        available: usize,
    ) {
        let len = self.semaphore_available.len().max(sem_id + 1);
        self.semaphore_available.resize(len, 0);
        self.semaphore_available[sem_id] = available;
        if let Some(row) = self.semaphore_allocation.get_mut(&tid) {
            if row.len() <= sem_id {
                row.resize(len, 0);
            }
            if row[sem_id] > 0 {
                row[sem_id] -= 1;
            }
        }
        if let Some(woken_tid) = woken {
            let need = Self::ensure_row(&mut self.semaphore_need, woken_tid, len);
            if need[sem_id] > 0 {
                need[sem_id] -= 1;
            }
            Self::ensure_row(&mut self.semaphore_allocation, woken_tid, len)[sem_id] += 1;
        }
    }

    /// Test whether adding a request from `requester` for `sem_id` is unsafe.
    ///
    /// This performs the Banker's safety algorithm over all active threads:
    /// Work starts as Available, a thread with Need <= Work can finish and
    /// releases its Allocation into Work, and the state is safe only when all
    /// threads can finish.
    pub fn semaphore_would_deadlock(
        &self,
        active: &[usize],
        requester: usize,
        sem_id: usize,
    ) -> bool {
        let resources = self.semaphore_available.len();
        if sem_id >= resources || active.is_empty() {
            return false;
        }
        let mut work = self.semaphore_available.clone();
        let mut finished = alloc::vec![false; active.len()];
        loop {
            let mut progressed = false;
            for (i, tid) in active.iter().enumerate() {
                if finished[i] {
                    continue;
                }
                let need_row = self.semaphore_need.get(tid);
                let mut can_finish = true;
                for (j, work_j) in work.iter().enumerate() {
                    let mut need = need_row
                        .and_then(|row| row.get(j))
                        .copied()
                        .unwrap_or(0);
                    if *tid == requester && j == sem_id {
                        need += 1;
                    }
                    if need > *work_j {
                        can_finish = false;
                        break;
                    }
                }
                if can_finish {
                    if let Some(row) = self.semaphore_allocation.get(tid) {
                        for j in 0..resources.min(row.len()) {
                            work[j] = work[j].saturating_add(row[j]);
                        }
                    }
                    finished[i] = true;
                    progressed = true;
                }
            }
            if !progressed {
                break;
            }
        }
        finished.iter().any(|done| !done)
    }

    /// Drop bookkeeping belonging to an exited thread.
    pub fn thread_exited(&mut self, tid: usize) {
        self.mutex_wait.remove(&tid);
        self.semaphore_need.remove(&tid);
        self.semaphore_allocation.remove(&tid);
    }
}
