# Virtual factory

Exercise Stonecrab on six simulated machines without a PLC, serial port or
network device. One process publishes a new snapshot every 250 ms using
pymodbus 3.8.6 and asyncua 1.1.8. The Rust examples use the public Stonecrab
drivers over real loopback sockets. All 19 measurements and six device profiles
are synthetic. This setup provides no evidence of physical hardware behavior.

## Run the checks

From the repository root, with Rust and Docker Compose available, run
`mise run factory` for the same offline validation and integrated outage check
as CI. To run just the network tests and their unit suites, use either command
below. The second also disconnects all six devices during acquisition.

```sh
bash interop/factory/check.sh
bash interop/factory/check.sh --outage
```

Both runs test the Rust examples and Python peers, browse four typed CNC
variables, read each three times, then check normal acquisition and a sensor
fault. The Rust clients are read-only. The Python suite opens private loopback
listeners inside its test container and verifies that writes to all eight OPC UA
variables and all four Modbus register blocks are explicitly refused.
Each run creates its own Compose project, removes it on exit and writes
logs under `target/interop-evidence/factory/`. Set `INTEROP_EVIDENCE_DIR` to
change the parent directory. The tests require three free ports. To use
alternatives, export `STONECRAB_MODBUS_PORT`, `STONECRAB_RTU_PORT` and
`STONECRAB_OPCUA_PORT` in the shell running the checks.

| Log | What must happen |
| --- | --- |
| `coverage.log` | Unit and loopback tests pass with 100% statement and branch coverage of `plant.py` and `server.py`. Refused writes, an invalid register and a port already in use are deliberate tests. |
| `browse.log` | All four CNC variables are readable, read-only UInt16 scalars. The walk completes without truncation. |
| `normal.log` | Every measurement reports Good, with no failures. |
| `faults.log` | Each measurement goes from Good to Bad to Good while all links stay up. |
| `outage.log` (optional) | After all 19 values arrive, the script stops only its simulator for three seconds. Each value goes Stale once with the previous value and receipt time intact. All six connections observe failures and deliver fresh readings before the 15-second client exits. |

## Explore by hand

The supplied Compose file publishes only on `127.0.0.1`. Use these peers only
for local tests. OPC UA uses anonymous access and SecurityPolicy None. The
browse example requires an explicit `--allow-none`.

```sh
docker compose -f interop/factory/compose.yaml up --build --wait
cargo run --locked -p stonecrab --example factory --features opcua -- --expect-good
cargo run --locked -p stonecrab --example opcua_browse --features opcua -- --allow-none 'ns=2;s=Motor' 5
STONECRAB_SCENARIO=faults docker compose -f interop/factory/compose.yaml up --wait --force-recreate
cargo run --locked -p stonecrab --example factory --features opcua -- --expect-recovery
docker compose -f interop/factory/compose.yaml down
```

The [factory example](../../crates/stonecrab/examples/factory.rs) drives one
acquisition per device for five seconds at 250 ms intervals. To see a full
eight-second conveyor cycle, set `STONECRAB_DURATION_MS=10000`. Use
`STONECRAB_INTERVAL_MS` to change the client's polling interval. A slower
poll can miss a short fault. The `faults` scenario starts its one-shot timer on
the first valid Modbus holding-register read, keeps status clear for five ticks,
then sets bit zero on all six assets for four ticks. Recreate the service to
arm it again. A transport restart resets simulation time and counters.

## Wire map

All signals are unsigned 16-bit words. Each profile maps its status bit to Bad
and sets a two-second stale threshold. For Modbus, use unit 1, FC03 and
`address-convention=plc4x`. Logical holding register 1 is wire address 0.
The conveyor uses RTU frames with CRC over a TCP gateway. No RS-485 hardware
or electrical timing is simulated.

| Asset and profile | Endpoint | Logical holding registers or OPC UA variables |
| --- | --- | --- |
| [Boiler](profiles/boiler.toml) | Modbus TCP 15020 | 1 temperature in tenths of °C, 2 status, 3 pressure in tenths of bar, 4 level %, 5 tick |
| [Meter](profiles/meter.toml) | Modbus TCP 15020 | 11 voltage in tenths of V, 12 status, 13 current in tenths of A, 14 power W, 15 energy in hundredths of kWh |
| [Environment](profiles/environment.toml) | Modbus TCP 15020 | 21 temperature in tenths of °C, 22 status, 23 relative humidity %, 24 air quality ppm, 25 tick |
| [Conveyor](profiles/conveyor.toml) | Modbus RTU over TCP 15021 | 1 speed mm/s, 2 status, 3 proximity, 4 running, 5 tick |
| [CNC](profiles/cnc.toml) | OPC UA 14840 | `ns=2;s=CNC/` followed by `Speed` rpm, `Status`, `Load` %, or `Count` cycles |
| [Motor](profiles/motor.toml) | OPC UA 14840 | `ns=2;s=Motor/` followed by `Vibration` in hundredths of mm/s, `Status`, `Temperature` in tenths of °C, or `Runtime` seconds |

Counters wrap at 65,536. The meter integrates power over simulation ticks,
CNC speed and motor vibration follow load, and proximity pulses stop when the
belt stops. [plant.py](plant.py) can reproduce any tick directly. Network
scheduling determines which ticks an application observes.

The peer updates the eight read-only OPC UA variables with one source timestamp
per tick. A Python test uses an asyncua subscription and checks that Publish
delivers changes for CNC speed and motor vibration across two timestamps.
The Rust examples here use browse and polling. The peer test alone makes no
claim about the Rust driver's support for native subscriptions.

## Validate profiles offline

The [profile validator](../../crates/stonecrab/examples/profile_validate.rs)
works without the server. Omit `--fixture` to see the required keys and types.
The SOLO fixture yields 25.0 °C. The motor fixture deliberately sets every
fault bit, so all three readings have Bad quality. Exit status reflects input
validity, including the presence and type of every raw value.

```sh
cargo run --locked --example profile_validate -- profiles/documented/modbus-rtu/solo_slm1_c.toml --fixture interop/factory/profiles/fixtures/solo.toml
cargo run --locked --example profile_validate --features opcua -- interop/factory/profiles/motor.toml --fixture interop/factory/profiles/fixtures/motor.toml
```

## Run the peers without Docker

On a Unix host with Python 3.11, use an isolated environment from the repository
root. Run the Rust commands from a second terminal after the server says
`READY`. Use Ctrl-C to stop it. Reserve `--container` for Compose, which
isolates the container's listening sockets and publishes only loopback ports.

```sh
python3.11 -m venv target/factory-venv
source target/factory-venv/bin/activate
python -m pip install -r interop/factory/requirements.txt
bash interop/factory/test.sh
python -Bu interop/factory/server.py --scenario normal
```

To measure LLVM line coverage for all three Rust examples separately, stop
the local peer and run the following with the Python environment above.

```sh
rustup component add llvm-tools-preview
bash interop/factory/rust-coverage.sh
```

The script starts its own peer on temporary loopback ports. It requires all
instrumented lines in each example to be covered across the combined test and
executable runs. Reports are under `target/factory-rust-coverage/`.

The Docker image installs only pinned Python 3.12 wheels and checks that the
dependency list is complete. It precomputes asyncua's standard namespace
to keep tracing its generated initialization code out of the test startup path.
All peers and test dependencies stay outside the Rust package. See
[PROVENANCE.toml](PROVENANCE.toml) for origins and dependency pins.

## Local verification on 2026-12-13

On macOS arm64 with Colima and Docker Compose 5.7.1, the integrated check
passed with ports 25020, 25021 and 24840 and `--outage`. The Rust example
suites passed 15 tests. The nine Python tests covered all 131 statements and
26 branches in the model and server. Browse returned four read-only UInt16
variables without truncation. All 12 readbacks had status zero.

The clean run delivered 380 Good measurements. The fault run delivered 380
observations including 76 Bad, with no failed reads. The transport outage
produced 19 stale transitions with their previous receipt times intact.
Every tag recovered in both cases. Exact sample counts depend on scheduling.

The image also built locally for Linux x86-64 under emulation. The nine
Python tests passed there with the same coverage and explicit write refusals.
Linux mawk accepted both recovery logs and rejected the clean log as a fault
trace. The Rust clients for these checks ran on macOS.
