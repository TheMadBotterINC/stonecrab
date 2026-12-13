//! Caller-driven native monitoring. All subscriptions on a Session share
//! one bounded Publish exchange, including acknowledgement and renewal.
//!
//! # Compatibility: docs/parity/opcua.md#OPCUA-OP-UNSUBSCRIBE
//! # Compatibility: docs/parity/opcua.md#OPCUA-SUB-ITEM-FAILURE
//! # Compatibility: docs/parity/opcua.md#OPCUA-SUB-PUBLISH
//! # Compatibility: docs/parity/opcua.md#OPCUA-OP-SUBSCRIBE-CHANGE

use std::future::poll_fn;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::task::Poll;
mod cyclic;
mod exchange;
mod registry;
pub(super) use registry::Hub;
use registry::Ticket;
use std::time::{Duration, Instant};

use super::codec::ExtensionBody;
use super::generated::extension_object_definition::ExtensionObjectDefinition as Service;
use super::generated::subscription_acknowledgement::SubscriptionAcknowledgement;
use super::options::OpcuaOptions;
use super::session::Session;
use super::{OpcuaDataType, event, read, service, subscription};
use crate::subscription::Gate;
use crate::{
    CancellationToken, Clock, ConnectionConfig, Deadline, ErrorKind, ItemError, Operation,
    PlcError, Result, SubscribeRequest, Subscription, SubscriptionSender, TagId,
};

struct Stream {
    id: u32,
    revised: Duration,
    // A session allocates a contiguous range. Refused tags leave holes.
    first_handle: u32,
    tags: Vec<Option<(TagId, OpcuaDataType)>>,
    reporting: Reporting,
    last: Option<u32>,
    acknowledge: Option<u32>,
}

enum Reporting {
    Changes,
    Cyclic(cyclic::Latest),
    Events(Vec<Vec<String>>),
}

/// Resolve addresses, limits and event selections before any reconnect or service call.
pub(super) struct Plan {
    request: SubscribeRequest,
    interval: Duration,
    nodes: Vec<super::generated::monitored_item_create_request::MonitoredItemCreateRequest>,
    reporting: Reporting,
}

pub(super) fn plan(
    config: &ConnectionConfig,
    request: SubscribeRequest,
    now: Instant,
) -> Result<Plan> {
    let limits = *config.limits();
    if request.items().len() > limits.max_items_per_request().get() {
        return Err(PlcError::new(
            ErrorKind::ResourceLimit,
            "too many monitored items",
        ));
    }
    if request.queue() == crate::QueuePolicy::CoalesceLatest
        && request.items().len() > limits.max_queued_events().get()
    {
        return Err(PlcError::new(
            ErrorKind::ResourceLimit,
            "coalescing requires one local queue slot per monitored tag",
        ));
    }
    let options = config
        .driver_options_as::<OpcuaOptions>()
        .ok_or_else(|| PlcError::new(ErrorKind::InvalidConfig, "missing OPC UA options"))?;
    // Reject invalid requests before creating any server resource.
    let interval = subscription::interval(&request);
    let reporting = match request.kind() {
        crate::SubscriptionKind::ChangeOfState => Reporting::Changes,
        crate::SubscriptionKind::Event => {
            Reporting::Events(event::fields(&request, limits.max_buffered_bytes().get())?)
        }
        crate::SubscriptionKind::Cyclic(period) => {
            let _first_tick = Deadline::after(now, period)?;
            Reporting::Cyclic(cyclic::Latest::default())
        }
    };
    let nodes = subscription::nodes(
        &request,
        options.subscription_queue_size,
        interval,
        match &reporting {
            Reporting::Events(fields) => fields,
            Reporting::Changes | Reporting::Cyclic(_) => &[],
        },
    )?;
    if limits.max_pending_requests().get() < 2 {
        return Err(PlcError::new(
            ErrorKind::ResourceLimit,
            "native Publish needs a second lane slot",
        ));
    }
    Ok(Plan {
        request,
        interval,
        nodes,
        reporting,
    })
}

#[cfg(test)]
#[cfg(feature = "testkit")]
pub(super) async fn subscribe(
    session: Arc<Session>,
    clock: Arc<dyn Clock>,
    config: &ConnectionConfig,
    request: SubscribeRequest,
) -> Result<Subscription> {
    let plan = plan(config, request, clock.now())?;
    start(session, clock, config, plan).await
}

pub(super) async fn start(
    session: Arc<Session>,
    clock: Arc<dyn Clock>,
    config: &ConnectionConfig,
    plan: Plan,
) -> Result<Subscription> {
    let Plan {
        request,
        interval,
        mut nodes,
        reporting,
    } = plan;
    let limits = *config.limits();
    let default = Deadline::after(clock.now(), config.timeouts().request)?;
    let deadline = request.deadline().map_or(default, |d| d.min(default));
    let cancel = request.cancel().cloned().unwrap_or_default();
    session.flush_deletes(deadline, &cancel).await?;
    let token = &session.authentication_token;
    let mut reservation =
        session
            .pump
            .reserve(&session, nodes.len(), limits.max_items_per_request().get())?;
    for node in &mut nodes {
        let handle = &mut node.requested_parameters.client_handle;
        *handle = handle.saturating_add(reservation.base);
    }
    let reply = session
        .assist(session.lane.exchange_tracked(
            token,
            787,
            |header| subscription::create(header, interval),
            deadline,
            &cancel,
            Some(&reservation.transmitted),
        ))
        .await
        .and_then(subscription::created);
    if reply
        .as_ref()
        .is_err_and(|error| error.kind() == ErrorKind::DeviceException)
    {
        reservation.transmitted.store(false, Ordering::Release);
    }
    let (id, revised) = reply?;
    reservation.created(id)?;
    // Reuse the validated nodes. Only inherited sampling follows the revision.
    if revised != interval && !matches!(reporting, Reporting::Events(_)) {
        for (node, tag) in nodes.iter_mut().zip(request.items()) {
            let settings = &mut node.requested_parameters;
            let sampling = subscription::sampling_interval(
                request.options(tag.id()),
                settings.queue_size,
                revised,
            );
            settings.sampling_interval = sampling.as_secs_f64() * 1000.0;
        }
    }
    let response = session
        .assist(session.lane.exchange_until(
            token,
            751,
            |header| subscription::monitored(header, id, nodes),
            deadline,
            &cancel,
        ))
        .await
        .and_then(|reply| subscription::accepted(reply, request.items().len()));
    let results = match response {
        Ok(results) => results,
        Err(problem) => {
            drop(reservation);
            // The primary setup error takes precedence. If the deadline or
            // cancellation prevents cleanup, the next Session caller resumes it.
            let _cleanup = session.flush_deletes(deadline, &cancel).await;
            return Err(problem);
        }
    };
    let (sender, mut receiver) = SubscriptionSender::native(request.queue(), limits);
    let mut tags = Vec::with_capacity(results.len());
    for (tag, result) in request.items().iter().zip(results) {
        let status = result.status_code;
        if status.0 & 0xc000_0000 == 0 {
            tags.push(Some((tag.id().clone(), read::address(tag)?.data_type())));
        } else {
            let error = PlcError::new(read::classify(status), "monitored item refused")
                .with_source(service::status_error(status));
            let refusal = ItemError::new(error).with_status(read::protocol_status(status));
            receiver = receiver.with_refusal(tag.id().clone(), refusal)?;
            tags.push(None);
        }
    }
    if tags.iter().all(Option::is_none) {
        drop(reservation);
        session.flush_deletes(deadline, &cancel).await?;
        return Ok(receiver);
    }
    let mut schedule = match request.kind() {
        crate::SubscriptionKind::Cyclic(period) => {
            Some(cyclic::Schedule::new(period, clock.now())?)
        }
        crate::SubscriptionKind::ChangeOfState | crate::SubscriptionKind::Event => None,
    };
    let stream = Stream {
        id,
        revised,
        tags,
        reporting,
        first_handle: reservation.base.saturating_add(1),
        last: None,
        acknowledge: None,
    };
    reservation.install(stream, sender)?;
    let ticket = Ticket {
        session: Arc::clone(&session),
        id,
    };
    let gate = Gate::new();
    let producer = Arc::clone(&gate);
    let running = Box::pin(async move {
        let mut listener = ticket.session.pump.listen();
        poll_fn(|cx| {
            if producer.abandoned() {
                if let Some(schedule) = &mut schedule {
                    schedule.pause();
                }
                listener.clear();
                producer.end();
                return Poll::Pending;
            }
            producer.begin();
            listener.register(cx.waker());
            let pump = &ticket.session.pump;
            if pump.lock().routes.contains_key(&id) {
                ticket.session.step(true, cx);
                if let Some(schedule) = &mut schedule
                    && let Err(error) = schedule.poll(&ticket, cx)
                {
                    pump.remove(id, Some(error.kind()));
                }
            }
            if pump.lock().routes.contains_key(&id) {
                Poll::Pending
            } else {
                producer.end();
                Poll::Ready(())
            }
        })
        .await;
        drop(listener);
        drop(ticket);
    });
    let cleanup = Box::pin(async move {
        let deadline = Deadline::after(clock.now(), session.request_timeout)?;
        session
            .flush_deletes(deadline, &CancellationToken::new())
            .await
    });
    Ok(receiver.driven_by(running, gate).with_cleanup(cleanup))
}

impl Stream {
    fn index(&self, handle: u32) -> Option<usize> {
        usize::try_from(handle.checked_sub(self.first_handle)?).ok()
    }

    async fn deliver(
        &mut self,
        reply: Service,
        sent_ack: bool,
        sampled: Instant,
        sender: &SubscriptionSender,
    ) -> Result<()> {
        let Service::PublishResponse {
            response_header,
            subscription_id,
            notification_message,
            results,
            ..
        } = reply
        else {
            return Err(malformed("expected PublishResponse"));
        };
        if response_header.service_result.0 & 0xc000_0000 != 0 {
            return Err(service::status_error(response_header.service_result));
        }
        if self.id != subscription_id {
            return Err(malformed("foreign subscription id"));
        }
        let results = results.unwrap_or_default();
        if results.len() != usize::from(sent_ack) {
            return Err(malformed("invalid acknowledgement count"));
        }
        for status in results {
            if status.0 & 0xc000_0000 != 0 {
                return Err(service::status_error(status));
            }
        }
        let notifications = notification_message.notification_data.unwrap_or_default();
        if notifications.is_empty() {
            // A keep-alive advertises the next sequence. It is never acknowledged.
            return Ok(());
        }
        let sequence = notification_message.sequence_number;
        if sequence == 0 {
            return Err(malformed("zero notification sequence"));
        }
        if let Some(last) = self.last {
            // Sequence numbers form a ring from 1 to UInt32::MAX, skipping 0.
            let distance = if sequence >= last {
                sequence.saturating_sub(last)
            } else {
                u32::MAX.saturating_sub(last).saturating_add(sequence)
            };
            if distance == 0 || distance > 0x7fff_ffff {
                return Err(malformed("duplicate or old notification sequence"));
            }
            sender.record_native_loss(0, u64::from(distance.saturating_sub(1)), 0);
        }
        self.last = Some(sequence);
        let mut budget = super::value::MAX_VALUE_NODES;
        for object in notifications {
            let ExtensionBody::Known(body) = object.body else {
                sender.record_native_loss(0, 0, 1);
                continue;
            };
            if let Service::StatusChangeNotification { status, .. } = *body {
                let fault = service::status_error(status);
                return Err(if status.0 == 0x800A_0000 {
                    PlcError::new(ErrorKind::Timeout, "subscription expired").with_source(fault)
                } else {
                    fault
                });
            }
            if let Reporting::Events(selections) = &self.reporting {
                let Service::EventNotificationList { events } = *body else {
                    sender.record_native_loss(0, 0, 1);
                    continue;
                };
                for entry in events.unwrap_or_default() {
                    let target = self.index(entry.client_handle).and_then(|index| {
                        let (tag, _) = self.tags.get(index)?.as_ref()?;
                        Some((tag, selections.get(index)?))
                    });
                    let Some((tag, names)) = target else {
                        sender.record_native_loss(0, 0, 1);
                        continue;
                    };
                    sender
                        .send(event::item(
                            tag.clone(),
                            names,
                            entry.event_fields.unwrap_or_default(),
                            sampled,
                            &mut budget,
                        ))
                        .await?;
                }
                continue;
            }
            let Service::DataChangeNotification {
                monitored_items, ..
            } = *body
            else {
                sender.record_native_loss(0, 0, 1);
                continue;
            };
            for item in monitored_items.unwrap_or_default() {
                let target = self
                    .index(item.client_handle)
                    .and_then(|index| self.tags.get(index))
                    .and_then(Option::as_ref);
                let Some((tag, data_type)) = target else {
                    sender.record_native_loss(0, 0, 1);
                    continue;
                };
                // Overflow only has meaning when the InfoType bits specify DataValue.
                if item.value.status.unwrap_or_default().0 & 0x0c80 == 0x0480 {
                    sender.record_native_loss(1, 0, 0);
                }
                if let Reporting::Cyclic(latest) = &mut self.reporting {
                    latest.update(
                        item.client_handle,
                        tag.clone(),
                        item.value,
                        sampled,
                        *data_type,
                    );
                    continue;
                }
                sender
                    .send(read::item(
                        Operation::Subscribe,
                        tag.clone(),
                        item.value,
                        sampled,
                        *data_type,
                        &mut budget,
                    ))
                    .await?;
            }
        }
        self.acknowledge = Some(sequence);
        Ok(())
    }
}

fn malformed(reason: &str) -> PlcError {
    PlcError::new(
        ErrorKind::MalformedData,
        format!("OPC UA Publish: {reason}"),
    )
}

#[cfg(test)]
#[cfg(feature = "testkit")]
mod delivery_tests;
#[cfg(test)]
#[cfg(feature = "testkit")]
mod tests;

#[cfg(test)]
#[cfg(feature = "testkit")]
mod renewal_tests;
