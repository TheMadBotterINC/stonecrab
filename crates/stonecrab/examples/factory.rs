//! Read synthetic production equipment on loopback. See `interop/factory` for the peers.
//!
//! `cargo run --locked -p stonecrab --example factory --features opcua -- --expect-good`
//! runs all profiles concurrently for five seconds. Each task owns a read-only
//! connection and drives Stonecrab's acquisition loop, including stale transitions.
//! `--expect-good` requires a completely clean run. `--expect-recovery` requires each
//! device to first produce all good measurements, degrade, then recover before exit.
//! `STONECRAB_INTERVAL_MS` and `STONECRAB_DURATION_MS` default to 250 and 5000.
//! The OPC UA endpoint uses anonymous, unencrypted sessions for local tests only.
#![forbid(unsafe_code)]

use std::collections::BTreeSet;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use stonecrab::modbus::{ModbusRtuDriver, ModbusTcpDriver};
use stonecrab::opcua::OpcuaDriver;
use stonecrab::sensors::{Acquisition, Quality, SensorProfile};
use stonecrab::transport::SystemClock;
use stonecrab::{Clock, Deadline, Driver, DriverRegistry, ErrorKind, PlcError, Result, TagId};
use tokio::task::JoinSet;
use tokio::time::{Instant, sleep, timeout_at};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Expect {
    Observe,
    Good,
    Recovery,
}

fn expectation(args: &[String]) -> Result<Expect> {
    match args {
        [] => Ok(Expect::Observe),
        [flag] if flag == "--expect-good" => Ok(Expect::Good),
        [flag] if flag == "--expect-recovery" => Ok(Expect::Recovery),
        _ => Err(PlcError::new(
            ErrorKind::InvalidConfig,
            "usage: factory [--expect-good | --expect-recovery]",
        )),
    }
}

fn setting(name: &str, default: u16) -> Result<u16> {
    match std::env::var(name) {
        Err(std::env::VarError::NotPresent) => Ok(default),
        value => value
            .ok()
            .and_then(|text| text.parse().ok())
            .filter(|n| *n > 0)
            .ok_or_else(|| {
                PlcError::new(ErrorKind::InvalidConfig, format!("{name} must be 1..65535"))
            }),
    }
}

struct Device {
    profile: SensorProfile,
    driver: Arc<dyn Driver>,
    url: String,
}

fn devices_from_profiles(
    registry: &DriverRegistry,
    profiles: &[(&str, &str)],
) -> Result<Vec<Device>> {
    profiles
        .iter()
        .map(|&(url, text)| {
            let profile = SensorProfile::from_toml(text)?;
            let (driver, config) = registry.parse(url)?;
            if config.address_options() != profile.address_options()? {
                return Err(PlcError::new(
                    ErrorKind::InvalidConfig,
                    "connection and profile address conventions differ",
                ));
            }
            drop(profile.tags(driver.as_ref())?);
            Ok(Device {
                profile,
                driver,
                url: url.to_owned(),
            })
        })
        .collect()
}

fn factory(registry: &DriverRegistry, modbus: u16, rtu: u16, opcua: u16) -> Result<Vec<Device>> {
    if modbus == rtu || modbus == opcua || rtu == opcua {
        return Err(PlcError::new(
            ErrorKind::InvalidConfig,
            "three distinct loopback ports are required",
        ));
    }
    let options = "address-convention=plc4x&default-unit-identifier=1&access=read-only&request-timeout-ms=750";
    let tcp = format!("modbus-tcp://127.0.0.1:{modbus}?{options}");
    let conveyor = format!("modbus-rtu:tcp://127.0.0.1:{rtu}?{options}");
    let ua = format!(
        "opcua://127.0.0.1:{opcua}/?security-policy=NONE&access=read-only&request-timeout-ms=750&handshake-timeout-ms=1500"
    );
    devices_from_profiles(
        registry,
        &[
            (
                &tcp,
                include_str!("../../../interop/factory/profiles/boiler.toml"),
            ),
            (
                &tcp,
                include_str!("../../../interop/factory/profiles/meter.toml"),
            ),
            (
                &tcp,
                include_str!("../../../interop/factory/profiles/environment.toml"),
            ),
            (
                &conveyor,
                include_str!("../../../interop/factory/profiles/conveyor.toml"),
            ),
            (
                &ua,
                include_str!("../../../interop/factory/profiles/cnc.toml"),
            ),
            (
                &ua,
                include_str!("../../../interop/factory/profiles/motor.toml"),
            ),
        ],
    )
}

#[derive(Default)]
struct Report {
    good: BTreeSet<TagId>,
    observations: u64,
    degraded: u64,
    failures: u64,
    recovered: bool,
    recovering: bool,
}

impl Report {
    fn healthy(&self, defined: usize) -> bool {
        defined > 0 && self.good.len() == defined
    }

    fn failed(&mut self, defined: usize) {
        self.recovering |= self.healthy(defined);
        self.failures = self.failures.saturating_add(1);
        self.good.clear();
    }

    fn observe(&mut self, tag: TagId, quality: Quality, defined: usize) {
        self.observations = self.observations.saturating_add(1);
        if quality == Quality::Good {
            self.good.insert(tag);
            if self.recovering && self.healthy(defined) {
                self.recovered = true;
                self.recovering = false;
            }
        } else {
            self.recovering |= self.healthy(defined);
            self.good.remove(&tag);
            self.degraded = self.degraded.saturating_add(1);
        }
    }
}

async fn sample(
    device: Device,
    clock: Arc<dyn Clock>,
    interval: Duration,
    end: Instant,
) -> Result<Report> {
    let Device {
        profile,
        driver,
        url,
    } = device;
    let defined = profile.measurements.len();
    let mut report = Report::default();
    while Instant::now() < end {
        let config = driver.parse_config(&url)?;
        let connection = match timeout_at(end, driver.connect(config)).await {
            Err(_) => break,
            Ok(Err(error)) => {
                report.failed(defined);
                tracing::warn!(device = %profile.id, kind = ?error.kind(), "connect failed");
                if timeout_at(end, sleep(interval)).await.is_err() {
                    break;
                }
                continue;
            }
            Ok(Ok(connection)) => connection,
        };
        let polling = async {
            let mut acquisition = Acquisition::new(
                &profile,
                driver.as_ref(),
                connection.as_ref(),
                clock.as_ref(),
                interval,
            )?;
            loop {
                match acquisition.recv().await {
                    Ok(Some(value)) => {
                        tracing::info!(device = %profile.id, name = %value.name,
                            value = value.value.as_ref().map(tracing::field::debug),
                            raw = value.raw.as_ref().map(tracing::field::debug), unit = value.unit.as_deref(),
                            received_at = ?value.received_at, source_time = value.source_time.as_ref().map(tracing::field::debug),
                            quality = %value.quality, origin = ?value.origin,
                            reason = value.quality_reason.as_deref(), "observation");
                        report.observe(value.tag, value.quality, defined);
                    }
                    Ok(None) => return Ok::<(), PlcError>(()),
                    Err(error) => {
                        report.failed(defined);
                        tracing::warn!(device = %profile.id, kind = ?error.kind(), "read failed");
                    }
                }
            }
        };
        let result = timeout_at(end, polling).await;
        connection.close().await?;
        match result {
            Err(_) => break,
            Ok(result) => result?,
        }
        report.failed(defined);
        tracing::warn!(device = %profile.id, "connection ended");
        if timeout_at(end, sleep(interval)).await.is_err() {
            break;
        }
    }
    tracing::info!(device = %profile.id, defined, observations = report.observations,
        good = report.good.len(), degraded = report.degraded, failures = report.failures,
        recovered = report.recovered, "device complete");
    Ok(report)
}

fn drivers(clock: &Arc<dyn Clock>) -> Result<DriverRegistry> {
    let mut registry = DriverRegistry::new();
    registry.register(Arc::new(
        ModbusTcpDriver::new().with_clock(Arc::clone(clock)),
    ))?;
    registry.register(Arc::new(
        ModbusRtuDriver::new().with_clock(Arc::clone(clock)),
    ))?;
    registry.register(Arc::new(OpcuaDriver::new().with_clock(Arc::clone(clock))))?;
    Ok(registry)
}

async fn run(expect: Expect) -> Result<bool> {
    let clock: Arc<dyn Clock> = Arc::new(SystemClock::default());
    let registry = drivers(&clock)?;
    let devices = factory(
        &registry,
        setting("STONECRAB_MODBUS_PORT", 15020)?,
        setting("STONECRAB_RTU_PORT", 15021)?,
        setting("STONECRAB_OPCUA_PORT", 14840)?,
    )?;
    let interval = Duration::from_millis(setting("STONECRAB_INTERVAL_MS", 250)?.into());
    let duration = Duration::from_millis(setting("STONECRAB_DURATION_MS", 5000)?.into());
    poll_all(devices, clock, interval, duration, expect).await
}

async fn poll_all(
    devices: Vec<Device>,
    clock: Arc<dyn Clock>,
    interval: Duration,
    duration: Duration,
    expect: Expect,
) -> Result<bool> {
    let mut jobs = JoinSet::new();
    let end = Instant::from_std(Deadline::after(clock.now(), duration)?.instant());
    for device in devices {
        let defined = device.profile.measurements.len();
        let time = Arc::clone(&clock);
        jobs.spawn(async move {
            sample(device, time, interval, end)
                .await
                .map(|report| (defined, report))
        });
    }

    finish(jobs, expect).await
}

async fn finish(mut jobs: JoinSet<Result<(usize, Report)>>, expect: Expect) -> Result<bool> {
    let mut healthy = !jobs.is_empty();
    let mut clean = true;
    let mut recovered = !jobs.is_empty();
    // Join every worker, including when one fails, so its peers can close gracefully.
    let mut outcomes = Vec::new();
    while let Some(result) = jobs.join_next().await {
        outcomes.push(result);
    }
    for result in outcomes {
        let (defined, report) = result.map_err(|error| {
            PlcError::new(ErrorKind::Internal, format!("poll task failed: {error}"))
        })??;
        healthy &= report.healthy(defined);
        clean &= report.degraded == 0 && report.failures == 0;
        recovered &= report.recovered;
    }
    tracing::info!(healthy, clean, recovered, "factory complete");
    Ok(healthy
        && match expect {
            Expect::Observe => true,
            Expect::Good => clean,
            Expect::Recovery => recovered,
        })
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::INFO)
        .with_writer(std::io::stdout)
        .without_time()
        .with_ansi(false)
        .finish();
    let _logging = tracing::subscriber::set_default(subscriber);
    let args: Vec<_> = std::env::args().skip(1).take(2).collect();
    match async { run(expectation(&args)?).await }.await {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => {
            tracing::error!("factory observations did not meet expectations");
            ExitCode::FAILURE
        }
        Err(error) => {
            tracing::error!(error = %error, "factory acquisition failed");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn factory_profiles_cover_six_devices_and_map_status_bits() {
        use std::time::SystemTime;
        use stonecrab::sensors::ValidationStatus;
        use stonecrab::{
            AccessPolicy, PlcValue, ReadItem, ReadRequest, ReadResponse, ResourceLimits,
        };
        let clock: Arc<dyn Clock> = Arc::new(SystemClock::default());
        let registry = drivers(&clock).unwrap();
        let devices = factory(&registry, 15020, 15021, 14840).unwrap();
        let mut names = BTreeSet::new();
        let mut measurements = 0_usize;
        for device in devices {
            let profile = device.profile;
            assert!(names.insert(profile.id.clone()), "distinct asset IDs");
            assert_eq!(profile.validation, ValidationStatus::Synthetic);
            let config = device.driver.parse_config(&device.url).unwrap();
            assert_eq!(config.access(), AccessPolicy::ReadOnly);
            let tags = profile.tags(device.driver.as_ref()).unwrap();
            let mut builder = ReadRequest::builder(ResourceLimits::builder().build().unwrap());
            for tag in tags {
                builder = builder.tag(tag);
            }
            let request = builder.build().unwrap();
            let now = clock.now();
            let count = profile.measurements.len();
            measurements = measurements.saturating_add(count);
            for (status, quality) in [(0, Quality::Good), (1, Quality::Bad)] {
                let mut response = ReadResponse::builder(&request, now, now);
                for tag in request.items() {
                    let word = if tag
                        .id()
                        .as_str()
                        .split_once('.')
                        .is_some_and(|(_, field)| field == "fault")
                    {
                        status
                    } else {
                        1
                    };
                    response = response.item(ReadItem::new(
                        tag.id().clone(),
                        Ok(PlcValue::U16(word)),
                        now,
                    ));
                }
                let values =
                    profile.measurements(&response.build().unwrap(), SystemTime::UNIX_EPOCH);
                assert_eq!(values.len(), count);
                for value in values {
                    assert_eq!(value.raw, Some(PlcValue::U16(1)));
                    assert_eq!(value.quality, quality, "{} {}", profile.id, value.name);
                    if value.name == "temperature" {
                        assert_eq!(value.value, Some(PlcValue::F64(0.1)));
                        assert_eq!(value.unit.as_deref(), Some("Cel"));
                    }
                }
            }
        }
        assert_eq!(names.len(), 6);
        assert_eq!(measurements, 19);
    }

    #[test]
    fn restored_quality_requires_the_affected_tag_to_recover() {
        let left = TagId::new("left").unwrap();
        let right = TagId::new("right").unwrap();
        let mut report = Report::default();
        report.failed(2);
        report.observe(left.clone(), Quality::Good, 2);
        report.observe(right.clone(), Quality::Good, 2);
        assert!(report.healthy(2), "both tags seen");
        assert!(!report.recovered, "startup delay never counts as recovery");
        report.observe(left.clone(), Quality::Bad, 2);
        report.observe(right.clone(), Quality::Good, 2);
        assert!(!report.recovered, "another tag cannot mask a failure");
        report.observe(left.clone(), Quality::Stale, 2);
        assert!(!report.healthy(2), "a stale value is still degraded");
        report.observe(left.clone(), Quality::Good, 2);
        assert!(report.recovered, "fresh reading restores the failed tag");
        assert_eq!(report.degraded, 2, "bad and stale");
        report.failed(2);
        report.observe(right, Quality::Good, 2);
        assert!(!report.healthy(2), "link loss invalidates every tag");
        report.observe(left, Quality::Good, 2);
        assert!(
            report.healthy(2),
            "all tags have reported since the failure"
        );
    }

    #[test]
    fn network_protocols_cannot_share_a_port() {
        let clock: Arc<dyn Clock> = Arc::new(SystemClock::default());
        let registry = drivers(&clock).unwrap();
        for (tcp, rtu, ua) in [(1, 1, 2), (1, 2, 1), (2, 1, 1)] {
            let error = factory(&registry, tcp, rtu, ua).err().unwrap();
            assert_eq!(error.kind(), ErrorKind::InvalidConfig);
        }
    }

    #[test]
    fn mismatched_profile_and_address_convention_fail_before_connecting() {
        let clock: Arc<dyn Clock> = Arc::new(SystemClock::default());
        let registry = drivers(&clock).unwrap();
        let boiler = include_str!("../../../interop/factory/profiles/boiler.toml");
        let url = "modbus-tcp://127.0.0.1:15020?address-convention=zero-based";
        let error = devices_from_profiles(&registry, &[(url, boiler)])
            .err()
            .unwrap();
        assert_eq!(error.kind(), ErrorKind::InvalidConfig);
    }

    #[tokio::test(start_paused = true)]
    async fn cancelled_worker_fails_the_run() {
        let mut jobs = JoinSet::new();
        jobs.spawn(std::future::pending()).abort();
        let error = finish(jobs, Expect::Observe).await.unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Internal);
    }

    #[cfg(feature = "sim")]
    use stonecrab::sim::{FailureStep, SimDevice, SimDriver, SimTag};

    #[cfg(feature = "sim")]
    fn fixture() -> (Arc<dyn Clock>, Device, Arc<SimDevice>) {
        use stonecrab::PlcValue;
        let profile = r#"
            id = "bench"
            schema_version = 1
            validation = "synthetic"
            [connection]
            scheme = "sim"
            [provenance]
            source = "Offline demonstration"
            [[measurements]]
            name = "level"
            address = "STATE/level:u16"
            data_type = "UINT"
            unit = "mm"
        "#;
        let clock: Arc<dyn Clock> = Arc::new(SystemClock::default());
        let bench = SimDevice::new();
        bench.set("level", SimTag::new(PlcValue::U16(160))).unwrap();
        let driver = SimDriver::new()
            .with_clock(Arc::clone(&clock))
            .with_device("bench", bench)
            .unwrap();
        let bench = driver.device("bench").unwrap();
        let mut registry = DriverRegistry::new();
        registry.register(Arc::new(driver)).unwrap();
        let device = devices_from_profiles(&registry, &[("sim://bench", profile)])
            .unwrap()
            .pop()
            .unwrap();
        (clock, device, bench)
    }

    #[cfg(feature = "sim")]
    #[tokio::test(start_paused = true)]
    async fn finite_polling_reports_and_recovers_from_a_bad_item() {
        // Preserve the same per-measurement and final trace fields on test failures.
        let subscriber = tracing_subscriber::fmt().with_test_writer().finish();
        let _logging = tracing::subscriber::set_default(subscriber);
        let (clock, device, bench) = fixture();
        let end = Instant::now()
            .checked_add(Duration::from_millis(350))
            .unwrap();
        let (report, ()) = tokio::join!(
            sample(device, clock, Duration::from_millis(100), end),
            async {
                sleep(Duration::from_millis(50)).await;
                bench
                    .push_failure(FailureStep::PartialFailure(vec![
                        TagId::new("level").unwrap(),
                    ]))
                    .unwrap();
            }
        );
        let report = report.unwrap();
        assert_eq!(report.observations, 4, "polls at 0, 100, 200 and 300 ms");
        assert_eq!(report.degraded, 1, "one failed item");
        assert!(report.recovered && report.healthy(1), "next poll is fresh");
    }

    #[cfg(feature = "sim")]
    #[tokio::test(start_paused = true)]
    async fn link_loss_reopens_and_read_failures_remain_visible() {
        let (clock, device, bench) = fixture();
        let ok = FailureStep::Delay(Duration::ZERO);
        bench
            .push_failures([
                FailureStep::Disconnect, // connect fails
                ok.clone(),
                ok.clone(),              // reconnect, first read
                FailureStep::Disconnect, // link lost on second read
                ok,
                FailureStep::Backpressure, // reconnect, whole read fails
            ])
            .unwrap();
        let end = Instant::now()
            .checked_add(Duration::from_millis(550))
            .unwrap();
        let report = sample(device, clock, Duration::from_millis(100), end)
            .await
            .unwrap();
        assert_eq!(report.failures, 3, "startup, dropped link, refused read");
        assert!(
            report.recovered && report.healthy(1),
            "a new session has fresh data"
        );
    }

    #[cfg(feature = "sim")]
    #[tokio::test(start_paused = true)]
    async fn invalid_polling_interval_propagates_from_worker() {
        let (clock, device, _) = fixture();
        let error = poll_all(
            vec![device],
            clock,
            Duration::ZERO,
            Duration::from_millis(100),
            Expect::Observe,
        )
        .await
        .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidConfig);
    }

    #[cfg(feature = "sim")]
    #[tokio::test(start_paused = true)]
    async fn deadline_covers_connect_and_reconnect_delay() {
        let interval = Duration::from_millis(100);
        for failures in [
            vec![FailureStep::Timeout],
            vec![FailureStep::Disconnect],
            vec![FailureStep::Delay(Duration::ZERO), FailureStep::Disconnect],
        ] {
            let (clock, device, bench) = fixture();
            bench.push_failures(failures).unwrap();
            let end = Instant::now()
                .checked_add(Duration::from_millis(20))
                .unwrap();
            let report = sample(device, clock, interval, end).await.unwrap();
            assert!(
                !report.healthy(1),
                "the run timed out before the first sample"
            );
            assert_eq!(report.observations, 0, "no invented values");
        }
    }

    #[cfg(feature = "sim")]
    #[tokio::test(start_paused = true)]
    async fn every_device_must_recover_for_the_fault_scenario_to_pass() {
        use FailureStep::{Delay, Disconnect};
        let interval = Duration::from_millis(100);
        let duration = Duration::from_millis(350);
        for (expect, count, accepted) in [
            (Expect::Observe, 0, true),
            (Expect::Good, 0, true),
            (Expect::Good, 1, false),
            (Expect::Recovery, 0, false),
            (Expect::Recovery, 1, false),
            (Expect::Recovery, 2, true),
        ] {
            let (clock, first, a) = fixture();
            let (_, second, b) = fixture();
            for device in [a, b].into_iter().take(count) {
                device
                    .push_failures([Delay(Duration::ZERO), Delay(Duration::ZERO), Disconnect])
                    .unwrap();
            }
            let ok = poll_all(vec![first, second], clock, interval, duration, expect)
                .await
                .unwrap();
            assert_eq!(ok, accepted, "{count} devices recovered");
        }
    }
}
