# S123. OPC UA milestone verification

The [M3 workflow](https://github.com/TheMadBotterINC/stonecrab/actions/runs/49205059293)
passed on commit `a0661c0` on 2026-12-13 (US Eastern). This is the tested
revision for the measurements below. It includes S121 and S122. The
[compatibility matrix](../COMPATIBILITY.md#opc-ua-operations) records
each operation at its demonstrated level. The highest level is
`interoperability-tested`. No controller or physical edge board was used.

## Contract and capabilities

The [driver and connection checks](../../crates/stonecrab/src/opcua/connection/tests.rs)
agree on read, write, browse and native subscription support. Writes still
require explicit read-write access. Ping returns `Unsupported`. Device
discovery has only a capability query. Both refusals leave transport
counters, time and state unchanged. A secure connection can perform its
own GetEndpoints exchange. A [table test](../../crates/stonecrab/src/opcua/driver.rs)
compares the workspace and crate READMEs with the six advertised flags.

Run `mise run interop-opcua-contract` to exercise the [public contract](../../crates/stonecrab/tests/opcua_contract.rs)
with each server in an isolated container. Anonymous None sessions use
the same read, writable variable, missing node and browse query.

| Server | Passed | Failed | Skipped | TCP opens | Frames sent | Bytes sent |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| open62541 v1.5.9 | 16 | 0 | 19 | 18 | 176 | 30,137 |
| asyncua 2.1.0 | 16 | 0 | 19 | 18 | 176 | 28,091 |

The macOS arm64 and [hosted Linux runs](https://github.com/TheMadBotterINC/stonecrab/actions/runs/49205059293/job/151371294794)
produced the same counts. Every skip must match a specific case and
include a reason. Eleven cases assume polling or different capabilities.
Eight require fault injection on demand. The scripted responder passed
all 24 applicable cases including those eight. Native notification and
transport loss tests run separately.

## Four interoperability jobs

| CI job | Result |
| --- | --- |
| [open62541](https://github.com/TheMadBotterINC/stonecrab/actions/runs/49205059293/job/151371294644) | 28 Rust tests, 41 native checks and the finite public Read example passed. |
| [asyncua](https://github.com/TheMadBotterINC/stonecrab/actions/runs/49205059293/job/151371294766) | The 12 cases shared with open62541 passed. Ten Python tests covered all 153 statements and 34 branch outcomes of the two peer modules. |
| [Transport faults](https://github.com/TheMadBotterINC/stonecrab/actions/runs/49205059293/job/151371294767) | Eight real-clock cases and six offline checks passed. The capture had zero malformed packets or tshark expert errors. |
| [Public contract](https://github.com/TheMadBotterINC/stonecrab/actions/runs/49205059293/job/151371294794) | One exact test ran on each peer. The [reports](https://github.com/TheMadBotterINC/stonecrab/actions/runs/49205059293/artifacts/16714262894) include each outcome and the measured TCP traffic. |

Under E19, [subscription recovery](opcua-s121.md#what-the-client-observed)
means the receiver drains and ends with `Disconnected`. A subsequent
operation reconnects and the caller subscribes again. The original
receiver stays closed. A separate restart test checks that an ambiguous
write is never replayed. The fault tests used anonymous None sessions.
[Secure sessions and renewal](opcua-s122.md) were checked separately.

## Codec and parity

The [service tests](../../crates/stonecrab/src/opcua/service_tests.rs)
round-trip the 14 request types used by the pinned Java driver and their
13 replies. CloseSecureChannel is one way. The checks require the expected
variant, exact wire bytes and matching request handles. They reject trailing
data, foreign handles and insufficient writer capacity.

All [23 upstream vectors](../../fixtures/opcua/UPSTREAM.md#equivalence-boundary)
decode with zero refusals. Twenty-two round-trip byte for byte. The Read
request canonicalizes its numeric NodeId from seven bytes to four. Six
service request vectors exercise the production encoder, including both
ActivateSession forms. The three carriers of encoding ID 811 decode as
DataChangeNotification with checked monitored item, value and timestamps.

The [parity record](../parity/opcua.md) retains all 228 original IDs from
`9d3a9d1`. Comparing the 195 IDs marked planned there with the S75
assignment table at `5f0e995` gave the same set. At S123, 190 of those
are implemented. E16 deferred Basic128Rsa15, Basic256, generated
certificates, their key size and their application URI. Across the
current 249 unique IDs, 211 are implemented and 38 carry explicit
deferral reasons. Three historical quirk labels were normalized so
their references and test names also pass through the parity checker.

## ARM binary sizes

The [cross job](https://github.com/TheMadBotterINC/stonecrab/actions/runs/49205059293/job/151371294540)
used Rust 1.99.1 on Ubuntu 26.04. [The script](../../scripts/cross-footprint.sh)
builds the same [registry example](../../crates/stonecrab/examples/feature_footprint.rs)
in clean directories with default features disabled. The two builds
select `modbus` and `modbus,opcua`. Both use thin LTO, one codegen
unit, overflow checks and line tables. The script checks the ELF machine
and the presence of the expected drivers before stripping a copy with
GNU strip. Values below are file lengths in bytes.

| Linux target | File | Modbus | Modbus + OPC UA | Increase |
| --- | --- | ---: | ---: | ---: |
| aarch64-unknown-linux-gnu | Linked | 6,138,424 | 21,447,920 | 15,309,496 |
| aarch64-unknown-linux-gnu | Stripped | 923,048 | 3,741,192 | 2,818,144 |
| armv7-unknown-linux-gnueabihf | Linked | 5,533,068 | 25,906,140 | 20,373,072 |
| armv7-unknown-linux-gnueabihf | Stripped | 921,016 | 2,756,132 | 1,835,116 |

The [cross artifact](https://github.com/TheMadBotterINC/stonecrab/actions/runs/49205059293/artifacts/16714148092)
includes TSV and JSON reports, build details, ELF headers and checksums.
The additional stripped size was 2.69 MiB on AArch64 and 1.75 MiB on
ARMv7. Application code, workload and linker choices can change these
figures.

**ARM peak RSS was not measured.** The cross-built binaries were never
executed. On the [Linux x86-64 host](https://github.com/TheMadBotterINC/stonecrab/actions/runs/49205059293/job/151371294304)
the same example created 10,000 driver registries without connecting.
The process high-water marks were 2,576 KiB for Modbus and 3,108 KiB
with OPC UA, an increase of 532 KiB in that run. These figures exclude
compilation and do not estimate memory during a session or on a board.

## Remaining checks

- The macOS workspace passed formatting, strict Clippy, 2,840 tests,
  603 doctests, rustdoc and the minimal build. The 112 ignored tests
  include the separately run integrations. Linux ran 2,850 tests in
  the [coverage job](https://github.com/TheMadBotterINC/stonecrab/actions/runs/49205059293/job/151371294697).
- Both line checks covered 14,015 of 14,015 handwritten OPC UA lines.
  Local nightly branch coverage was 1,765 of 1,792 (98.49%) for OPC UA
  and 3,866 of 4,028 (95.98%) overall. Generated service cases have
  separate positive and negative vectors.
- All 440 implemented or automatically verified rows across the repository
  passed reference checks, along with nine checker self-tests. Both
  generator runs matched the committed output. The generator passed
  53 tests and three comparison self-tests.
- All 59 feature combinations, the examples, dependency policy, unused
  dependency check and semver comparison with 0.3.0 passed. The crate
  matched the 285 reviewed package paths. [Fuzz smoke](https://github.com/TheMadBotterINC/stonecrab/actions/runs/49205059293/job/151371294676)
  ran all 19 targets for 60 seconds each, including ten OPC UA targets.

This completes the software checks for M3. Hardware verification is
deferred under E4. Publishing a release requires separate approval.
