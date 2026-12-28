//! AR 音符后台构建器：单工作线程 + 最多一个最新待执行请求。
//!
//! UI 线程只做非阻塞提交/取回，不持锁等待构建完成；文档切换或失效通过
//! generation 丢弃旧结果。工作线程只跑纯 CPU 构建（内部使用现有 Rayon 池）。

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use super::note_build::{ArrNoteBuildInputs, ArrNoteBuildOutput};

/// 可被后台线程执行的任务。
pub(crate) trait NoteBuildTask: Send + 'static {
    type Output: Send + 'static;
    fn key(&self) -> u64;
    fn run(self) -> Self::Output;
    /// 可协作取消标志；None 表示不支持中途取消。
    fn cancellation(&self) -> Option<Arc<AtomicBool>> {
        None
    }
}

impl NoteBuildTask for ArrNoteBuildInputs {
    type Output = ArrNoteBuildOutput;

    fn key(&self) -> u64 {
        self.meta.key
    }

    fn run(self) -> Self::Output {
        self.build()
    }

    fn cancellation(&self) -> Option<Arc<AtomicBool>> {
        Some(Arc::clone(&self.cancel))
    }
}

struct WorkerState<T: NoteBuildTask> {
    quit: bool,
    generation: u64,
    /// (generation, key)
    running: Option<(u64, u64)>,
    running_cancel: Option<Arc<AtomicBool>>,
    pending: Option<T>,
    completed: Option<(u64, T::Output)>,
}

struct WorkerShared<T: NoteBuildTask> {
    state: Mutex<WorkerState<T>>,
    cv: Condvar,
    wake: Box<dyn Fn() + Send + Sync>,
    /// 已从后台构建返回的结果总数（含被取消/覆盖丢弃的结果）。
    builds_completed: AtomicU64,
}

fn lock<T: NoteBuildTask>(shared: &WorkerShared<T>) -> std::sync::MutexGuard<'_, WorkerState<T>> {
    match shared.state.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn worker_loop<T: NoteBuildTask>(shared: Arc<WorkerShared<T>>) {
    loop {
        let (job, generation, cancel) = {
            let mut state = lock(&shared);
            loop {
                if state.quit {
                    return;
                }
                if let Some(job) = state.pending.take() {
                    let generation = state.generation;
                    let cancel = job.cancellation();
                    state.running = Some((generation, job.key()));
                    state.running_cancel = cancel.clone();
                    break (job, generation, cancel);
                }
                state = match shared.cv.wait(state) {
                    Ok(guard) => guard,
                    Err(poisoned) => poisoned.into_inner(),
                };
            }
        };
        let key = job.key();
        let output = job.run();
        shared.builds_completed.fetch_add(1, Ordering::Relaxed);
        let cancelled = cancel
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::Relaxed));
        let wake = {
            let mut state = lock(&shared);
            if matches!(state.running, Some((g, k)) if g == generation && k == key) {
                state.running = None;
                state.running_cancel = None;
            }
            if state.quit || state.generation != generation || cancelled {
                false
            } else {
                // 仅保留最新完成结果；UI 尚未取走时丢弃更旧结果。
                state.completed = Some((key, output));
                true
            }
        };
        if wake {
            (shared.wake)();
        }
    }
}

/// 单后台线程的最新请求优先构建器。
pub(crate) struct NoteWorker<T: NoteBuildTask> {
    shared: Arc<WorkerShared<T>>,
}

impl<T: NoteBuildTask> NoteWorker<T> {
    pub(crate) fn spawn(wake: impl Fn() + Send + Sync + 'static) -> Option<Self> {
        let shared = Arc::new(WorkerShared {
            state: Mutex::new(WorkerState {
                quit: false,
                generation: 0,
                running: None,
                running_cancel: None,
                pending: None,
                completed: None,
            }),
            cv: Condvar::new(),
            wake: Box::new(wake),
            builds_completed: AtomicU64::new(0),
        });
        let thread_shared = Arc::clone(&shared);
        std::thread::Builder::new()
            .name("yinhe-ar-note".to_string())
            .spawn(move || worker_loop(thread_shared))
            .ok()?;
        Some(Self { shared })
    }

    /// 当前是否值得提交该 key：运行中/待执行/已完成的最新结果同 key 时不重复提交。
    pub(crate) fn would_enqueue(&self, key: u64) -> bool {
        let state = lock(&self.shared);
        if state.quit {
            return false;
        }
        let running_same =
            matches!(state.running, Some((g, k)) if g == state.generation && k == key);
        let pending_same = state.pending.as_ref().is_some_and(|job| job.key() == key);
        let completed_same = state.completed.as_ref().is_some_and(|(k, _)| *k == key);
        !(running_same || pending_same || completed_same)
    }

    /// 提交最新请求；若已有更新的 pending 则覆盖它，不形成历史队列。
    pub(crate) fn request(&self, job: T) -> bool {
        if !self.would_enqueue(job.key()) {
            return false;
        }
        let old = {
            let mut state = lock(&self.shared);
            if state.quit {
                return false;
            }
            let key = job.key();
            let running_same =
                matches!(state.running, Some((g, k)) if g == state.generation && k == key);
            let pending_same = state
                .pending
                .as_ref()
                .is_some_and(|pending| pending.key() == key);
            let completed_same = state.completed.as_ref().is_some_and(|(k, _)| *k == key);
            if running_same || pending_same || completed_same {
                return false;
            }
            state.pending.replace(job)
        };
        drop(old);
        self.shared.cv.notify_one();
        true
    }

    /// 只观察已完成结果，不取走（用于先判断是否值得上传）。
    pub(crate) fn with_completed<R>(&self, f: impl FnOnce(&T::Output) -> R) -> Option<R> {
        let state = lock(&self.shared);
        state.completed.as_ref().map(|(_, output)| f(output))
    }

    /// 仅当已完成结果满足条件时原子取回，避免 peek 与 take 之间有新结果覆盖。
    pub(crate) fn take_completed_where(
        &self,
        f: impl FnOnce(&T::Output) -> bool,
    ) -> Option<(u64, T::Output)> {
        let mut state = lock(&self.shared);
        let should_take = match state.completed.as_ref() {
            Some((_, output)) => f(output),
            None => false,
        };
        if should_take {
            state.completed.take()
        } else {
            None
        }
    }

    /// 后台实际完成构建的次数（用于区分构建完成、接收、上传与实际绘制）。
    pub(crate) fn builds_completed(&self) -> u64 {
        self.shared.builds_completed.load(Ordering::Relaxed)
    }

    /// 仅当当前真正在执行的任务 key 等于 `key` 时请求协作取消并返回 true。
    ///
    /// pending 会被新请求覆盖，调度器的“最近提交”未必仍是 running；
    /// 取消前必须在这里原子核对真实 running 的 key 与当前代次。
    pub(crate) fn cancel_running_if_key(&self, key: u64) -> bool {
        let state = lock(&self.shared);
        let matches = matches!(state.running, Some((g, k)) if g == state.generation && k == key);
        if matches && let Some(flag) = state.running_cancel.as_ref() {
            flag.store(true, Ordering::Relaxed);
        }
        matches
    }

    /// 请求当前正在执行的构建协作取消（仅对实现了取消标志的任务有效）。
    #[cfg(test)]
    pub(crate) fn cancel_running(&self) {
        let cancel = lock(&self.shared).running_cancel.clone();
        if let Some(flag) = cancel {
            flag.store(true, Ordering::Relaxed);
        }
    }

    /// 丢弃 pending/已完成结果并作废旧后台任务：旧任务稍后完成也会被丢弃。
    pub(crate) fn reset(&self) {
        let (pending, completed, cancel) = {
            let mut state = lock(&self.shared);
            state.generation = state.generation.wrapping_add(1);
            let pending = state.pending.take();
            let completed = state.completed.take();
            let cancel = state.running_cancel.take();
            (pending, completed, cancel)
        };
        if let Some(flag) = cancel {
            flag.store(true, Ordering::Relaxed);
        }
        drop(pending);
        drop(completed);
        self.shared.cv.notify_all();
    }
}

impl<T: NoteBuildTask> Drop for NoteWorker<T> {
    fn drop(&mut self) {
        let (pending, completed, cancel) = {
            let mut state = lock(&self.shared);
            state.quit = true;
            state.generation = state.generation.wrapping_add(1);
            let pending = state.pending.take();
            let completed = state.completed.take();
            let cancel = state.running_cancel.take();
            (pending, completed, cancel)
        };
        if let Some(flag) = cancel {
            flag.store(true, Ordering::Relaxed);
        }
        drop(pending);
        drop(completed);
        self.shared.cv.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    use super::*;

    struct TestJob {
        key: u64,
        seq: u64,
        started: mpsc::Sender<u64>,
        gate: Arc<(Mutex<bool>, Condvar)>,
        runs: Arc<AtomicU64>,
    }

    impl NoteBuildTask for TestJob {
        type Output = u64;

        fn key(&self) -> u64 {
            self.key
        }

        fn run(self) -> u64 {
            self.runs.fetch_add(1, Ordering::SeqCst);
            let _ = self.started.send(self.seq);
            let (lock, cv) = &*self.gate;
            let mut released = lock.lock().unwrap_or_else(|e| e.into_inner());
            while !*released {
                released = cv.wait(released).unwrap_or_else(|e| e.into_inner());
            }
            self.key * 1000 + self.seq
        }
    }

    type JobFixture = (
        TestJob,
        Arc<(Mutex<bool>, Condvar)>,
        mpsc::Receiver<u64>,
        Arc<AtomicU64>,
    );

    fn job(key: u64, seq: u64) -> JobFixture {
        let (tx, rx) = mpsc::channel();
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let runs = Arc::new(AtomicU64::new(0));
        (
            TestJob {
                key,
                seq,
                started: tx,
                gate: Arc::clone(&gate),
                runs: Arc::clone(&runs),
            },
            gate,
            rx,
            runs,
        )
    }

    fn release(gate: &Arc<(Mutex<bool>, Condvar)>) {
        let (lock, cv) = &**gate;
        *lock.lock().unwrap_or_else(|e| e.into_inner()) = true;
        cv.notify_all();
    }

    #[test]
    fn running_job_keeps_only_latest_pending_and_take_is_nonblocking() {
        let wake = Arc::new(AtomicBool::new(false));
        let wake2 = Arc::clone(&wake);
        let worker = NoteWorker::spawn(move || wake2.store(true, Ordering::SeqCst)).expect("spawn");

        let (j1, g1, rx1, _) = job(1, 1);
        assert!(worker.request(j1));
        assert_eq!(
            rx1.recv_timeout(Duration::from_secs(2))
                .expect("job1 start"),
            1
        );
        assert!(!worker.would_enqueue(1));
        assert!(!worker.request(job(1, 2).0));

        let (j2, g2, rx2, runs2) = job(2, 2);
        let (j3, g3, rx3, _) = job(3, 3);
        assert!(worker.request(j2));
        assert!(worker.request(j3));
        assert!(!worker.would_enqueue(3));

        // UI 取结果不阻塞。
        let t = Instant::now();
        assert!(worker.take_completed_where(|_| true).is_none());
        assert!(t.elapsed() < Duration::from_millis(50));

        // job1 完成后直接启动最新 pending job3；job2 被覆盖从未启动。
        release(&g1);
        assert_eq!(
            rx3.recv_timeout(Duration::from_secs(2))
                .expect("job3 start"),
            3
        );
        assert!(rx2.try_recv().is_err(), "被覆盖的历史请求不应执行");
        assert_eq!(runs2.load(Ordering::SeqCst), 0);

        // job1 完成后结果先入箱；UI 取走它，随后 job3 完成再取最新结果。
        let deadline = Instant::now() + Duration::from_secs(2);
        let first = loop {
            if let Some(found) = worker.take_completed_where(|_| true) {
                break found;
            }
            assert!(Instant::now() < deadline, "等待 job1 结果超时");
            std::thread::sleep(Duration::from_millis(1));
        };
        assert_eq!((first.0, first.1), (1, 1001));
        release(&g3);
        let (key, out) = {
            let deadline = Instant::now() + Duration::from_secs(2);
            loop {
                if let Some(found) = worker.take_completed_where(|_| true) {
                    break found;
                }
                assert!(Instant::now() < deadline, "等待后台结果超时");
                std::thread::sleep(Duration::from_millis(1));
            }
        };
        assert_eq!(key, 3);
        assert_eq!(out, 3003);
        assert!(wake.load(Ordering::SeqCst));
        drop(g2);
    }

    #[test]
    fn reset_discards_old_generation_and_allows_same_key_new_job() {
        let worker = NoteWorker::<TestJob>::spawn(|| {}).expect("spawn");
        let (j1, g1, rx1, _) = job(7, 1);
        assert!(worker.request(j1));
        assert_eq!(
            rx1.recv_timeout(Duration::from_secs(2)).expect("old start"),
            1
        );

        worker.reset();
        assert!(
            worker.would_enqueue(7),
            "旧代次 running 不应阻止同 key 新请求"
        );
        // would_enqueue 此时应为 true（旧 running 属于旧 generation）。
        let (j2, g2, rx2, _) = job(7, 2);
        assert!(worker.request(j2));

        release(&g1);
        assert_eq!(
            rx2.recv_timeout(Duration::from_secs(2)).expect("new start"),
            2
        );
        release(&g2);
        let deadline = Instant::now() + Duration::from_secs(2);
        let (key, out) = loop {
            if let Some(found) = worker.take_completed_where(|_| true) {
                break found;
            }
            assert!(Instant::now() < deadline, "等待新代次结果超时");
            std::thread::sleep(Duration::from_millis(1));
        };
        assert_eq!(key, 7);
        assert_eq!(out, 7002, "旧代次结果必须被丢弃");
    }

    struct CancelJob {
        key: u64,
        started: mpsc::Sender<u64>,
        gate: Arc<(Mutex<bool>, Condvar)>,
        cancel: Arc<AtomicBool>,
    }

    impl NoteBuildTask for CancelJob {
        type Output = u64;

        fn key(&self) -> u64 {
            self.key
        }

        fn run(self) -> u64 {
            let _ = self.started.send(self.key);
            let (lock, cv) = &*self.gate;
            let mut released = lock.lock().unwrap_or_else(|e| e.into_inner());
            while !*released {
                released = cv.wait(released).unwrap_or_else(|e| e.into_inner());
            }
            self.key
        }

        fn cancellation(&self) -> Option<Arc<AtomicBool>> {
            Some(Arc::clone(&self.cancel))
        }
    }

    #[test]
    fn completed_can_be_peeked_and_conditionally_taken() {
        let worker = NoteWorker::<TestJob>::spawn(|| {}).expect("spawn");
        let (j1, g1, rx1, _) = job(5, 1);
        assert!(worker.request(j1));
        assert_eq!(rx1.recv_timeout(Duration::from_secs(2)).expect("start"), 1);
        release(&g1);
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if worker.with_completed(|out| *out == 5001).unwrap_or(false) {
                break;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(worker.builds_completed(), 1);
        assert!(worker.take_completed_where(|out| *out != 5001).is_none());
        let (key, out) = worker
            .take_completed_where(|out| *out == 5001)
            .expect("conditional take");
        assert_eq!((key, out), (5, 5001));
        assert!(worker.with_completed(|_| ()).is_none());
    }

    #[test]
    fn cancel_running_discards_old_result_and_keeps_latest_request_flowing() {
        let worker = NoteWorker::<CancelJob>::spawn(|| {}).expect("spawn");
        let (tx, rx) = mpsc::channel();
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let cancel = Arc::new(AtomicBool::new(false));
        assert!(worker.request(CancelJob {
            key: 1,
            started: tx,
            gate: Arc::clone(&gate),
            cancel: Arc::clone(&cancel),
        }));
        assert_eq!(rx.recv_timeout(Duration::from_secs(2)).expect("start"), 1);
        worker.cancel_running();
        assert!(cancel.load(Ordering::SeqCst));
        release(&gate);
        std::thread::sleep(Duration::from_millis(20));
        assert!(
            worker.take_completed_where(|_| true).is_none(),
            "已取消任务的输出不得发布"
        );

        let (tx2, rx2) = mpsc::channel();
        let gate2 = Arc::new((Mutex::new(true), Condvar::new()));
        let cancel2 = Arc::new(AtomicBool::new(false));
        assert!(worker.request(CancelJob {
            key: 2,
            started: tx2,
            gate: Arc::clone(&gate2),
            cancel: cancel2,
        }));
        assert_eq!(
            rx2.recv_timeout(Duration::from_secs(2)).expect("new start"),
            2
        );
        let deadline = Instant::now() + Duration::from_secs(2);
        let (key, out) = loop {
            if let Some(found) = worker.take_completed_where(|_| true) {
                break found;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(1));
        };
        assert_eq!((key, out), (2, 2));
    }
}
