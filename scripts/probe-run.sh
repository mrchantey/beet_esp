#!/usr/bin/env bash
# cargo's runner for the chip: `probe-rs run` with the flash layout the
# firmware carries (`scripts/partition-table.sh`), so each board's firmware is
# flashed with its own.
set -euo pipefail
table=$("$(dirname "$0")/partition-table.sh" "${1:?usage: probe-run.sh <elf> [args..]}")
exec probe-rs run --chip=esp32s3 --idf-partition-table="$table" --preverify --always-print-stacktrace --no-location "$@"
