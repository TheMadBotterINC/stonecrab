//! Consumer-side subscription request contracts (slice S54, ADR-0020) using the shared
//! testkit address; the queue behind a subscription is tested in its module.
#![cfg(feature = "testkit")]
#![forbid(unsafe_code)]

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use stonecrab::testkit::FixtureAddress;
    use stonecrab::{
        CancellationToken, Deadline, ErrorKind, PlcStruct, QueuePolicy, ResourceLimits,
        SubscribeOptions, SubscribeRequest, SubscribeRequestBuilder, SubscriptionKind, Tag, TagId,
    };

    const SECOND: SubscriptionKind = SubscriptionKind::Cyclic(Duration::from_secs(1));

    fn tag(name: &str) -> Tag {
        Tag::new(
            TagId::new(name).expect("fixture identity"),
            Arc::new(FixtureAddress::new(name, None)),
        )
    }

    fn limits(items: usize, events: usize) -> ResourceLimits {
        ResourceLimits::builder()
            .max_items_per_request(items)
            .max_queued_events(events)
            .build()
            .expect("valid budgets")
    }

    fn with(builder: SubscribeRequestBuilder, names: &[&str]) -> SubscribeRequestBuilder {
        names
            .iter()
            .fold(builder, |builder, name| builder.tag(tag(name)))
    }

    #[test]
    fn requests_keep_caller_order_kind_policy_deadline_and_token() {
        let token = CancellationToken::new();
        let deadline = Deadline::at(Instant::now());
        let request = with(
            SubscribeRequest::builder(limits(4, 4), SECOND, QueuePolicy::DropOldest),
            &["second", "first"],
        )
        .deadline(deadline)
        .cancel(token.clone())
        .build()
        .expect("valid request");
        let names: Vec<&str> = request
            .items()
            .iter()
            .map(|tag| tag.id().as_str())
            .collect();
        assert_eq!(names, ["second", "first"], "caller order");
        assert_eq!(request.kind(), SECOND, "kind");
        assert_eq!(request.queue(), QueuePolicy::DropOldest, "policy");
        assert_eq!(request.deadline(), Some(deadline), "explicit deadline");
        token.cancel();
        assert!(
            request
                .cancel()
                .is_some_and(CancellationToken::is_cancelled),
            "the token is shared with the caller"
        );
        let plain = with(
            SubscribeRequest::builder(
                limits(4, 4),
                SubscriptionKind::Event,
                QueuePolicy::Backpressure,
            ),
            &["only"],
        )
        .build()
        .expect("valid request");
        assert_eq!(plain.deadline(), None, "no deadline by default");
        assert!(plain.cancel().is_none(), "no token by default");
        assert!(!plain.has_native_options());
    }

    #[test]
    fn native_parameters_follow_tag_identity_without_changing_items_or_local_queue_policy() {
        let parameters = SubscribeOptions::default()
            .with_sampling_interval(Duration::from_secs(1))
            .with_sampling_interval(Duration::ZERO)
            .with_server_queue_size(1)
            .with_server_queue_size(u32::MAX);
        let zero = SubscribeOptions::default().with_server_queue_size(0);
        let make = || {
            SubscribeRequest::builder(
                limits(4, 1),
                SubscriptionKind::ChangeOfState,
                QueuePolicy::DropOldest,
            )
        };
        let request = make()
            .tag(tag("b"))
            .tag_with_options(tag("d"), parameters.clone())
            .tag_with_options(tag("c"), SubscribeOptions::default())
            .tag_with_options(tag("a"), zero)
            .build()
            .expect("native options");
        assert!(request.has_native_options());
        assert_eq!(request.queue(), QueuePolicy::DropOldest);
        let items: &[Tag] = request.items();
        assert_eq!(
            items
                .iter()
                .map(|item| item.id().as_str())
                .collect::<Vec<_>>(),
            ["b", "d", "c", "a"],
        );
        let options = request.options(tag("d").id()).expect("tag d");
        assert_eq!(options.sampling_interval(), Some(Duration::ZERO));
        assert_eq!(options.server_queue_size(), Some(u32::MAX));
        let no_fields: &[String] = &[];
        assert_eq!(options.event_fields(), no_fields);
        let cloned = request.clone();
        assert_eq!(cloned.options(tag("d").id()), Some(&parameters));
        let explicit_zero = request.options(tag("a").id()).expect("tag a");
        assert_eq!(explicit_zero.sampling_interval(), None);
        assert_eq!(explicit_zero.server_queue_size(), Some(0));
        for id in ["b", "c", "unknown"] {
            assert!(request.options(tag(id).id()).is_none());
        }
        let defaults = make()
            .tag_with_options(tag("a"), SubscribeOptions::default())
            .build()
            .expect("defaults");
        assert!(!defaults.has_native_options());
    }

    #[test]
    fn native_parameters_share_the_request_item_and_duplicate_checks() {
        let make = || SubscribeRequest::builder(limits(2, 1), SECOND, QueuePolicy::DropOldest);
        let options = SubscribeOptions::default().with_sampling_interval(Duration::from_millis(1));
        let duplicate = make()
            .tag(tag("a"))
            .tag_with_options(tag("a"), options.clone())
            .tag(tag("b"))
            .build()
            .expect_err("same tag twice");
        assert_eq!(duplicate.kind(), ErrorKind::InvalidConfig);
        let overflow = make()
            .tag_with_options(tag("a"), options.clone())
            .tag(tag("b"))
            .tag_with_options(tag("c"), options)
            .build()
            .expect_err("three tags");
        assert_eq!(overflow.kind(), ErrorKind::ResourceLimit);
    }

    #[test]
    fn native_event_fields_are_ordered_unique_and_bounded_by_name_and_structure_size() {
        for name in ["", " name", "name ", "bad\0name", "\t"] {
            let error = SubscribeOptions::default()
                .with_event_field(name)
                .unwrap_err();
            assert_eq!(error.kind(), ErrorKind::InvalidConfig);
        }
        let mut options = SubscribeOptions::default()
            .with_event_field("Time")
            .unwrap()
            .with_event_field("Message")
            .unwrap()
            .with_event_field("time")
            .unwrap();
        assert_eq!(options.event_fields(), ["Time", "Message", "time"]);
        assert_eq!(options.server_queue_size(), None);
        let duplicate = options.clone().with_event_field("Time").unwrap_err();
        assert_eq!(duplicate.kind(), ErrorKind::InvalidConfig);
        let exact = "é".repeat(128);
        assert_eq!(exact.len(), TagId::MAX_BYTES);
        options = options.with_event_field(&exact).expect("exact byte limit");
        let oversized = options
            .clone()
            .with_event_field(&format!("{exact}x"))
            .unwrap_err();
        assert_eq!(oversized.kind(), ErrorKind::ResourceLimit);
        for index in options.event_fields().len()..PlcStruct::MAX_FIELDS {
            options = options.with_event_field(&format!("field{index}")).unwrap();
        }
        assert_eq!(options.event_fields().len(), PlcStruct::MAX_FIELDS);
        let too_many = options.with_event_field("overflow").unwrap_err();
        assert_eq!(too_many.kind(), ErrorKind::ResourceLimit);
    }

    #[test]
    fn native_event_fields_require_event_kind_and_share_the_request_byte_budget() {
        let limits = ResourceLimits::builder()
            .max_frame_bytes(8)
            .max_buffered_bytes(8)
            .build()
            .expect("tiny buffer");
        let make = |kind| SubscribeRequest::builder(limits, kind, QueuePolicy::Backpressure);
        let event = SubscribeOptions::default()
            .with_server_queue_size(3)
            .with_event_field("Id")
            .unwrap()
            .with_event_field("é")
            .unwrap();
        let exact = || {
            make(SubscriptionKind::Event)
                .tag_with_options(tag("first"), event.clone())
                .tag_with_options(tag("second"), event.clone())
        };
        let request = exact().build().expect("eight bytes");
        let options = request.options(tag("second").id()).expect("second tag");
        assert_eq!(options.event_fields(), ["Id", "é"]);
        assert_eq!(options.server_queue_size(), Some(3));
        let extra = SubscribeOptions::default().with_event_field("x").unwrap();
        let error = exact()
            .tag_with_options(tag("third"), extra)
            .tag(tag("first"))
            .build()
            .expect_err("field budget error sticks");
        assert_eq!(error.kind(), ErrorKind::ResourceLimit);
        for kind in [SECOND, SubscriptionKind::ChangeOfState] {
            let error = make(kind)
                .tag_with_options(tag("a"), event.clone())
                .build()
                .expect_err("event fields on a value subscription");
            assert_eq!(error.kind(), ErrorKind::InvalidConfig);
        }
    }

    #[test]
    fn empty_duplicate_and_over_budget_requests_are_rejected_with_the_first_error() {
        let empty = SubscribeRequest::builder(limits(2, 2), SECOND, QueuePolicy::DropOldest)
            .build()
            .expect_err("empty");
        assert_eq!(empty.kind(), ErrorKind::InvalidConfig, "empty request");
        let duplicate = with(
            SubscribeRequest::builder(limits(4, 4), SECOND, QueuePolicy::DropOldest),
            &["a", "a", "b", "c", "d", "e"],
        )
        .build()
        .expect_err("duplicate");
        assert_eq!(
            duplicate.kind(),
            ErrorKind::InvalidConfig,
            "the duplicate comes first and sticks"
        );
        let over = with(
            SubscribeRequest::builder(limits(2, 8), SECOND, QueuePolicy::DropOldest),
            &["a", "b", "c", "a"],
        )
        .build()
        .expect_err("over budget");
        assert_eq!(over.kind(), ErrorKind::ResourceLimit, "item budget");
    }

    #[test]
    fn a_zero_cyclic_interval_is_invalid_config() {
        let error = with(
            SubscribeRequest::builder(
                limits(2, 2),
                SubscriptionKind::Cyclic(Duration::ZERO),
                QueuePolicy::Backpressure,
            ),
            &["a"],
        )
        .build()
        .expect_err("zero interval");
        assert_eq!(error.kind(), ErrorKind::InvalidConfig, "zero interval");
    }

    // covers: SPEC mandatory-failure-cases / F6 queue exhaustion (G10: max_queued_events)
    #[test]
    fn coalescing_needs_room_for_one_event_per_tag() {
        let builder = || {
            SubscribeRequest::builder(
                limits(8, 2),
                SubscriptionKind::ChangeOfState,
                QueuePolicy::CoalesceLatest,
            )
        };
        let fits = with(builder(), &["a", "b"]).build().expect("two tags fit");
        assert_eq!(fits.items().len(), 2, "every tag has a slot");
        let error = with(builder(), &["a", "b", "c"])
            .build()
            .expect_err("three tags do not fit");
        assert_eq!(error.kind(), ErrorKind::ResourceLimit, "queue too small");
        let dropping = with(
            SubscribeRequest::builder(limits(8, 2), SECOND, QueuePolicy::DropOldest),
            &["a", "b", "c"],
        )
        .build()
        .expect("dropping counts its losses instead");
        assert_eq!(dropping.items().len(), 3, "accepted");
    }
}
