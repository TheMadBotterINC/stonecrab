//! Browse one branch of the loopback virtual factory and poll its readable variables.
//!
//! Start the peer in `interop/factory`, then run
//! `cargo run --example opcua_browse --features opcua -- --allow-none`.
//! To monitor the motor for five reads, append `'ns=2;s=Motor' 5`.
//! The factory uses anonymous, unsigned, unencrypted sessions. The example requires
//! explicit opt-in and only connects to 127.0.0.1, port `STONECRAB_OPCUA_PORT` or 14840.
//! All requests are read-only and bounded. Polling ends after at most ten samples.
#![forbid(unsafe_code)]

use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use stonecrab::opcua::{OpcuaAddress, OpcuaDriver};
use stonecrab::{
    BrowseRequest, BrowseResult, Connection, ConnectionConfig, Driver, ErrorKind, PlcError,
    ProtocolStatus, ReadRequest, ResourceLimits, Result, Tag, TagId,
};

const USAGE: &str =
    "usage: opcua_browse --allow-none [ROOT [SAMPLES]] (default ns=2;s=CNC, 3 reads, range 1..=10)";

fn options(args: &[String], port: Option<&str>) -> Result<(ConnectionConfig, BrowseRequest, u8)> {
    let invalid = || PlcError::new(ErrorKind::InvalidConfig, USAGE);
    if !matches!(args, [flag, ..] if flag == "--allow-none") || args.len() > 3 {
        return Err(invalid());
    }
    let root = args.get(1).map_or("ns=2;s=CNC", String::as_str);
    OpcuaAddress::parse_query(root).map_err(|_address| invalid())?;
    let samples = args
        .get(2)
        .map_or("3", String::as_str)
        .parse::<u8>()
        .ok()
        .filter(|n| (1..=10).contains(n))
        .ok_or_else(invalid)?;
    let port = port
        .unwrap_or("14840")
        .parse::<u16>()
        .ok()
        .filter(|port| *port != 0)
        .ok_or_else(|| {
            PlcError::new(
                ErrorKind::InvalidConfig,
                "STONECRAB_OPCUA_PORT must be 1..65535",
            )
        })?;
    let config = OpcuaDriver::new().parse_config(&format!(
        "opcua://127.0.0.1:{port}/?security-policy=NONE&access=read-only&handshake-timeout-ms=5000&request-timeout-ms=3000&browse-max-depth=4&browse-max-references-per-node=64"
    ))?;
    let limits = ResourceLimits::builder().max_browse_nodes(64).build()?;
    let request = BrowseRequest::builder(limits)
        .query(TagId::new("factory")?, root)
        .build()?;
    Ok((config, request, samples))
}

/// Keep same-name siblings distinct. A typed browse address needs no tag-string round trip.
fn readable(results: &[BrowseResult], limits: ResourceLimits) -> Result<ReadRequest> {
    let [result] = results else {
        return Err(PlcError::new(
            ErrorKind::MalformedData,
            "expected one browse result",
        ));
    };
    let nodes = result.outcome().as_ref().map_err(|error| {
        tracing::error!(status = ?error.status(), "browse query refused");
        PlcError::new(error.kind(), "cannot browse this root")
    })?;
    tracing::info!(
        nodes = nodes.len(),
        truncated = result.truncated(),
        "browse complete"
    );
    let mut request = ReadRequest::builder(limits);
    let mut found = false;
    for (index, node) in nodes.iter().enumerate() {
        let id = TagId::new(&format!("node-{index}"))?;
        tracing::info!(tag = %id, name = ?node.name(), address = %node.address().canonical(),
            parent = node.parent(), readable = node.readable(), writable = node.writable(),
            value_type = ?node.value_type(), shape = ?node.array_dimensions(), "node");
        if let Some(error) = node.error() {
            tracing::warn!(tag = %id, kind = ?error.kind(), status = ?error.status(), "node refused");
        } else if node.readable() {
            request = request.tag(Tag::new(id, Arc::clone(node.address())));
            found = true;
        }
    }
    if !found {
        return Err(PlcError::new(
            ErrorKind::NotFound,
            "no readable variables below this root",
        ));
    }
    request.build()
}

async fn poll(connection: &dyn Connection, request: ReadRequest, samples: u8) -> Result<()> {
    let mut failed = false;
    for sample in 1..=samples {
        if sample > 1 {
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        let response = connection.read(request.clone()).await?;
        for (tag, item) in request.items().iter().zip(response.items()) {
            let address = tag.address().canonical();
            let status = item.status().map(ProtocolStatus::code);
            match item.outcome() {
                Ok(value) => tracing::info!(sample, tag = %item.tag(), %address, value = ?value,
                    status, "readback"),
                Err(error) => {
                    failed = true;
                    tracing::warn!(sample, tag = %item.tag(), %address, kind = ?error.kind(),
                        status, "read refused");
                }
            }
        }
    }
    if failed {
        return Err(PlcError::new(
            ErrorKind::DeviceException,
            "one or more variable reads failed",
        ));
    }
    Ok(())
}

async fn run(args: &[String], port: Option<&str>) -> Result<()> {
    let (config, request, samples) = options(args, port)?;
    let connection = OpcuaDriver::new().connect(config).await?;
    let result = async {
        let response = connection.browse(request).await?;
        let request = readable(response.items(), connection.limits())?;
        poll(connection.as_ref(), request, samples).await
    }
    .await;
    result.and(connection.close().await)
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let subscriber = tracing_subscriber::fmt()
        .with_writer(std::io::stdout)
        .without_time()
        .with_ansi(false)
        .finish();
    let _logging = tracing::subscriber::set_default(subscriber);
    let args = std::env::args_os()
        .skip(1)
        .take(4)
        .map(|arg| {
            arg.into_string()
                .unwrap_or_else(|_invalid| String::from("invalid"))
        })
        .collect::<Vec<_>>();
    let port = std::env::var_os("STONECRAB_OPCUA_PORT");
    match run(
        &args,
        port.as_ref().map(|text| text.to_str().unwrap_or_default()),
    )
    .await
    {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!(kind = ?error.kind(), %error, "opcua_browse failed");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use stonecrab::{AccessPolicy, BrowseNode, ItemError, PlcValueType};

    #[test]
    fn factory_browse_is_bounded_and_requires_explicit_plaintext_opt_in() {
        let flag = "--allow-none".to_owned();
        let (config, request, samples) = options(std::slice::from_ref(&flag), None).unwrap();
        assert_eq!(config.endpoint().to_string(), "127.0.0.1:14840");
        assert_eq!(config.access(), AccessPolicy::ReadOnly);
        assert!(config.credentials().is_none(), "anonymous session");
        assert_eq!(config.timeouts().connect, Duration::from_secs(5));
        assert_eq!(config.timeouts().request, Duration::from_secs(3));
        assert_eq!(request.max_nodes().get(), 64);
        assert_eq!(request.queries().first().unwrap().text(), "ns=2;s=CNC");
        assert_eq!(samples, 3);
        let motor = "ns=2;s=Motor".to_owned();
        let (config, request, samples) =
            options(&[flag, motor.clone(), "10".to_owned()], Some("4840")).unwrap();
        assert_eq!(config.endpoint().to_string(), "127.0.0.1:4840");
        assert_eq!(request.queries().first().unwrap().text(), motor);
        assert_eq!(samples, 10);
    }

    #[test]
    fn invalid_arguments_are_refused_without_io() {
        for args in [
            vec![],
            vec!["--credentials"],
            vec!["--allow-none", "invalid"],
            vec!["--allow-none", "**", "0"],
            vec!["--allow-none", "**", "11"],
            vec!["--allow-none", "**", "invalid"],
            vec!["--allow-none", "**", "1", "extra"],
        ] {
            let args = args.into_iter().map(str::to_owned).collect::<Vec<_>>();
            assert_eq!(
                options(&args, None).unwrap_err().kind(),
                ErrorKind::InvalidConfig
            );
        }
        for port in ["", "0", "65536", "4840?access=read-write"] {
            assert_eq!(
                options(&["--allow-none".to_owned()], Some(port))
                    .unwrap_err()
                    .kind(),
                ErrorKind::InvalidConfig
            );
        }
    }

    fn refused() -> ItemError {
        ItemError::new(PlcError::new(ErrorKind::AccessDenied, "test refusal"))
    }

    #[test]
    fn names_are_labels_and_refused_or_unreadable_nodes_are_skipped() {
        let subscriber = tracing_subscriber::fmt().with_test_writer().finish();
        let _logging = tracing::subscriber::set_default(subscriber);
        let node = |id| {
            BrowseNode::new(
                Arc::new(OpcuaAddress::parse(&format!("ns=2;i={id};UINT")).unwrap()),
                "same",
            )
            .unwrap()
        };
        let query = TagId::new("factory").unwrap();
        let limits = ResourceLimits::builder().build().unwrap();
        let result = BrowseResult::new(
            query.clone(),
            Ok(vec![
                node(1),
                node(2).with_readable(true),
                node(3).with_readable(true).with_error(refused()),
                node(4).with_readable(true),
            ]),
        )
        .with_truncated(true);
        let read = readable(&[result], limits).unwrap();
        let tags = read
            .items()
            .iter()
            .map(|tag| {
                (
                    tag.id().as_str(),
                    tag.address().canonical(),
                    tag.value_type(),
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(
            tags,
            [
                (
                    "node-1",
                    "ns=2;i=2;UINT".to_owned(),
                    Some(PlcValueType::U16)
                ),
                (
                    "node-3",
                    "ns=2;i=4;UINT".to_owned(),
                    Some(PlcValueType::U16)
                )
            ]
        );
        let empty = BrowseResult::new(query.clone(), Ok(vec![node(1)]));
        assert_eq!(
            readable(&[empty], limits).unwrap_err().kind(),
            ErrorKind::NotFound
        );
        let denied = BrowseResult::new(query, Err(refused()));
        assert_eq!(
            readable(&[denied], limits).unwrap_err().kind(),
            ErrorKind::AccessDenied
        );
    }

    #[test]
    fn a_single_root_requires_one_result_before_readback() {
        let limits = ResourceLimits::builder().build().unwrap();
        let results =
            ["one", "two"].map(|name| BrowseResult::new(TagId::new(name).unwrap(), Ok(Vec::new())));
        for batch in [&[][..], &results[..]] {
            assert_eq!(
                readable(batch, limits).unwrap_err().kind(),
                ErrorKind::MalformedData
            );
        }
    }

    #[cfg(feature = "sim")]
    #[tokio::test(start_paused = true)]
    async fn monitor_polls_a_fixed_count_and_reports_failed_items() {
        use stonecrab::sim::{SimDevice, SimDriver, SimTag};
        use stonecrab::{AddressOptions, PlcValue};
        let subscriber = tracing_subscriber::fmt().with_test_writer().finish();
        let _logging = tracing::subscriber::set_default(subscriber);
        let device = SimDevice::new();
        device.set("speed", SimTag::new(PlcValue::U16(9))).unwrap();
        let driver = SimDriver::new().with_device("line", device).unwrap();
        let connection = driver
            .connect(driver.parse_config("sim://line").unwrap())
            .await
            .unwrap();
        let read = |name| {
            let address = driver
                .parse_address(&format!("STATE/{name}:u16"), &AddressOptions::default())
                .unwrap();
            ReadRequest::builder(connection.limits())
                .tag(Tag::new(TagId::new(name).unwrap(), address))
                .build()
                .unwrap()
        };
        let started = tokio::time::Instant::now();
        poll(connection.as_ref(), read("speed"), 3).await.unwrap();
        assert_eq!(started.elapsed(), Duration::from_secs(1));
        let error = poll(connection.as_ref(), read("absent"), 1)
            .await
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::DeviceException);
        connection.close().await.unwrap();
    }
}
