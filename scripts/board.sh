#!/usr/bin/env bash
# A board's firmware and secrets, run by `main.bsx`'s `build`, `flash`,
# `monitor`, `board/*` and `box/*` verbs. Every write to a board is a dry run
# printing its plan unless given `--execute`.
#
#   board.sh secrets <role> [--execute]   write the role's secrets partition
#   board.sh build <bin> [board]          build a firmware, refusing one over its
#                                         board's app partition
#   board.sh check <bin> [board]          build as a step of a suite, never queuing and
#                                         refusing a warning
#   board.sh flash <bin> [board] [--execute]
#                                         build, then flash bootloader, table and app
#   board.sh monitor <bin>                stream a running firmware's RTT log
#   board.sh test <board>                 run its firmware's on-device tests
#   board.sh check-test <board>           compile them as a step of a suite, refusing a
#                                         warning, and link the stick's, refusing one
#                                         over its app partition
#
# The secrets come from the launch's environment, where `main.bsx`'s
# `<Secrets/>` loads `secrets.toml`'s records, and reach the board alone: the
# partition image lives in a private tmpfs directory removed on exit. A
# board's labels per role:
#
#   station     WIFI_SSID, WIFI_PASSWORD (the home network)
#   box         the station's, AP_SSID, AP_PASSWORD, PROXY_CREDENTIAL, the
#               hex of SHA-256(kiosk:proxy:BOX_PROXY_PASSWORD), and
#               ALLOWED_HOSTS, the hosts the proxy tunnels to, never a secret:
#               the verb sets it to what the box encloses reaches (`Command`'s
#               `hosts_env`), the frame's in an operator's entry (`box.bsx`)
#   box-test    the box's, its ALLOWED_HOSTS the hosts box-client's on-device
#               tests reach, as `main.bsx` declares them
#   box-client  WIFI_SSID, WIFI_PASSWORD (the box's network), PROXY_USERNAME,
#               PROXY_PASSWORD
#
# The boards the scene server, `beet_esp`, is built for: `alvik`, `m5-stick-s3`,
# `m5-core-s3` and `devkit`, a bare ESP32-S3. The proxy box is built for one.
# Each is a `<Runtime/>` in `main.bsx`, which declares its features and budget.
#
# With more than one probe connected, name the board with probe-rs's own
# `PROBE_RS_PROBE=<VID:PID:serial>`, from `probe-rs list`.
#
# A firmware is flashed with the flash layout it carries
# (`scripts/partition-table.sh`), and a role's secrets are written where the
# table the board was flashed with puts its `secrets` partition.
set -euo pipefail
# a failed `$(record ..)` stops the script, not only its subshell
shopt -s inherit_errexit

cd "$(dirname "$0")/.."

# the proxy's username and realm, which the box's credential hash is made in
readonly PROXY_USERNAME=kiosk
readonly PROXY_REALM=proxy
readonly CHIP=esp32s3

# what builds: a shared machine queues its builds, and a step of a suite builds in
# the turn the suite was given
cargo=cargo
command -v cargo-queue >/dev/null && cargo=cargo-queue

die() {
	echo "board: $*" >&2
	exit 1
}

# the value of the record named $1, or a refusal naming it
record() {
	[[ -n ${!1:-} ]] || die "no \`$1\` record: \`beet secrets/set $1 --role=env_var\` writes it to secrets.toml"
	printf '%s' "${!1}"
}

# refuse unless one probe is connected or PROBE_RS_PROBE names one, never
# printing a serial
require_probe() {
	[[ -n ${PROBE_RS_PROBE:-} ]] && return
	local count
	count=$(probe-rs list 2>/dev/null | grep -c -- '--' || true)
	case $count in
	1) ;;
	0) die "no probe connected" ;;
	*) die "$count probes connected: set PROBE_RS_PROBE=<VID:PID:serial> from \`probe-rs list\`" ;;
	esac
}

# which board the plan names, without its serial
probe_name() {
	if [[ -n ${PROBE_RS_PROBE:-} ]]; then echo "the probe PROBE_RS_PROBE names"; else echo "the one connected probe"; fi
}

# the offset and size of the `secrets` partition in the table the board on
# serial port $1 was flashed with, read from its flash at 0x8000 into dir $2
secrets_partition() {
	local port=$1 dir=$2
	espflash read-flash --chip $CHIP --port "$port" 0x8000 0xc00 "$dir/table.bin" 2>&1 | redact >&2
	espflash partition-table --to-csv "$dir/table.bin" -o "$dir/table.csv" >&2 ||
		die "$(probe_name) holds no partition table: flash a beet firmware first"
	awk -F, '$1 ~ /^secrets *$/ { gsub(/ /, ""); print $4, $5 }' "$dir/table.csv"
}

# the ALLOWED_HOSTS the verb set, its host patterns joined by commas, or a
# refusal; the box refuses a malformed one at boot
allowed_hosts() {
	local hosts=${ALLOWED_HOSTS:-}
	[[ -n $hosts ]] || die "no \`ALLOWED_HOSTS\`: run the box's verb from an entry declaring what it encloses, ie \`box.bsx\`'s"
	[[ $hosts =~ ^[a-z0-9.*_:,-]+$ ]] || die "\`ALLOWED_HOSTS\` holds a character no host pattern has: lowercase names, IP literals and a leading \`*.\`"
	printf '%s' "$hosts"
}

# the role's labels as a JSON object on stdout, read from the environment;
# each value is exported to jq rather than passed as an argument, so none
# shows in a process listing. Run in a command substitution, so no export
# outlives it.
role_body() {
	local password
	case $1 in
	station)
		WIFI_SSID=$(record WIFI_SSID)
		WIFI_PASSWORD=$(record WIFI_PASSWORD)
		export WIFI_SSID WIFI_PASSWORD
		jq -cn '{WIFI_SSID: env.WIFI_SSID, WIFI_PASSWORD: env.WIFI_PASSWORD}'
		;;
	box | box-test)
		ALLOWED_HOSTS=$(allowed_hosts)
		WIFI_SSID=$(record WIFI_SSID)
		WIFI_PASSWORD=$(record WIFI_PASSWORD)
		AP_SSID=$(record BOX_AP_SSID)
		AP_PASSWORD=$(record BOX_AP_PASSWORD)
		password=$(record BOX_PROXY_PASSWORD)
		PROXY_CREDENTIAL=$(printf '%s' "$PROXY_USERNAME:$PROXY_REALM:$password" | sha256sum | cut -d' ' -f1)
		export WIFI_SSID WIFI_PASSWORD AP_SSID AP_PASSWORD PROXY_CREDENTIAL ALLOWED_HOSTS
		jq -cn '{WIFI_SSID: env.WIFI_SSID, WIFI_PASSWORD: env.WIFI_PASSWORD,
			AP_SSID: env.AP_SSID, AP_PASSWORD: env.AP_PASSWORD,
			PROXY_CREDENTIAL: env.PROXY_CREDENTIAL,
			ALLOWED_HOSTS: env.ALLOWED_HOSTS}'
		;;
	box-client)
		WIFI_SSID=$(record BOX_AP_SSID)
		WIFI_PASSWORD=$(record BOX_AP_PASSWORD)
		PROXY_PASSWORD=$(record BOX_PROXY_PASSWORD)
		export WIFI_SSID WIFI_PASSWORD PROXY_PASSWORD PROXY_USERNAME
		jq -cn '{WIFI_SSID: env.WIFI_SSID, WIFI_PASSWORD: env.WIFI_PASSWORD,
			PROXY_USERNAME: env.PROXY_USERNAME, PROXY_PASSWORD: env.PROXY_PASSWORD}'
		;;
	*) die "unknown role \`$1\`: station, box, box-test or box-client" ;;
	esac
}

# write the partition image for body $2 of partition size $3 to file $1:
# `beetsec1`, the body's length as a little-endian u32, the body, then 0xFF
# to the partition's end, so no earlier body survives past this one
write_image() {
	local file=$1 body=$2 size=$3 len
	# bytes, not characters: an SSID may be any UTF-8
	len=$(printf '%s' "$body" | wc -c)
	((len + 12 <= size)) || die "the secrets ($len bytes) overrun the partition ($size bytes)"
	{
		printf 'beetsec1'
		printf "\\x$(printf %02x $((len & 255)))\\x$(printf %02x $((len >> 8 & 255)))\\x$(printf %02x $((len >> 16 & 255)))\\x$(printf %02x $((len >> 24 & 255)))"
		printf '%s' "$body"
		head -c $((size - len - 12)) /dev/zero | tr '\0' '\377'
	} >"$file"
}

secrets() {
	local role=${1:?role} execute=${2:-}
	local body offset size
	body=$(role_body "$role")
	require_probe
	echo "role \`$role\`: $(jq -r 'keys | join(", ")' <<<"$body")"
	# the one label that is no secret, printed for review
	jq -r 'select(.ALLOWED_HOSTS) | "allowed hosts: \(.ALLOWED_HOSTS)"' <<<"$body"
	echo "into the \`secrets\` partition of $(probe_name), where the table it was flashed with puts it"
	if [[ $execute != --execute ]]; then
		echo "dry run: run the verb's \`execute\` form to write it"
		return
	fi
	local dir
	dir=$(mktemp -d "${XDG_RUNTIME_DIR:-/tmp}/board-secrets.XXXXXX")
	# expanded now: the trap fires after this function's locals are gone
	# shellcheck disable=SC2064
	trap "rm -rf '$dir'" EXIT
	# espflash, not probe-rs: probe-rs 0.32 ignores `--base-address` for this
	# chip, writing the image over the bootloader at 0
	local port
	port=$(serial_port)
	read -r offset size <<<"$(secrets_partition "$port" "$dir")"
	[[ -n $offset ]] || die "the table $(probe_name) was flashed with has no \`secrets\` partition"
	echo "the \`secrets\` partition is at $offset ($((size)) bytes)"
	write_image "$dir/secrets.bin" "$body" $((size))
	espflash write-bin --chip $CHIP --port "$port" "$offset" "$dir/secrets.bin" 2>&1 | redact
	espflash read-flash --chip $CHIP --port "$port" "$offset" $((size)) "$dir/readback.bin" 2>&1 | redact
	cmp -s "$dir/secrets.bin" "$dir/readback.bin" || die "the partition read back differs from what was written"
	echo "wrote and verified role \`$role\`; the board has reset"
}

# a tool's output with the board's serial and MAC addresses masked
redact() {
	sed -uE 's#/dev/serial/by-id/[^ '"'"']*#<port>#g; s/([0-9a-fA-F]{2}:){5}[0-9a-fA-F]{2}/<mac>/g'
}

# the USB serial device of the board the probe names, found by its whole
# serial number, a MAC address whose colons a suffix match must keep, and
# never printed
serial_port() {
	local probe=${PROBE_RS_PROBE:-}
	[[ -n $probe ]] || probe=$(probe-rs list 2>/dev/null | grep -oE '303a:1001:[^ ]+' | head -1)
	local serial=${probe#*:*:}
	local port
	port=$(find /dev/serial/by-id -name "*${serial}*" -print -quit 2>/dev/null)
	[[ -n $port ]] || die "no serial device for $(probe_name)"
	printf '%s' "$port"
}

# the runtime `main.bsx` declares for firmware binary $1 and board $2, as json:
# the one place a firmware's features and size budget are written
declared() {
	local name
	case $1:${2:-} in
	proxy-box:) name=proxy-box ;;
	proxy-box:*) die "\`proxy-box\` is built for one board, name none" ;;
	beet_esp:?*) name=$2 ;;
	beet_esp:) die "name a board: alvik, m5-stick-s3, m5-core-s3 or devkit" ;;
	*) die "unknown firmware \`$1\`: proxy-box or beet_esp" ;;
	esac
	just cargo="$cargo" beet runtimes . --name="$name" | jq -ce '.[0]' ||
		die "\`main.bsx\` declares no firmware \`$name\`"
}

# the cargo arguments the firmware declared as $1 builds with
features() {
	printf -- '--no-default-features --features %s' "$(jq -r '.features | join(",")' <<<"$1")"
}

# the cargo config the firmware declared as $1 builds with. Its heap allocates in
# constant time, `TLSF`, where the default walks every gap from the heap's
# start, each a read of PSRAM, which was most of a frame. That takes 12.6 KB of
# internal SRAM from the main task's stack, so a firmware has it once its
# deepest stack is known to fit (`stack: peak`, which `HealthPlugin` logs), which
# the Alvik's is not. The stick's 8 MB flash holds its firmware only when built
# for size, std's own code included, its frames slower for it.
profile() {
	local name
	name=$(jq -r .name <<<"$1")
	[[ $name == alvik ]] || printf -- '--config env.ESP_ALLOC_CONFIG_HEAP_ALGORITHM="TLSF" '
	[[ $name != m5-stick-s3 ]] ||
		printf -- '--config profile.release.opt-level="z" --config unstable.build-std-features=["optimize_for_size"]'
}

elf() {
	echo "${CARGO_TARGET_DIR:-target}/xtensa-esp32s3-none-elf/release/$1"
}

build() {
	local bin=${1:?bin} runtime features
	runtime=$(declared "$bin" "${2:-}")
	features=$(features "$runtime")
	. ./esp-env.sh
	# shellcheck disable=SC2086
	$cargo build --release --bin "$bin" $features $(profile "$runtime")
	check_size "$(elf "$bin")" "$runtime"
}

# `build` as a step of a suite: in the turn the suite was given, never queuing
# again behind other builds, and refusing a warning
check() {
	local cargo=cargo bin=${1:?bin} runtime features log
	runtime=$(declared "$bin" "${2:-}")
	features=$(features "$runtime")
	. ./esp-env.sh
	# shellcheck disable=SC2086
	log=$(cargo build --release --bin "$bin" $features $(profile "$runtime") 2>&1) || die "$log"
	! grep -qE '^(warning|error)' <<<"$log" || die "$log"
	check_size "$(elf "$bin")" "$runtime"
}

# the cargo arguments of the on-device tests of board $1's firmware, built with
# its features and profile, a line for each image they take
test_args() {
	local board=${1:?board} runtime features profile
	runtime=$(declared beet_esp "$board")
	features=$(features "$runtime")
	profile=$(profile "$runtime")
	# the harness leaves the stick's image no room beside its store, so the
	# store's tests are an image of their own, over the layout it ships with and
	# last, so the board is left with it
	if [[ $board == m5-stick-s3 ]]; then
		echo "--release -p beet_esp --lib ${features/,flash_store/} $profile"
		features='--no-default-features --features m5_stick_s3,flash_store,action'
	fi
	echo "--release -p beet_esp --lib $features $profile"
}

# the on-device tests of board $1's firmware
test_board() {
	local images args
	args=$(test_args "$@")
	mapfile -t images <<<"$args"
	. ./esp-env.sh
	require_probe
	for args in "${images[@]}"; do
		# built in its turn, then run outside the queue
		# shellcheck disable=SC2086
		$cargo test $args --no-run
		# shellcheck disable=SC2086
		cargo test $args
	done
}

# `test` compiled and not run, as a step of a suite: refusing a warning. The
# stick's flash has the least room, so its images alone are linked and measured
check_test() {
	local cargo=cargo images args log command=(check --tests)
	[[ ${1:-} != m5-stick-s3 ]] || command=(test --no-run)
	args=$(test_args "$@")
	mapfile -t images <<<"$args"
	. ./esp-env.sh
	for args in "${images[@]}"; do
		# shellcheck disable=SC2086
		log=$(cargo "${command[@]}" $args 2>&1) || die "$log"
		! grep -qE '^(warning|error)' <<<"$log" || die "$log"
		[[ ${command[0]} == test ]] || continue
		check_size "$(sed -nE 's/^ *Executable .*\((.*)\)$/\1/p' <<<"$log")" "$(jq -cn --arg name "$1 tests" '{name: $name}')"
	done
}

# refuse a built image, the elf $1, larger than the app partition of the layout it
# carries, which a flash would find only at the board, or than the budget the
# runtime declared as $2 gives it
check_size() {
	local elf=$1 name table offset size end=0 flash=1 image report
	name=$(jq -r .name <<<"$2")
	table=$(scripts/partition-table.sh "$elf")
	# the smallest flash, in MB, holding every partition
	while IFS=, read -r _ _ _ offset size _; do
		((end = offset + size > end ? offset + size : end))
	done < <(grep -v '^#' "$table")
	while ((flash * 1024 * 1024 < end)); do ((flash *= 2)); done
	image=$(mktemp "${XDG_RUNTIME_DIR:-/tmp}/board-image.XXXXXX")
	report=$(espflash save-image --chip $CHIP --flash-size ${flash}mb \
		--partition-table "$table" "$elf" "$image" 2>&1) || {
		rm -f "$image"
		echo "$report" >&2
		die "\`$name\` does not fit its app partition: cut what it holds"
	}
	rm -f "$image"
	local budget used
	budget=$(jq '(.size_budget_kib // 0) * 1024' <<<"$2")
	# the nightly reads this line, its budget with it
	echo "\`$name\`: $(grep "^App/part" <<<"$report")$( ((budget == 0)) || LC_ALL=en_US.UTF-8 printf ", budget %'d" "$budget")"
	used=$(sed -nE 's|^App/part[^0-9]*([0-9,]+)/.*|\1|p' <<<"$report" | tr -d ,)
	((budget == 0 || used <= budget)) ||
		die "\`$name\` is $used bytes, over its budget of $budget: cut what it holds"
}

flash() {
	local bin=${1:?bin} board="" execute=""
	shift
	local arg
	for arg in "$@"; do
		case $arg in
		--execute) execute=$arg ;;
		*) board=$arg ;;
		esac
	done
	declared "$bin" "$board" >/dev/null
	require_probe
	echo "build \`$bin\`${board:+ for \`$board\`}, then write its bootloader, the flash layout it carries and the app to $(probe_name), keeping its secrets"
	if [[ $execute != --execute ]]; then
		echo "dry run: run the verb's \`execute\` form to flash it"
		return
	fi
	build "$bin" "$board"
	local table
	table=$(scripts/partition-table.sh "$(elf "$bin")")
	probe-rs download --chip $CHIP --binary-format idf --idf-partition-table "$table" "$(elf "$bin")"
	probe-rs reset --chip $CHIP
}

monitor() {
	local bin=${1:?bin}
	require_probe
	exec probe-rs attach --chip $CHIP "$(elf "$bin")"
}

command=${1:-}
case $command in
secrets | build | check | flash | monitor)
	shift
	"$command" "$@"
	;;
test)
	shift
	test_board "$@"
	;;
check-test)
	shift
	check_test "$@"
	;;
# the cargo config the runtime named $2 builds with, for its stand-in
profile)
	profile "$(jq -cn --arg name "${2:?runtime}" '{name: $name}')"
	;;
*) die "usage: board.sh secrets <role> [--execute] | build <bin> [board] | check <bin> [board] | flash <bin> [board] [--execute] | monitor <bin> | test <board> | check-test <board>" ;;
esac
