//! The bounded event queue of a subscription and its two ends (ADR-0020).
//!
//! Both ends share a queue lock. A [`Subscription`] that drives its own producer also
//! uses a poller lock (ADR-0020, addendum S55). The producer may take the queue
//! lock while polled. Nothing takes the poller lock while holding the queue lock.

use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::num::NonZeroUsize;
use std::panic::AssertUnwindSafe;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use crate::future::{WakerSlots, wake_all};
use crate::{
    ErrorKind, ItemError, OpFuture, PlcError, QueuePolicy, ReadItem, ResourceLimits, Result,
    SubscriptionMode, TagId,
};

/// Events a subscription gave up, by cause, since it started.
///
/// A snapshot: the counters only grow while the subscription lives, and
/// [`Subscription::unsubscribe`] returns the final values. Which counter a policy feeds is
/// documented on [`QueuePolicy`]; [`QueuePolicy::Backpressure`] loses nothing and leaves
/// `dropped` and `coalesced` at zero. `skipped` counts polling samples and cyclic reporting
/// ticks missed while the caller was unavailable, whatever the queue policy.
///
/// # Compatibility: docs/parity/core.md#CORE-SUBSCRIPTION
/// A Stonecrab addition: upstream counts no lost events.
///
/// # Examples
/// ```
/// use stonecrab::LossCounters;
/// let none = LossCounters::default();
/// assert_eq!((none.dropped, none.coalesced), (0, 0));
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct LossCounters {
    /// Events discarded to make room in a full queue.
    pub dropped: u64,
    /// Pending events replaced by a newer event for the same tag.
    pub coalesced: u64,
    /// Missed native cyclic reporting ticks and missed polling samples. The previous
    /// read was still running, the consumer was not waiting for an event, the connection's
    /// single in-flight slot was taken, or the link was being re-established. A skipped
    /// tick is never made up later (SPEC.md: skip missed ticks instead of flooding a
    /// recovering device).
    pub skipped: u64,
    /// Server overflow indications. A single indication can represent several lost samples.
    pub server_overflow: u64,
    /// Missing sequence numbers reported by a native producer.
    pub sequence_gaps: u64,
    /// Notifications the producer could not interpret or associate with a tag.
    pub unknown_notifications: u64,
}

/// The queue both ends share, guarded by its own mutex (see the module documentation).
struct Queue {
    items: VecDeque<ReadItem>,
    capacity: NonZeroUsize,
    policy: QueuePolicy,
    loss: LossCounters,
    sender_gone: bool,
    end_reason: Option<ErrorKind>,
    receiver_gone: bool,
    /// Wakers of `recv` futures waiting for an event or the end.
    consumers: WakerSlots,
    /// Wakers of `send` futures waiting for room under backpressure.
    producers: WakerSlots,
}

impl Queue {
    fn is_full(&self) -> bool {
        self.items.len() >= self.capacity.get()
    }

    fn drop_oldest(&mut self) {
        drop(self.items.pop_front());
        self.loss.dropped = self.loss.dropped.saturating_add(1);
    }

    /// Queue `item` under the policy, or hand it back when backpressure says wait.
    fn offer(&mut self, item: ReadItem) -> Option<ReadItem> {
        match self.policy {
            QueuePolicy::Backpressure => {
                if self.is_full() {
                    return Some(item);
                }
            }
            QueuePolicy::CoalesceLatest => {
                if let Some(pending) = self
                    .items
                    .iter_mut()
                    .find(|pending| pending.tag() == item.tag())
                {
                    *pending = item;
                    self.loss.coalesced = self.loss.coalesced.saturating_add(1);
                    return None;
                }
                if self.is_full() {
                    self.drop_oldest();
                }
            }
            QueuePolicy::DropOldest => {
                if self.is_full() {
                    self.drop_oldest();
                }
            }
        }
        self.items.push_back(item);
        None
    }
}

struct Shared {
    queue: Mutex<Queue>,
}

/// A producer that a [`Subscription`] drives itself from [`Subscription::recv`]: the polling
/// producer future of a driver without an executor of its own (ADR-0020, addendum S55).
type Poller = Pin<Box<dyn Future<Output = ()> + Send>>;

/// A driven producer and the gate it shares with the `recv` that drives it.
struct Driven {
    running: Poller,
    gate: Arc<Gate>,
}

/// What a polling producer and the `recv` that drives it tell each other: the producer
/// says whether a read is in flight, and a `recv` dropped while it is says to cancel it.
#[expect(
    clippy::redundant_pub_crate,
    reason = "unreachable_pub forbids plain pub in a private module"
)]
///
/// Both flags are `Relaxed`: they gate no other data. The producer touches them only while
/// it is polled, which happens under the subscription's poller lock, and the `recv` side
/// touches them only under that lock too, so the lock orders every access.
pub(crate) struct Gate {
    /// The producer's read is in flight: set when it starts, cleared when it ends.
    reading: AtomicBool,
    /// A dropped `recv` asks the producer to drop its read in flight; the producer clears it.
    abandon: AtomicBool,
}

#[cfg(any(test, feature = "sim", feature = "modbus", feature = "opcua"))]
impl Gate {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            reading: AtomicBool::new(false),
            abandon: AtomicBool::new(false),
        })
    }

    /// A read starts.
    pub(crate) fn begin(&self) {
        self.reading.store(true, Ordering::Relaxed);
    }

    /// The read ended or was cancelled.
    pub(crate) fn end(&self) {
        self.reading.store(false, Ordering::Relaxed);
    }

    /// Whether the read in flight must be cancelled; asking clears the request.
    pub(crate) fn abandoned(&self) -> bool {
        self.abandon.swap(false, Ordering::Relaxed)
    }
}

impl Gate {
    /// Ask for the read in flight to be cancelled; false when none is in flight.
    fn cancel(&self) -> bool {
        let reading = self.reading.load(Ordering::Relaxed);
        if reading {
            self.abandon.store(true, Ordering::Relaxed);
        }
        reading
    }
}

impl Shared {
    /// Lock the queue. A poisoned lock is recovered: the critical sections move items,
    /// bump counters and move wakers, so a panic elsewhere leaves nothing half-written.
    fn lock(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Preserve the first terminal reason. A retained sender may still have a
    /// pending send parked on a full queue when another caller ends the stream.
    fn finish(&self, reason: Option<ErrorKind>) {
        let wakers = {
            let mut queue = self.lock();
            if queue.sender_gone {
                return;
            }
            queue.sender_gone = true;
            queue.end_reason = reason;
            let mut wakers = queue.consumers.drain();
            wakers.extend(queue.producers.drain());
            wakers
        };
        wake_all(wakers);
    }
}

/// A live subscription: the handle that ends it and the bounded stream of its events.
///
/// Events are [`ReadItem`]s, one per tag and sample, carrying the value or a per-item
/// error, the local sampling instant and the device time when the device supplied one.
/// They wait in a queue of at most [`ResourceLimits::max_queued_events`] events, governed
/// by the request's [`QueuePolicy`]; what the policy gave up is in [`loss`](Self::loss).
///
/// # Lifetime
/// The subscription lives until it is unsubscribed or dropped, or until its connection
/// closes or fails. [`unsubscribe`](Self::unsubscribe) and `drop` end it at once; events
/// still queued are discarded by that choice and are not counted as loss. Use
/// [`unsubscribe_and_wait`](Self::unsubscribe_and_wait) to await driver cleanup. When the
/// connection ends it, the producer stops and [`recv`](Self::recv) still delivers every
/// queued event before it reports the end with `None`. A polling subscription
/// survives reconnect (ADR-0020 decision 6). A native producer can end the stream
/// with a typed [reason](Self::end_reason) requiring a fresh subscription.
///
/// # Polling
/// A polling subscription that a driver of this crate returns owns its producer future:
/// nothing is spawned, because the core has no executor (`CODING_STANDARDS` 8.1). The
/// producer runs while [`recv`](Self::recv) waits on an empty queue, so it samples while
/// the consumer is ready for an event, and dropping or unsubscribing the subscription drops
/// the producer with it. Ticks that come due while nobody waits are skipped and counted in
/// [`LossCounters::skipped`], never made up in a burst. Because a sample starts only on an
/// empty queue, a slow consumer meets its [`QueuePolicy`] only when one sample has more tags
/// than [`ResourceLimits::max_queued_events`] ([`QueuePolicy::DropOldest`] drops, and
/// [`QueuePolicy::Backpressure`] stalls the polling until the consumer takes an event);
/// otherwise it sees the latest sample and the ticks it missed in `skipped`, which is the
/// slow-consumer counter of a polling subscription. `recv` takes `&mut self`, so only one
/// `recv` can be pending, and dropping it cancels a read it left in flight. A `recv`
/// that is dropped more often than a read takes, for example one wrapped in a timeout
/// shorter than the device latency, cancels every read before it ends: the subscription
/// then delivers nothing and `skipped` grows by one per cancelled `recv`. Keep a single
/// `recv` pending for as long as the device needs, or wait without a short timeout. A
/// producer that panicked (a broken clock, `tracing` layer or driver) is never polled
/// again: the panic reaches the caller of `recv` and the subscription ends; so does a
/// `recv` with a read in flight that is dropped while its thread unwinds from a panic.
/// On a clock whose sleeps resolve at once, such as the simulator's `RealtimeClock`, the
/// [`interval`](Self::interval) is disclosed but paces nothing: every tick is due as soon
/// as `recv` asks, so each `recv` of a cyclic subscription takes one fresh sample, and the
/// drivers refuse a change-of-state subscription on such a clock.
///
/// # Compatibility: docs/parity/core.md#CORE-SUBSCRIPTION
/// Corresponds to the upstream `PlcSubscriptionResponse`, its handles and the
/// `PlcSubscriptionEvent`s their consumers receive: one handle for the whole request
/// instead of one per tag, and a pull-based queue instead of consumer callbacks.
///
/// # Examples
/// A polling subscription discloses that it polls and its sampling interval, and delivers
/// what was queued before its producer ended.
/// ```
/// use std::task::{Context, Poll, Waker};
/// use std::time::{Duration, Instant};
/// use stonecrab::{
///     PlcValue, QueuePolicy, ReadItem, ResourceLimits, SubscriptionMode, SubscriptionSender,
///     TagId,
/// };
///
/// let limits = ResourceLimits::builder().build()?;
/// let interval = Duration::from_secs(1);
/// let (sender, mut subscription) =
///     SubscriptionSender::polling(interval, QueuePolicy::DropOldest, limits);
/// assert_eq!(subscription.mode(), SubscriptionMode::Polling);
/// assert_eq!(subscription.interval(), Some(interval));
///
/// let mut cx = Context::from_waker(Waker::noop());
/// let item = ReadItem::new(TagId::new("level")?, Ok(PlcValue::U16(7)), Instant::now());
/// assert!(sender.send(item).as_mut().poll(&mut cx).is_ready());
/// drop(sender);
/// let mut next = subscription.recv();
/// assert!(matches!(next.as_mut().poll(&mut cx), Poll::Ready(Ok(Some(_)))));
/// drop(next);
/// assert!(matches!(subscription.recv().as_mut().poll(&mut cx), Poll::Ready(Ok(None))));
/// assert_eq!(subscription.unsubscribe().dropped, 0);
/// # Ok::<(), stonecrab::PlcError>(())
/// ```
#[must_use = "a subscription ends when it is dropped"]
pub struct Subscription {
    shared: Arc<Shared>,
    mode: SubscriptionMode,
    max_items: NonZeroUsize,
    // A driver error can carry a type-erased source. Only the consuming setup
    // builder can change this map, and it calls no driver code while inserting.
    // The running stream never acts on the errors. A panic while inspecting a
    // source cannot leave queue or producer state partially updated.
    refused: AssertUnwindSafe<BTreeMap<TagId, ItemError>>,
    interval: Option<Duration>,
    /// The producer this subscription drives, if it drives one; `None` once it ended.
    poller: Mutex<Option<Driven>>,
    // Only the consuming async unsubscribe extracts this future. The mutex keeps
    // the handle Sync for a Send-only future and is never locked or held across I/O.
    cleanup: Option<Mutex<OpFuture<'static, ()>>>,
}

impl Subscription {
    /// How the events are obtained: [`SubscriptionMode::Polling`] for scheduled reads,
    /// [`SubscriptionMode::Native`] for the device's own mechanism.
    #[must_use]
    pub const fn mode(&self) -> SubscriptionMode {
        self.mode
    }

    /// The sampling interval the driver actually uses; always present for a polling
    /// subscription.
    ///
    /// The interval paces the ticks on a clock that sleeps. On a clock whose sleeps resolve
    /// at once (the simulator's default `RealtimeClock`) it is disclosed but paces nothing:
    /// each `recv` of a cyclic subscription takes one fresh sample (see `# Polling` in the
    /// type documentation).
    #[must_use]
    pub const fn interval(&self) -> Option<Duration> {
        self.interval
    }

    /// Per-tag setup refusals, independent of the event queue and its loss policy.
    #[must_use]
    pub const fn refused(&self) -> &BTreeMap<TagId, ItemError> {
        &self.refused.0
    }

    /// Record one refused native item before handing the subscription to its consumer.
    ///
    /// # Errors
    /// Returns `InvalidConfig` for polling or duplicate identifiers and `ResourceLimit`
    /// if the connection's maximum number of requested items would be exceeded.
    pub fn with_refusal(mut self, id: TagId, error: ItemError) -> Result<Self> {
        if self.mode != SubscriptionMode::Native || self.refused.contains_key(&id) {
            return Err(PlcError::new(
                ErrorKind::InvalidConfig,
                "expected a unique native subscription refusal",
            ));
        }
        if self.refused.len() >= self.max_items.get() {
            return Err(PlcError::new(
                ErrorKind::ResourceLimit,
                "subscription refusals exceed item budget",
            ));
        }
        self.refused.insert(id, error);
        Ok(self)
    }

    /// Reason supplied by a failed producer. Normal completion has no reason.
    /// Queued events remain available even after the producer has ended.
    #[must_use]
    pub fn end_reason(&self) -> Option<ErrorKind> {
        self.shared.lock().end_reason
    }

    /// The events given up so far.
    #[must_use]
    pub fn loss(&self) -> LossCounters {
        self.shared.lock().loss
    }

    /// The next event, waiting while the queue is empty.
    ///
    /// Resolves to `Some(event)` in queue order, and to `None` once the producer has ended
    /// (its connection closed or failed) and every queued event has been delivered; after
    /// that every call resolves to `None` at once. The future never resolves with an error.
    /// Taking an event makes room for a producer that waits under
    /// [`QueuePolicy::Backpressure`].
    ///
    /// It takes `&mut self`: one `recv` at a time drives a polling subscription's producer,
    /// so no wake-up can go to a future that is no longer waiting.
    ///
    /// # Cancel safety
    /// Cancel-safe for the queue. An event is taken from the queue only when the future
    /// returns it, so dropping a pending future loses no event. On a polling subscription
    /// the pending future may be reading the device; dropping it cancels that read, frees
    /// the connection's in-flight slot and counts the tick in [`LossCounters::skipped`], so
    /// that sample is lost.
    ///
    /// # Wire effects
    /// None for a subscription with a producer of its own. On a polling subscription,
    /// waiting on an empty queue sends the tick's read request, through the connection's
    /// read path and so its single in-flight slot, deadline and retry policy.
    ///
    /// # Examples
    /// ```
    /// use stonecrab::{Result, Subscription};
    ///
    /// async fn count(subscription: &mut Subscription) -> Result<usize> {
    ///     let mut events = 0;
    ///     while subscription.recv().await?.is_some() {
    ///         events += 1;
    ///     }
    ///     Ok(events)
    /// }
    /// ```
    ///
    /// Two pending `recv` futures on one subscription do not compile (E0499).
    /// ```compile_fail,E0499
    /// use stonecrab::Subscription;
    ///
    /// fn both(subscription: &mut Subscription) {
    ///     let first = subscription.recv();
    ///     let second = subscription.recv();
    ///     drop((first, second));
    /// }
    /// ```
    pub fn recv(&mut self) -> OpFuture<'_, Option<ReadItem>> {
        Box::pin(Recv {
            subscription: self,
            slot: None,
            finished: false,
        })
    }

    /// Make this subscription drive `poller`, its producer, from [`recv`](Self::recv).
    #[cfg(any(test, feature = "sim", feature = "modbus", feature = "opcua"))]
    pub(crate) fn driven_by(self, running: Poller, gate: Arc<Gate>) -> Self {
        *self.lock_poller() = Some(Driven { running, gate });
        self
    }

    /// Attach lazy cleanup. The producer's destructor schedules the release
    /// before this future can run, even if the producer was never polled.
    #[cfg(any(test, feature = "opcua"))]
    pub(crate) fn with_cleanup(mut self, cleanup: OpFuture<'static, ()>) -> Self {
        self.cleanup = Some(Mutex::new(cleanup));
        self
    }

    /// Lock the poller. The lock is poisoned only by a producer that panicked while it was
    /// polled; such a producer is dropped here, never polled again (polling a future after
    /// its panic panics again, which aborts the process from a destructor), and dropping it
    /// drops its sender, which ends the stream after the queue.
    fn lock_poller(&self) -> MutexGuard<'_, Option<Driven>> {
        self.poller.lock().unwrap_or_else(|poisoned| {
            let mut poller = poisoned.into_inner();
            *poller = None;
            self.poller.clear_poison();
            poller
        })
    }

    /// Poll the producer once, if this subscription drives one; a producer that finished
    /// is dropped, and with it its sender, which ends the stream after the queue.
    fn drive(&self, cx: &mut Context<'_>) {
        poll_driven(&mut self.lock_poller(), cx);
    }

    /// A `recv` that was waiting is gone: cancel the read it left in flight, if any. The
    /// producer drops the read at its next poll and stops at its yield after the tick, so
    /// this poll starts no other read. While the thread unwinds from a panic the producer
    /// is dropped instead of polled, so no code of it runs during the unwinding.
    fn abandon(&self) {
        let mut poller = self.lock_poller();
        if !poller.as_ref().is_some_and(|driven| driven.gate.cancel()) {
            return;
        }
        if std::thread::panicking() {
            let producer = poller.take();
            drop(poller);
            drop(producer);
        } else {
            poll_driven(&mut poller, &mut Context::from_waker(Waker::noop()));
        }
    }

    /// End the subscription now and return the final loss counters.
    ///
    /// Equivalent to dropping it, except that the counters are read after the producer can
    /// no longer add to them. Events still queued are discarded and not counted as loss.
    pub fn unsubscribe(self) -> LossCounters {
        self.close()
    }

    /// End local delivery and wait for any cleanup the driver supplies.
    ///
    /// The first poll performs [`unsubscribe`](Self::unsubscribe), including
    /// discarding pending events and dropping the producer. A subscription
    /// without asynchronous cleanup returns its final loss counters immediately.
    /// Dropping the future ends local delivery even if it was never polled.
    /// It does not wait for remote cleanup or guarantee that it completed.
    ///
    /// # Errors
    /// Returns the driver's cleanup error. Local delivery stays stopped.
    ///
    /// # Cancel safety
    /// Dropping an unpolled future sends nothing. Once polled, remote cleanup
    /// is not cancel-safe. A request may have been transmitted and its outcome
    /// may be unknown.
    ///
    /// # Wire effects
    /// Polling subscriptions send nothing. A native driver may request deletion
    /// on the server. A timeout or cancellation cannot undo that request.
    ///
    /// # Compatibility: docs/parity/core.md#CORE-SUBSCRIPTION
    /// Driver cleanup runs only while the caller polls this future.
    ///
    /// # Examples
    /// ```
    /// use stonecrab::{LossCounters, Result, Subscription};
    ///
    /// async fn finish(stream: Subscription) -> Result<LossCounters> {
    ///     stream.unsubscribe_and_wait().await
    /// }
    /// ```
    pub async fn unsubscribe_and_wait(mut self) -> Result<LossCounters> {
        let cleanup = self.cleanup.take();
        let loss = self.unsubscribe();
        if let Some(cleanup) = cleanup {
            cleanup
                .into_inner()
                .unwrap_or_else(PoisonError::into_inner)
                .await?;
        }
        Ok(loss)
    }

    /// Mark the consumer gone, discard the queue and wake every waiting producer.
    fn close(&self) -> LossCounters {
        let (loss, discarded, wakers) = {
            let mut queue = self.shared.lock();
            queue.receiver_gone = true;
            (
                queue.loss,
                std::mem::take(&mut queue.items),
                queue.producers.drain(),
            )
        };
        // Dropped and woken after the lock: a waker may call back into the queue.
        drop(discarded);
        wake_all(wakers);
        loss
    }
}

/// Poll the producer once; one that finished is dropped, and with it its sender.
fn poll_driven(poller: &mut Option<Driven>, cx: &mut Context<'_>) {
    if let Some(driven) = poller.as_mut()
        && driven.running.as_mut().poll(cx).is_ready()
    {
        *poller = None;
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        self.close();
    }
}

impl fmt::Debug for Subscription {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The poller's lock first, as everywhere (module documentation).
        let polling = self
            .poller
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some();
        let queue = self.shared.lock();
        f.debug_struct("Subscription")
            .field("mode", &self.mode)
            .field("max_items", &self.max_items)
            .field("refused", &self.refused.len())
            .field("interval", &self.interval)
            .field("polling", &polling)
            .field("cleanup", &self.cleanup.is_some())
            .field("policy", &queue.policy)
            .field("capacity", &queue.capacity)
            .field("queued", &queue.items.len())
            .field("loss", &queue.loss)
            .finish()
    }
}

/// The producer end of a [`Subscription`]: what a driver holds to deliver events.
///
/// A driver that implements [`Connection::subscribe`](crate::Connection::subscribe) makes
/// the pair with [`polling`](Self::polling) or [`native`](Self::native), returns the [`Subscription`] and keeps the
/// sender in the task that acquires the events. Dropping the sender ends the stream: the
/// consumer receives every queued event, then `None`. A connection drops the senders of
/// its subscriptions when it closes or fails.
///
/// # Compatibility: docs/parity/core.md#CORE-SUBSCRIPTION
/// Corresponds to the delivery side of the upstream polling helper, which hands each event
/// to the registered consumers; here the event goes into the bounded queue.
pub struct SubscriptionSender {
    shared: Arc<Shared>,
}

impl SubscriptionSender {
    /// Make a polling subscription that samples every `interval` and queues at most
    /// `limits.max_queued_events()` events under `queue`.
    ///
    /// The subscription reports [`SubscriptionMode::Polling`] and `interval`, which must be
    /// the interval the driver actually polls at. Nothing is allocated for the events until
    /// they arrive.
    ///
    /// # Examples
    /// ```
    /// use std::time::Duration;
    /// use stonecrab::{QueuePolicy, ResourceLimits, SubscriptionSender};
    /// let limits = ResourceLimits::builder().max_queued_events(8).build()?;
    /// let (sender, subscription) =
    ///     SubscriptionSender::polling(Duration::from_millis(500), QueuePolicy::Backpressure, limits);
    /// assert!(!sender.is_closed());
    /// drop(subscription);
    /// assert!(sender.is_closed());
    /// # Ok::<(), stonecrab::PlcError>(())
    /// ```
    pub fn polling(
        interval: Duration,
        queue: QueuePolicy,
        limits: ResourceLimits,
    ) -> (Self, Subscription) {
        Self::pair(queue, limits, SubscriptionMode::Polling, Some(interval))
    }

    /// Make a device-driven subscription with the same bounded queue as a polling
    /// subscription. Native events have no local polling interval. Creating a pair
    /// performs no I/O and starts no worker.
    pub fn native(queue: QueuePolicy, limits: ResourceLimits) -> (Self, Subscription) {
        Self::pair(queue, limits, SubscriptionMode::Native, None)
    }

    fn pair(
        queue: QueuePolicy,
        limits: ResourceLimits,
        mode: SubscriptionMode,
        interval: Option<Duration>,
    ) -> (Self, Subscription) {
        let shared = Arc::new(Shared {
            queue: Mutex::new(Queue {
                items: VecDeque::new(),
                capacity: limits.max_queued_events(),
                policy: queue,
                loss: LossCounters::default(),
                sender_gone: false,
                end_reason: None,
                receiver_gone: false,
                consumers: WakerSlots::default(),
                producers: WakerSlots::default(),
            }),
        });
        let subscription = Subscription {
            shared: Arc::clone(&shared),
            mode,
            max_items: limits.max_items_per_request(),
            refused: AssertUnwindSafe(BTreeMap::new()),
            interval,
            poller: Mutex::new(None),
            cleanup: None,
        };
        (Self { shared }, subscription)
    }

    /// Add native loss deltas. Each counter saturates independently. A server
    /// overflow counts indications, not an inferred number of lost measurements.
    pub fn record_native_loss(
        &self,
        server_overflow: u64,
        sequence_gaps: u64,
        unknown_notifications: u64,
    ) {
        let mut queue = self.shared.lock();
        if queue.sender_gone || queue.receiver_gone {
            return;
        }
        let loss = &mut queue.loss;
        loss.server_overflow = loss.server_overflow.saturating_add(server_overflow);
        loss.sequence_gaps = loss.sequence_gaps.saturating_add(sequence_gaps);
        loss.unknown_notifications = loss
            .unknown_notifications
            .saturating_add(unknown_notifications);
        drop(queue);
    }

    /// End the stream with a failure. Consumes the sender so no later event can
    /// arrive. Waiting receivers wake after the lock is released.
    pub fn end(self, reason: ErrorKind) {
        self.shared.finish(Some(reason));
    }

    /// End the stream even when other deliveries retain the shared sender.
    /// Queued events still drain, and no later send or drop can change the end.
    #[cfg(any(test, feature = "opcua"))]
    pub(crate) fn finish(&self, reason: Option<ErrorKind>) {
        self.shared.finish(reason);
    }

    /// Queue one event under the subscription's [`QueuePolicy`].
    ///
    /// Under [`QueuePolicy::CoalesceLatest`] and [`QueuePolicy::DropOldest`] the future
    /// resolves at once, after counting what the policy gave up. Under
    /// [`QueuePolicy::Backpressure`] it waits while the queue is full and resolves when the
    /// consumer has made room.
    ///
    /// # Errors
    /// Returns [`ErrorKind::Cancelled`] when the stream ended or the consumer left.
    /// The event is discarded and the producer should stop.
    ///
    /// # Cancel safety
    /// Cancel-safe for the queue: dropping the future before it resolves leaves the event
    /// unqueued, and a producer that does so accounts for the sample itself (a polling
    /// producer counts it as a skipped tick).
    ///
    /// # Wire effects
    /// None. Queueing touches no transport.
    ///
    /// # Examples
    /// ```
    /// use std::time::{Duration, Instant};
    /// use stonecrab::{ErrorKind, PlcValue, QueuePolicy, ReadItem, ResourceLimits, SubscriptionSender, TagId};
    ///
    /// async fn deliver(sender: &SubscriptionSender, value: u16) -> stonecrab::Result<bool> {
    ///     let item = ReadItem::new(TagId::new("level")?, Ok(PlcValue::U16(value)), Instant::now());
    ///     match sender.send(item).await {
    ///         Ok(()) => Ok(true),
    ///         Err(error) if error.kind() == ErrorKind::Cancelled => Ok(false),
    ///         Err(error) => Err(error),
    ///     }
    /// }
    /// ```
    pub fn send(&self, item: ReadItem) -> OpFuture<'_, ()> {
        Box::pin(Sending {
            shared: &self.shared,
            item: Some(item),
            slot: None,
        })
    }

    /// Whether the stream ended or the consumer left, so the producer can stop
    /// acquiring events it would never deliver.
    #[must_use]
    pub fn is_closed(&self) -> bool {
        let queue = self.shared.lock();
        queue.receiver_gone || queue.sender_gone
    }

    /// Count `ticks` missed sampling or reporting periods in
    /// [`LossCounters::skipped`].
    ///
    /// A polling producer calls it for every tick that came due while it could not sample:
    /// its previous read was still running, its consumer was not waiting, or the
    /// connection could not serve the read. The tick is not made up later.
    #[cfg(any(feature = "sim", feature = "modbus", feature = "opcua"))]
    pub(crate) fn count_skipped(&self, ticks: u64) {
        let mut queue = self.shared.lock();
        queue.loss.skipped = queue.loss.skipped.saturating_add(ticks);
    }
}

impl Drop for SubscriptionSender {
    fn drop(&mut self) {
        self.shared.finish(None);
    }
}

impl fmt::Debug for SubscriptionSender {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let queue = self.shared.lock();
        f.debug_struct("SubscriptionSender")
            .field("policy", &queue.policy)
            .field("capacity", &queue.capacity)
            .field("queued", &queue.items.len())
            .field("closed", &queue.receiver_gone)
            .finish()
    }
}

/// Future behind [`Subscription::recv`]; `slot` is its parked-waker id.
struct Recv<'a> {
    /// Borrowed mutably so that no other `recv` can be pending (see `Subscription::recv`).
    subscription: &'a mut Subscription,
    slot: Option<u64>,
    /// Resolved: dropping it cancels nothing.
    finished: bool,
}

impl Recv<'_> {
    /// The next event or the end, if either is ready; otherwise park `cx` when given.
    fn next(&mut self, park: Option<&Context<'_>>) -> Poll<Result<Option<ReadItem>>> {
        let mut queue = self.subscription.shared.lock();
        let (outcome, wakers, displaced) = if let Some(item) = queue.items.pop_front() {
            (Poll::Ready(Ok(Some(item))), queue.producers.drain(), None)
        } else if queue.sender_gone {
            (Poll::Ready(Ok(None)), Vec::new(), None)
        } else {
            let displaced =
                park.and_then(|cx| queue.consumers.register(&mut self.slot, cx.waker()));
            (Poll::Pending, Vec::new(), displaced)
        };
        // Dropped and woken after the lock: a waker may call back into the queue.
        drop(queue);
        drop(displaced);
        wake_all(wakers);
        outcome
    }
}

impl Future for Recv<'_> {
    type Output = Result<Option<ReadItem>>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = &mut *self;
        // A queued event goes first; the producer samples only for a consumer that waits.
        let outcome = match this.next(None) {
            ready @ Poll::Ready(_) => ready,
            Poll::Pending => {
                this.subscription.drive(cx);
                this.next(Some(cx))
            }
        };
        this.finished = outcome.is_ready();
        outcome
    }
}

impl Drop for Recv<'_> {
    fn drop(&mut self) {
        if self.slot.is_some() && !self.finished {
            self.subscription.abandon();
        }
        if let Some(slot) = self.slot {
            let removed = self.subscription.shared.lock().consumers.release(slot);
            drop(removed);
        }
    }
}

/// Future behind [`SubscriptionSender::send`]; `item` is the event until it is queued.
struct Sending<'a> {
    shared: &'a Shared,
    item: Option<ReadItem>,
    slot: Option<u64>,
}

impl Future for Sending<'_> {
    type Output = Result<()>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = &mut *self;
        let mut queue = this.shared.lock();
        if queue.receiver_gone || queue.sender_gone {
            drop(queue);
            return Poll::Ready(Err(PlcError::new(
                ErrorKind::Cancelled,
                "the subscription ended",
            )));
        }
        // A future polled again after it resolved has nothing left to queue.
        let Some(item) = this.item.take() else {
            return Poll::Ready(Ok(()));
        };
        let (outcome, wakers, displaced) = match queue.offer(item) {
            None => (Poll::Ready(Ok(())), queue.consumers.drain(), None),
            Some(item) => {
                this.item = Some(item);
                let displaced = queue.producers.register(&mut this.slot, cx.waker());
                (Poll::Pending, Vec::new(), displaced)
            }
        };
        // Dropped and woken after the lock: a waker may call back into the queue.
        drop(queue);
        drop(displaced);
        wake_all(wakers);
        outcome
    }
}

impl Drop for Sending<'_> {
    fn drop(&mut self) {
        if let Some(slot) = self.slot {
            let removed = self.shared.lock().producers.release(slot);
            drop(removed);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::task::{Wake, Waker};
    use std::time::Instant;

    use proptest::prelude::*;

    use super::*;
    use crate::{PlcValue, TagId};

    struct Counter(AtomicUsize);

    impl Wake for Counter {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn counting() -> (Arc<Counter>, Waker) {
        let counter = Arc::new(Counter(AtomicUsize::new(0)));
        let waker = Waker::from(Arc::clone(&counter));
        (counter, waker)
    }

    fn pair(policy: QueuePolicy, capacity: usize) -> (SubscriptionSender, Subscription) {
        let limits = ResourceLimits::builder()
            .max_queued_events(capacity)
            .build()
            .expect("valid budgets");
        SubscriptionSender::polling(Duration::from_millis(250), policy, limits)
    }

    fn event(tag: &str, value: u32) -> ReadItem {
        ReadItem::new(
            TagId::new(tag).expect("valid identity"),
            Ok(PlcValue::U32(value)),
            Instant::now(),
        )
    }

    #[test]
    fn subscription_preserves_unwind_traits_across_native_refusal_inspection() {
        fn check_traits<T: std::panic::UnwindSafe + std::panic::RefUnwindSafe>() {}
        check_traits::<Subscription>();
        let (sender, receiver) = SubscriptionSender::native(
            QueuePolicy::Backpressure,
            ResourceLimits::builder().build().unwrap(),
        );
        let refusal = ItemError::new(
            PlcError::new(ErrorKind::AccessDenied, "refused")
                .with_source(std::io::Error::other("driver failure")),
        );
        let id = TagId::new("denied").unwrap();
        let mut receiver = receiver.with_refusal(id.clone(), refusal).unwrap();
        sent(&sender, event("accepted", 7));
        let result = std::panic::catch_unwind(|| {
            assert_eq!(
                receiver.refused().get(&id).unwrap().kind(),
                ErrorKind::AccessDenied
            );
            panic!("consumer failed while inspecting a refusal");
        });
        assert!(result.is_err());
        assert_eq!(receiver.refused().len(), 1);
        assert_eq!(
            received(&mut receiver),
            Poll::Ready(Some(entry("accepted", 7)))
        );
    }

    #[test]
    fn native_refused_item_is_reported() {
        let limits = ResourceLimits::builder()
            .max_items_per_request(1)
            .build()
            .unwrap();
        let refused = || {
            ItemError::new(PlcError::new(ErrorKind::AccessDenied, "denied"))
                .with_status(crate::ProtocolStatus::new("opcua", 0x801F_0000))
        };
        let id = TagId::new("refused").unwrap();
        let (sender, subscription) = SubscriptionSender::native(QueuePolicy::DropOldest, limits);
        assert_eq!(subscription.mode(), SubscriptionMode::Native);
        assert_eq!(subscription.interval(), None);
        let mut subscription = subscription.with_refusal(id.clone(), refused()).unwrap();
        assert_eq!(
            subscription
                .refused()
                .get(&id)
                .unwrap()
                .status()
                .unwrap()
                .code(),
            0x801F_0000
        );
        sent(&sender, event("good", 7));
        drop(sender);
        assert_eq!(
            received(&mut subscription),
            Poll::Ready(Some(entry("good", 7)))
        );
        assert_eq!(received(&mut subscription), Poll::Ready(None));
        assert_eq!(subscription.end_reason(), None);
        assert_eq!(
            subscription
                .with_refusal(id.clone(), refused())
                .unwrap_err()
                .kind(),
            ErrorKind::InvalidConfig
        );
        let (_sender, subscription) = SubscriptionSender::native(QueuePolicy::DropOldest, limits);
        assert_eq!(
            subscription
                .with_refusal(id.clone(), refused())
                .unwrap()
                .with_refusal(TagId::new("another").unwrap(), refused())
                .unwrap_err()
                .kind(),
            ErrorKind::ResourceLimit
        );
        let (_poller, polling) = pair(QueuePolicy::DropOldest, 1);
        assert!(polling.refused().is_empty());
        assert_eq!(
            polling.with_refusal(id, refused()).unwrap_err().kind(),
            ErrorKind::InvalidConfig
        );
    }

    #[test]
    fn native_end_reason_after_disconnect() {
        let limits = ResourceLimits::builder().build().unwrap();
        let (sender, mut sub) = SubscriptionSender::native(QueuePolicy::Backpressure, limits);
        assert_eq!(sub.end_reason(), None);
        sent(&sender, event("queued", 1));
        sender.end(ErrorKind::Disconnected);
        assert_eq!(received(&mut sub), Poll::Ready(Some(entry("queued", 1))));
        assert_eq!(received(&mut sub), Poll::Ready(None));
        assert_eq!(sub.end_reason(), Some(ErrorKind::Disconnected));

        let (sender, mut sub) = SubscriptionSender::native(QueuePolicy::Backpressure, limits);
        let (counter, waker) = counting();
        let mut wait = sub.recv();
        assert!(poll(&mut wait, &waker).is_pending());
        sender.end(ErrorKind::Timeout);
        assert_eq!(counter.0.load(Ordering::SeqCst), 1);
        assert!(matches!(poll(&mut wait, &waker), Poll::Ready(Ok(None))));
        drop(wait);
        assert_eq!(sub.end_reason(), Some(ErrorKind::Timeout));
    }

    #[test]
    fn finishing_a_shared_sender_wakes_blocked_deliveries_and_preserves_the_queue() {
        let limits = ResourceLimits::builder()
            .max_queued_events(1)
            .build()
            .unwrap();
        let (sender, mut sub) = SubscriptionSender::native(QueuePolicy::Backpressure, limits);
        let sender = Arc::new(sender);
        let pending = Arc::clone(&sender);
        let (counter, waker) = counting();
        sent(&sender, event("first", 1));
        let mut blocked = pending.send(event("second", 2));
        assert!(poll(&mut blocked, &waker).is_pending());
        sender.finish(Some(ErrorKind::Disconnected));
        assert!(sender.is_closed());
        assert_eq!(counter.0.load(Ordering::SeqCst), 1);
        assert_eq!(sub.end_reason(), Some(ErrorKind::Disconnected));
        assert_eq!(received(&mut sub), Poll::Ready(Some(entry("first", 1))));
        for mut delivery in [blocked, sender.send(event("third", 3))] {
            assert!(matches!(
                poll(&mut delivery, &waker),
                Poll::Ready(Err(error)) if error.kind() == ErrorKind::Cancelled
            ));
        }
        sender.record_native_loss(2, 1, 3);
        assert_eq!(sub.loss(), LossCounters::default());
        assert_eq!(received(&mut sub), Poll::Ready(None));
        sender.finish(None);
        drop(pending);
        drop(sender);
        assert_eq!(sub.end_reason(), Some(ErrorKind::Disconnected));
    }

    #[test]
    fn graceful_finish_wakes_a_waiting_receiver_while_the_sender_lives() {
        let (sender, mut sub) = pair(QueuePolicy::Backpressure, 1);
        let (counter, waker) = counting();
        let mut wait = sub.recv();
        assert!(poll(&mut wait, &waker).is_pending());
        sender.finish(None);
        assert_eq!(counter.0.load(Ordering::SeqCst), 1);
        assert!(matches!(poll(&mut wait, &waker), Poll::Ready(Ok(None))));
        drop(wait);
        sender.end(ErrorKind::Timeout);
        assert_eq!(sub.end_reason(), None);
    }

    #[test]
    fn async_unsubscribe_drops_the_producer_before_waiting_for_cleanup() {
        let limits = ResourceLimits::builder().build().unwrap();
        let (sender, sub) = SubscriptionSender::native(QueuePolicy::Backpressure, limits);
        sender.record_native_loss(1, 2, 3);
        let expected = sub.loss();
        let shared = Arc::clone(&sub.shared);
        let producer = std::future::poll_fn(move |_| {
            assert!(!sender.is_closed());
            Poll::Pending
        });
        let mut sub = sub
            .driven_by(Box::pin(producer), Gate::new())
            .with_cleanup(Box::pin(async move {
                assert!(shared.lock().receiver_gone);
                assert!(shared.lock().sender_gone);
                crate::future::yield_now().await;
                Ok(())
            }));
        assert!(received(&mut sub).is_pending());
        let (counter, waker) = counting();
        let mut wait: OpFuture<'static, LossCounters> = Box::pin(sub.unsubscribe_and_wait());
        assert!(poll(&mut wait, &waker).is_pending());
        assert_eq!(counter.0.load(Ordering::SeqCst), 1);
        assert!(matches!(poll(&mut wait, &waker), Poll::Ready(Ok(loss)) if loss == expected));
    }

    #[test]
    fn async_unsubscribe_returns_immediately_without_cleanup() {
        let (sender, sub) = pair(QueuePolicy::DropOldest, 1);
        sent(&sender, event("first", 1));
        sent(&sender, event("second", 2));
        let mut wait: OpFuture<'static, LossCounters> = Box::pin(sub.unsubscribe_and_wait());
        assert!(
            matches!(poll(&mut wait, Waker::noop()), Poll::Ready(Ok(loss)) if loss.dropped == 1)
        );
        assert!(sender.is_closed());
    }

    #[test]
    fn cleanup_is_lazy_and_cancelling_or_failing_it_never_reopens_the_queue() {
        let calls = Arc::new(AtomicUsize::new(0));
        let make = || {
            let calls = Arc::clone(&calls);
            let (sender, sub) = SubscriptionSender::native(
                QueuePolicy::DropOldest,
                ResourceLimits::builder().build().unwrap(),
            );
            let cleanup = Box::pin(async move {
                calls.fetch_add(1, Ordering::SeqCst);
                crate::future::yield_now().await;
                Err(PlcError::new(ErrorKind::Timeout, "cleanup timed out"))
            });
            (sender, sub.with_cleanup(cleanup))
        };
        let (sender, sub) = make();
        drop(sub);
        assert!(sender.is_closed());
        let (sender, sub) = make();
        assert_eq!(sub.unsubscribe(), LossCounters::default());
        assert!(sender.is_closed());
        let (sender, sub) = make();
        drop(sub.unsubscribe_and_wait());
        assert!(sender.is_closed());
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        let (sender, sub) = make();
        let mut wait: OpFuture<'static, LossCounters> = Box::pin(sub.unsubscribe_and_wait());
        assert!(poll(&mut wait, Waker::noop()).is_pending());
        drop(wait);
        assert!(sender.is_closed());
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(Arc::strong_count(&calls), 1);
        let (sender, sub) = make();
        let mut wait: OpFuture<'static, LossCounters> = Box::pin(sub.unsubscribe_and_wait());
        assert!(poll(&mut wait, Waker::noop()).is_pending());
        assert!(matches!(
            poll(&mut wait, Waker::noop()),
            Poll::Ready(Err(error)) if error.kind() == ErrorKind::Timeout
        ));
        assert!(sender.is_closed());
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn native_producer_runs_only_on_receive_and_abandons_cancelled_work() {
        let limits = ResourceLimits::builder().build().unwrap();
        let (sender, sub) = SubscriptionSender::native(QueuePolicy::Backpressure, limits);
        let gate = Gate::new();
        let producer = Arc::clone(&gate);
        let mut sub = sub.driven_by(
            Box::pin(async move {
                producer.begin();
                std::future::poll_fn(|_| {
                    if producer.abandoned() {
                        Poll::Ready(())
                    } else {
                        Poll::Pending
                    }
                })
                .await;
                producer.end();
                // Yield on cancellation. Only the next receiver can start a new operation.
                crate::future::yield_now().await;
                sender.send(event("fresh", 2)).await.unwrap();
                sender.end(ErrorKind::Disconnected);
            }),
            Arc::clone(&gate),
        );
        assert!(!gate.reading.load(Ordering::Relaxed));
        let mut receive = sub.recv();
        assert!(poll(&mut receive, Waker::noop()).is_pending());
        assert!(gate.reading.load(Ordering::Relaxed));
        drop(receive);
        assert!(!gate.reading.load(Ordering::Relaxed));
        assert_eq!(queued(&sub), Vec::new());
        assert_eq!(sub.end_reason(), None);
        assert_eq!(received(&mut sub), Poll::Ready(Some(entry("fresh", 2))));
        assert_eq!(received(&mut sub), Poll::Ready(None));
        assert_eq!(sub.end_reason(), Some(ErrorKind::Disconnected));
    }

    #[test]
    fn native_loss_is_counted_never_silent() {
        let limits = ResourceLimits::builder()
            .max_queued_events(1)
            .build()
            .unwrap();
        let (sender, mut sub) = SubscriptionSender::native(QueuePolicy::DropOldest, limits);
        sent(&sender, event("value", 1));
        sent(&sender, event("value", 2));
        sender.record_native_loss(1, 3, 5);
        sender.record_native_loss(1, 1, 0);
        let loss = sub.loss();
        assert_eq!(
            (
                loss.server_overflow,
                loss.sequence_gaps,
                loss.unknown_notifications
            ),
            (2, 4, 5)
        );
        assert_eq!((loss.dropped, loss.coalesced, loss.skipped), (1, 0, 0));
        assert_eq!(received(&mut sub), Poll::Ready(Some(entry("value", 2))));
        sender.record_native_loss(u64::MAX, u64::MAX, u64::MAX);
        let final_loss = sub.unsubscribe();
        assert!(sender.is_closed());
        assert_eq!(
            (
                final_loss.server_overflow,
                final_loss.sequence_gaps,
                final_loss.unknown_notifications
            ),
            (u64::MAX, u64::MAX, u64::MAX)
        );
    }

    fn value(item: &ReadItem) -> (String, u32) {
        let number = item
            .outcome()
            .as_ref()
            .ok()
            .and_then(PlcValue::as_u64)
            .and_then(|wide| u32::try_from(wide).ok())
            .expect("a test event carries a u32");
        (item.tag().as_str().to_owned(), number)
    }

    fn poll<T>(future: &mut OpFuture<'_, T>, waker: &Waker) -> Poll<Result<T>> {
        future.as_mut().poll(&mut Context::from_waker(waker))
    }

    /// Queue `item`, which must not wait.
    fn sent(sender: &SubscriptionSender, item: ReadItem) {
        let outcome = poll(&mut sender.send(item), Waker::noop());
        assert!(matches!(outcome, Poll::Ready(Ok(()))), "queued at once");
    }

    /// The next event when one is ready; `Ready(None)` is the end of the stream (`recv`
    /// never fails, so no error can hide behind it).
    fn received(subscription: &mut Subscription) -> Poll<Option<(String, u32)>> {
        poll(&mut subscription.recv(), Waker::noop())
            .map(|outcome| outcome.ok().flatten().as_ref().map(value))
    }

    /// Take the next event, which must be ready, into `delivered`.
    fn take(subscription: &mut Subscription, delivered: &mut Vec<(String, u32)>) {
        let next = received(subscription);
        assert!(matches!(next, Poll::Ready(Some(_))), "an event is ready");
        if let Poll::Ready(Some(item)) = next {
            delivered.push(item);
        }
    }

    fn queued(subscription: &Subscription) -> Vec<(String, u32)> {
        subscription.shared.lock().items.iter().map(value).collect()
    }

    fn entry(tag: &str, value: u32) -> (String, u32) {
        (tag.to_owned(), value)
    }

    // covers: SPEC mandatory-failure-cases / F6 queue exhaustion, slow consumer
    #[test]
    fn backpressure_holds_a_full_queue_until_the_consumer_takes_an_event() {
        let (sender, mut subscription) = pair(QueuePolicy::Backpressure, 2);
        sent(&sender, event("a", 1));
        sent(&sender, event("a", 2));
        let (wakes, waker) = counting();
        let mut third = sender.send(event("a", 3));
        assert!(poll(&mut third, &waker).is_pending(), "a full queue waits");
        assert!(poll(&mut third, &waker).is_pending(), "and keeps waiting");
        assert_eq!(queued(&subscription).len(), 2, "never above capacity");
        assert_eq!(
            received(&mut subscription),
            Poll::Ready(Some(entry("a", 1))),
            "oldest first"
        );
        assert_eq!(wakes.0.load(Ordering::SeqCst), 1, "room wakes the producer");
        assert!(
            matches!(poll(&mut third, &waker), Poll::Ready(Ok(()))),
            "the waiting event is queued"
        );
        assert!(
            matches!(poll(&mut third, &waker), Poll::Ready(Ok(()))),
            "a resolved send has nothing left to queue"
        );
        drop(third);
        assert_eq!(
            queued(&subscription),
            [entry("a", 2), entry("a", 3)],
            "nothing lost, order kept"
        );
        assert_eq!(subscription.loss(), LossCounters::default(), "no loss");
    }

    #[test]
    fn a_producer_waiting_on_backpressure_learns_that_the_subscription_ended() {
        let (sender, subscription) = pair(QueuePolicy::Backpressure, 1);
        sent(&sender, event("a", 1));
        let (wakes, waker) = counting();
        let mut waiting = sender.send(event("a", 2));
        assert!(poll(&mut waiting, &waker).is_pending(), "full");
        drop(subscription);
        assert_eq!(wakes.0.load(Ordering::SeqCst), 1, "the drop wakes it");
        assert!(
            matches!(
                poll(&mut waiting, &waker),
                Poll::Ready(Err(ref error)) if error.kind() == ErrorKind::Cancelled
            ),
            "the waiting send fails with Cancelled"
        );
        assert!(sender.is_closed(), "the producer can stop");
    }

    #[test]
    fn dropping_a_waiting_send_or_recv_releases_its_waker_slot() {
        let (sender, mut subscription) = pair(QueuePolicy::Backpressure, 1);
        let shared = Arc::clone(&subscription.shared);
        let mut waiting = subscription.recv();
        assert!(poll(&mut waiting, Waker::noop()).is_pending(), "empty");
        assert_eq!(shared.lock().consumers.len(), 1, "parked");
        drop(waiting);
        assert_eq!(shared.lock().consumers.len(), 0, "released");
        sent(&sender, event("a", 1));
        let mut blocked = sender.send(event("a", 2));
        assert!(poll(&mut blocked, Waker::noop()).is_pending(), "full");
        assert_eq!(subscription.shared.lock().producers.len(), 1, "parked");
        drop(blocked);
        assert_eq!(subscription.shared.lock().producers.len(), 0, "released");
        assert_eq!(
            queued(&subscription),
            [entry("a", 1)],
            "the dropped send queued nothing"
        );
    }

    // covers: SPEC mandatory-failure-cases / F6 slow consumer (latest-value coalescing)
    #[test]
    fn coalescing_replaces_the_pending_event_of_a_tag_in_place_and_counts_it() {
        let (sender, mut subscription) = pair(QueuePolicy::CoalesceLatest, 4);
        sent(&sender, event("a", 1));
        sent(&sender, event("b", 1));
        sent(&sender, event("a", 2));
        sent(&sender, event("a", 3));
        assert_eq!(
            queued(&subscription),
            [entry("a", 3), entry("b", 1)],
            "the latest value per tag, in first-pending order"
        );
        assert_eq!(subscription.loss().coalesced, 2, "two replaced values");
        assert_eq!(subscription.loss().dropped, 0, "nothing dropped");
        assert_eq!(
            received(&mut subscription),
            Poll::Ready(Some(entry("a", 3))),
            "latest a"
        );
        sent(&sender, event("a", 4));
        assert_eq!(
            queued(&subscription),
            [entry("b", 1), entry("a", 4)],
            "a delivered tag queues again at the back"
        );
    }

    // covers: SPEC mandatory-failure-cases / F6 dropped events (coalescing with too many tags)
    #[test]
    fn coalescing_with_more_tags_than_room_drops_the_oldest_and_counts_it() {
        let (sender, subscription) = pair(QueuePolicy::CoalesceLatest, 2);
        sent(&sender, event("a", 1));
        sent(&sender, event("b", 1));
        sent(&sender, event("c", 1));
        assert_eq!(
            queued(&subscription),
            [entry("b", 1), entry("c", 1)],
            "the oldest went"
        );
        assert_eq!(subscription.loss().dropped, 1, "and was counted");
    }

    // covers: SPEC mandatory-failure-cases / F6 dropped events
    #[test]
    fn dropping_discards_the_oldest_event_and_counts_each_one() {
        let (sender, subscription) = pair(QueuePolicy::DropOldest, 2);
        for number in 1..=5 {
            sent(&sender, event("a", number));
        }
        assert_eq!(
            queued(&subscription),
            [entry("a", 4), entry("a", 5)],
            "the newest stay"
        );
        assert_eq!(
            subscription.loss(),
            LossCounters {
                dropped: 3,
                coalesced: 0,
                ..LossCounters::default()
            },
            "every discarded event is counted"
        );
    }

    #[test]
    fn an_event_and_the_end_of_the_producer_each_wake_a_waiting_consumer() {
        let (sender, mut subscription) = pair(QueuePolicy::DropOldest, 4);
        let (wakes, waker) = counting();
        let mut waiting = subscription.recv();
        assert!(poll(&mut waiting, &waker).is_pending(), "nothing yet");
        sent(&sender, event("a", 1));
        assert_eq!(wakes.0.load(Ordering::SeqCst), 1, "an event wakes it");
        assert!(
            matches!(poll(&mut waiting, &waker), Poll::Ready(Ok(Some(_)))),
            "the event"
        );
        drop(waiting);
        let mut waiting = subscription.recv();
        assert!(poll(&mut waiting, &waker).is_pending(), "empty again");
        drop(sender);
        assert_eq!(wakes.0.load(Ordering::SeqCst), 2, "the end wakes it");
        assert!(
            matches!(poll(&mut waiting, &waker), Poll::Ready(Ok(None))),
            "the end"
        );
    }

    #[test]
    fn the_end_of_the_producer_delivers_the_queue_then_none_forever() {
        let (sender, mut subscription) = pair(QueuePolicy::DropOldest, 4);
        sent(&sender, event("a", 1));
        sent(&sender, event("b", 2));
        drop(sender);
        assert_eq!(
            received(&mut subscription),
            Poll::Ready(Some(entry("a", 1))),
            "queued first"
        );
        assert_eq!(
            received(&mut subscription),
            Poll::Ready(Some(entry("b", 2))),
            "queued second"
        );
        assert_eq!(
            received(&mut subscription),
            Poll::Ready(None),
            "then the end"
        );
        assert_eq!(
            received(&mut subscription),
            Poll::Ready(None),
            "and it stays ended"
        );
    }

    #[test]
    fn unsubscribe_returns_the_final_counts_discards_the_queue_and_refuses_the_producer() {
        let (sender, subscription) = pair(QueuePolicy::DropOldest, 1);
        sent(&sender, event("a", 1));
        sent(&sender, event("a", 2));
        assert!(!sender.is_closed(), "open");
        let loss = subscription.unsubscribe();
        assert_eq!(loss.dropped, 1, "final counts");
        assert!(sender.is_closed(), "closed");
        assert!(
            sender.shared.lock().items.is_empty(),
            "queued events are discarded, not counted"
        );
        assert!(
            matches!(
                poll(&mut sender.send(event("a", 3)), Waker::noop()),
                Poll::Ready(Err(ref error)) if error.kind() == ErrorKind::Cancelled
            ),
            "a send after unsubscribe fails with Cancelled"
        );
    }

    #[test]
    fn both_ends_disclose_their_shape_in_debug() {
        let (sender, subscription) = pair(QueuePolicy::CoalesceLatest, 3);
        sent(&sender, event("a", 1));
        assert_eq!(subscription.mode(), SubscriptionMode::Polling, "polling");
        assert_eq!(
            subscription.interval(),
            Some(Duration::from_millis(250)),
            "interval"
        );
        let text = format!("{subscription:?}");
        for field in [
            "Polling",
            "250ms",
            "CoalesceLatest",
            "cleanup: false",
            "capacity: 3",
            "queued: 1",
            "loss",
        ] {
            assert!(text.contains(field), "{field} in {text}");
        }
        let text = format!("{sender:?}");
        for field in ["CoalesceLatest", "queued: 1", "closed: false"] {
            assert!(text.contains(field), "{field} in {text}");
        }
    }

    #[test]
    fn the_handles_are_send_sync_and_static() {
        fn assert_send_sync<T: Send + Sync + 'static>() {}
        assert_send_sync::<Subscription>();
        assert_send_sync::<SubscriptionSender>();
        assert_send_sync::<LossCounters>();
    }

    #[derive(Debug, Clone)]
    enum Op {
        Send(u8),
        Recv,
    }

    fn ops(tags: u8) -> impl Strategy<Value = Vec<Op>> {
        prop::collection::vec(
            prop_oneof![
                3 => (0..tags).prop_map(Op::Send),
                1 => Just(Op::Recv),
            ],
            0..64,
        )
    }

    /// Run `ops` with sequence-numbered events, checking the bound after every step, then
    /// end the producer and drain. Returns every delivered event and the final counters.
    fn run(
        policy: QueuePolicy,
        capacity: usize,
        ops: &[Op],
    ) -> (Vec<(String, u32)>, LossCounters, u64) {
        let (sender, mut subscription) = pair(policy, capacity);
        let mut delivered = Vec::new();
        let mut sends = 0_u32;
        for op in ops {
            match op {
                Op::Send(tag) => {
                    sends = sends.saturating_add(1);
                    let mut send = sender.send(event(&format!("t{tag}"), sends));
                    if poll(&mut send, Waker::noop()).is_pending() {
                        // Backpressure: the consumer makes room, then the event goes in.
                        assert_eq!(policy, QueuePolicy::Backpressure, "only backpressure waits");
                        take(&mut subscription, &mut delivered);
                        assert!(
                            matches!(poll(&mut send, Waker::noop()), Poll::Ready(Ok(()))),
                            "room lets the waiting event in"
                        );
                    }
                }
                Op::Recv => {
                    if !subscription.shared.lock().items.is_empty() {
                        take(&mut subscription, &mut delivered);
                    }
                }
            }
            assert!(
                subscription.shared.lock().items.len() <= capacity,
                "the queue never exceeds max_queued_events"
            );
        }
        drop(sender);
        while let Poll::Ready(Some(item)) = received(&mut subscription) {
            delivered.push(item);
        }
        assert_eq!(
            received(&mut subscription),
            Poll::Ready(None),
            "drained to the end"
        );
        (delivered, subscription.unsubscribe(), u64::from(sends))
    }

    fn total(delivered: &[(String, u32)], loss: LossCounters) -> u64 {
        u64::try_from(delivered.len())
            .unwrap_or(u64::MAX)
            .saturating_add(loss.dropped)
            .saturating_add(loss.coalesced)
    }

    fn increasing(delivered: &[(String, u32)]) -> bool {
        delivered
            .iter()
            .zip(delivered.iter().skip(1))
            .all(|(earlier, later)| earlier.1 < later.1)
    }

    proptest! {
        // covers: SPEC mandatory-failure-cases / F6 queue exhaustion, slow consumer
        #[test]
        fn backpressure_delivers_every_event_in_order(capacity in 1_usize..5, ops in ops(4)) {
            let (delivered, loss, sends) = run(QueuePolicy::Backpressure, capacity, &ops);
            prop_assert_eq!(loss, LossCounters::default());
            prop_assert_eq!(u64::try_from(delivered.len()).unwrap_or(u64::MAX), sends);
            prop_assert!(increasing(&delivered), "order kept: {:?}", delivered);
        }

        // covers: SPEC mandatory-failure-cases / F6 dropped events
        #[test]
        fn dropping_accounts_for_every_event_and_keeps_order(
            capacity in 1_usize..5,
            ops in ops(4),
        ) {
            let (delivered, loss, sends) = run(QueuePolicy::DropOldest, capacity, &ops);
            prop_assert_eq!(loss.coalesced, 0);
            prop_assert_eq!(total(&delivered, loss), sends);
            prop_assert!(increasing(&delivered), "order kept: {:?}", delivered);
        }

        // covers: SPEC mandatory-failure-cases / F6 slow consumer (latest-value coalescing)
        #[test]
        fn coalescing_keeps_the_latest_value_per_tag_and_accounts_for_every_event(
            capacity in 4_usize..8,
            ops in ops(4),
        ) {
            let (sender, mut subscription) = pair(QueuePolicy::CoalesceLatest, capacity);
            let mut latest = BTreeMap::new();
            let mut sends = 0_u32;
            let mut delivered = Vec::new();
            for op in &ops {
                match op {
                    Op::Send(tag) => {
                        sends = sends.saturating_add(1);
                        let name = format!("t{tag}");
                        latest.insert(name.clone(), sends);
                        sent(&sender, event(&name, sends));
                    }
                    Op::Recv => {
                        if !subscription.shared.lock().items.is_empty() {
                            take(&mut subscription, &mut delivered);
                        }
                    }
                }
                let pending = queued(&subscription);
                prop_assert!(pending.len() <= capacity, "bounded");
                for (tag, number) in &pending {
                    prop_assert_eq!(latest.get(tag), Some(number), "the latest value of {}", tag);
                    prop_assert_eq!(
                        pending.iter().filter(|(other, _)| other == tag).count(),
                        1,
                        "one pending event per tag"
                    );
                }
            }
            drop(sender);
            while let Poll::Ready(Some(item)) = received(&mut subscription) {
                delivered.push(item);
            }
            let loss = subscription.unsubscribe();
            prop_assert_eq!(loss.dropped, 0, "every tag fits");
            prop_assert_eq!(total(&delivered, loss), u64::from(sends));
        }
    }
}
