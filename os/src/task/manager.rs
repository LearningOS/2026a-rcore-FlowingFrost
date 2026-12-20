//!Implementation of [`TaskManager`]
use super::TaskControlBlock;
use crate::sync::UPSafeCell;
use alloc::collections::VecDeque;
use alloc::sync::Arc;
use lazy_static::*;
///A array of `TaskControlBlock` that is thread-safe
pub struct TaskManager {
    ready_queue: VecDeque<Arc<TaskControlBlock>>,
}

/// Large numerator used to convert a priority into a stride pass.
///
/// On a 64-bit counter, this keeps integer-rounding differences tiny while
/// leaving ample room before the counter wraps.
pub const BIG_STRIDE: usize = 1 << 20;

/// Compare two stride values using modular (wrap-around-safe) ordering.
///
/// All active strides are kept within less than half of the counter space, so
/// the wrapped difference cast to a signed integer tells which one is earlier.
fn stride_precedes(a: usize, b: usize) -> bool {
    (a.wrapping_sub(b) as isize) < 0
}

/// Stride scheduling over the ready queue.
impl TaskManager {
    ///Creat an empty TaskManager
    pub fn new() -> Self {
        Self {
            ready_queue: VecDeque::new(),
        }
    }
    /// Add process back to ready queue
    pub fn add(&mut self, task: Arc<TaskControlBlock>) {
        self.ready_queue.push_back(task);
    }
    /// Take the runnable process with the smallest stride out of the queue.
    ///
    /// The selected process advances its own stride by
    /// `BIG_STRIDE / priority` before it is dispatched.
    pub fn fetch(&mut self) -> Option<Arc<TaskControlBlock>> {
        if self.ready_queue.is_empty() {
            return None;
        }
        let mut best = 0;
        let mut best_stride = self.ready_queue[0].inner_exclusive_access().stride;
        for i in 1..self.ready_queue.len() {
            let stride = self.ready_queue[i].inner_exclusive_access().stride;
            if stride_precedes(stride, best_stride) {
                best = i;
                best_stride = stride;
            }
        }
        let task = self.ready_queue.remove(best)?;
        {
            let mut inner = task.inner_exclusive_access();
            let pass = (BIG_STRIDE / inner.priority as usize).max(1);
            inner.stride = inner.stride.wrapping_add(pass);
        }
        Some(task)
    }
}

lazy_static! {
    /// TASK_MANAGER instance through lazy_static!
    pub static ref TASK_MANAGER: UPSafeCell<TaskManager> =
        unsafe { UPSafeCell::new(TaskManager::new()) };
}

/// Add process to ready queue
pub fn add_task(task: Arc<TaskControlBlock>) {
    //trace!("kernel: TaskManager::add_task");
    TASK_MANAGER.exclusive_access().add(task);
}

/// Take a process out of the ready queue
pub fn fetch_task() -> Option<Arc<TaskControlBlock>> {
    //trace!("kernel: TaskManager::fetch_task");
    TASK_MANAGER.exclusive_access().fetch()
}
