//! Plan data and event monitoring and validate the two setup responses.
//!
//! # Compatibility: docs/parity/opcua.md#OPCUA-SUB-CREATE
//! # Compatibility: docs/parity/opcua.md#OPCUA-SUB-MONITORED-ITEM

use std::time::Duration;

use crate::opcua::codec::{ExpandedNodeId, ExtensionBody, ExtensionObject, NodeId, StatusCode};
use crate::opcua::generated::extension_object_definition::ExtensionObjectDefinition as Service;
use crate::opcua::generated::monitored_item_create_request::MonitoredItemCreateRequest;
use crate::opcua::generated::monitored_item_create_result::MonitoredItemCreateResult;
use crate::opcua::generated::monitoring_mode::MonitoringMode;
use crate::opcua::generated::monitoring_parameters::MonitoringParameters;
use crate::opcua::generated::request_header::RequestHeader;
use crate::opcua::generated::timestamps_to_return::TimestampsToReturn;
use crate::opcua::{event, read, service};
use crate::{ErrorKind, PlcError, Result, SubscribeOptions, SubscribeRequest};

/// The reporting period bounds the requested publishing interval. Explicit
/// sampling intervals can request faster updates, including zero (fastest).
pub(super) fn interval(request: &SubscribeRequest) -> Duration {
    let cyclic = match request.kind() {
        crate::SubscriptionKind::Cyclic(period) => Some(period),
        crate::SubscriptionKind::ChangeOfState | crate::SubscriptionKind::Event => None,
    };
    request
        .items()
        .iter()
        .filter_map(|tag| request.options(tag.id())?.sampling_interval())
        .chain(cyclic)
        .min()
        .unwrap_or(Duration::from_secs(1))
}

pub(super) fn create(header: RequestHeader, interval: Duration) -> Service {
    Service::CreateSubscriptionRequest {
        request_header: header,
        requested_publishing_interval: interval.as_secs_f64() * 1000.0,
        requested_lifetime_count: 12_000,
        requested_max_keep_alive_count: 5,
        max_notifications_per_publish: 65_536,
        publishing_enabled: true,
        priority: 0,
    }
}

/// Reject a zero or unrepresentable revision before using it to schedule Publish.
pub(super) fn created(response: Service) -> Result<(u32, Duration)> {
    let Service::CreateSubscriptionResponse {
        response_header,
        subscription_id,
        revised_publishing_interval,
        ..
    } = response
    else {
        return Err(malformed("expected CreateSubscriptionResponse"));
    };
    good(response_header.service_result)?;
    if subscription_id == 0 {
        return Err(malformed("zero subscription id"));
    }
    let revised = Duration::try_from_secs_f64(revised_publishing_interval / 1000.0)
        .ok()
        .filter(|period| !period.is_zero())
        .ok_or_else(|| malformed("invalid revised publishing interval"))?;
    Ok((subscription_id, revised))
}

/// Map the caller's order to nonzero client handles for one subscription.
fn handle(index: usize) -> Result<u32> {
    u32::try_from(index)
        .ok()
        .and_then(|offset| offset.checked_add(1))
        .ok_or_else(|| PlcError::new(ErrorKind::ResourceLimit, "OPC UA client handles exhausted"))
}

/// Inherit the revised publishing interval unless a multi-value server queue
/// needs the fastest sampling. An explicit sampling interval always wins.
pub(super) fn sampling_interval(
    options: Option<&SubscribeOptions>,
    queue_size: u32,
    revised_interval: Duration,
) -> Duration {
    options
        .and_then(SubscribeOptions::sampling_interval)
        .unwrap_or(if queue_size > 1 {
            Duration::ZERO
        } else {
            revised_interval
        })
}

pub(super) fn nodes(
    request: &SubscribeRequest,
    default_queue: u32,
    revised_interval: Duration,
    selections: &[Vec<String>],
) -> Result<Vec<MonitoredItemCreateRequest>> {
    request
        .items()
        .iter()
        .enumerate()
        .map(|(index, tag)| {
            let options = request.options(tag.id());
            let queue_size = options
                .and_then(SubscribeOptions::server_queue_size)
                .unwrap_or(default_queue);
            let mut item_to_monitor = read::node(tag)?;
            let (sampling, filter) = if let Some(names) = selections.get(index) {
                if read::address(tag)?.index_range().is_some() {
                    return Err(PlcError::new(
                        ErrorKind::InvalidConfig,
                        "an OPC UA EventNotifier cannot have an index range",
                    ));
                }
                item_to_monitor.attribute_id = 12;
                (Duration::ZERO, event::filter(names))
            } else {
                (
                    sampling_interval(options, queue_size, revised_interval),
                    ExtensionObject {
                        type_id: ExpandedNodeId::local(NodeId::numeric(0, 0)),
                        body: ExtensionBody::Null,
                    },
                )
            };
            Ok(MonitoredItemCreateRequest {
                item_to_monitor,
                monitoring_mode: MonitoringMode::MonitoringModeReporting,
                requested_parameters: MonitoringParameters {
                    client_handle: handle(index)?,
                    sampling_interval: sampling.as_secs_f64() * 1000.0,
                    filter,
                    queue_size,
                    discard_oldest: true,
                },
            })
        })
        .collect()
}

pub(super) const fn monitored(
    header: RequestHeader,
    id: u32,
    nodes: Vec<MonitoredItemCreateRequest>,
) -> Service {
    Service::CreateMonitoredItemsRequest {
        request_header: header,
        subscription_id: id,
        timestamps_to_return: TimestampsToReturn::TimestampsToReturnBoth,
        items_to_create: Some(nodes),
    }
}

/// A service error invalidates the whole reply. Per-item refusals stay in place
/// so the caller can attribute each result to the correct requested tag.
pub(super) fn accepted(response: Service, count: usize) -> Result<Vec<MonitoredItemCreateResult>> {
    let Service::CreateMonitoredItemsResponse {
        response_header,
        results,
        ..
    } = response
    else {
        return Err(malformed("expected CreateMonitoredItemsResponse"));
    };
    good(response_header.service_result)?;
    let results = results.unwrap_or_default();
    if results.len() != count {
        return Err(malformed(
            "monitored item result count differs from tag count",
        ));
    }
    Ok(results)
}

fn good(status: StatusCode) -> Result<()> {
    if status.0 & 0xC000_0000 == 0 {
        Ok(())
    } else {
        Err(service::status_error(status))
    }
}

fn malformed(reason: &str) -> PlcError {
    PlcError::new(
        ErrorKind::MalformedData,
        format!("OPC UA subscription: {reason}"),
    )
}

#[cfg(test)]
#[cfg(feature = "testkit")]
mod tests;
