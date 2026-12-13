use super::*;
use crate::codec::BoundedReader;
use crate::opcua::OpcuaAddress;
use crate::opcua::codec::Depth;
use crate::opcua::generated::response_header::ResponseHeader;
use crate::opcua::responder::response_header;
use crate::testkit::{FakeClock, FixtureAddress};
use crate::{Clock, Deadline, QueuePolicy, ResourceLimits, SubscriptionKind, Tag, TagId};
use std::sync::Arc;

fn header() -> RequestHeader {
    let clock = FakeClock::default();
    let deadline = Deadline::after(clock.now(), Duration::from_secs(1)).unwrap();
    service::request_header(&clock, &NodeId::numeric(0, 77), 42, deadline).unwrap()
}

fn reply(status: u32) -> ResponseHeader {
    ResponseHeader::parse(
        &mut BoundedReader::new(&response_header(42, status)),
        Depth::new(),
        394,
    )
    .unwrap()
}

fn tag(index: usize) -> Tag {
    Tag::new(
        TagId::new(&format!("item{index}")).unwrap(),
        Arc::new(OpcuaAddress::parse(&format!("ns=2;i={index}")).unwrap()),
    )
}

fn builder(kind: SubscriptionKind) -> crate::SubscribeRequestBuilder {
    SubscribeRequest::builder(
        ResourceLimits::builder().build().unwrap(),
        kind,
        QueuePolicy::DropOldest,
    )
}

fn changes(options: impl IntoIterator<Item = SubscribeOptions>) -> SubscribeRequest {
    let mut request = builder(SubscriptionKind::ChangeOfState);
    for (index, option) in options.into_iter().enumerate() {
        request = request.tag_with_options(tag(index), option);
    }
    request.build().unwrap()
}

fn revision(id: u32, millis: f64, status: u32) -> Service {
    Service::CreateSubscriptionResponse {
        response_header: reply(status),
        subscription_id: id,
        revised_publishing_interval: millis,
        revised_lifetime_count: 12_000,
        revised_max_keep_alive_count: 5,
    }
}

#[test]
// covers: OPCUA-LIMIT-SUBSCRIPTION
fn opcua_create_subscription_uses_the_documented_constants() {
    let request_header = header();
    assert_eq!(
        create(request_header.clone(), Duration::from_micros(25_500)),
        Service::CreateSubscriptionRequest {
            request_header,
            requested_publishing_interval: 25.5,
            requested_lifetime_count: 12_000,
            requested_max_keep_alive_count: 5,
            max_notifications_per_publish: 65_536,
            publishing_enabled: true,
            priority: 0,
        }
    );
}

#[test]
fn opcua_the_default_publishing_interval_is_1000_ms() {
    let request = changes([
        SubscribeOptions::default(),
        SubscribeOptions::default().with_server_queue_size(8),
    ]);
    assert_eq!(interval(&request), Duration::from_millis(1000));
}

#[test]
fn opcua_the_publishing_interval_is_the_fastest_tag_duration() {
    let slow = SubscribeOptions::default().with_sampling_interval(Duration::from_secs(3));
    let fast = SubscribeOptions::default().with_sampling_interval(Duration::from_micros(500));
    let zero = SubscribeOptions::default().with_sampling_interval(Duration::ZERO);
    let mixed = changes([slow.clone(), SubscribeOptions::default()]);
    assert_eq!(interval(&mixed), Duration::from_secs(3));
    let mixed = changes([slow.clone(), fast.clone(), slow]);
    assert_eq!(interval(&mixed), Duration::from_micros(500));
    assert_eq!(interval(&changes([zero, fast])), Duration::ZERO);
}

#[test]
fn opcua_the_revised_publishing_interval_is_adopted() {
    let (id, revised) = created(revision(9, 50.5, 0)).unwrap();
    assert_eq!((id, revised), (9, Duration::from_micros(50_500)));
    let items = nodes(&changes([SubscribeOptions::default()]), 1, revised, &[]).unwrap();
    assert_eq!(
        items
            .first()
            .unwrap()
            .requested_parameters
            .sampling_interval
            .to_bits(),
        50.5_f64.to_bits()
    );
}

#[test]
fn opcua_subscription_rejects_malformed_revisions_and_checks_service_status_first() {
    let malformed = ErrorKind::MalformedData;
    for period in [0.0, -1.0, 1e-12, f64::MAX, f64::INFINITY, f64::NAN] {
        assert_eq!(
            created(revision(9, period, 0)).unwrap_err().kind(),
            malformed
        );
    }
    assert_eq!(created(revision(0, 50.0, 0)).unwrap_err().kind(), malformed);
    assert_eq!(
        created(create(header(), Duration::ZERO))
            .unwrap_err()
            .kind(),
        malformed
    );
    let refused = created(revision(0, 0.0, 0x8028_0000)).unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::DeviceException);
    assert!(refused.to_string().contains("0x80280000"));
}

#[test]
fn opcua_monitored_items_use_the_per_tag_sampling_interval() {
    let request = changes([
        SubscribeOptions::default().with_sampling_interval(Duration::from_micros(500)),
        SubscribeOptions::default().with_server_queue_size(1),
        SubscribeOptions::default().with_sampling_interval(Duration::ZERO),
        SubscribeOptions::default().with_server_queue_size(0),
    ]);
    let items = nodes(&request, 8, Duration::from_millis(100), &[]).unwrap();
    let actual: Vec<_> = items
        .iter()
        .map(|item| {
            let parameters = &item.requested_parameters;
            (
                parameters.client_handle,
                parameters.queue_size,
                parameters.sampling_interval.to_bits(),
            )
        })
        .collect();
    assert_eq!(
        actual,
        [
            (1, 8, 0.5_f64.to_bits()),
            (2, 1, 100.0_f64.to_bits()),
            (3, 8, 0.0_f64.to_bits()),
            (4, 0, 100.0_f64.to_bits()),
        ]
    );
}

#[test]
fn opcua_change_of_state_with_a_queue_and_no_duration_samples_at_the_fastest_rate() {
    let request = changes([
        SubscribeOptions::default(),
        SubscribeOptions::default().with_server_queue_size(u32::MAX),
    ]);
    let items = nodes(&request, 2, Duration::from_millis(500), &[]).unwrap();
    for item in items {
        assert_eq!(
            item.requested_parameters.sampling_interval.to_bits(),
            0.0_f64.to_bits()
        );
    }
}

#[test]
fn opcua_change_of_state_item_is_created_in_reporting_mode_with_the_queue_size() {
    let request = changes([SubscribeOptions::default()]);
    let items = nodes(&request, 7, Duration::from_secs(1), &[]).unwrap();
    let request_header = header();
    let Service::CreateMonitoredItemsRequest {
        request_header: carried,
        subscription_id,
        timestamps_to_return,
        items_to_create: Some(nodes),
    } = monitored(request_header.clone(), 9, items)
    else {
        panic!("expected CreateMonitoredItemsRequest");
    };
    assert_eq!(carried, request_header);
    assert_eq!(subscription_id, 9);
    assert_eq!(
        timestamps_to_return,
        TimestampsToReturn::TimestampsToReturnBoth
    );
    let [item] = nodes.as_slice() else {
        panic!("one item")
    };
    assert_eq!(
        item.monitoring_mode,
        MonitoringMode::MonitoringModeReporting
    );
    assert_eq!(item.item_to_monitor.node_id, NodeId::numeric(2, 0));
    assert_eq!(item.item_to_monitor.attribute_id, 13);
    assert_eq!(item.requested_parameters.queue_size, 7);
}

#[test]
fn opcua_monitored_items_discard_oldest_and_send_no_data_change_filter() {
    let request = changes([SubscribeOptions::default()]);
    let items = nodes(&request, 1, Duration::from_secs(1), &[]).unwrap();
    let parameters = &items.first().unwrap().requested_parameters;
    assert!(parameters.discard_oldest);
    assert_eq!(
        parameters.filter.type_id,
        ExpandedNodeId::local(NodeId::numeric(0, 0))
    );
    assert_eq!(parameters.filter.body, ExtensionBody::Null);
}

#[test]
fn opcua_monitoring_rejects_foreign_tags_and_exhausted_handles() {
    let foreign = Tag::new(
        TagId::new("foreign").unwrap(),
        Arc::new(FixtureAddress::new("a", None)),
    );
    let request = builder(SubscriptionKind::ChangeOfState)
        .tag(foreign)
        .build()
        .unwrap();
    let error = nodes(&request, 1, Duration::from_secs(1), &[]).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidAddress);
    assert_eq!(
        handle(usize::MAX).unwrap_err().kind(),
        ErrorKind::ResourceLimit
    );
}

#[test]
fn opcua_monitored_item_results_preserve_refusals_and_reject_invalid_replies() {
    let response = |status, results| Service::CreateMonitoredItemsResponse {
        response_header: reply(status),
        results,
        diagnostic_infos: None,
    };
    let item = MonitoredItemCreateResult {
        status_code: StatusCode(0),
        monitored_item_id: 17,
        revised_sampling_interval: 10.5,
        revised_queue_size: 2,
        filter_result: header().additional_header,
    };
    let failed = MonitoredItemCreateResult {
        status_code: StatusCode(0x8034_0000),
        monitored_item_id: 0,
        ..item.clone()
    };
    let results = vec![failed, item];
    let actual = accepted(response(0, Some(results.clone())), 2).unwrap();
    assert_eq!(actual, results);
    for invalid in [
        response(0, None),
        response(0, Some(results)),
        revision(9, 10.0, 0),
    ] {
        assert_eq!(
            accepted(invalid, 1).unwrap_err().kind(),
            ErrorKind::MalformedData
        );
    }
    let error = accepted(response(0x4000_0000, None), 1).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::DeviceException);
}

#[test]
fn opcua_event_tag_monitors_the_event_notifier_attribute_with_an_event_filter() {
    let request = builder(SubscriptionKind::Event)
        .tag_with_options(
            tag(2),
            SubscribeOptions::default()
                .with_sampling_interval(Duration::from_millis(100))
                .with_server_queue_size(7)
                .with_event_field("Severity")
                .unwrap()
                .with_event_field("Message")
                .unwrap(),
        )
        .build()
        .unwrap();
    let names = event::fields(&request, 100).unwrap();
    let items = nodes(&request, 1, Duration::from_secs(1), &names).unwrap();
    let item = items.first().unwrap();
    assert_eq!(item.item_to_monitor.attribute_id, 12);
    assert_eq!(item.item_to_monitor.node_id, NodeId::numeric(2, 2));
    assert_eq!(
        item.monitoring_mode,
        MonitoringMode::MonitoringModeReporting
    );
    let parameters = &item.requested_parameters;
    assert_eq!(parameters.sampling_interval.to_bits(), 0_f64.to_bits());
    assert_eq!(parameters.queue_size, 7);
    assert!(parameters.discard_oldest);
    assert_eq!(
        parameters.filter.type_id,
        ExpandedNodeId::local(NodeId::numeric(0, 727))
    );
    let ExtensionBody::Known(filter) = &parameters.filter.body else {
        panic!("missing event filter");
    };
    let Service::EventFilter {
        select_clauses: Some(clauses),
        where_clause,
    } = filter.as_ref()
    else {
        panic!("expected BaseEventType selections")
    };
    assert_eq!(where_clause.elements.as_deref().unwrap_or_default(), []);
    assert_eq!(clauses.len(), 2);
    for (clause, field) in clauses.iter().zip(["Severity", "Message"]) {
        assert_eq!(clause.type_definition_id, NodeId::numeric(0, 2041));
        let name = clause.browse_path.as_ref().unwrap().first().unwrap();
        assert_eq!(name.namespace_index, 0);
        assert_eq!(name.name, crate::opcua::codec::UaString::new(field));
        assert_eq!(clause.attribute_id, 13);
    }
}

#[test]
fn opcua_event_notifier_cannot_be_an_array_slice() {
    let request = builder(SubscriptionKind::Event)
        .tag(Tag::new(
            TagId::new("events").unwrap(),
            Arc::new(OpcuaAddress::parse("ns=2;s=source[1..2]|Severity=1").unwrap()),
        ))
        .build()
        .unwrap();
    let fields = event::fields(&request, 100).unwrap();
    assert_eq!(
        nodes(&request, 1, interval(&request), &fields)
            .unwrap_err()
            .kind(),
        ErrorKind::InvalidConfig
    );
}

#[test]
fn opcua_cyclic_reporting_bounds_publish_without_overriding_requested_sampling() {
    let period = Duration::from_millis(250);
    let cyclic = |ms| {
        builder(SubscriptionKind::Cyclic(period))
            .tag_with_options(
                tag(1),
                SubscribeOptions::default().with_sampling_interval(Duration::from_millis(ms)),
            )
            .build()
            .unwrap()
    };
    let slow = cyclic(500);
    assert_eq!(interval(&slow), period);
    let items = nodes(&slow, 1, Duration::from_millis(180), &[]).unwrap();
    let item = items.first().unwrap();
    assert_eq!(
        item.monitoring_mode,
        MonitoringMode::MonitoringModeReporting
    );
    assert_eq!(
        item.requested_parameters.sampling_interval.to_bits(),
        500_f64.to_bits()
    );
    assert_eq!(interval(&cyclic(50)), Duration::from_millis(50));
    assert_eq!(interval(&cyclic(0)), Duration::ZERO);
}
