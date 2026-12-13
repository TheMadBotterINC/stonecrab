//! Publish delivery with one refused tag between two accepted tags.

use super::*;
use crate::codec::BoundedReader;
use crate::opcua::codec::{
    DataValue, DateTime, Depth, ExpandedNodeId, ExtensionObject, NodeId, Scalar, StatusCode,
    UaByteString, Variant,
};
use crate::opcua::generated::monitored_item_notification::MonitoredItemNotification;
use crate::opcua::generated::notification_message::NotificationMessage;
use crate::opcua::generated::response_header::ResponseHeader;
use crate::opcua::responder::response_header;
use crate::testkit::{FakeClock, block_on, poll_once};
use crate::{LossCounters, PlcValue, QueuePolicy, ResourceLimits};
use std::time::UNIX_EPOCH;

fn stream() -> Stream {
    Stream {
        id: 9,
        first_handle: 1,
        revised: Duration::from_millis(50),
        tags: vec![
            Some((TagId::new("first").unwrap(), OpcuaDataType::DInt)),
            None,
            Some((TagId::new("third").unwrap(), OpcuaDataType::Null)),
        ],
        reporting: Reporting::Changes,
        last: None,
        acknowledge: None,
    }
}

fn pair() -> (SubscriptionSender, Subscription) {
    let limits = ResourceLimits::builder().build().unwrap();
    SubscriptionSender::native(QueuePolicy::Backpressure, limits)
}

fn header(status: u32) -> ResponseHeader {
    ResponseHeader::parse(
        &mut BoundedReader::new(&response_header(42, status)),
        Depth::new(),
        394,
    )
    .unwrap()
}

fn item(handle: u32, value: i32, status: Option<u32>) -> MonitoredItemNotification {
    MonitoredItemNotification {
        client_handle: handle,
        value: DataValue {
            value: Some(Variant::scalar(Scalar::Int32(value))),
            status: status.map(StatusCode),
            ..DataValue::default()
        },
    }
}

const fn object(id: u32, body: ExtensionBody) -> ExtensionObject {
    ExtensionObject {
        type_id: ExpandedNodeId::local(NodeId::numeric(0, id)),
        body,
    }
}

fn change(items: Vec<MonitoredItemNotification>) -> ExtensionObject {
    object(
        811,
        ExtensionBody::Known(Box::new(Service::DataChangeNotification {
            monitored_items: Some(items),
            diagnostic_infos: None,
        })),
    )
}

fn publish(sequence: u32, data: Option<Vec<ExtensionObject>>) -> Service {
    Service::PublishResponse {
        response_header: header(0),
        subscription_id: 9,
        // These numbers must never be added to the acknowledgement.
        available_sequence_numbers: Some(vec![60, 61, 62]),
        more_notifications: false,
        notification_message: NotificationMessage {
            sequence_number: sequence,
            publish_time: 0,
            notification_data: data,
        },
        results: None,
        diagnostic_infos: None,
    }
}

fn sample(sequence: u32) -> Service {
    publish(sequence, Some(vec![change(vec![item(1, 42, None)])]))
}

fn with_ack(mut reply: Service, status: u32) -> Service {
    let Service::PublishResponse { results, .. } = &mut reply else {
        panic!("Publish fixture");
    };
    *results = Some(vec![StatusCode(status)]);
    reply
}

#[test]
fn opcua_malformed_publish_and_acknowledgement_fail_before_delivery() {
    let (sender, mut receiver) = pair();
    let mut stream = stream();
    let time = FakeClock::default().now();
    let wrong = Service::CloseSessionResponse {
        response_header: header(0),
    };
    let mut foreign = sample(1);
    let Service::PublishResponse {
        subscription_id, ..
    } = &mut foreign
    else {
        panic!("Publish fixture");
    };
    *subscription_id = 17;
    for (reply, sent_ack, reason) in [
        (wrong, false, "expected PublishResponse"),
        (foreign, false, "foreign subscription id"),
        (sample(1), true, "invalid acknowledgement count"),
        (
            with_ack(sample(1), 0),
            false,
            "invalid acknowledgement count",
        ),
        (sample(0), false, "zero notification sequence"),
    ] {
        let error = block_on(stream.deliver(reply, sent_ack, time, &sender)).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::MalformedData);
        assert!(error.to_string().contains(reason), "{error}");
        assert_eq!((stream.last, stream.acknowledge), (None, None));
    }
    assert_eq!(receiver.loss(), LossCounters::default());
    assert!(poll_once(&mut receiver.recv()).is_pending());
}

#[test]
fn opcua_publish_and_acknowledgement_refusals_keep_the_device_status() {
    let (sender, mut receiver) = pair();
    let mut stream = stream();
    let time = FakeClock::default().now();
    let mut denied = sample(1);
    let Service::PublishResponse {
        response_header, ..
    } = &mut denied
    else {
        panic!("Publish fixture");
    };
    *response_header = header(0x8028_0000);
    for (reply, sent_ack, code) in [
        (denied, false, "0x80280000"),
        (with_ack(sample(1), 0x807A_0000), true, "0x807A0000"),
        (with_ack(sample(1), 0x4000_0000), true, "0x40000000"),
    ] {
        let error = block_on(stream.deliver(reply, sent_ack, time, &sender)).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::DeviceException);
        assert!(error.to_string().contains(code), "{error}");
        assert_eq!((stream.last, stream.acknowledge), (None, None));
    }
    assert!(poll_once(&mut receiver.recv()).is_pending());
}

#[test]
fn opcua_keep_alive_advertises_a_sequence_without_advancing_or_acknowledging_it() {
    let (sender, mut receiver) = pair();
    let mut stream = stream();
    let time = FakeClock::default().now();
    stream.last = Some(4);
    for data in [None, Some(Vec::new())] {
        let reply = with_ack(publish(5, data), 0);
        block_on(stream.deliver(reply, true, time, &sender)).unwrap();
        assert_eq!((stream.last, stream.acknowledge), (Some(4), None));
        assert!(poll_once(&mut receiver.recv()).is_pending());
    }
    block_on(stream.deliver(sample(5), false, time, &sender)).unwrap();
    assert_eq!((stream.last, stream.acknowledge), (Some(5), Some(5)));
    assert_eq!(receiver.loss(), LossCounters::default());
}

#[test]
fn opcua_a_notification_gap_is_counted_as_loss() {
    let (sender, mut receiver) = pair();
    let mut stream = stream();
    let time = FakeClock::default().now();
    for (sequence, gaps) in [(u32::MAX, 0), (1, 0), (4, 2), (6, 3)] {
        block_on(stream.deliver(sample(sequence), false, time, &sender)).unwrap();
        assert_eq!(stream.last, Some(sequence));
        assert_eq!(stream.acknowledge.take(), Some(sequence));
        assert_eq!(receiver.loss().sequence_gaps, gaps);
        assert!(block_on(receiver.recv()).unwrap().is_some());
    }
    stream.last = Some(u32::MAX - 1);
    block_on(stream.deliver(sample(2), false, time, &sender)).unwrap();
    assert_eq!(
        receiver.loss().sequence_gaps,
        5,
        "missed MAX and 1 across wrap"
    );
}

#[test]
fn opcua_duplicate_and_old_publish_sequences_cannot_redeliver_or_create_loss() {
    let (sender, mut receiver) = pair();
    let mut stream = stream();
    let time = FakeClock::default().now();
    stream.last = Some(3);
    for sequence in [3, 2, u32::MAX, 0x8000_0003] {
        let error = block_on(stream.deliver(sample(sequence), false, time, &sender)).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::MalformedData);
        assert_eq!((stream.last, stream.acknowledge), (Some(3), None));
        assert_eq!(receiver.loss(), LossCounters::default());
        assert!(poll_once(&mut receiver.recv()).is_pending());
    }
}

#[test]
fn opcua_an_unknown_notification_type_is_counted_and_ignored() {
    let (sender, mut receiver) = pair();
    let mut stream = stream();
    let time = FakeClock::default().now();
    let reply = publish(
        4,
        Some(vec![
            object(9999, ExtensionBody::Raw(UaByteString::new(vec![1, 2, 3]))),
            object(
                476,
                ExtensionBody::Known(Box::new(Service::CloseSessionResponse {
                    response_header: header(0),
                })),
            ),
            change(vec![
                item(0, 0, None),
                item(2, 12, None), // The refused slot cannot shift item 3.
                item(4, 14, None),
                item(u32::MAX, 15, None),
                item(3, 33, None),
            ]),
        ]),
    );
    block_on(stream.deliver(reply, false, time, &sender)).unwrap();
    assert_eq!(receiver.loss().unknown_notifications, 6);
    assert_eq!(stream.acknowledge, Some(4));
    let event = block_on(receiver.recv()).unwrap().unwrap();
    assert_eq!(event.tag().as_str(), "third");
    assert_eq!(event.outcome().as_ref().unwrap(), &PlcValue::I32(33));
    assert!(poll_once(&mut receiver.recv()).is_pending());
}

#[test]
fn opcua_data_change_notification_becomes_a_subscription_event() {
    let (sender, mut receiver) = pair();
    let mut stream = stream();
    let time = FakeClock::default().now();
    let mut uncertain = item(1, 7, Some(0x4000_0000));
    uncertain.value.source_timestamp = Some(DateTime(116_444_736_000_000_000));
    uncertain.value.server_timestamp = Some(DateTime(116_444_736_010_000_000));
    let bad = item(3, 99, Some(0x8034_0000));
    let reply = publish(
        8,
        Some(vec![
            change(vec![uncertain, bad]),
            change(vec![item(1, 8, None)]),
        ]),
    );
    block_on(stream.deliver(reply, false, time, &sender)).unwrap();
    let first = block_on(receiver.recv()).unwrap().unwrap();
    assert_eq!(first.sampled_at(), time);
    assert_eq!(first.source_time(), Some(UNIX_EPOCH));
    assert_eq!(
        first.server_time(),
        UNIX_EPOCH.checked_add(Duration::from_secs(1))
    );
    assert_eq!(first.outcome().as_ref().unwrap(), &PlcValue::I32(7));
    assert_eq!(first.status().unwrap().code(), 0x4000_0000);
    let failed = block_on(receiver.recv()).unwrap().unwrap();
    assert_eq!(failed.tag().as_str(), "third");
    assert_eq!(failed.status().unwrap().code(), 0x8034_0000);
    let error = failed.outcome().as_ref().unwrap_err();
    assert_eq!(error.kind(), ErrorKind::NotFound);
    assert_eq!(
        error.error().diagnostics().operation,
        Some(Operation::Subscribe)
    );
    let next = block_on(receiver.recv()).unwrap().unwrap();
    assert_eq!(next.tag().as_str(), "first");
    assert_eq!(next.outcome().as_ref().unwrap(), &PlcValue::I32(8));
    assert_eq!(next.status().unwrap().code(), 0);
    assert_eq!((next.source_time(), next.server_time()), (None, None));
    assert_eq!(receiver.loss(), LossCounters::default());
}

#[test]
fn opcua_overflow_is_counted_only_with_the_data_value_info_type() {
    let (sender, mut receiver) = pair();
    let mut stream = stream();
    let time = FakeClock::default().now();
    let codes = [0x0080, 0x0400, 0x0880, 0x0C80, 0x0480, 0x4000_0480];
    let items = codes.map(|code| item(1, 10, Some(code)));
    let reply = publish(5, Some(vec![change(items.into())]));
    block_on(stream.deliver(reply, false, time, &sender)).unwrap();
    for code in codes {
        let event = block_on(receiver.recv()).unwrap().unwrap();
        assert_eq!(event.status().unwrap().code(), code);
    }
    assert_eq!(
        receiver.loss(),
        LossCounters {
            server_overflow: 2,
            ..LossCounters::default()
        }
    );
}

#[test]
fn opcua_closing_a_backpressured_consumer_cancels_delivery_before_acknowledgement() {
    let limits = ResourceLimits::builder()
        .max_queued_events(1)
        .build()
        .unwrap();
    let (sender, receiver) = SubscriptionSender::native(QueuePolicy::Backpressure, limits);
    let mut stream = stream();
    let time = FakeClock::default().now();
    let reply = publish(
        1,
        Some(vec![change(vec![item(1, 7, None), item(1, 8, None)])]),
    );
    let mut pending = Box::pin(stream.deliver(reply, false, time, &sender));
    assert!(poll_once(&mut pending).is_pending());
    drop(receiver);
    assert_eq!(block_on(pending).unwrap_err().kind(), ErrorKind::Cancelled);
    assert_eq!(stream.acknowledge, None);
}

#[test]
fn opcua_handles_from_a_different_subscription_are_never_aliases() {
    let (sender, mut receiver) = pair();
    let mut stream = stream();
    stream.first_handle = 5;
    let reply = publish(
        1,
        Some(vec![change(vec![
            item(1, 100, None),
            item(5, 42, None),
            item(8, 101, None),
        ])]),
    );
    block_on(stream.deliver(reply, false, FakeClock::default().now(), &sender)).unwrap();
    assert_eq!(receiver.loss().unknown_notifications, 2);
    drop(sender);
    let value = block_on(receiver.recv()).unwrap().unwrap();
    assert_eq!(value.tag().as_str(), "first");
    assert_eq!(value.outcome().as_ref().unwrap(), &PlcValue::I32(42));
    assert!(block_on(receiver.recv()).unwrap().is_none());
}

#[test]
fn opcua_status_changes_end_the_affected_subscription_with_a_typed_error() {
    for (code, expected) in [
        (0x800A_0000, ErrorKind::Timeout),
        (0x8028_0000, ErrorKind::DeviceException),
    ] {
        let (sender, receiver) = pair();
        let status = Service::StatusChangeNotification {
            status: StatusCode(code),
            diagnostic_info: crate::opcua::codec::DiagnosticInfo::default(),
        };
        let reply = publish(
            1,
            Some(vec![object(820, ExtensionBody::Known(Box::new(status)))]),
        );
        let error = block_on(stream().deliver(reply, false, FakeClock::default().now(), &sender))
            .unwrap_err();
        assert_eq!(error.kind(), expected);
        assert_eq!(receiver.loss(), LossCounters::default());
    }
}

#[test]
// covers: OPCUA-DIV-EVENT-OVERWRITE
fn opcua_two_events_of_one_tag_in_one_publish_are_both_delivered() {
    use crate::opcua::generated::event_field_list::EventFieldList;
    let (sender, mut receiver) = pair();
    let mut stream = stream();
    stream.first_handle = 5;
    stream.reporting = Reporting::Events(vec![
        vec!["Severity".into()],
        vec!["Time".into()],
        vec!["Count".into()],
    ]);
    let sample = FakeClock::default().now();
    let fields = |handle, value| EventFieldList {
        client_handle: handle,
        event_fields: Some(vec![Variant::scalar(Scalar::Int32(value))]),
    };
    let events = Service::EventNotificationList {
        events: Some(vec![
            fields(4, 11),
            fields(5, 12),
            fields(6, 13),
            fields(5, 14),
            fields(7, 15),
            fields(8, 16),
        ]),
    };
    let reply = publish(
        3,
        Some(vec![
            change(vec![item(5, 99, None)]),
            object(916, ExtensionBody::Known(Box::new(events))),
        ]),
    );
    block_on(stream.deliver(reply, false, sample, &sender)).unwrap();
    assert_eq!(stream.acknowledge, Some(3));
    assert_eq!(receiver.loss().unknown_notifications, 4);
    for (tag, field, value) in [
        ("first", "Severity", 12),
        ("first", "Severity", 14),
        ("third", "Count", 15),
    ] {
        let event = block_on(receiver.recv()).unwrap().unwrap();
        assert_eq!(event.tag().as_str(), tag);
        assert_eq!(event.sampled_at(), sample);
        let PlcValue::Struct(data) = event.outcome().as_ref().unwrap() else {
            panic!("expected structured event");
        };
        assert_eq!(data.fields(), &[(field.to_owned(), PlcValue::I32(value))]);
    }
    assert!(poll_once(&mut receiver.recv()).is_pending());
}
