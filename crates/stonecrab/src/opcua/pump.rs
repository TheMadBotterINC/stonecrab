//! Single-subscription exchange on a dedicated test Session (S115).
//!
//! The caller owns the Session and closes it with deleteSubscriptions=true.
//! Keep this path private until session-wide routing and deletion exist.
//!
//! # Compatibility: docs/parity/opcua.md#OPCUA-SUB-PUBLISH
//! # Compatibility: docs/parity/opcua.md#OPCUA-OP-SUBSCRIBE-CHANGE

use std::sync::Arc;
use std::time::{Duration, Instant};

use super::codec::ExtensionBody;
use super::generated::extension_object_definition::ExtensionObjectDefinition as Service;
use super::generated::subscription_acknowledgement::SubscriptionAcknowledgement;
use super::options::OpcuaOptions;
use super::session::Session;
use super::{OpcuaDataType, read, service, subscription};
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
    last: Option<u32>,
    acknowledge: Option<u32>,
}

pub(super) async fn subscribe(
    session: Arc<Session>,
    clock: Arc<dyn Clock>,
    config: &ConnectionConfig,
    request: SubscribeRequest,
) -> Result<Subscription> {
    let default = Deadline::after(clock.now(), config.timeouts().request)?;
    let deadline = request.deadline().map_or(default, |d| d.min(default));
    let cancel = request.cancel().cloned().unwrap_or_default();
    let limits = *config.limits();
    if request.items().len() > limits.max_items_per_request().get() {
        return Err(PlcError::new(
            ErrorKind::ResourceLimit,
            "too many monitored items",
        ));
    }
    let options = config
        .driver_options_as::<OpcuaOptions>()
        .ok_or_else(|| PlcError::new(ErrorKind::InvalidConfig, "missing OPC UA options"))?;
    // Reject invalid requests before creating any server resource.
    let interval = subscription::interval(&request);
    let mut nodes = subscription::nodes(&request, options.subscription_queue_size, interval)?;
    let token = &session.authentication_token;
    let reply = session
        .lane
        .exchange_until(
            token,
            787,
            |header| subscription::create(header, interval),
            deadline,
            &cancel,
        )
        .await?;
    let (id, revised) = subscription::created(reply)?;
    // Reuse the validated nodes. Only inherited sampling follows the revision.
    if revised != interval {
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
        .lane
        .exchange_until(
            token,
            751,
            |header| subscription::monitored(header, id, nodes),
            deadline,
            &cancel,
        )
        .await?;
    let results = subscription::accepted(response, request.items().len())?;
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
        return Ok(receiver);
    }
    let mut stream = Stream {
        id,
        revised,
        tags,
        first_handle: 1,
        last: None,
        acknowledge: None,
    };
    // A dropped recv suspends this same Publish. Never resubmit its acknowledgement.
    let running = Box::pin(async move {
        let cancel = CancellationToken::new();
        loop {
            if let Err(error) = stream
                .publish(&session, clock.as_ref(), &cancel, &sender)
                .await
            {
                sender.end(error.kind());
                return;
            }
            // Give the consumer a turn even when a peer replies immediately to each keep-alive.
            crate::future::yield_now().await;
        }
    });
    Ok(receiver.driven_by(running, Gate::new()))
}

impl Stream {
    async fn publish(
        &mut self,
        session: &Session,
        clock: &dyn Clock,
        cancel: &CancellationToken,
        sender: &SubscriptionSender,
    ) -> Result<()> {
        let wait = self.revised.saturating_mul(10);
        let deadline = Deadline::after(clock.now(), wait)?;
        let ack = self.acknowledge.take().map(|sequence_number| {
            vec![SubscriptionAcknowledgement {
                subscription_id: self.id,
                sequence_number,
            }]
        });
        let sent_ack = ack.is_some();
        let reply = session
            .lane
            .exchange_until(
                &session.authentication_token,
                826,
                |request_header| Service::PublishRequest {
                    request_header,
                    subscription_acknowledgements: ack,
                },
                deadline,
                cancel,
            )
            .await?;
        self.deliver(reply, sent_ack, clock.now(), sender).await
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
            let Service::DataChangeNotification {
                monitored_items, ..
            } = *body
            else {
                sender.record_native_loss(0, 0, 1);
                continue;
            };
            for item in monitored_items.unwrap_or_default() {
                let target = item
                    .client_handle
                    .checked_sub(self.first_handle)
                    .and_then(|index| usize::try_from(index).ok())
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
mod delivery_tests;
#[cfg(test)]
mod tests;
