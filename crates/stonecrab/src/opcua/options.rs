//! `OpcuaOptions`: the driver-owned connection parameters of the `opcua` scheme, and the
//! endpoint of its connection string.
//!
//! Options stay driver-owned. A key and a value
//! are read exactly: names are case-sensitive, and an error message names a key (shortened)
//! or a fixed reason, never a value, the host or the endpoint path.

//! # Compatibility: docs/parity/opcua.md#OPCUA-CFG-CHANNEL-LIFETIME
//! # Compatibility: docs/parity/opcua.md#OPCUA-CFG-MIN-CHANNEL-LIFETIME
//! # Compatibility: docs/parity/opcua.md#OPCUA-CFG-BROWSE-MAX-REFERENCES
//! # Compatibility: docs/parity/opcua.md#OPCUA-CFG-BROWSE-MAX-NODES
//! # Compatibility: docs/parity/opcua.md#OPCUA-CFG-BROWSE-MAX-DEPTH
//! # Compatibility: docs/parity/opcua.md#OPCUA-CFG-SUBSCRIPTION-QUEUE

use std::time::Duration;

use crate::{DriverOptions, Endpoint, ErrorKind, PlcError, Result};

/// `security-policy`.
const SECURITY_POLICY: &str = "security-policy";
/// `message-security`.
const MESSAGE_SECURITY: &str = "message-security";
/// The request deadline and header timeout hint in milliseconds.
const REQUEST_TIMEOUT: &str = "request-timeout-ms";
const HANDSHAKE_TIMEOUT: &str = "handshake-timeout-ms";
const SESSION_TIMEOUT: &str = "session-timeout-ms";
const CHANNEL_LIFETIME: &str = "channel-lifetime-ms";
const MIN_CHANNEL_LIFETIME: &str = "min-channel-lifetime-ms";
const BROWSE_REFERENCES: &str = "browse-max-references-per-node";
const BROWSE_NODES: &str = "browse-max-total-nodes";
const BROWSE_DEPTH: &str = "browse-max-depth";
const SUBSCRIPTION_QUEUE: &str = "subscription-queue-size";
/// The largest incoming chunk advertised by Hello.
const RECEIVE_BUFFER: &str = "encoding.receive-buffer-size";
const SEND_BUFFER: &str = "encoding.send-buffer-size";
const MAX_MESSAGE: &str = "encoding.max-message-size";
const MAX_CHUNKS: &str = "encoding.max-chunk-count";

/// The most key characters an error message repeats.
const KEY_ECHO_LIMIT: usize = 32;

/// The longest endpoint URL a Hello message may carry, in bytes (OPC UA Part 6).
const MAX_ENDPOINT_URL_BYTES: usize = 4096;

/// The three keys the framework fills from the connection string; upstream lists them as
/// parameters but a user never supplies them (`OPCUA-CFG-FRAMEWORK`).
const FRAMEWORK_KEYS: [&str; 3] = ["protocol-code", "transport-code", "transport-config"];

/// The name upstream gave `tls.verify` before its sense was reversed (`OPCUA-QUIRK-TLS-NAMES`).
const LEGACY_VERIFY: &str = "insecure-certificate-verification";

/// The OPC UA security policy of the secure channel (`security-policy`).
///
/// The two deprecated SHA-1 policies of upstream, `Basic128Rsa15` and `Basic256`, are
/// recognised by name and refused (decision E16), so no value stands for them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SecurityPolicy {
    /// `NONE`: no signing, no encryption.
    None,
    /// `Basic256Sha256`, the default.
    Basic256Sha256,
    /// `Aes128_Sha256_RsaOaep`.
    Aes128Sha256RsaOaep,
    /// `Aes256_Sha256_RsaPss`.
    Aes256Sha256RsaPss,
}

impl SecurityPolicy {
    /// The policy a name stands for, case-sensitive.
    fn from_name(name: &str) -> Result<Self> {
        match name {
            "NONE" => Ok(Self::None),
            "Basic256Sha256" => Ok(Self::Basic256Sha256),
            "Aes128_Sha256_RsaOaep" => Ok(Self::Aes128Sha256RsaOaep),
            "Aes256_Sha256_RsaPss" => Ok(Self::Aes256Sha256RsaPss),
            "Basic128Rsa15" | "Basic256" => Err(invalid(format!(
                "{SECURITY_POLICY} Basic128Rsa15 and Basic256 are deprecated SHA-1 policies and \
                 are not offered because SHA1withRSA signing is unavailable; use Basic256Sha256, Aes128_Sha256_RsaOaep or \
                 Aes256_Sha256_RsaPss"
            ))),
            _ => Err(invalid(format!(
                "{SECURITY_POLICY} must be NONE, Basic256Sha256, Aes128_Sha256_RsaOaep or \
                 Aes256_Sha256_RsaPss"
            ))),
        }
    }

    /// The name `security-policy` takes for this policy.
    #[cfg(any(test, fuzzing))]
    pub(super) const fn name(self) -> &'static str {
        match self {
            Self::None => "NONE",
            Self::Basic256Sha256 => "Basic256Sha256",
            Self::Aes128Sha256RsaOaep => "Aes128_Sha256_RsaOaep",
            Self::Aes256Sha256RsaPss => "Aes256_Sha256_RsaPss",
        }
    }

    /// Exact wire policy URI; endpoint selection never downgrades a policy.
    pub(super) const fn uri(self) -> &'static str {
        self.descriptor().uri
    }

    /// Whether the policy signs or encrypts, which is every policy but `NONE`.
    pub(super) const fn is_secure(self) -> bool {
        !matches!(self, Self::None)
    }
}

/// The message security mode of the secure channel (`message-security`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum MessageSecurity {
    /// `NONE`.
    None,
    /// `SIGN`.
    Sign,
    /// `SIGN_ENCRYPT`, the default.
    SignEncrypt,
}

impl MessageSecurity {
    /// The mode a name stands for, case-sensitive.
    fn from_name(name: &str) -> Result<Self> {
        match name {
            "NONE" => Ok(Self::None),
            "SIGN" => Ok(Self::Sign),
            "SIGN_ENCRYPT" => Ok(Self::SignEncrypt),
            _ => Err(invalid(format!(
                "{MESSAGE_SECURITY} must be NONE, SIGN or SIGN_ENCRYPT"
            ))),
        }
    }

    /// The name `message-security` takes for this mode.
    pub(super) const fn name(self) -> &'static str {
        match self {
            Self::None => "NONE",
            Self::Sign => "SIGN",
            Self::SignEncrypt => "SIGN_ENCRYPT",
        }
    }
}

/// Explicit file format of the server trust store.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CertificateFormat {
    Pem,
    Der,
}

/// The connection parameters of the `opcua` driver, parsed and validated.
///
/// `parse_config` reads them from the connection string and stores them in the
/// `ConnectionConfig` through `ConnectionConfigBuilder::driver_options`; `connect` reads them
/// back with `ConnectionConfig::driver_options_as`. A key the connection string does not
/// name keeps its default.
///
/// | Field | Source | Default |
/// | --- | --- | --- |
/// | `endpoint_url` | the authority: `opc.tcp://host:port` and the path | none, the port is required |
/// | `security_policy` | `security-policy` | `Basic256Sha256` |
/// | `message_security` | `message-security` | `SIGN_ENCRYPT` |
/// | `handshake_timeout` | `handshake-timeout-ms` | 60000 ms |
/// | `session_timeout` | `session-timeout-ms` | 120000 ms |
/// | `channel_lifetime` | `channel-lifetime-ms` | 3600000 ms |
/// | `min_channel_lifetime` | `min-channel-lifetime-ms` | 5000 ms |
/// | `discovery` | `discovery` | true (secure-connect execution in S106) |
/// | `endpoint_host` | `endpoint-host` | none (an additional advertised host match) |
/// | `endpoint_port` | `endpoint-port` | none (an additional advertised port match) |
/// | `server_certificate_file` | `server-certificate-file` | none (required bootstrap for secure policies) |
/// | `keystore` | `tls.keystore` | none (required for secure policies) |
/// | `verify` | `tls.verify` | true |
/// | `trust_store` | `tls.trust-store` | none |
/// | `trust_store_type` | `tls.trust-store-type` | pem (or explicit der) |
/// | `request_timeout` | `request-timeout-ms` | 30000 ms |
/// | `receive_buffer_size` | `encoding.receive-buffer-size` | 65535 bytes |
/// | `send_buffer_size` | `encoding.send-buffer-size` | 65535 bytes |
/// | `max_message_size` | `encoding.max-message-size` | 2097152 body bytes |
/// | `max_chunk_count` | `encoding.max-chunk-count` | 64 |
///
/// `message_security` is the mode as configured. With policy `NONE` the channel ignores it
/// (`OPCUA-MODE-POLICY-NONE`, slice S90); a secure policy with mode `NONE` is refused here.
///
/// Its `Debug` output carries no secret: it holds none. It does show the endpoint path, as
/// every connection string text does, so a path must not carry one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct OpcuaOptions {
    /// The URL Hello carries and endpoint matching starts from: `opc.tcp://host:port` and the
    /// path of the connection string, verbatim.
    pub(super) endpoint_url: String,
    /// The security policy (`security-policy`).
    pub(super) security_policy: SecurityPolicy,
    /// The message security mode (`message-security`).
    pub(super) message_security: MessageSecurity,
    /// Discovery primitives are configured here; secure-connect wiring is S106.
    pub(super) discovery: bool,
    /// Explicit opt-in for plain username tokens; the selected token must also be None.
    pub(super) allow_insecure_credentials: bool,
    pub(super) access: crate::AccessPolicy,
    pub(super) endpoint_host: Option<String>,
    pub(super) endpoint_port: Option<u16>,
    /// Bootstrap server certificate, also the pin unless a higher-priority strategy is set.
    pub(super) server_certificate_file: Option<String>,
    /// PEM certificate chain, leaf first, and an unencrypted RSA PKCS#8 private key.
    pub(super) keystore: Option<String>,
    pub(super) verify: bool,
    pub(super) trust_store: Option<String>,
    pub(super) trust_store_type: CertificateFormat,
    /// `request-timeout-ms`, shared with `Timeouts.request`.
    pub(super) request_timeout: Duration,
    pub(super) handshake_timeout: Duration,
    pub(super) session_timeout: Duration,
    pub(super) channel_lifetime: u32,
    pub(super) min_channel_lifetime: u32,
    pub(super) browse_max_references_per_node: u32,
    pub(super) browse_max_total_nodes: u32,
    pub(super) browse_max_depth: u32,
    pub(super) subscription_queue_size: u32,
    /// The configured receive ceiling before applying `ResourceLimits`.
    pub(super) receive_buffer_size: u32,
    pub(super) send_buffer_size: u32,
    pub(super) max_message_size: u32,
    pub(super) max_chunk_count: u32,
}

impl DriverOptions for OpcuaOptions {}

#[cfg(test)]
mod browse_tests {
    use super::*;

    #[test]
    fn opcua_config_subscription_queue_size_default_is_1() {
        let parse = |parameters: &[(String, String)]| {
            OpcuaOptions::from_parameters("opc.tcp://fake:4840".to_owned(), parameters).unwrap()
        };
        assert_eq!(parse(&[]).subscription_queue_size, 1);
        for size in [0, 1, 2, u32::MAX] {
            let options = parse(&[(SUBSCRIPTION_QUEUE.to_owned(), size.to_string())]);
            assert_eq!(options.subscription_queue_size, size);
            assert_eq!(options.browse_max_depth, 64);
        }
    }

    #[test]
    fn opcua_config_subscription_queue_size_rejects_values_outside_uint32() {
        for value in ["", "-1", "+1", "4294967296", " 1", "1.0"] {
            let error = OpcuaOptions::from_parameters(
                "opc.tcp://fake:4840".to_owned(),
                &[(SUBSCRIPTION_QUEUE.to_owned(), value.to_owned())],
            )
            .unwrap_err();
            assert_eq!(error.kind(), ErrorKind::InvalidConfig);
            assert!(error.to_string().contains(SUBSCRIPTION_QUEUE));
        }
    }

    #[test]
    fn opcua_browse_limits_accept_zero_and_uint32_without_affecting_other_numeric_options() {
        let defaults =
            OpcuaOptions::from_parameters("opc.tcp://fake:4840".to_owned(), &[]).unwrap();
        assert_eq!(
            (
                defaults.browse_max_references_per_node,
                defaults.browse_max_total_nodes,
                defaults.browse_max_depth
            ),
            (65536, 1_000_000, 64)
        );
        for key in [BROWSE_REFERENCES, BROWSE_NODES, BROWSE_DEPTH] {
            for value in ["0", "1", "4294967295"] {
                let options = OpcuaOptions::from_parameters(
                    "opc.tcp://fake:4840".to_owned(),
                    &[(key.to_owned(), value.to_owned())],
                )
                .unwrap();
                let actual = match key {
                    BROWSE_REFERENCES => options.browse_max_references_per_node,
                    BROWSE_NODES => options.browse_max_total_nodes,
                    _ => options.browse_max_depth,
                };
                assert_eq!(actual, value.parse::<u32>().unwrap());
            }
            for value in ["", "-1", "+1", "4294967296", " 1", "1.0"] {
                assert_eq!(
                    OpcuaOptions::from_parameters(
                        "opc.tcp://fake:4840".to_owned(),
                        &[(key.to_owned(), value.to_owned())]
                    )
                    .unwrap_err()
                    .kind(),
                    ErrorKind::InvalidConfig
                );
            }
        }
    }
}

impl OpcuaOptions {
    /// Read the query parameters of a connection string for the endpoint `endpoint_url`.
    ///
    /// The core grammar has already refused duplicate and empty keys, so each key appears
    /// once. The policy, message security, request timeout and receive-buffer options are
    /// accepted. This refuses the keys the framework fills, credentials a URI must not carry and the
    /// upstream names that later slices implement or that have gone.
    pub(super) fn from_parameters(
        endpoint_url: String,
        parameters: &[(String, String)],
    ) -> Result<Self> {
        let mut discovery = true;
        let mut allow_insecure_credentials = false;
        let mut access = crate::AccessPolicy::ReadOnly;
        let mut endpoint_host = None;
        let mut endpoint_port = None;
        let mut server_certificate_file = None;
        let mut keystore = None;
        let mut verify = true;
        let mut trust_store = None;
        let mut trust_store_type = CertificateFormat::Pem;
        let mut security_policy = SecurityPolicy::Basic256Sha256;
        let mut message_security = MessageSecurity::SignEncrypt;
        let mut request_timeout = Duration::from_secs(30);
        let mut handshake_timeout = Duration::from_secs(60);
        let mut session_timeout = Duration::from_secs(120);
        let mut channel_lifetime = 3_600_000;
        let mut min_channel_lifetime = 5000;
        let mut browse_max_references_per_node = 65536;
        let mut browse_max_total_nodes = 1_000_000;
        let mut browse_max_depth = 64;
        let mut subscription_queue_size = 1;
        let mut receive_buffer_size = 65535;
        let mut send_buffer_size = 65535;
        let mut max_message_size = 2_097_152;
        let mut max_chunk_count = 64;
        for (key, value) in parameters {
            match key.as_str() {
                "access" => {
                    access = match value.as_str() {
                        "read-only" => crate::AccessPolicy::ReadOnly,
                        "read-write" => crate::AccessPolicy::ReadWrite,
                        _ => return Err(invalid("access must be read-only or read-write")),
                    }
                }
                "discovery" => discovery = boolean(key, value)?,
                "allow-insecure-credentials" => allow_insecure_credentials = boolean(key, value)?,
                "endpoint-host" => {
                    let host = value
                        .strip_prefix('[')
                        .and_then(|v| v.strip_suffix(']'))
                        .unwrap_or(value);
                    if !is_name(value) && host.parse::<std::net::Ipv6Addr>().is_err() {
                        return Err(invalid("endpoint-host must be a host name or IP address"));
                    }
                    endpoint_host = Some(host.to_owned());
                }
                "endpoint-port" => endpoint_port = Some(parse_port(value)?),
                "server-certificate-file" => {
                    if value.is_empty() || value.chars().any(char::is_control) {
                        return Err(invalid(
                            "server-certificate-file must be a nonempty file path",
                        ));
                    }
                    server_certificate_file = Some(value.clone());
                }
                "tls.keystore" => {
                    if value.is_empty() || value.chars().any(char::is_control) {
                        return Err(invalid("tls.keystore must be a nonempty file path"));
                    }
                    keystore = Some(value.clone());
                }
                "tls.keystore-type" => {
                    if value != "pem" {
                        return Err(invalid(
                            "tls.keystore-type must be pem; PKCS#12 and JVM key stores are not offered",
                        ));
                    }
                }
                "tls.keystore-password" => {
                    return Err(invalid(
                        "tls.keystore-password is not offered; use an unencrypted RSA PKCS#8 key in PEM",
                    ));
                }
                "tls.verify" => verify = boolean(key, value)?,
                "tls.trust-store" => {
                    if value.is_empty() || value.chars().any(char::is_control) {
                        return Err(invalid("tls.trust-store must be a nonempty file path"));
                    }
                    trust_store = Some(value.clone());
                }
                "tls.trust-store-type" => {
                    trust_store_type = match value.as_str() {
                        "pem" => CertificateFormat::Pem,
                        "der" => CertificateFormat::Der,
                        _ => {
                            return Err(invalid(
                                "tls.trust-store-type must be pem or der; PKCS#12 and JVM stores are not offered",
                            ));
                        }
                    };
                }
                "tls.trust-store-password" => {
                    return Err(invalid(
                        "tls.trust-store-password is not offered; use PEM or DER certificates without a password",
                    ));
                }
                SECURITY_POLICY => security_policy = SecurityPolicy::from_name(value)?,
                MESSAGE_SECURITY => message_security = MessageSecurity::from_name(value)?,
                REQUEST_TIMEOUT | HANDSHAKE_TIMEOUT | SESSION_TIMEOUT => {
                    let millis = value.parse::<u64>().ok().filter(|millis| *millis > 0);
                    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
                        return Err(invalid(format!("{key} must be a positive integer")));
                    }
                    let duration = Duration::from_millis(
                        millis
                            .ok_or_else(|| invalid(format!("{key} must be a positive integer")))?,
                    );
                    match key.as_str() {
                        HANDSHAKE_TIMEOUT => handshake_timeout = duration,
                        SESSION_TIMEOUT => session_timeout = duration,
                        _ => request_timeout = duration,
                    }
                }
                RECEIVE_BUFFER | SEND_BUFFER | MAX_MESSAGE | MAX_CHUNKS | CHANNEL_LIFETIME
                | MIN_CHANNEL_LIFETIME | BROWSE_REFERENCES | BROWSE_NODES | BROWSE_DEPTH
                | SUBSCRIPTION_QUEUE => {
                    let (minimum, maximum) = if matches!(key.as_str(), RECEIVE_BUFFER | SEND_BUFFER)
                    {
                        (8192, 0x7FFF_FFFF)
                    } else if matches!(
                        key.as_str(),
                        BROWSE_REFERENCES | BROWSE_NODES | BROWSE_DEPTH | SUBSCRIPTION_QUEUE
                    ) {
                        (0, u32::MAX)
                    } else {
                        (1, u32::MAX)
                    };
                    let parsed = value
                        .parse::<u32>()
                        .ok()
                        .filter(|size| (minimum..=maximum).contains(size));
                    let size = parsed
                        .filter(|_size| value.bytes().all(|byte| byte.is_ascii_digit()))
                        .ok_or_else(|| {
                            invalid(format!(
                                "{key} must be an integer from {minimum} through {maximum}"
                            ))
                        })?;
                    match key.as_str() {
                        RECEIVE_BUFFER => receive_buffer_size = size,
                        SEND_BUFFER => send_buffer_size = size,
                        MAX_MESSAGE => max_message_size = size,
                        CHANNEL_LIFETIME => channel_lifetime = size,
                        MIN_CHANNEL_LIFETIME => min_channel_lifetime = size,
                        BROWSE_REFERENCES => browse_max_references_per_node = size,
                        BROWSE_NODES => browse_max_total_nodes = size,
                        BROWSE_DEPTH => browse_max_depth = size,
                        SUBSCRIPTION_QUEUE => subscription_queue_size = size,
                        _ => max_chunk_count = size,
                    }
                }
                other => return Err(unknown_key(other)),
            }
        }
        if security_policy.is_secure() && message_security == MessageSecurity::None {
            return Err(invalid(format!(
                "{MESSAGE_SECURITY}=NONE needs {SECURITY_POLICY}=NONE: a secure policy signs \
                 or encrypts"
            )));
        }
        if !discovery && security_policy.is_secure() && server_certificate_file.is_none() {
            return Err(invalid(
                "discovery=false with a secure policy requires server-certificate-file",
            ));
        }
        Ok(Self {
            endpoint_url,
            security_policy,
            message_security,
            discovery,
            allow_insecure_credentials,
            access,
            endpoint_host,
            endpoint_port,
            server_certificate_file,
            keystore,
            verify,
            trust_store,
            trust_store_type,
            request_timeout,
            handshake_timeout,
            session_timeout,
            channel_lifetime,
            min_channel_lifetime,
            browse_max_references_per_node,
            browse_max_total_nodes,
            browse_max_depth,
            subscription_queue_size,
            receive_buffer_size,
            send_buffer_size,
            max_message_size,
            max_chunk_count,
        })
    }
}

/// The endpoint a `host:port[/path]` authority names, and the endpoint URL Hello carries.
///
/// The host is a name, an IPv4 address or an IPv6 address in brackets. The port is required:
/// upstream defines no default and a defaulted port hides a typo (decision E22). The path is
/// everything from the first `/`, kept verbatim.
pub(super) fn endpoint(authority: &str) -> Result<(Endpoint, String)> {
    let (host, port, path) = authority_parts(authority)?;
    let endpoint = Endpoint::Tcp {
        host: host.to_owned(),
        port,
    };
    let path = path.map_or_else(String::new, |rest| format!("/{rest}"));
    let url = format!("opc.tcp://{endpoint}{path}");
    Ok((endpoint, url))
}

/// Shared checked authority grammar for configured and advertised URLs.
pub(super) fn authority_parts(authority: &str) -> Result<(&str, u16, Option<&str>)> {
    if authority.len().saturating_add("opc.tcp://".len()) > MAX_ENDPOINT_URL_BYTES {
        return Err(invalid("the endpoint URL is longer than 4096 bytes"));
    }
    let (address, path) = match authority.split_once('/') {
        Some((address, rest)) => (address, Some(rest)),
        None => (authority, None),
    };
    let (host, port) = if let Some(bracketed) = address.strip_prefix('[') {
        let Some((host, rest)) = bracketed.split_once(']') else {
            return Err(invalid("an IPv6 host in brackets needs a closing bracket"));
        };
        if host.parse::<std::net::Ipv6Addr>().is_err() {
            return Err(invalid("the bracketed host is not an IPv6 address"));
        }
        let Some(port) = rest.strip_prefix(':') else {
            return Err(if rest.is_empty() {
                missing_port()
            } else {
                invalid("only a port may follow the bracketed host")
            });
        };
        (host, port)
    } else {
        let Some((host, port)) = address.split_once(':') else {
            return Err(missing_port());
        };
        if !is_name(host) {
            return Err(invalid(
                "the host is empty or not a name or IPv4 address (IPv6 needs brackets)",
            ));
        }
        (host, port)
    };
    Ok((host, parse_port(port)?, path))
}

/// The refusal of an authority without a port.
fn missing_port() -> PlcError {
    invalid("the port is required, as in opcua://host:port: there is no default port")
}

/// A port: decimal digits only, 1 to 65535.
fn parse_port(text: &str) -> Result<u16> {
    let digits = !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    match text.parse::<u16>() {
        Ok(port) if digits && port != 0 => Ok(port),
        _ => Err(invalid("the port is a whole number from 1 to 65535")),
    }
}

/// A host name or IPv4 address: ASCII letters, digits and `-`, `_`, `.`; not empty.
fn is_name(host: &str) -> bool {
    host.bytes().any(|byte| byte.is_ascii_alphanumeric())
        && host
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

/// The refusal of a key the driver does not know; the key is shortened, nothing else of the
/// connection string is repeated.
fn unknown_key(key: &str) -> PlcError {
    let mut chars = key.chars();
    let mut shown: String = chars.by_ref().take(KEY_ECHO_LIMIT).collect();
    if chars.next().is_some() {
        shown.push_str("...");
    }
    let hint = if FRAMEWORK_KEYS.contains(&key) {
        " (the scheme, transport and authority of the connection string set it)"
    } else if key == "username" || key == "password" {
        " (credentials never travel in the connection string; pass Credentials)"
    } else if key == LEGACY_VERIFY {
        " (the old upstream name; tls.verify replaced it with the opposite sense)"
    } else {
        ""
    };
    invalid(format!(
        "unknown connection parameter '{shown}'{hint}; supported parameters include {SECURITY_POLICY} \
         and {MESSAGE_SECURITY}"
    ))
}

fn boolean(key: &str, value: &str) -> Result<bool> {
    match value {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err(invalid(format!("{key} must be true or false"))),
    }
}

fn invalid(message: impl Into<String>) -> PlcError {
    PlcError::new(ErrorKind::InvalidConfig, message.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    const URL: &str = "opc.tcp://host:4840";

    fn parse(pairs: &[(&str, &str)]) -> Result<OpcuaOptions> {
        let owned: Vec<(String, String)> = pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect();
        OpcuaOptions::from_parameters(URL.to_owned(), &owned)
    }

    fn options(pairs: &[(&str, &str)]) -> OpcuaOptions {
        parse(pairs).expect("valid parameters")
    }

    fn refusal(pairs: &[(&str, &str)]) -> PlcError {
        parse(pairs).expect_err("the parameters must be refused")
    }

    fn refused(authority: &str) -> String {
        let error = endpoint(authority).expect_err("the authority must be refused");
        assert_eq!(error.kind(), ErrorKind::InvalidConfig, "{authority}");
        error.to_string()
    }

    // covers: OPCUA-CFG-SECURITY-POLICY the default policy is Basic256Sha256 with SIGN_ENCRYPT
    #[test]
    fn opcua_config_security_policy_default_is_basic256sha256() {
        let defaults = options(&[]);
        assert_eq!(defaults.security_policy, SecurityPolicy::Basic256Sha256);
        assert_eq!(defaults.message_security, MessageSecurity::SignEncrypt);
        assert_eq!(defaults.endpoint_url, URL);
        assert!(defaults.security_policy.is_secure());
    }

    #[test]
    fn opcua_config_security_policy_parses_the_four_supported_names() {
        for (name, expected) in [
            ("NONE", SecurityPolicy::None),
            ("Basic256Sha256", SecurityPolicy::Basic256Sha256),
            ("Aes128_Sha256_RsaOaep", SecurityPolicy::Aes128Sha256RsaOaep),
            ("Aes256_Sha256_RsaPss", SecurityPolicy::Aes256Sha256RsaPss),
        ] {
            let parsed = options(&[(SECURITY_POLICY, name), (MESSAGE_SECURITY, "SIGN")]);
            assert_eq!(parsed.security_policy, expected, "{name}");
            assert_eq!(expected.name(), name, "the name round-trips");
            assert_eq!(expected.is_secure(), name != "NONE", "{name}");
        }
    }

    // covers: OPCUA-POLICY-BASIC128RSA15 / OPCUA-POLICY-BASIC256 refused with the reason
    #[test]
    fn opcua_basic128rsa15_is_refused_as_deprecated() {
        let error = refusal(&[(SECURITY_POLICY, "Basic128Rsa15")]);
        assert_eq!(error.kind(), ErrorKind::InvalidConfig);
        assert!(error.to_string().contains("deprecated"), "{error}");
        assert!(
            error
                .to_string()
                .contains("SHA1withRSA signing is unavailable")
        );
    }

    #[test]
    fn opcua_basic256_is_refused_as_deprecated() {
        let error = refusal(&[(SECURITY_POLICY, "Basic256")]);
        assert_eq!(error.kind(), ErrorKind::InvalidConfig);
        assert!(error.to_string().contains("deprecated"), "{error}");
        assert!(
            error
                .to_string()
                .contains("SHA1withRSA signing is unavailable")
        );
    }

    #[test]
    fn opcua_config_security_policy_unknown_name_is_invalid_config() {
        for value in [
            "",
            "none",
            "None",
            "basic256sha256",
            "BASIC256SHA256",
            "Basic256Sha256 ",
            "Aes128Sha256RsaOaep",
            "Aes256_Sha256_RsaPss2",
            "http://opcfoundation.org/UA/SecurityPolicy#None",
        ] {
            let error = refusal(&[(SECURITY_POLICY, value)]);
            assert_eq!(error.kind(), ErrorKind::InvalidConfig, "{value:?}");
            assert!(
                error.to_string().contains(SECURITY_POLICY),
                "names the key: {error}"
            );
            assert!(
                !error.to_string().contains("deprecated"),
                "only the two SHA-1 names are deprecated: {error}"
            );
        }
    }

    // covers: OPCUA-POLICY-ECC an ECC policy is an unknown name
    #[test]
    fn opcua_config_security_policy_ecc_name_is_invalid_config() {
        for value in [
            "ECC_nistP256",
            "ECC_nistP384",
            "ECC_brainpoolP256r1",
            "ECC_curve25519",
        ] {
            let error = refusal(&[(SECURITY_POLICY, value)]);
            assert_eq!(error.kind(), ErrorKind::InvalidConfig, "{value}");
        }
    }

    // covers: OPCUA-CFG-MESSAGE-SECURITY the three names and the default
    #[test]
    fn opcua_config_message_security_default_is_sign_encrypt() {
        assert_eq!(options(&[]).message_security, MessageSecurity::SignEncrypt);
        assert_eq!(
            options(&[(SECURITY_POLICY, "NONE")]).message_security,
            MessageSecurity::SignEncrypt,
            "policy NONE keeps the configured mode (the channel ignores it)"
        );
    }

    #[test]
    fn opcua_config_message_security_accepts_the_three_names() {
        for (name, expected, with_secure_policy) in [
            ("NONE", MessageSecurity::None, false),
            ("SIGN", MessageSecurity::Sign, true),
            ("SIGN_ENCRYPT", MessageSecurity::SignEncrypt, true),
        ] {
            assert_eq!(expected.name(), name, "the name round-trips");
            let none = options(&[(SECURITY_POLICY, "NONE"), (MESSAGE_SECURITY, name)]);
            assert_eq!(none.message_security, expected, "{name} with policy NONE");
            if with_secure_policy {
                let secure = options(&[(MESSAGE_SECURITY, name)]);
                assert_eq!(secure.message_security, expected, "{name} with the default");
            }
        }
    }

    #[test]
    fn opcua_config_message_security_unknown_name_is_invalid_config() {
        for value in [
            "",
            "sign",
            "Sign",
            "SIGN-ENCRYPT",
            "SIGNANDENCRYPT",
            "ENCRYPT",
        ] {
            let error = refusal(&[(MESSAGE_SECURITY, value)]);
            assert_eq!(error.kind(), ErrorKind::InvalidConfig, "{value:?}");
            assert!(
                error.to_string().contains(MESSAGE_SECURITY),
                "names the key: {error}"
            );
        }
    }

    // covers: OPCUA-CFG-MESSAGE-SECURITY / OPCUA-DIV-SECURE-MODE-NONE a secure policy with message-security NONE is refused
    #[test]
    fn opcua_a_secure_policy_with_message_security_none_is_invalid_config() {
        for policy in [
            "Basic256Sha256",
            "Aes128_Sha256_RsaOaep",
            "Aes256_Sha256_RsaPss",
        ] {
            let error = refusal(&[(SECURITY_POLICY, policy), (MESSAGE_SECURITY, "NONE")]);
            assert_eq!(error.kind(), ErrorKind::InvalidConfig, "{policy}");
            assert!(error.to_string().contains(MESSAGE_SECURITY), "{error}");
        }
        let defaulted = refusal(&[(MESSAGE_SECURITY, "NONE")]);
        assert_eq!(
            defaulted.kind(),
            ErrorKind::InvalidConfig,
            "the default policy is secure"
        );
        let reversed = refusal(&[
            (MESSAGE_SECURITY, "NONE"),
            (SECURITY_POLICY, "Basic256Sha256"),
        ]);
        assert_eq!(
            reversed.kind(),
            ErrorKind::InvalidConfig,
            "key order does not matter"
        );
        assert_eq!(
            options(&[(SECURITY_POLICY, "NONE"), (MESSAGE_SECURITY, "NONE")]).security_policy,
            SecurityPolicy::None,
            "policy NONE with mode NONE is the unprotected channel"
        );
    }

    // covers: OPCUA-CFG-FRAMEWORK the framework fills these, a user cannot
    #[test]
    fn opcua_config_framework_keys_are_not_user_options() {
        for key in ["protocol-code", "transport-code", "transport-config"] {
            let error = refusal(&[(key, "opcua")]);
            assert_eq!(error.kind(), ErrorKind::InvalidConfig, "{key}");
            assert!(error.to_string().contains(&format!("'{key}'")), "{error}");
            assert!(
                error.to_string().contains("connection string set it"),
                "the hint says where the value comes from: {error}"
            );
        }
    }

    // covers: OPCUA-CFG-UNKNOWN / OPCUA-DIV-UNKNOWN-KEYS unknown keys are rejected
    #[test]
    fn opcua_config_unknown_key_is_rejected() {
        let error = refusal(&[("surprise", "1")]);
        assert_eq!(error.kind(), ErrorKind::InvalidConfig);
        assert!(error.to_string().contains("'surprise'"), "{error}");
        assert!(
            error
                .to_string()
                .contains("security-policy and message-security"),
            "lists the parameters: {error}"
        );
        let after_a_known_key = refusal(&[(SECURITY_POLICY, "NONE"), ("surprise", "1")]);
        assert_eq!(after_a_known_key.kind(), ErrorKind::InvalidConfig);
        assert!(
            after_a_known_key.to_string().contains("'surprise'"),
            "{after_a_known_key}"
        );
        for message in [error.to_string(), after_a_known_key.to_string()] {
            assert!(
                !message.contains("deprecated") && !message.contains("credentials"),
                "a plain unknown key gets no hint: {message}"
            );
        }
    }

    // covers: OPCUA-TRANSPORT-ALLOW-UNSUPPORTED / OPCUA-CFG-GENERATED-KEY-SIZE deferred options
    #[test]
    fn opcua_config_allow_unsupported_transport_is_rejected() {
        let error = refusal(&[("allow-unsupported-transport", "true")]);
        assert_eq!(error.kind(), ErrorKind::InvalidConfig);
        assert!(
            error.to_string().contains("'allow-unsupported-transport'"),
            "{error}"
        );
    }

    #[test]
    fn opcua_config_generated_key_size_is_an_unknown_key() {
        let error = refusal(&[("generated-key-size", "2048")]);
        assert_eq!(error.kind(), ErrorKind::InvalidConfig);
        assert!(
            error.to_string().contains("'generated-key-size'"),
            "{error}"
        );
    }

    #[test]
    fn opcua_config_misspelt_security_policy_key_is_rejected() {
        for key in [
            "security_policy",
            "securitypolicy",
            "Security-Policy",
            "security-policies",
            "message_security",
            "messagesecurity",
            "Message-Security",
        ] {
            let error = refusal(&[(key, "NONE")]);
            assert_eq!(error.kind(), ErrorKind::InvalidConfig, "{key}");
            assert!(error.to_string().contains(&format!("'{key}'")), "{error}");
        }
    }

    // covers: OPCUA-QUIRK-TLS-NAMES the reversed-sense legacy name stays unknown
    #[test]
    fn opcua_config_insecure_certificate_verification_is_an_unknown_key() {
        let error = refusal(&[(LEGACY_VERIFY, "true")]);
        assert_eq!(error.kind(), ErrorKind::InvalidConfig);
        assert!(error.to_string().contains("opposite sense"), "{error}");
        assert_eq!(
            error.to_string().matches('\'').count(),
            2,
            "only the key is quoted, so a reader can tell it from the text around it: {error}"
        );
    }

    // covers: OPCUA-CFG-KEYSTORE-TYPE
    #[test]
    fn opcua_config_keystore_type_pkcs12_is_invalid_config() {
        assert_eq!(options(&[]).keystore, None);
        assert_eq!(
            options(&[("tls.keystore", "client.pem")])
                .keystore
                .as_deref(),
            Some("client.pem")
        );
        assert_eq!(
            options(&[("tls.keystore-type", "pem"), ("tls.keystore", "client.pem")]),
            options(&[("tls.keystore", "client.pem")])
        );
        for value in ["pkcs12", "jks", "der", "PEM", "", "sensitive-value"] {
            let error = refusal(&[("tls.keystore-type", value)]);
            assert_eq!(error.kind(), ErrorKind::InvalidConfig);
            assert!(error.to_string().contains("must be pem"));
            assert!(!error.to_string().contains("sensitive-value"));
        }
    }

    #[test]
    fn opcua_config_keystore_password_and_invalid_paths_are_rejected() {
        for value in ["", "sensitive-password"] {
            let error = refusal(&[("tls.keystore-password", value)]);
            assert_eq!(error.kind(), ErrorKind::InvalidConfig);
            assert!(error.to_string().contains("unencrypted RSA PKCS#8"));
            assert!(!error.to_string().contains("sensitive-password"));
        }
        for value in ["", "sensitive\0path", "sensitive\npath"] {
            let error = refusal(&[("tls.keystore", value)]);
            assert!(error.to_string().contains("nonempty file path"));
            assert!(!error.to_string().contains("sensitive"));
        }
    }

    #[test]
    fn opcua_config_tls_verify_default_is_true() {
        assert!(options(&[]).verify);
        assert!(!options(&[("tls.verify", "false")]).verify);
        assert!(options(&[("tls.verify", "true")]).verify);
        for value in ["", "TRUE", "0", "sensitive"] {
            let error = refusal(&[("tls.verify", value)]);
            assert_eq!(error.kind(), ErrorKind::InvalidConfig);
            assert!(error.to_string().contains("tls.verify"));
            assert!(!error.to_string().contains("sensitive"));
        }
    }

    #[test]
    fn opcua_config_trust_store_type_pkcs12_is_invalid_config() {
        let default = options(&[]);
        assert_eq!(default.trust_store, None);
        assert_eq!(default.trust_store_type, CertificateFormat::Pem);
        for (format, expected) in [
            ("pem", CertificateFormat::Pem),
            ("der", CertificateFormat::Der),
        ] {
            let chosen = options(&[
                ("tls.trust-store", "public-certificates"),
                ("tls.trust-store-type", format),
            ]);
            assert_eq!(chosen.trust_store.as_deref(), Some("public-certificates"));
            assert_eq!(chosen.trust_store_type, expected);
        }
        for value in [
            "pkcs12",
            "jks",
            "pkcs11",
            "dks",
            "jceks",
            "PEM",
            "",
            "sensitive",
        ] {
            let error = refusal(&[("tls.trust-store-type", value)]);
            assert_eq!(error.kind(), ErrorKind::InvalidConfig);
            assert!(error.to_string().contains("must be pem or der"));
            assert!(!error.to_string().contains("sensitive"));
        }
    }

    #[test]
    fn opcua_config_trust_store_password_is_invalid_config() {
        for value in ["", "sensitive-password"] {
            let error = refusal(&[("tls.trust-store-password", value)]);
            assert_eq!(error.kind(), ErrorKind::InvalidConfig);
            assert!(error.to_string().contains("without a password"));
            assert!(!error.to_string().contains("sensitive-password"));
        }
        for value in ["", "sensitive\npath", "sensitive\0path"] {
            let error = refusal(&[("tls.trust-store", value)]);
            assert_eq!(error.kind(), ErrorKind::InvalidConfig);
            assert!(!error.to_string().contains("sensitive"));
        }
    }

    fn credential_key_is_refused(key: &str) {
        let error = refusal(&[(key, "hunter2")]);
        assert_eq!(error.kind(), ErrorKind::InvalidConfig, "{key}");
        assert!(error.to_string().contains("pass Credentials"), "{error}");
        assert!(!error.to_string().contains("hunter2"), "{error}");
    }

    // covers: OPCUA-CFG-USERNAME the URI-key half (decision E22); S99 closes the row
    #[test]
    fn opcua_config_username_key_is_invalid_config() {
        credential_key_is_refused("username");
    }

    // covers: OPCUA-CFG-PASSWORD the URI-key half (decision E22); S99 closes the row
    #[test]
    fn opcua_config_password_key_is_invalid_config() {
        credential_key_is_refused("password");
    }

    #[test]
    fn an_unknown_key_is_shortened() {
        let long = "k".repeat(200);
        let shortened = refusal(&[(long.as_str(), "1")]).to_string();
        assert!(shortened.contains("..."), "{shortened}");
        assert!(!shortened.contains(&long), "the key is shortened");
        let exact = "k".repeat(KEY_ECHO_LIMIT);
        let whole = refusal(&[(exact.as_str(), "1")]).to_string();
        assert!(whole.contains(&exact) && !whole.contains("..."), "{whole}");
    }

    // covers: OPCUA-TRANSPORT-PORT the port is required (decision E22)
    #[test]
    fn opcua_an_endpoint_without_a_port_is_refused() {
        for authority in ["host", "host/path", "[::1]", "[::1]/path", "192.0.2.10"] {
            let message = refused(authority);
            assert!(
                message.contains("port is required"),
                "{authority}: {message}"
            );
        }
    }

    // covers: OPCUA-TRANSPORT-PORT the port is 1 to 65535
    #[test]
    fn opcua_an_endpoint_port_outside_1_to_65535_is_refused() {
        for authority in [
            "host:0",
            "host:65536",
            "host:99999999999999999999",
            "host:",
            "host:+4840",
            "host:-1",
            "host:4840x",
            "host:0x12e8",
            "host:48 40",
            "host:4840:1",
            "[::1]:0",
            "[::1]:65536",
            "[::1]:",
            "host:/path",
        ] {
            refused(authority);
        }
        assert!(endpoint("host:1").is_ok(), "the lowest port");
        assert!(endpoint("host:65535").is_ok(), "the highest port");
    }

    // covers: OPCUA-TRANSPORT-ENDPOINT-URL opc.tcp://host:port and the path
    #[test]
    fn opcua_endpoint_url_is_opc_tcp_host_port_and_path() {
        for (authority, host, port, url) in [
            ("plc:4840", "plc", 4840, "opc.tcp://plc:4840"),
            (
                "192.0.2.10:48010/Server",
                "192.0.2.10",
                48010,
                "opc.tcp://192.0.2.10:48010/Server",
            ),
            (
                "plc-1.line_2:1",
                "plc-1.line_2",
                1,
                "opc.tcp://plc-1.line_2:1",
            ),
            ("[::1]:4840", "::1", 4840, "opc.tcp://[::1]:4840"),
            (
                "[2001:db8::10]:4840/ua/server",
                "2001:db8::10",
                4840,
                "opc.tcp://[2001:db8::10]:4840/ua/server",
            ),
            (
                "[::ffff:192.0.2.1]:4840",
                "::ffff:192.0.2.1",
                4840,
                "opc.tcp://[::ffff:192.0.2.1]:4840",
            ),
        ] {
            let (parsed, text) = endpoint(authority).expect(authority);
            assert_eq!(
                parsed,
                Endpoint::Tcp {
                    host: host.to_owned(),
                    port
                },
                "{authority}"
            );
            assert_eq!(text, url, "{authority}");
        }
    }

    // covers: OPCUA-TRANSPORT-ENDPOINT-URL the path is kept as written
    #[test]
    fn opcua_an_endpoint_path_is_kept_verbatim() {
        for path in [
            "/",
            "//",
            "/Server",
            "/Server/",
            "/OPCUA/SimulationServer",
            "/UPPER/lower/MiXed",
            "/a:b",
            "/a@b",
            "/a#b",
            "/a;b=c",
            "/a/./b/../c",
            "/\u{00e9}\u{4e2d}",
        ] {
            let (_, url) = endpoint(&format!("plc:4840{path}")).expect(path);
            assert_eq!(url, format!("opc.tcp://plc:4840{path}"), "{path}");
        }
        let (_, no_path) = endpoint("plc:4840").expect("no path");
        assert_eq!(no_path, "opc.tcp://plc:4840", "no path adds no slash");
    }

    #[test]
    fn opcua_an_endpoint_url_over_4096_bytes_is_refused() {
        // "opc.tcp://" is 10 bytes and "h:1" is 3, so a path of 4083 bytes makes 4096.
        let fits = format!("h:1/{}", "p".repeat(4082));
        assert_eq!(endpoint(&fits).expect("exactly 4096").1.len(), 4096);
        let over = format!("h:1/{}", "p".repeat(4083));
        assert!(refused(&over).contains("4096"));
    }

    #[test]
    fn opcua_a_bad_host_is_invalid_config() {
        for authority in [
            ":4840",
            "-:4840",
            ".:4840",
            "ho st:4840",
            "ho[st:4840",
            "::1:4840",
            "[::1:4840",
            "[]:4840",
            "[::1]x",
            "[::1]x:4840",
            "[host]:4840",
            "[1.2.3.4]:4840",
            "[::g]:4840",
            "[1:2:3:4:5:6:7:8:9]:4840",
            "/path",
            "@host:4840",
        ] {
            refused(authority);
        }
        assert!(refused("[::1]x").contains("only a port may follow"));
        assert!(refused("[::1]x:4840").contains("only a port may follow"));
        assert!(refused("[::1:4840").contains("closing bracket"));
        assert!(refused("[host]:4840").contains("not an IPv6 address"));
        assert!(refused("ho st:4840").contains("not a name or IPv4 address"));
    }

    #[test]
    fn a_refusal_never_repeats_the_host_or_the_path() {
        for authority in ["secret-host:0/secret-path", "secret-host/secret-path"] {
            let message = refused(authority);
            assert!(!message.contains("secret"), "{message}");
        }
    }
    // covers: OPCUA-LIMIT-SEND-BUFFER
    #[test]
    fn opcua_config_send_buffer_size_default_is_65535() {
        assert_eq!(options(&[]).send_buffer_size, 65535);
    }
    #[test]
    fn opcua_config_send_buffer_size_rejects_zero() {
        for value in [
            "0",
            "8191",
            "2147483648",
            "4294967296",
            "-1",
            "+8192",
            " 8192",
            "8192 ",
            "",
            "secret",
        ] {
            let problem = refusal(&[(SEND_BUFFER, value)]);
            assert_eq!(problem.kind(), ErrorKind::InvalidConfig);
            assert!(problem.to_string().contains(SEND_BUFFER));
            assert!(!problem.to_string().contains("secret"));
        }
        for value in ["8192", "65535", "2147483647"] {
            assert_eq!(
                options(&[(SEND_BUFFER, value)]).send_buffer_size,
                value.parse::<u32>().unwrap()
            );
        }
    }
    // covers: OPCUA-LIMIT-MAX-MESSAGE
    #[test]
    fn opcua_config_max_message_size_default_is_2097152() {
        assert_eq!(options(&[]).max_message_size, 2_097_152);
    }
    #[test]
    fn opcua_config_max_message_size_rejects_negative() {
        for value in ["-1", "0", "+1", "4294967296", "", "x", "1.0"] {
            assert_eq!(
                refusal(&[(MAX_MESSAGE, value)]).kind(),
                ErrorKind::InvalidConfig
            );
        }
        assert_eq!(options(&[(MAX_MESSAGE, "1")]).max_message_size, 1);
        assert_eq!(
            options(&[(MAX_MESSAGE, "4294967295")]).max_message_size,
            u32::MAX
        );
    }
    // covers: OPCUA-LIMIT-MAX-CHUNKS
    #[test]
    fn opcua_config_max_chunk_count_default_is_64() {
        assert_eq!(options(&[]).max_chunk_count, 64);
    }
    #[test]
    fn opcua_config_max_chunk_count_rejects_negative() {
        for value in ["-1", "0", "+1", "4294967296", "", "x", "1.0"] {
            assert_eq!(
                refusal(&[(MAX_CHUNKS, value)]).kind(),
                ErrorKind::InvalidConfig
            );
        }
        assert_eq!(options(&[(MAX_CHUNKS, "1")]).max_chunk_count, 1);
        assert_eq!(
            options(&[(MAX_CHUNKS, "4294967295")]).max_chunk_count,
            u32::MAX
        );
    }
    // covers: OPCUA-CFG-ENCODING
    #[test]
    fn opcua_config_encoding_options_use_the_encoding_prefix() {
        let parsed = options(&[
            (RECEIVE_BUFFER, "16384"),
            (SEND_BUFFER, "8192"),
            (MAX_MESSAGE, "65536"),
            (MAX_CHUNKS, "8"),
        ]);
        assert_eq!(parsed.receive_buffer_size, 16384);
        assert_eq!(parsed.send_buffer_size, 8192);
        assert_eq!(parsed.max_message_size, 65536);
        assert_eq!(parsed.max_chunk_count, 8);
        for key in [
            "receive-buffer-size",
            "send-buffer-size",
            "max-message-size",
            "max-chunk-count",
            "encoding.max-message-Size",
        ] {
            assert_eq!(refusal(&[(key, "8192")]).kind(), ErrorKind::InvalidConfig);
        }
    }
}

#[cfg(test)]
mod discovery_tests {
    use super::*;
    fn parse(pairs: &[(&str, &str)]) -> Result<OpcuaOptions> {
        OpcuaOptions::from_parameters(
            "opc.tcp://host:4840".to_owned(),
            &pairs
                .iter()
                .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
                .collect::<Vec<_>>(),
        )
    }
    #[test]
    fn opcua_security_policies_have_the_exact_wire_uris() {
        for (policy, suffix) in [
            (SecurityPolicy::None, "None"),
            (SecurityPolicy::Basic256Sha256, "Basic256Sha256"),
            (SecurityPolicy::Aes128Sha256RsaOaep, "Aes128_Sha256_RsaOaep"),
            (SecurityPolicy::Aes256Sha256RsaPss, "Aes256_Sha256_RsaPss"),
        ] {
            assert_eq!(
                policy.uri(),
                format!("http://opcfoundation.org/UA/SecurityPolicy#{suffix}")
            );
        }
    }
    // covers: OPCUA-CFG-DISCOVERY
    #[test]
    fn opcua_config_discovery_default_is_true() {
        let options = parse(&[]).unwrap();
        assert!(options.discovery);
        assert_eq!(options.endpoint_host, None);
        assert_eq!(options.endpoint_port, None);
        assert_eq!(options.server_certificate_file, None);
        assert!(parse(&[("discovery", "true")]).unwrap().discovery);
        assert!(
            !parse(&[("security-policy", "NONE"), ("discovery", "false")])
                .unwrap()
                .discovery
        );
    }
    #[test]
    fn opcua_config_discovery_rejects_a_non_boolean_value() {
        for value in ["", "TRUE", "False", "1", "0", "secret"] {
            let error = parse(&[("discovery", value)]).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::InvalidConfig);
            assert_eq!(error.to_string(), "discovery must be true or false");
        }
    }
    // covers: OPCUA-DISC-DISABLED
    #[test]
    fn opcua_discovery_off_with_a_secure_policy_and_no_certificate_file_is_invalid_config() {
        let error = parse(&[("discovery", "false")]).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidConfig);
        assert!(error.to_string().contains("server-certificate-file"));
        for pairs in [
            [
                ("server-certificate-file", "server.der"),
                ("discovery", "false"),
            ],
            [
                ("discovery", "false"),
                ("server-certificate-file", "server.der"),
            ],
        ] {
            let options = parse(&pairs).unwrap();
            assert!(!options.discovery);
            assert_eq!(
                options.server_certificate_file.as_deref(),
                Some("server.der")
            );
        }
        for value in ["", "private\0path", "private\npath"] {
            let error = parse(&[("server-certificate-file", value)]).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::InvalidConfig);
            assert!(!error.to_string().contains("private"));
        }
    }
    #[test]
    fn opcua_config_endpoint_port_rejects_zero_and_65536() {
        for value in ["0", "65536", "-1", "+1", "", " 4840"] {
            assert_eq!(
                parse(&[("endpoint-port", value)]).unwrap_err().kind(),
                ErrorKind::InvalidConfig
            );
        }
        for value in [1_u16, 4840, 65535] {
            assert_eq!(
                parse(&[("endpoint-port", &value.to_string())])
                    .unwrap()
                    .endpoint_port,
                Some(value)
            );
        }
    }
    #[test]
    fn opcua_config_endpoint_host_is_a_name_or_an_ip_and_never_echoed_on_refusal() {
        for (value, expected) in [
            ("internal", "internal"),
            ("10.1.2.3", "10.1.2.3"),
            ("[::1]", "::1"),
            ("::1", "::1"),
        ] {
            assert_eq!(
                parse(&[("endpoint-host", value)])
                    .unwrap()
                    .endpoint_host
                    .as_deref(),
                Some(expected)
            );
        }
        for value in [
            "",
            "secret:password@host",
            "host:4840",
            "[secret",
            "[::1",
            "[bad]",
            "host/secret",
        ] {
            let error = parse(&[("endpoint-host", value)]).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::InvalidConfig);
            assert_eq!(
                error.to_string(),
                "endpoint-host must be a host name or IP address"
            );
        }
    }
}

#[cfg(test)]
mod credential_tests {
    use super::*;
    // covers: OPCUA-CFG-ALLOW-INSECURE-CREDENTIALS
    #[test]
    fn opcua_config_allow_insecure_credentials_default_is_false() {
        let parse = |value: Option<&str>| {
            OpcuaOptions::from_parameters(
                "opc.tcp://fake:4840".to_owned(),
                &value
                    .map(|value| vec![("allow-insecure-credentials".to_owned(), value.to_owned())])
                    .unwrap_or_default(),
            )
        };
        assert!(!parse(None).unwrap().allow_insecure_credentials);
        assert!(parse(Some("true")).unwrap().allow_insecure_credentials);
        assert!(!parse(Some("false")).unwrap().allow_insecure_credentials);
        for value in ["", "TRUE", "1", "password-sentinel"] {
            let error = parse(Some(value)).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::InvalidConfig);
            assert!(!error.to_string().contains("password-sentinel"));
        }
    }
}

#[cfg(test)]
mod write_tests {
    use super::*;
    #[test]
    fn opcua_config_access_is_explicit_and_defaults_to_read_only() {
        let parse = |access: Option<&str>| {
            OpcuaOptions::from_parameters(
                "opc.tcp://fake:4840".into(),
                &access
                    .map(|value| vec![("access".to_owned(), value.to_owned())])
                    .unwrap_or_default(),
            )
        };
        assert_eq!(parse(None).unwrap().access, crate::AccessPolicy::ReadOnly);
        assert_eq!(
            parse(Some("read-only")).unwrap().access,
            crate::AccessPolicy::ReadOnly
        );
        assert_eq!(
            parse(Some("read-write")).unwrap().access,
            crate::AccessPolicy::ReadWrite
        );
        for text in ["", "write", "READ-WRITE", "password-sentinel"] {
            let error = parse(Some(text)).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::InvalidConfig);
            assert_eq!(error.to_string(), "access must be read-only or read-write");
        }
    }
}
