//! Drives the `opcua` connection string parser (`parse_config`, reached through the
//! `cfg(fuzzing)` entry point `stonecrab::opcua::fuzzing`) over arbitrary bytes.
//!
//! `parse_config` takes `&str` and the library never converts bytes lossily, so input that
//! is not valid UTF-8 contributes its longest valid prefix. The target asserts the
//! invariants: parsing never panics; a rejection is always `InvalidConfig` with a message
//! free of control characters that never repeats the authority or a parameter value (a
//! message is a fixed ASCII template without quotes plus, for an unknown key, the key
//! between quotes, shortened to its first characters and `...`; so the check requires the
//! quoted text to begin a key, and looks outside the quotes for non-ASCII authority and
//! value text, which no template holds); a success has the `opcua` scheme, a TCP endpoint
//! with a port, an endpoint URL that starts `opc.tcp://`, is within 4096 bytes and ends
//! with the path of the authority verbatim, one of the four supported policy names, a
//! secure policy only with a mode other than `NONE`, and a redacted display that is a
//! single clean line. (No `forbid(unsafe_code)` here: `fuzz_target!` expands to an `extern`
//! fn.)
#![no_main]

use libfuzzer_sys::fuzz_target;
use std::time::Duration;
use stonecrab::opcua::fuzzing::parse_config;
use stonecrab::{ConnectionUri, Endpoint, ErrorKind};

fn check(text: &str) {
    match parse_config(text) {
        Ok(parsed) => {
            assert_eq!(parsed.config.scheme(), "opcua");
            let Endpoint::Tcp { port, .. } = parsed.config.endpoint() else {
                panic!("a TCP endpoint");
            };
            assert_ne!(*port, 0);
            assert!(parsed.endpoint_url.starts_with("opc.tcp://"));
            assert!(parsed.endpoint_url.len() <= 4096);
            let uri = ConnectionUri::parse(text).expect("an accepted string is a valid URI");
            assert_eq!(uri.scheme(), "opcua");
            assert!(matches!(uri.transport(), None | Some("tcp")));
            if let Some((_address, path)) = uri.authority().split_once('/') {
                assert!(
                    parsed.endpoint_url.ends_with(&format!("/{path}")),
                    "the path is kept verbatim"
                );
            }
            assert!(
                [
                    "NONE",
                    "Basic256Sha256",
                    "Aes128_Sha256_RsaOaep",
                    "Aes256_Sha256_RsaPss"
                ]
                .contains(&parsed.security_policy)
            );
            assert!(["NONE", "SIGN", "SIGN_ENCRYPT"].contains(&parsed.message_security));
            assert!(
                parsed.security_policy == "NONE" || parsed.message_security != "NONE",
                "a secure policy signs or encrypts"
            );
            assert!(uri.options().iter().all(|(key, _value)| {
                key == "security-policy"
                    || key == "message-security"
                    || key == "request-timeout-ms"
                    || key == "handshake-timeout-ms"
                    || key == "session-timeout-ms"
                    || key == "channel-lifetime-ms"
                    || key == "min-channel-lifetime-ms"
                    || key == "browse-max-references-per-node"
                    || key == "browse-max-total-nodes"
                    || key == "browse-max-depth"
                    || key == "subscription-queue-size"
                    || key == "encoding.receive-buffer-size"
                    || key == "encoding.send-buffer-size"
                    || key == "encoding.max-message-size"
                    || key == "encoding.max-chunk-count"
                    || key == "access"
                    || key == "discovery"
                    || key == "allow-insecure-credentials"
                    || key == "endpoint-host"
                    || key == "endpoint-port"
                    || key == "server-certificate-file"
                    || key == "tls.keystore"
                    || key == "tls.keystore-type"
                    || key == "tls.trust-store"
                    || key == "tls.trust-store-type"
                    || key == "tls.verify"
            }));
            if let Some(path) = uri.option("tls.keystore") {
                assert!(!path.is_empty());
                assert!(!path.chars().any(char::is_control));
            }
            if let Some(kind) = uri.option("tls.keystore-type") {
                assert_eq!(kind, "pem");
            }
            if let Some(path) = uri.option("tls.trust-store") {
                assert!(!path.is_empty());
                assert!(!path.chars().any(char::is_control));
            }
            if let Some(kind) = uri.option("tls.trust-store-type") {
                assert!(["pem", "der"].contains(&kind));
            }
            if let Some(value) = uri.option("tls.verify") {
                assert!(["true", "false"].contains(&value));
            }
            if let Some(value) = uri.option("allow-insecure-credentials") {
                assert!(["true", "false"].contains(&value));
            }
            if let Some(access) = uri.option("access") {
                assert!(["read-only", "read-write"].contains(&access));
            }
            let discovery = uri.option("discovery").is_none_or(|value| match value {
                "true" => true,
                "false" => false,
                _ => panic!("an accepted discovery value is boolean"),
            });
            if !discovery && parsed.security_policy != "NONE" {
                assert!(
                    uri.option("server-certificate-file")
                        .is_some_and(|path| !path.is_empty())
                );
            }
            if let Some(value) = uri.option("endpoint-port") {
                assert!(value.bytes().all(|byte| byte.is_ascii_digit()));
                assert!(value.parse::<u16>().expect("valid port") > 0);
            }
            let timeout = uri
                .options()
                .iter()
                .find(|(key, _)| key == "request-timeout-ms")
                .map_or(Duration::from_secs(30), |(_, value)| {
                    assert!(value.bytes().all(|byte| byte.is_ascii_digit()));
                    let millis = value.parse::<u64>().expect("positive integer timeout");
                    assert!(millis > 0);
                    Duration::from_millis(millis)
                });
            assert_eq!(parsed.config.timeouts().request, timeout);
            for (key, default, actual) in [
                (
                    "handshake-timeout-ms",
                    60000,
                    parsed.config.timeouts().connect,
                ),
                ("session-timeout-ms", 120000, parsed.session_timeout),
            ] {
                let millis = uri.options().iter().find(|(name, _)| name == key).map_or(
                    default,
                    |(_, value)| {
                        assert!(value.bytes().all(|byte| byte.is_ascii_digit()));
                        value.parse::<u64>().expect("positive integer")
                    },
                );
                assert!(millis > 0);
                assert_eq!(actual, Duration::from_millis(millis));
            }
            for (key, default, actual) in [
                ("channel-lifetime-ms", 3_600_000, parsed.channel_lifetime),
                ("min-channel-lifetime-ms", 5000, parsed.min_channel_lifetime),
            ] {
                let millis = uri.option(key).map_or(default, |value| {
                    assert!(value.bytes().all(|byte| byte.is_ascii_digit()));
                    value.parse::<u32>().expect("UInt32 channel lifetime")
                });
                assert!(millis > 0);
                assert_eq!(actual, millis);
            }
            for (key, default, actual) in [
                ("browse-max-references-per-node", 65536, parsed.browse_max_references_per_node),
                ("browse-max-total-nodes", 1_000_000, parsed.browse_max_total_nodes),
                ("browse-max-depth", 64, parsed.browse_max_depth),
                ("subscription-queue-size", 1, parsed.subscription_queue_size),
            ] {
                let expected = uri.option(key).map_or(default, |value| {
                    assert!(value.bytes().all(|byte| byte.is_ascii_digit()));
                    value.parse::<u32>().expect("UInt32 option")
                });
                assert_eq!(actual, expected);
            }
            let receive = uri
                .options()
                .iter()
                .find(|(key, _)| key == "encoding.receive-buffer-size")
                .map_or(65535, |(_, value)| {
                    assert!(value.bytes().all(|byte| byte.is_ascii_digit()));
                    value.parse::<u32>().expect("valid receive buffer")
                });
            assert!((8192..=0x7FFF_FFFF).contains(&receive));
            assert_eq!(parsed.receive_buffer_size, receive);
            let shown = parsed.config.redacted_display();
            assert!(!shown.chars().any(char::is_control), "one clean line");
        }
        Err(error) => {
            assert_eq!(error.kind(), ErrorKind::InvalidConfig, "only InvalidConfig");
            let message = error.to_string();
            assert!(
                !message.chars().any(char::is_control),
                "no control characters"
            );
            // A key name may be echoed between quotes, shortened with "..."; the authority
            // and the values never are. Templates are ASCII without quotes, so a non-ASCII
            // part outside the quotes cannot appear unless it was echoed.
            if let Ok(uri) = ConnectionUri::parse(text) {
                let (outside, quoted) = match message.split_once('\'') {
                    Some((before, rest)) => match rest.rsplit_once('\'') {
                        Some((inside, after)) => (format!("{before}{after}"), Some(inside)),
                        None => (message.clone(), None),
                    },
                    None => (message.clone(), None),
                };
                if let Some(shown) = quoted {
                    let shown = shown.strip_suffix("...").unwrap_or(shown);
                    assert!(
                        uri.options()
                            .iter()
                            .any(|(key, _value)| key.starts_with(shown)),
                        "only a key, or its beginning, is quoted"
                    );
                }
                let values = uri.options().iter().map(|(_key, value)| value.as_str());
                for part in std::iter::once(uri.authority()).chain(values) {
                    assert!(
                        part.is_ascii() || !outside.contains(part),
                        "an error never repeats the authority or a value"
                    );
                }
            }
        }
    }
}

fuzz_target!(|input: &[u8]| {
    match std::str::from_utf8(input) {
        Ok(text) => check(text),
        Err(error) => {
            if let Some(prefix) = input.get(..error.valid_up_to())
                && let Ok(text) = std::str::from_utf8(prefix)
            {
                check(text);
            }
        }
    }
});
