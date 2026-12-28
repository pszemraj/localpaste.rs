//! Run database searches separately from interactive reads and writes.

use super::{query, CoreEvent};
use crossbeam_channel::Sender;
use localpaste_core::{models::paste::SearchScope, Database};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Condvar, Mutex,
    },
    thread,
};

#[derive(Clone, Copy)]
/// Independent consumers whose superseded requests can be coalesced.
pub(super) enum SearchConsumer {
    Sidebar,
    Picker,
}

/// Query inputs forwarded from the interactive worker.
pub(super) struct SearchRequest {
    pub(super) route: query::SearchRoute,
    pub(super) query: String,
    pub(super) limit: usize,
    pub(super) scope: SearchScope,
}

impl SearchRequest {
    fn consumer(&self) -> SearchConsumer {
        match self.route {
            query::SearchRoute::Standard { .. } => SearchConsumer::Sidebar,
            query::SearchRoute::Palette => SearchConsumer::Picker,
        }
    }
}

struct SearchWork {
    request: SearchRequest,
    canceled: Arc<AtomicBool>,
}

#[derive(Default)]
struct SearchInbox {
    latest: Option<Arc<AtomicBool>>,
    pending: Option<SearchWork>,
    closed: bool,
}

impl SearchInbox {
    fn cancel(&mut self) {
        if let Some(latest) = self.latest.take() {
            latest.store(true, Ordering::Relaxed);
        }
        self.pending = None;
    }
}

#[derive(Default)]
struct SearchMailbox {
    inbox: Mutex<SearchInbox>,
    ready: Condvar,
}

struct SearchLane {
    mailbox: Arc<SearchMailbox>,
    join: Option<thread::JoinHandle<()>>,
}

/// Owns the sidebar and picker workers, each with one replaceable pending request.
pub(super) struct SearchWorker {
    lanes: [SearchLane; 2],
}

impl SearchWorker {
    /// Start both search workers with independent read-only access to the database.
    ///
    /// # Arguments
    /// - `db`: Handle for list and search reads.
    /// - `evt_tx`: Channel for search outcomes.
    /// - `clock`: Generation shared with interactive writes and the API.
    /// - `perf_log_enabled`: Whether to record query timing.
    /// - `case_sensitive`: Search case policy.
    ///
    /// # Returns
    /// The owner's handle to both search workers.
    ///
    /// # Panics
    /// Panics if the workers cannot be spawned or the database handle cannot be shared.
    pub(super) fn from_db(
        db: Database,
        evt_tx: Sender<CoreEvent>,
        clock: query::QueryClock,
        perf_log_enabled: bool,
        case_sensitive: bool,
    ) -> Self {
        let picker_db = db.share().expect("share database for picker search");
        let lane = |db, consumer| {
            let mut state =
                query::SearchState::new(db, clock.clone(), perf_log_enabled, case_sensitive);
            SearchLane::spawn(
                consumer,
                evt_tx.clone(),
                clock.clone(),
                move |request, canceled| query::handle_search(&mut state, request, canceled),
            )
        };
        Self {
            lanes: [
                lane(db, SearchConsumer::Sidebar),
                lane(picker_db, SearchConsumer::Picker),
            ],
        }
    }

    #[cfg(test)]
    /// Construct both workers with a controllable test search.
    ///
    /// # Arguments
    /// - `evt_tx`: Destination for completed query events.
    /// - `clock`: Shared query generation.
    /// - `search`: Search behavior cloned once for each worker.
    ///
    /// # Returns
    /// A handle for both test workers.
    pub(super) fn spawn(
        evt_tx: Sender<CoreEvent>,
        clock: query::QueryClock,
        search: impl FnMut(&SearchRequest, &dyn Fn() -> bool) -> CoreEvent + Send + Clone + 'static,
    ) -> Self {
        Self {
            lanes: [
                SearchLane::spawn(
                    SearchConsumer::Sidebar,
                    evt_tx.clone(),
                    clock.clone(),
                    search.clone(),
                ),
                SearchLane::spawn(SearchConsumer::Picker, evt_tx, clock, search),
            ],
        }
    }

    /// Replace the pending request for the same search surface.
    ///
    /// # Panics
    /// Panics when the search mailbox mutex is poisoned.
    pub(super) fn submit(&self, request: SearchRequest) {
        self.lanes[request.consumer() as usize].submit(request);
    }

    /// Drop queued and in-flight work when the search surface loses its query.
    ///
    /// # Panics
    /// Panics when the search mailbox mutex is poisoned.
    pub(super) fn cancel(&self, consumer: SearchConsumer) {
        self.lanes[consumer as usize].cancel();
    }
}

impl SearchLane {
    fn spawn(
        consumer: SearchConsumer,
        evt_tx: Sender<CoreEvent>,
        clock: query::QueryClock,
        mut search: impl FnMut(&SearchRequest, &dyn Fn() -> bool) -> CoreEvent + Send + 'static,
    ) -> Self {
        let mailbox = Arc::new(SearchMailbox::default());
        let worker_mailbox = Arc::clone(&mailbox);
        let thread_name = match consumer {
            SearchConsumer::Sidebar => "localpaste-sidebar-search",
            SearchConsumer::Picker => "localpaste-picker-search",
        };
        let join = thread::Builder::new()
            .name(thread_name.into())
            .spawn(move || {
                while let Some(work) = worker_mailbox.next() {
                    let generation = clock.current();
                    let canceled =
                        || work.canceled.load(Ordering::Relaxed) || clock.current() != generation;
                    let event = search(&work.request, &canceled);
                    // Serialize acceptance/publication with submission. A newer
                    // request accepted during the scan owns the next reply.
                    let mut inbox = worker_mailbox.inbox.lock().expect("search mailbox");
                    if work.canceled.load(Ordering::Relaxed) || inbox.closed {
                        continue;
                    }
                    if clock.current() != generation {
                        inbox.pending = Some(work);
                    } else {
                        inbox.latest = None;
                        if evt_tx.send(clock.tag(generation, event)).is_err() {
                            break;
                        }
                        drop(inbox);
                        clock.wake_gui();
                    }
                }
            })
            .expect("spawn search worker");
        Self {
            mailbox,
            join: Some(join),
        }
    }

    fn submit(&self, request: SearchRequest) {
        let mut inbox = self.mailbox.inbox.lock().expect("search mailbox");
        inbox.cancel();
        let canceled = Arc::new(AtomicBool::new(false));
        inbox.latest = Some(Arc::clone(&canceled));
        inbox.pending = Some(SearchWork { request, canceled });
        self.mailbox.ready.notify_one();
    }

    fn cancel(&self) {
        self.mailbox.inbox.lock().expect("search mailbox").cancel();
    }
}

impl SearchMailbox {
    fn next(&self) -> Option<SearchWork> {
        let mut inbox = self.inbox.lock().expect("search mailbox");
        loop {
            if inbox.closed {
                return None;
            }
            if let Some(work) = inbox.pending.take() {
                return Some(work);
            }
            inbox = self.ready.wait(inbox).expect("search mailbox");
        }
    }
}

impl Drop for SearchLane {
    fn drop(&mut self) {
        {
            let mut inbox = self.mailbox.inbox.lock().expect("search mailbox");
            inbox.closed = true;
            inbox.cancel();
        }
        self.mailbox.ready.notify_one();
        if let Some(join) = self.join.take() {
            if join.join().is_err() {
                tracing::warn!("Search worker panicked");
            }
        }
    }
}
