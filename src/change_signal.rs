//! The server's change signal: one watcher task per server reads the
//! store's change marker every [`TICK`] while something listens, holding
//! the store lock only for the read, so it sees every writer, a local
//! `joedocs` command included.
//!
//! The web interface's pages (`web::board_signal`, JD-47 D-05) hear of
//! changes coalesced: the first after a quiet window is published at once,
//! later ones at most once per `admin.board_refresh_ms`. The MCP Events
//! streams (`mcp::events_extension`, JD-164) hear of each, and wait
//! themselves.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

/// How often the watcher reads the change marker.
const TICK: Duration = Duration::from_millis(200);

/// What the watcher publishes: how many changes it has announced, and when
/// (Unix milliseconds) the latest one was first seen.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Signal {
    pub(crate) generation: u64,
    pub(crate) seen_ms: u128,
}

/// The coalescing rules, apart from time and tasks so they can be tested
/// with chosen instants.
#[derive(Debug)]
pub(crate) struct Coalescer {
    last: Option<String>,
    pending: Option<u128>,
    sent_at: Option<Instant>,
    window: Duration,
    generation: u64,
}

impl Coalescer {
    /// Starts from `marker`, the state the first viewer's page showed.
    pub(crate) fn new(marker: Option<String>, window: Duration) -> Self {
        Self {
            last: marker,
            pending: None,
            sent_at: None,
            window,
            generation: 0,
        }
    }

    /// Takes the marker read at `now` (`wall_ms` the same moment in Unix
    /// milliseconds); returns a signal to publish, if one is due.
    pub(crate) fn observe(
        &mut self,
        marker: Option<String>,
        now: Instant,
        wall_ms: u128,
    ) -> Option<Signal> {
        if marker != self.last {
            self.last = marker;
            self.pending.get_or_insert(wall_ms);
        }
        let quiet = self
            .sent_at
            .is_none_or(|at| now.duration_since(at) >= self.window);
        let seen = self.pending.filter(|_| quiet)?;
        self.pending = None;
        self.sent_at = Some(now);
        self.generation += 1;
        Some(Signal {
            generation: self.generation,
            seen_ms: seen,
        })
    }
}

/// Reads the store's change marker (a blocking call).
pub(crate) type MarkerSource = dyn Fn() -> Option<String> + Send + Sync;

/// The watcher's shared state.
#[derive(Debug, Default)]
struct Watching {
    running: bool,
    /// The marker the watcher last read.
    known: Option<String>,
}

/// The server's change signal: the watcher and its subscribers.
pub(crate) struct ChangeSignal {
    read: Arc<MarkerSource>,
    window: Duration,
    shutdown: CancellationToken,
    /// The coalesced changes, for the web interface's pages.
    tx: watch::Sender<Signal>,
    /// How many times the marker was seen to change.
    each: watch::Sender<u64>,
    state: Mutex<Watching>,
}

impl ChangeSignal {
    /// A signal over `read`, coalescing the pages' changes to one per
    /// `window`. Its watcher stops at `shutdown`.
    pub(crate) fn new(
        read: Arc<MarkerSource>,
        window: Duration,
        shutdown: CancellationToken,
    ) -> Arc<Self> {
        Arc::new(Self {
            read,
            window,
            shutdown,
            tx: watch::channel(Signal::default()).0,
            each: watch::channel(0).0,
            state: Mutex::new(Watching::default()),
        })
    }

    /// Cancelled when the server shuts down.
    pub(crate) fn shutdown(&self) -> &CancellationToken {
        &self.shutdown
    }

    /// Subscribes to every change, starting the watcher if none runs. A
    /// change made after this call is always heard; one made before it may
    /// be.
    pub(crate) fn each_change(self: &Arc<Self>) -> watch::Receiver<u64> {
        let rx = self.each.subscribe();
        self.run(None);
        rx
    }

    /// Subscribes a stream whose page showed `marker`, starting the
    /// watcher if none runs. Returns the receiver and whether the page is
    /// already behind what the watcher last read.
    pub(crate) fn subscribe(
        self: &Arc<Self>,
        marker: Option<String>,
    ) -> (watch::Receiver<Signal>, bool) {
        let rx = self.tx.subscribe();
        (rx, self.run(marker))
    }

    /// Starts the watcher from `marker` if none runs. Returns whether one
    /// runs and last read another marker.
    fn run(self: &Arc<Self>, marker: Option<String>) -> bool {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if state.running {
            return state.known != marker;
        }
        state.running = true;
        state.known.clone_from(&marker);
        tokio::spawn(Arc::clone(self).watch(marker));
        false
    }

    /// Whether anything listens.
    fn heard(&self) -> bool {
        self.tx.receiver_count() > 0 || self.each.receiver_count() > 0
    }

    /// Whether the watcher task runs (it stops when no stream is open).
    #[cfg(test)]
    fn running(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .running
    }

    async fn watch(self: Arc<Self>, marker: Option<String>) {
        let mut coalescer = Coalescer::new(marker, self.window);
        let mut tick = tokio::time::interval(TICK);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = tick.tick() => {}
                () = self.shutdown.cancelled() => break,
            }
            if !self.heard() {
                let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
                // Checked again under the lock: a stream may have just come.
                if !self.heard() {
                    state.running = false;
                    return;
                }
            }
            let read = Arc::clone(&self.read);
            let Ok(marker) = tokio::task::spawn_blocking(move || read()).await else {
                break;
            };
            let moved = {
                let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
                let moved = state.known != marker;
                state.known.clone_from(&marker);
                moved
            };
            if moved {
                self.each.send_modify(|count| *count += 1);
            }
            if let Some(signal) = coalescer.observe(marker, Instant::now(), wall_ms()) {
                self.tx.send_replace(signal);
            }
        }
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .running = false;
    }
}

/// The time now in Unix milliseconds.
pub(crate) fn wall_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis())
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    const WINDOW: Duration = Duration::from_millis(1000);

    #[test]
    fn the_first_change_goes_out_at_once_and_a_burst_waits_for_the_window() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let mut c = Coalescer::new(Some("a".into()), WINDOW);
        assert_eq!(c.observe(Some("a".into()), at(0), 0), None, "no change");
        let first = c.observe(Some("b".into()), at(200), 200);
        assert_eq!(
            first,
            Some(Signal {
                generation: 1,
                seen_ms: 200
            })
        );
        assert_eq!(
            c.observe(Some("c".into()), at(400), 400),
            None,
            "inside the window"
        );
        assert_eq!(
            c.observe(Some("d".into()), at(600), 600),
            None,
            "still inside"
        );
        let second = c.observe(Some("d".into()), at(1200), 1200);
        assert_eq!(
            second,
            Some(Signal {
                generation: 2,
                seen_ms: 400
            }),
            "one signal for the burst, timed from its first change"
        );
        assert_eq!(c.observe(Some("d".into()), at(3000), 3000), None, "quiet");
        assert_eq!(
            c.observe(Some("e".into()), at(3200), 3200)
                .map(|s| s.generation),
            Some(3),
            "after a quiet window, at once again"
        );
    }

    #[tokio::test]
    async fn the_watcher_polls_only_while_a_stream_listens() {
        let reads = Arc::new(AtomicU64::new(0));
        let counted = Arc::clone(&reads);
        let read: Arc<MarkerSource> = Arc::new(move || {
            counted.fetch_add(1, Ordering::SeqCst);
            Some("m".to_owned())
        });
        let signal = ChangeSignal::new(read, WINDOW, CancellationToken::new());
        tokio::time::sleep(TICK * 3).await;
        assert_eq!(reads.load(Ordering::SeqCst), 0, "no stream, no polling");
        let (rx, stale) = signal.subscribe(Some("m".to_owned()));
        assert!(!stale);
        tokio::time::sleep(TICK * 3).await;
        assert!(reads.load(Ordering::SeqCst) > 0);
        let (second, stale) = signal.subscribe(Some("old".to_owned()));
        assert!(stale, "a page behind the watcher hears at once");
        drop((rx, second));
        tokio::time::sleep(TICK * 3).await;
        assert!(!signal.running());
        let after = reads.load(Ordering::SeqCst);
        tokio::time::sleep(TICK * 3).await;
        assert_eq!(reads.load(Ordering::SeqCst), after, "stopped");
    }
}
