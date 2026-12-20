//! Types related to task management

use super::TaskContext;

/// Maximum number of distinct syscall IDs tracked per task.
///
/// The table is kept sparse to avoid enlarging every task control block: a
/// dense 512-entry table would grow the static task manager by tens of KiB.
pub const SYSCALL_COUNT_CAP: usize = 8;

/// The task control block (TCB) of a task.
#[derive(Copy, Clone)]
pub struct TaskControlBlock {
    /// The task status in it's lifecycle
    pub task_status: TaskStatus,
    /// The task context
    pub task_cx: TaskContext,
    /// Sparse per-task table of `(syscall_id, dispatch_count)` pairs.
    pub syscall_counts: [(usize, usize); SYSCALL_COUNT_CAP],
}

/// The status of a task
#[derive(Copy, Clone, PartialEq)]
pub enum TaskStatus {
    /// uninitialized
    UnInit,
    /// ready to run
    Ready,
    /// running
    Running,
    /// exited
    Exited,
}
