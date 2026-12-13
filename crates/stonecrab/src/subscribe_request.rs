use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroUsize;
use std::time::Duration;

use crate::{
    CancellationToken, Deadline, ErrorKind, PlcError, PlcStruct, ResourceLimits, Result, Tag, TagId,
};

/// What makes a subscription deliver an event: the upstream subscription types.
///
/// One kind applies to every tag of a [`SubscribeRequest`] (ADR-0020 decision 3); a caller
/// who needs two kinds makes two subscriptions.
///
/// # Compatibility: docs/parity/core.md#CORE-SUBSCRIPTION
/// Corresponds to the upstream `PlcSubscriptionType` (`CYCLIC`, `CHANGE_OF_STATE`,
/// `EVENT`). Upstream sets the type per tag. Stonecrab sets it per request. Native
/// drivers can take a per-tag sampling interval through [`SubscribeOptions`]. Polling
/// drivers disclose their interval through [`Subscription::interval`](crate::Subscription::interval).
///
/// # Examples
/// ```
/// use std::time::Duration;
/// use stonecrab::SubscriptionKind;
/// let every_second = SubscriptionKind::Cyclic(Duration::from_secs(1));
/// assert_ne!(every_second, SubscriptionKind::ChangeOfState);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum SubscriptionKind {
    /// An event for every tag at this interval, whether or not the value changed. The
    /// interval must not be zero.
    Cyclic(Duration),
    /// An event for a tag when its value changes, and once for its first value.
    ChangeOfState,
    /// An event when the device raises one; only a native subscription can deliver it.
    Event,
}

/// What a subscription does when its consumer falls behind and its bounded queue is full.
///
/// The queue holds at most [`ResourceLimits::max_queued_events`] events. Every policy that
/// gives up an event counts it in [`LossCounters`](crate::LossCounters): silent loss is
/// prohibited (SPEC.md 'Connection and resource behavior'). There is no default; a request
/// names its policy (ADR-0020 decision 2).
///
/// # Compatibility: docs/parity/core.md#CORE-SUBSCRIPTION
/// A Stonecrab addition: upstream calls its consumers on the polling thread, with no queue
/// and no loss counter.
///
/// # Examples
/// ```
/// use stonecrab::QueuePolicy;
/// let lossless = QueuePolicy::Backpressure;
/// assert_ne!(lossless, QueuePolicy::DropOldest);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum QueuePolicy {
    /// Lose nothing: a full queue makes the producer wait until the consumer takes an
    /// event. A polling subscription samples only while its consumer waits in
    /// [`Subscription::recv`](crate::Subscription::recv), so a slow consumer of one meets
    /// skipped ticks, counted in [`LossCounters::skipped`](crate::LossCounters::skipped),
    /// and this policy (or [`DropOldest`](Self::DropOldest)) engages only when one sample
    /// holds more tags than `max_queued_events`; see the `# Polling` section of
    /// [`Subscription`](crate::Subscription).
    Backpressure,
    /// Keep at most one pending event per tag, the latest: a newer event for a tag
    /// replaces the pending one in place and counts in
    /// [`LossCounters::coalesced`](crate::LossCounters::coalesced). A polling
    /// subscription never queues two samples of one tag, so this policy does not engage
    /// there.
    CoalesceLatest,
    /// Make room by discarding the oldest pending event, counted in
    /// [`LossCounters::dropped`](crate::LossCounters::dropped).
    DropOldest,
}

/// Native monitoring parameters for a single tag.
///
/// All parameters start unspecified. Attach them with
/// [`SubscribeRequestBuilder::tag_with_options`]. A driver must reject unsupported
/// options. A supporting server may revise requested values. Polling drivers return
/// [`ErrorKind::Unsupported`] for [`Operation::Subscribe`](crate::Operation::Subscribe)
/// if any tag has explicit parameters.
///
/// # Examples
/// ```
/// use std::time::Duration;
/// use stonecrab::SubscribeOptions;
/// let changes = SubscribeOptions::default()
///     .with_sampling_interval(Duration::from_millis(25))
///     .with_server_queue_size(8);
/// assert_eq!(changes.server_queue_size(), Some(8));
/// let event = SubscribeOptions::default()
///     .with_event_field("Time")?
///     .with_event_field("Message")?;
/// assert_eq!(event.event_fields(), ["Time", "Message"]);
/// # Ok::<(), stonecrab::PlcError>(())
/// ```
///
/// # Compatibility: docs/parity/core.md#CORE-SUBSCRIPTION
/// Carries a tag's sampling interval and ordered event field selection.
/// An explicit server queue size is a per-tag override of the driver's default.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct SubscribeOptions {
    sampling_interval: Option<Duration>,
    server_queue_size: Option<u32>,
    event_fields: Vec<String>,
}

impl SubscribeOptions {
    /// Set or replace the sampling interval. Zero requests the fastest supported
    /// sampling. The cyclic delivery interval remains separate and must be positive.
    #[must_use = "retain the updated options"]
    pub const fn with_sampling_interval(mut self, interval: Duration) -> Self {
        self.sampling_interval = Some(interval);
        self
    }

    /// Set or replace the server's queue depth. Zero is an explicit request with
    /// protocol-specific meaning. This never enlarges the local [`QueuePolicy`] budget.
    #[must_use = "retain the updated options"]
    pub const fn with_server_queue_size(mut self, size: u32) -> Self {
        self.server_queue_size = Some(size);
        self
    }

    /// Append a field to the ordered selection for [`SubscriptionKind::Event`].
    /// Names are case-sensitive and validated before copying.
    ///
    /// # Errors
    /// Returns [`ErrorKind::InvalidConfig`] for empty or duplicate names, control
    /// characters or edge whitespace. Returns [`ErrorKind::ResourceLimit`] beyond
    /// [`TagId::MAX_BYTES`] UTF-8 bytes per name or [`PlcStruct::MAX_FIELDS`] fields.
    #[must_use = "check the field and retain the updated options"]
    pub fn with_event_field(mut self, name: &str) -> Result<Self> {
        if self.event_fields.len() >= PlcStruct::MAX_FIELDS || name.len() > TagId::MAX_BYTES {
            return Err(PlcError::new(
                ErrorKind::ResourceLimit,
                "subscription event field count or name exceeds its budget",
            ));
        }
        if name.is_empty()
            || name.trim() != name
            || name.chars().any(char::is_control)
            || self.event_fields.iter().any(|field| field == name)
        {
            return Err(PlcError::new(
                ErrorKind::InvalidConfig,
                "invalid or duplicate subscription event field name",
            ));
        }
        self.event_fields.push(name.to_owned());
        Ok(self)
    }

    /// Requested sampling interval, or `None` to use the driver's default.
    #[must_use]
    pub const fn sampling_interval(&self) -> Option<Duration> {
        self.sampling_interval
    }

    /// Requested server queue size, independent of the local event queue.
    #[must_use]
    pub const fn server_queue_size(&self) -> Option<u32> {
        self.server_queue_size
    }

    /// Explicit field names in delivery order. An empty slice leaves selection to the driver.
    #[must_use]
    pub fn event_fields(&self) -> &[String] {
        &self.event_fields
    }
}

/// Immutable bounded subscription request, validated without performing I/O.
///
/// The deadline and the cancellation token bound the
/// [`subscribe`](crate::Connection::subscribe) call, exactly as they bound a read: no
/// deadline means the connection supplies `Deadline::after(clock.now(), timeouts.request)`
/// from its own clock (ADR-0007), and an elapsed deadline or a cancelled token is rejected
/// before anything is transmitted. Neither bounds the lifetime of the
/// [`Subscription`](crate::Subscription), which ends when it is unsubscribed or dropped, or
/// when the connection closes.
///
/// # Wire effects
/// None; this is data. Nothing is transmitted until a connection subscribes.
///
/// # Compatibility: docs/parity/core.md#CORE-SUBSCRIPTION
/// Corresponds to the upstream `PlcSubscriptionRequest`, with one kind for the whole
/// request and a declared queue policy.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct SubscribeRequest {
    items: Vec<Tag>,
    options: BTreeMap<TagId, SubscribeOptions>,
    kind: SubscriptionKind,
    queue: QueuePolicy,
    deadline: Option<Deadline>,
    cancel: Option<CancellationToken>,
}

impl SubscribeRequest {
    /// Begin a request with an explicit finite item budget, its kind and its queue policy.
    ///
    /// Defaults and error behavior are documented on [`SubscribeRequestBuilder`].
    ///
    /// # Examples
    /// ```
    /// use std::time::Duration;
    /// use stonecrab::{ErrorKind, QueuePolicy, ResourceLimits, SubscribeRequest, SubscriptionKind};
    /// let limits = ResourceLimits::builder().build()?;
    /// let kind = SubscriptionKind::Cyclic(Duration::from_secs(1));
    /// let error = SubscribeRequest::builder(limits, kind, QueuePolicy::DropOldest)
    ///     .build()
    ///     .expect_err("empty batch");
    /// assert_eq!(error.kind(), ErrorKind::InvalidConfig);
    /// # Ok::<(), stonecrab::PlcError>(())
    /// ```
    #[must_use = "build and validate the request before use"]
    pub const fn builder(
        limits: ResourceLimits,
        kind: SubscriptionKind,
        queue: QueuePolicy,
    ) -> SubscribeRequestBuilder {
        SubscribeRequestBuilder {
            items: Vec::new(),
            identifiers: BTreeSet::new(),
            options: BTreeMap::new(),
            remaining_field_bytes: limits.max_buffered_bytes().get(),
            max_items: limits.max_items_per_request(),
            max_queued: limits.max_queued_events(),
            kind,
            queue,
            deadline: None,
            cancel: None,
            error: None,
        }
    }

    /// Subscribed tags in original caller order.
    #[must_use]
    pub fn items(&self) -> &[Tag] {
        &self.items
    }

    /// Explicit native parameters for this tag. Absent for unknown tags and tags
    /// with default options.
    #[must_use]
    pub fn options(&self, id: &TagId) -> Option<&SubscribeOptions> {
        self.options.get(id)
    }

    /// Whether a driver must handle native parameters on at least one tag.
    #[must_use]
    pub fn has_native_options(&self) -> bool {
        !self.options.is_empty()
    }

    /// What makes the subscription deliver an event.
    #[must_use]
    pub const fn kind(&self) -> SubscriptionKind {
        self.kind
    }

    /// What the subscription does when its consumer falls behind.
    #[must_use]
    pub const fn queue(&self) -> QueuePolicy {
        self.queue
    }

    /// Explicit cutoff for the subscribe call, or absence requiring the connection's
    /// bounded default.
    #[must_use]
    pub const fn deadline(&self) -> Option<Deadline> {
        self.deadline
    }

    /// The token the caller can cancel to abandon the subscribe call, if one was supplied.
    #[must_use]
    pub const fn cancel(&self) -> Option<&CancellationToken> {
        self.cancel.as_ref()
    }
}

/// A bounded subscription request under construction.
///
/// Starts empty with no explicit deadline and no cancel token. `tag` checks the item budget
/// and duplicates before growing internal collections, and the first error is sticky, as on
/// [`ReadRequestBuilder`](crate::ReadRequestBuilder). `build` also rejects an empty
/// request, a zero cyclic interval, and a [`QueuePolicy::CoalesceLatest`] request with more
/// tags than [`ResourceLimits::max_queued_events`], whose queue could not hold one event per
/// tag. No I/O is performed.
#[derive(Debug)]
#[non_exhaustive]
#[must_use]
pub struct SubscribeRequestBuilder {
    items: Vec<Tag>,
    identifiers: BTreeSet<TagId>,
    options: BTreeMap<TagId, SubscribeOptions>,
    remaining_field_bytes: usize,
    max_items: NonZeroUsize,
    max_queued: NonZeroUsize,
    kind: SubscriptionKind,
    queue: QueuePolicy,
    deadline: Option<Deadline>,
    cancel: Option<CancellationToken>,
    error: Option<PlcError>,
}

impl SubscribeRequestBuilder {
    /// Add one tag in caller order, rejecting overflow and duplicate identity.
    #[must_use = "builder changes must be retained"]
    pub fn tag(self, tag: Tag) -> Self {
        self.tag_with_options(tag, SubscribeOptions::default())
    }

    /// Add one tag with native monitoring parameters, keeping [`SubscribeRequest::items`]
    /// in caller order. Default options are equivalent to [`Self::tag`].
    ///
    /// Only [`SubscriptionKind::Event`] accepts event fields. The total number of
    /// UTF-8 bytes in all explicit field names must fit [`ResourceLimits::max_buffered_bytes`].
    /// As with [`Self::tag`], the first error is returned by [`Self::build`].
    #[must_use = "builder changes must be retained"]
    pub fn tag_with_options(mut self, tag: Tag, options: SubscribeOptions) -> Self {
        if self.error.is_some() {
            return self;
        }
        if self.items.len() >= self.max_items.get() {
            self.error = Some(PlcError::new(
                ErrorKind::ResourceLimit,
                "subscribe request exceeds item budget",
            ));
        } else if !self.identifiers.insert(tag.id().clone()) {
            self.error = Some(PlcError::new(
                ErrorKind::InvalidConfig,
                "duplicate tag identifier in subscribe request",
            ));
        } else if !options.event_fields.is_empty() && self.kind != SubscriptionKind::Event {
            self.error = Some(PlcError::new(
                ErrorKind::InvalidConfig,
                "event fields require an event subscription",
            ));
        } else {
            if options != SubscribeOptions::default() {
                let Some(remaining) = options
                    .event_fields
                    .iter()
                    .try_fold(self.remaining_field_bytes, |left, field| {
                        left.checked_sub(field.len())
                    })
                else {
                    self.error = Some(PlcError::new(
                        ErrorKind::ResourceLimit,
                        "subscription event fields exceed max_buffered_bytes",
                    ));
                    return self;
                };
                self.remaining_field_bytes = remaining;
                self.options.insert(tag.id().clone(), options);
            }
            self.items.push(tag);
        }
        self
    }

    /// Supply an absolute cutoff for the subscribe call; an elapsed deadline is retained so
    /// the connection can reject it against its own clock without transmitting.
    #[must_use = "builder changes must be retained"]
    pub const fn deadline(mut self, deadline: Deadline) -> Self {
        self.deadline = Some(deadline);
        self
    }

    /// Attach a token the caller can cancel to abandon the subscribe call.
    ///
    /// The token is retained as given and a cancelled one is kept for the connection to
    /// reject; a second call replaces the first.
    #[must_use = "builder changes must be retained"]
    pub fn cancel(mut self, token: CancellationToken) -> Self {
        self.cancel = Some(token);
        self
    }

    /// Finish validation and retain original order without performing I/O.
    ///
    /// # Errors
    /// Returns [`ErrorKind::InvalidConfig`] for an empty request, duplicate identifiers,
    /// event fields on a non-event request or a zero cyclic interval. Returns
    /// [`ErrorKind::ResourceLimit`] for an exceeded item or event field byte budget
    /// or a coalescing request with more tags than the queue holds.
    #[must_use = "subscribe request validation must be checked"]
    pub fn build(self) -> Result<SubscribeRequest> {
        if let Some(error) = self.error {
            return Err(error);
        }
        if self.items.is_empty() {
            return Err(PlcError::new(
                ErrorKind::InvalidConfig,
                "subscribe request must contain at least one tag",
            ));
        }
        if self.kind == SubscriptionKind::Cyclic(Duration::ZERO) {
            return Err(PlcError::new(
                ErrorKind::InvalidConfig,
                "a cyclic subscription needs a non-zero interval",
            ));
        }
        if self.queue == QueuePolicy::CoalesceLatest && self.items.len() > self.max_queued.get() {
            return Err(PlcError::new(
                ErrorKind::ResourceLimit,
                "a coalescing subscription has more tags than max_queued_events",
            ));
        }
        Ok(SubscribeRequest {
            items: self.items,
            options: self.options,
            kind: self.kind,
            queue: self.queue,
            deadline: self.deadline,
            cancel: self.cancel,
        })
    }
}
