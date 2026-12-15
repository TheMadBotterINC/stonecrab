#!/usr/bin/env bash
# Linux, S123. Compare the same release example as feature-footprint.sh.
# Requires both Rust targets and the GNU cross toolchains in CI's cross job.
# The foreign executables are never run. No target RSS is inferred.
set -euo pipefail
cd "$(dirname "$0")/.."
export LC_ALL=C AWS_LC_SYS_USE_SYSTEM=0
export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc
export CARGO_TARGET_ARMV7_UNKNOWN_LINUX_GNUEABIHF_LINKER=arm-linux-gnueabihf-gcc

out=target/cross-footprint
mkdir -p "$out"
work=$(mktemp -d "$PWD/target/cross-footprint-build.XXXXXX")
trap 'rm -rf "$work"' EXIT

{
  printf 'Revision: %s\n' "$(git rev-parse HEAD)"
  echo 'Workload: feature_footprint, no-I/O driver registry, 10000 iterations'
  echo 'Features: --no-default-features --features modbus or modbus,opcua'
  echo 'Sizes: linked release ELF file, then a copy stripped with GNU strip --strip-all'
  echo 'Target RSS: not measured (cross builds only)'
  echo "AWS_LC_SYS_USE_SYSTEM=$AWS_LC_SYS_USE_SYSTEM"
  sed -n '/^\[profile.release\]/,/^$/p' Cargo.toml
  uname -srm
  grep '^PRETTY_NAME=' /etc/os-release
  lscpu | grep -E '^(Architecture|CPU\(s\)|Model name):'
  rustc -Vv
  cargo -V
  sha256sum Cargo.lock Cargo.toml crates/stonecrab/Cargo.toml crates/stonecrab/examples/feature_footprint.rs
} > "$out/build.txt"

# Check the actual linker output. An archive, a host build or a probe whose
# drivers were removed by optimization would make this comparison meaningless.
verify() {
  local binary=$1 tools=$2 machine=$3 features=$4
  "$tools-readelf" -h "$binary" > "$work/header"
  grep -Eq "^ +Machine: +$machine$" "$work/header" &&
    grep -Eq '^ +Type: +(DYN|EXEC) ' "$work/header" ||
    { echo "Unexpected ELF for $tools ($features)" >&2; return 1; }
  "$tools-nm" --defined-only "$binary" > "$work/symbols"
  grep -q ModbusTcpDriver "$work/symbols" ||
    { echo "Missing Modbus TCP driver for $tools ($features)" >&2; return 1; }
  if grep -q OpcuaDriver "$work/symbols"; then
    [[ "$features" == modbus,opcua ]] || { echo 'Unexpected OPC UA driver' >&2; return 1; }
  else
    [[ "$features" == modbus ]] || { echo 'Missing OPC UA driver' >&2; return 1; }
  fi
}

measure() {
  local target=$1 tools=$2 machine=$3 features dir binary i=0
  local -a linked stripped
  "$tools-gcc" --version >> "$out/build.txt"
  "$tools-strip" --version >> "$out/build.txt"
  for features in modbus modbus,opcua; do
    dir="$work/$target/$features"
    cargo build --locked -p stonecrab --release --no-default-features --features "$features" \
      --example feature_footprint --target "$target" --target-dir "$dir"
    binary="$dir/$target/release/examples/feature_footprint"
    verify "$binary" "$tools" "$machine" "$features"
    "$tools-strip" --strip-all -o "$binary.stripped" "$binary"
    linked[i]=$(stat -c '%s' "$binary")
    stripped[i]=$(stat -c '%s' "$binary.stripped")
    (( stripped[i] > 0 && stripped[i] < linked[i] )) ||
      { echo "Invalid stripped size for $target ($features)" >&2; return 1; }
    printf '\n%s %s\n' "$target" "$features" >> "$out/build.txt"
    cat "$work/header" >> "$out/build.txt"
    (cd "$(dirname "$binary")" && sha256sum feature_footprint feature_footprint.stripped) >> "$out/build.txt"
    i=$((i + 1))
  done
  printf '%s\t%d\t%d\t%d\t%d\t%d\t%d\n' "$target" \
    "${linked[0]}" "${linked[1]}" "$((linked[1] - linked[0]))" \
    "${stripped[0]}" "${stripped[1]}" "$((stripped[1] - stripped[0]))" | tee -a "$out/report.tsv"
}

printf 'target\tmodbus_bytes\tmodbus_opcua_bytes\tdelta_bytes\tmodbus_stripped_bytes\tmodbus_opcua_stripped_bytes\tdelta_stripped_bytes\n' > "$out/report.tsv"
measure aarch64-unknown-linux-gnu aarch64-linux-gnu AArch64
measure armv7-unknown-linux-gnueabihf arm-linux-gnueabihf ARM
python3 - "$out" <<'PY'
import csv
import json
import pathlib
import sys

out = pathlib.Path(sys.argv[1])
with (out / "report.tsv").open() as source:
    rows = list(csv.DictReader(source, delimiter="\t"))
for row in rows:
    for key in row.keys() - {"target"}:
        row[key] = int(row[key])
(out / "report.json").write_text(json.dumps(rows, indent=2) + "\n")
PY
echo 'Linked and stripped ELF file sizes in bytes. Delta is Modbus + OPC UA minus Modbus.'
cat "$out/report.tsv"
