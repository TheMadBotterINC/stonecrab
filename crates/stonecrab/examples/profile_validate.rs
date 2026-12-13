//! Validate a sensor profile and optionally simulate one read, entirely offline.
//!
//! `cargo run --example profile_validate -- profiles/documented/modbus-rtu/solo_slm1_c.toml
//! --fixture interop/factory/profiles/fixtures/solo.toml`
//!
//! Fixtures have a TOML `[values]` table with exactly one unscaled value per tag.
//! Quote status keys such as `"process_value.celsius"` to keep the dot literal.
//! The driver parses addresses and determines the scalar types. For OPC UA, enable
//! `--features opcua` and include a type suffix such as `;UINT` for fixture replay.
//! A valid fixture can intentionally produce a bad measurement. The exit code
//! reports validation of the inputs, while each observation carries its quality.
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Instant, SystemTime};

use stonecrab::modbus::{ModbusAsciiDriver, ModbusRtuDriver, ModbusTcpDriver};
use stonecrab::sensors::{Measurement, SensorProfile};
use stonecrab::sim::SimDriver;
use stonecrab::{
    DriverRegistry, ErrorKind, PlcError, PlcValue, PlcValueType, ReadItem, ReadRequest,
    ReadResponse, ResourceLimits, Result, Tag,
};

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Fixture {
    values: BTreeMap<String, toml::Value>,
}

fn invalid(message: impl Into<String>) -> PlcError {
    PlcError::new(ErrorKind::InvalidConfig, message)
}

fn load(path: &Path) -> Result<String> {
    let file = File::open(path)
        .map_err(|error| invalid(format!("cannot open input: {}", error.kind())))?;
    read_input(file)
}

fn read_input(reader: impl Read) -> Result<String> {
    let mut text = String::new();
    let limit = SensorProfile::MAX_TOML_BYTES;
    reader
        .take(u64::try_from(limit).unwrap_or(u64::MAX).saturating_add(1))
        .read_to_string(&mut text)
        .map_err(|error| invalid(format!("cannot read input: {}", error.kind())))?;
    if text.len() > limit {
        return Err(invalid("input exceeds 64 KiB"));
    }
    Ok(text)
}

fn request(profile: &SensorProfile) -> Result<ReadRequest> {
    let mut registry = DriverRegistry::new();
    registry.register(Arc::new(SimDriver::new()))?;
    registry.register(Arc::new(ModbusTcpDriver::new()))?;
    registry.register(Arc::new(ModbusRtuDriver::new()))?;
    registry.register(Arc::new(ModbusAsciiDriver::new()))?;
    #[cfg(feature = "opcua")]
    registry.register(Arc::new(stonecrab::opcua::OpcuaDriver::new()))?;
    let driver = registry
        .driver(&profile.connection.scheme)
        .ok_or_else(|| invalid("profile driver unavailable (OPC UA requires --features opcua)"))?;
    let tags = profile.tags(driver.as_ref())?;
    let mut builder = ReadRequest::builder(ResourceLimits::builder().build()?);
    for tag in tags {
        builder = builder.tag(tag);
    }
    builder.build()
}

// Let Serde check integer widths. Reject infinities, including f32 overflow.
fn scalar(kind: Option<PlcValueType>, raw: toml::Value) -> Option<PlcValue> {
    use PlcValueType as Kind;
    match kind? {
        Kind::Bool => raw.try_into().ok().map(PlcValue::Bool),
        Kind::I8 => raw.try_into().ok().map(PlcValue::I8),
        Kind::I16 => raw.try_into().ok().map(PlcValue::I16),
        Kind::I32 => raw.try_into().ok().map(PlcValue::I32),
        Kind::I64 => raw.try_into().ok().map(PlcValue::I64),
        Kind::U8 => raw.try_into().ok().map(PlcValue::U8),
        Kind::U16 => raw.try_into().ok().map(PlcValue::U16),
        Kind::U32 => raw.try_into().ok().map(PlcValue::U32),
        Kind::U64 => raw.try_into().ok().map(PlcValue::U64),
        Kind::F32 => raw
            .try_into::<f32>()
            .ok()
            .filter(|n| n.is_finite())
            .map(PlcValue::F32),
        Kind::F64 => raw
            .try_into::<f64>()
            .ok()
            .filter(|n| n.is_finite())
            .map(PlcValue::F64),
        Kind::Char => raw.try_into().ok().map(PlcValue::Char),
        Kind::String => raw.try_into().ok().map(PlcValue::String),
        Kind::Null
        | Kind::Duration
        | Kind::SignedDuration
        | Kind::Date
        | Kind::TimeOfDay
        | Kind::DateTime
        | Kind::List
        | Kind::Bytes
        | Kind::Struct
        | _ => None,
    }
}

fn take_value(fixture: &mut Fixture, tag: &Tag) -> Result<PlcValue> {
    let id = tag.id();
    let value = fixture
        .values
        .remove(id.as_str())
        .ok_or_else(|| invalid(format!("missing fixture value for {id}")))?;
    scalar(tag.value_type(), value)
        .ok_or_else(|| invalid(format!("expected a compatible typed scalar for {id}")))
}

fn replay(profile: &SensorProfile, batch: &ReadRequest, text: &str) -> Result<Vec<Measurement>> {
    let mut fixture: Fixture = toml::from_str(text)
        .map_err(|_error| invalid("expected a fixture with a single [values] table"))?;
    let at = Instant::now();
    let mut response = ReadResponse::builder(batch, at, at);
    for tag in batch.items() {
        let raw = take_value(&mut fixture, tag)?;
        response = response.item(ReadItem::new(tag.id().clone(), Ok(raw), at));
    }
    if !fixture.values.is_empty() {
        return Err(invalid("fixture contains unknown tags"));
    }
    Ok(profile.measurements(&response.build()?, SystemTime::now()))
}

fn run(args: &[OsString]) -> Result<()> {
    let (input, fixture) = match args {
        [path] => (path, None),
        [path, flag, fixture] if flag == "--fixture" => (path, Some(fixture)),
        _ => {
            return Err(invalid(
                "usage: profile_validate PROFILE [--fixture FIXTURE]",
            ));
        }
    };
    let profile = SensorProfile::from_toml(&load(input.as_ref())?)?;
    let batch = request(&profile)?;
    tracing::info!(profile = %profile.id, scheme = %profile.connection.scheme,
        measurements = profile.measurements.len(), tags = batch.items().len(),
        origin = ?profile.validation, "profile valid offline");
    for tag in batch.items() {
        tracing::info!(tag = %tag.id(), kind = ?tag.value_type(), "fixture key");
    }
    if let Some(path) = fixture {
        for value in replay(&profile, &batch, &load(path.as_ref())?)? {
            tracing::info!(name = %value.name,
                value = value.value.as_ref().map(tracing::field::debug),
                raw = value.raw.as_ref().map(tracing::field::debug),
                unit = value.unit.as_deref(), quality = %value.quality,
                reason = value.quality_reason.as_deref(), "simulated measurement");
        }
    }
    Ok(())
}

fn main() -> ExitCode {
    let subscriber = tracing_subscriber::fmt()
        .with_writer(std::io::stdout)
        .without_time()
        .with_ansi(false)
        .finish();
    let _logging = tracing::subscriber::set_default(subscriber);
    execute(&std::env::args_os().skip(1).take(4).collect::<Vec<_>>())
}

fn execute(args: &[OsString]) -> ExitCode {
    match run(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!(error = %error, "profile validation failed");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use stonecrab::sensors::Quality;

    const SOLO: &str = include_str!("../../../profiles/documented/modbus-rtu/solo_slm1_c.toml");
    const SAMPLE: &str = include_str!("../../../interop/factory/profiles/fixtures/solo.toml");

    #[test]
    fn validates_inputs_without_connecting_and_returns_an_exit_status() {
        let subscriber = tracing_subscriber::fmt()
            .with_writer(std::io::sink)
            .finish();
        let _logging = tracing::subscriber::set_default(subscriber);
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let profile = root
            .join("profiles/documented/modbus-rtu/solo_slm1_c.toml")
            .into_os_string();
        let fixture = root
            .join("interop/factory/profiles/fixtures/solo.toml")
            .into_os_string();
        assert_eq!(execute(&[]), ExitCode::FAILURE);
        assert_eq!(execute(&[OsString::from("")]), ExitCode::FAILURE);
        assert_eq!(execute(std::slice::from_ref(&profile)), ExitCode::SUCCESS);
        assert_eq!(
            execute(&[profile.clone(), "--wrong".into(), fixture.clone()]),
            ExitCode::FAILURE
        );
        assert_eq!(
            execute(&[profile, "--fixture".into(), fixture]),
            ExitCode::SUCCESS
        );
    }

    #[test]
    fn file_size_encoding_and_profile_errors_are_checked() {
        let max = SensorProfile::MAX_TOML_BYTES;
        assert_eq!(read_input(vec![b'a'; max].as_slice()).unwrap().len(), max);
        assert!(
            read_input(vec![b'a'; max.saturating_add(1)].as_slice()).is_err(),
            "oversized"
        );
        assert!(read_input([0xff].as_slice()).is_err(), "not UTF-8");
        let mut profile = SensorProfile::from_toml(SOLO).unwrap();
        profile.connection.scheme = "unknown".into();
        assert_eq!(
            request(&profile).unwrap_err().kind(),
            ErrorKind::InvalidConfig
        );
        profile.connection.scheme = "modbus-rtu".into();
        profile.measurements.first_mut().unwrap().address = "bad address".into();
        assert_eq!(
            request(&profile).unwrap_err().kind(),
            ErrorKind::InvalidConfig
        );
    }

    #[test]
    fn replays_scaled_temperatures_and_diagnostic_values() {
        let profile = SensorProfile::from_toml(SOLO).unwrap();
        let batch = request(&profile).unwrap();
        let values = replay(&profile, &batch, SAMPLE).unwrap();
        let value = values.first().unwrap();
        assert_eq!(value.raw, Some(PlcValue::I16(250)));
        assert_eq!(value.value, Some(PlcValue::F64(25.0)));
        assert_eq!(value.quality, Quality::Good);
        let failed = replay(&profile, &batch, &SAMPLE.replace("= 250", "= -32765")).unwrap();
        assert_eq!(failed.first().unwrap().quality, Quality::Bad);
        assert_eq!(
            failed.first().unwrap().quality_reason.as_deref(),
            Some("Temperature sensor not connected")
        );
    }

    #[test]
    fn invalid_fixtures_fail_without_echoing_input() {
        let profile = SensorProfile::from_toml(SOLO).unwrap();
        let batch = request(&profile).unwrap();
        for text in [
            "[not_values]".to_owned(),
            "[values]".to_owned(),
            SAMPLE.replace("= 250", "= 32768"),
            SAMPLE.replace("= 250", "= 'private'"),
            format!("{SAMPLE}\nextra = 2"),
            format!("{SAMPLE}\n[private]"),
        ] {
            let error = replay(&profile, &batch, &text).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::InvalidConfig);
            assert!(
                !error.to_string().contains("private"),
                "redacted fixture errors"
            );
        }
    }

    #[test]
    fn fixtures_preserve_scalar_types_and_reject_unsupported_values() {
        use toml::Value::{Boolean, Float, Integer, String as Text};
        let cases = [
            (Boolean(true), PlcValue::Bool(true)),
            (Integer(5), PlcValue::I8(5)),
            (Integer(5), PlcValue::I16(5)),
            (Integer(5), PlcValue::I32(5)),
            (Integer(5), PlcValue::I64(5)),
            (Integer(5), PlcValue::U8(5)),
            (Integer(5), PlcValue::U16(5)),
            (Integer(5), PlcValue::U32(5)),
            (Integer(5), PlcValue::U64(5)),
            (Float(2.5), PlcValue::F32(2.5)),
            (Float(2.5), PlcValue::F64(2.5)),
            (Text("a".into()), PlcValue::Char('a')),
            (Text("abc".into()), PlcValue::String("abc".into())),
        ];
        for (raw, expected) in cases {
            assert_eq!(scalar(Some(expected.value_type()), raw), Some(expected));
        }
        assert_eq!(scalar(Some(PlcValueType::F32), Float(f64::MAX)), None);
        assert_eq!(scalar(Some(PlcValueType::F64), Float(f64::NAN)), None);
        assert_eq!(scalar(Some(PlcValueType::U16), Integer(-1)), None);
        assert_eq!(scalar(Some(PlcValueType::List), Integer(1)), None);
        assert_eq!(scalar(None, Integer(1)), None);
    }

    #[cfg(feature = "opcua")]
    #[test]
    fn typed_opcua_replay_preserves_the_virtual_motor_fault() {
        let profile =
            SensorProfile::from_toml(include_str!("../../../interop/factory/profiles/motor.toml"))
                .unwrap();
        let text = include_str!("../../../interop/factory/profiles/fixtures/motor.toml");
        let values = replay(&profile, &request(&profile).unwrap(), text).unwrap();
        assert_eq!(values.len(), 3);
        assert!(
            values.iter().all(|v| v.quality == Quality::Bad),
            "shared status"
        );
        assert_eq!(values.first().unwrap().value, Some(PlcValue::F64(1.7)));
    }
}
