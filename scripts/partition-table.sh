#!/usr/bin/env bash
# Writes the flash layout a firmware carries, its `.beet_esp.partitions`
# section (`beet_esp::board::TargetBoard`), beside it as `<elf>.partitions.csv`
# and prints that path, for probe-rs's `--idf-partition-table`.
#
#   partition-table.sh <elf>
set -euo pipefail

elf=${1:?usage: partition-table.sh <elf>}
table=$elf.partitions.csv
# the esp toolchain's own objcopy, which reads its Xtensa images
sysroot=$(rustc --print sysroot)
host=$(rustc -vV | sed -n 's/^host: //p')
"$sysroot/lib/rustlib/$host/bin/rust-objcopy" -O binary \
	--only-section=.beet_esp.partitions "$elf" "$table"
if [[ ! -s $table ]]; then
	echo "partition-table: \`$elf\` carries no flash layout, build it with \`beet_esp::esp_app_desc!\` (\`#[beet_esp::main]\` emits it)" >&2
	exit 1
fi
printf '%s\n' "$table"
