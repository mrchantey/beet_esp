#!/usr/bin/env bash
# Measurement only, of the factory's smaller-runtimes phase 1: the M5StickS3's
# firmware built as `board.sh check beet_esp m5-stick-s3` builds it, once a
# variant, each image's bytes and sections written as a row.
#
#   scripts/cost.sh <out dir> <beet_fork trial>=<commit>,.. <variant>..
#
# A variant is `<beet_fork trial>/<cargo features, or none>`, ie `base/none` or
# `shared/cost_component,cost_200`. It moves ../beet_fork to the trial's commit
# and back to where it was. No budget is applied, since a trial may exceed it.
set -euo pipefail
cd "$(dirname "$0")/.."
out=$(realpath -m "${1:?out dir}") trials=${2:?trials}
shift 2
mkdir -p "$out"
fork=../beet_fork
[[ -z $(git -C $fork status --porcelain) ]] || { echo "cost: $fork has changes" >&2; exit 1; }
back=$(git -C $fork rev-parse HEAD)
trap 'git -C $fork checkout --quiet --detach "$back"' EXIT
. ./esp-env.sh
cargo=cargo
command -v cargo-queue >/dev/null && cargo=cargo-queue
elf=${CARGO_TARGET_DIR:-target}/xtensa-esp32s3-none-elf/release/beet_esp
table=$out/sizes.tsv
[[ -f $table ]] || printf 'variant\tbeet_fork\timage\ttext\trodata\tdata\tother\tseconds\n' >"$table"
for variant in "$@"; do
	trial=${variant%%/*} features=${variant#*/}
	commit=$(tr , '\n' <<<"$trials" | sed -n "s/^$trial=//p")
	[[ -n $commit ]] || { echo "cost: no trial \`$trial\`" >&2; exit 1; }
	git -C $fork checkout --quiet --detach "$commit"
	[[ $features == none ]] && features= || features=,$features
	name=$(tr '/,' '--' <<<"$variant")
	start=$SECONDS
	# the board's own profile, `board.sh`'s `features` and `profile`
	if ! $cargo build --release --bin beet_esp --no-default-features \
		--features "m5_stick_s3,scene_server,quickjs,flash_store$features" \
		--config 'profile.release.opt-level="z"' \
		--config 'unstable.build-std-features=["optimize_for_size"]' \
		--config 'env.ESP_ALLOC_CONFIG_HEAP_ALGORITHM="TLSF"' >"$out/$name.log" 2>&1; then
		printf '%s\t%s\tfailed, see %s.log\n' "$variant" "${commit:0:9}" "$name" | tee -a "$table"
		continue
	fi
	# the app image itself, with no table to refuse one past its partition
	espflash save-image --chip esp32s3 --flash-size 32mb "$elf" "$out/$name.bin" >>"$out/$name.log" 2>&1 || true
	image=$(stat -c %s "$out/$name.bin" 2>/dev/null || echo "?")
	rm -f "$out/$name.bin"
	sections=$(readelf -SW "$elf" | sed 's/^ *\[ *[0-9]*\] *//' | python3 -c '
import sys
sizes = dict(text=0, rodata=0, data=0, other=0)
for line in sys.stdin:
    cells = line.split()
    if len(cells) < 7 or not cells[0].startswith(".") or "A" not in cells[6] or cells[1] == "NOBITS":
        continue
    key = {".text": "text", ".rodata": "rodata", ".data": "data"}.get(cells[0], "other")
    sizes[key] += int(cells[4], 16)
print(*sizes.values(), sep="\t")')
	printf '%s\t%s\t%s\t%s\t%s\n' "$variant" "${commit:0:9}" "$image" "$sections" "$((SECONDS - start))" | tee -a "$table"
	# the types whose components reflect, by the functions compiled for each
	nm -SC --size-sort "$elf" | gzip >"$out/$name.symbols.gz" || true
done
