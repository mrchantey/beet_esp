#!/usr/bin/env python3
"""What a firmware holds of Beet, weighed on any machine.

`just size` links the `stand-in` binary, the firmware with no chip beneath it,
as the runtime `main.bsx` declares it, and prints its size beside the last one
kept in `sizes/<runtime>.json`, naming what grew. `--keep` keeps this one.
`--elf <file>` weighs a binary already built, ie the firmware itself.

The bound is the `size_budget_kib` the runtime declares, held to by an estimate:
the image `board.sh build` last measured, told here by `--keep --image <bytes>`
on the same commits, and what the stand-in has grown since, by `ON_THE_CHIP`.
A driver's own growth is in neither, so the image is measured again after one.
"""
import argparse
import collections
import json
import os
import re
import struct
import subprocess
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
TARGET = "thumbv7em-none-eabihf"
# the nightly the justfile pins, as a size is only compared with one by the same
TOOLCHAIN = os.environ["SIZE_TOOLCHAIN"]
# parts the stand-in cannot link: the chip's, and C, which wants its compiler
UNLINKED = {"device", "beet/quickjs", "dep:rquickjs", "dep:littlefs2"}
# How much larger Beet's growth is on the chip than here: Xtensa code is less
# dense than Thumb, and the script engine and drivers compile more of Beet. On
# the M5StickS3 it was 1.3 to 1.4 over three mains, and an estimate by this was
# within 3,100 bytes of each image.
ON_THE_CHIP = 1.4
# growth smaller than this is not named, a folder alone moving a size by as much
NOISE = 1024


def declared(name):
    """The features and budget, in bytes, `main.bsx` gives the runtime `name`."""
    text = (ROOT / "main.bsx").read_text()
    text = re.sub(r"<!--.*?-->", "", text, flags=re.S)
    tags = [
        tag
        for tag in re.findall(r"<Runtime\s[^>]*?/>", text)
        if f'name="{name}"' in tag
    ]
    if len(tags) != 1:
        sys.exit(f"`main.bsx` declares {len(tags)} runtimes named `{name}`")
    features = re.search(r"\bfeatures=\[([^\]]*)\]", tags[0])
    if not features:
        sys.exit(f"the runtime `{name}` declares no features")
    budget = re.search(r"\bsize_budget_kib=(\d+)", tags[0])
    return (
        re.findall(r'"([^"]+)"', features[1]),
        int(budget[1]) * 1024 if budget else None,
    )


def linked_features(features):
    """Of what `features` turn on, what links without a chip, and what is left out.

    A feature needing a chip is replaced by those of its parts that do not.
    """
    table = tomllib.loads((ROOT / "Cargo.toml").read_text())["features"]

    def closure(feature, seen):
        if feature not in seen:
            seen.add(feature)
            for part in table.get(feature, []):
                closure(part, seen)
        return seen

    every = set()
    for feature in features:
        if feature not in table:
            sys.exit(f"`Cargo.toml` has no feature `{feature}`")
        closure(feature, every)
    needs_chip = {name for name in every if closure(name, set()) & UNLINKED}
    kept = {
        name
        for name in every - needs_chip
        if name in table or name.startswith("beet/")
    }
    return sorted(kept), sorted(name for name in needs_chip if name in table)


def build(name, features):
    """Link the stand-in with `features`, in the profile of the runtime `name`."""
    # each part of a profile is one `--config key=value`
    profile = subprocess.run(
        ["scripts/board.sh", "profile", name],
        cwd=ROOT, check=True, text=True, capture_output=True,
    ).stdout.split()
    cargo = ["cargo", f"+{TOOLCHAIN}", "build"]
    built = subprocess.run(
        [
            *cargo, "--release", "--bin", "stand-in", "--target", TARGET,
            "--config", "profile.release.debug=false",
            "--config", "profile.release.panic=\"abort\"",
            *profile,
            "--no-default-features", "--features", ",".join(["stand_in", *features]),
        ],
        cwd=ROOT,
    )
    if built.returncode:
        sys.exit("the stand-in does not build, so has no size")
    target = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target"))
    return target / TARGET / "release" / "stand-in"


def weigh(elf):
    """The bytes `elf` takes of flash, and how many of them each module's
    functions and tables are, by its path."""
    data = elf.read_bytes()
    if data[:6] != b"\x7fELF\x01\x01":
        sys.exit(f"{elf} is no 32 bit little endian ELF")
    offset, = struct.unpack_from("<I", data, 32)
    entry, count = struct.unpack_from("<HH", data, 46)
    sections = [
        struct.unpack_from("<10I", data, offset + index * entry)
        for index in range(count)
    ]
    NOBITS, SYMTAB, ALLOC = 8, 2, 2
    total = sum(
        section[5]
        for section in sections
        if section[2] & ALLOC and section[1] != NOBITS
    )
    modules = collections.Counter()
    seen = set()
    for table in (section for section in sections if section[1] == SYMTAB):
        names = sections[table[6]][4]
        for at in range(table[4], table[4] + table[5], table[9]):
            name, value, size, info, _, shndx = struct.unpack_from("<IIIBBH", data, at)
            # functions and tables, once each where two names share one
            if info & 15 not in (1, 2) or not size or not 0 < shndx < count:
                continue
            if sections[shndx][1] == NOBITS or (shndx, value) in seen:
                continue
            seen.add((shndx, value))
            end = data.index(b"\0", names + name)
            modules[module_of(data[names + name:end].decode())] += size
    modules["(no symbol)"] = total - sum(modules.values())
    return total, modules


# a length then a name, as either of rustc's manglings writes a path
NAME = re.compile(r"(?:s[0-9A-Za-z]*_)?(\d+)_?(?=[A-Za-z_])")


def path_from(symbol, position):
    """The crate and up to two modules named from `position` of `symbol`."""
    path = []
    while len(path) < 3 and (match := NAME.match(symbol, position)):
        name = symbol[match.end():match.end() + int(match[1])]
        # a type or function ends the modules
        if path and not re.fullmatch(r"[a-z][a-z0-9_]*", name):
            break
        path.append(name)
        position = match.end() + int(match[1])
    return "::".join(path)


def module_of(symbol):
    """Whose code `symbol` is: the first crate of beet's its name holds, since
    what Bevy writes out again for a type is the type's, else its first crate."""
    for match in re.finditer(r"(?<![0-9])(\d{1,2})(beet_[a-z_]+)", symbol):
        if len(match[2]) >= int(match[1]) and not match[2].startswith("beet_fork"):
            return path_from(symbol, match.start())
    match = re.search(r"C(?:s[0-9A-Za-z]*_)?(\d+)([a-z_]\w*)", symbol)
    return match[2][:int(match[1])] if match else "(no symbol)"


def revision(directory):
    """The commit `directory` is at, marked where its files differ from it."""
    return subprocess.run(
        ["git", "describe", "--always", "--dirty", "--exclude=*"],
        cwd=directory, check=True, text=True, capture_output=True,
    ).stdout.strip()


def kib(count, sign=""):
    return f"{count / 1024:{sign},.1f} KiB"


def print_growth(before, after):
    """Each crate that grew or shrank, largest first, its modules beneath it."""
    changes = collections.defaultdict(dict)
    for module in before.keys() | after.keys():
        change = after.get(module, 0) - before.get(module, 0)
        if change:
            changes[module.split("::")[0]][module] = change
    crates = {crate: sum(parts.values()) for crate, parts in changes.items()}
    for crate, change in sorted(crates.items(), key=lambda item: -abs(item[1])):
        parts = [
            (module, part)
            for module, part in changes[crate].items()
            if abs(part) >= NOISE and module != crate
        ]
        if abs(change) < NOISE and not parts:
            continue
        print(f"  {kib(change, '+'):>14}  {crate}")
        for module, part in sorted(parts, key=lambda item: -abs(item[1]))[:8]:
            print(f"  {kib(part, '+'):>14}    {module}")


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("runtime", nargs="?", default="m5-stick-s3")
    parser.add_argument("--keep", action="store_true", help="keep this size to compare the next with")
    parser.add_argument("--image", type=int, help="with `--keep`, the bytes of the runtime's own image at these commits")
    parser.add_argument("--elf", type=Path, help="weigh this binary and build nothing")
    parser.add_argument("--features", action="store_true", help="print the features the stand-in links and those it leaves out, and build nothing")
    args = parser.parse_args()
    if args.image and not args.keep:
        parser.error("`--image` is kept, so needs `--keep`")

    if args.elf:
        total, modules = weigh(args.elf)
        crates = collections.Counter()
        for module, size in modules.items():
            crates[module.split("::")[0]] += size
        print(f"{args.elf.name}: {total:,} bytes")
        print_growth({}, crates)
        return
    features, budget = declared(args.runtime)
    linked, left_out = linked_features(features)
    if args.features:
        print("linked:", *linked)
        print("left out:", *left_out)
        return

    total, modules = weigh(build(args.runtime, linked))
    file = ROOT / "sizes" / f"{args.runtime}.json"
    kept = json.loads(file.read_text()) if file.exists() else {}
    print(f"`{args.runtime}` stand-in: {total:,} bytes, without {', '.join(left_out)}")
    if kept:
        print(f"last kept: {kept['bytes']:,} bytes at beet {kept['beet']}, beet_esp {kept['beet_esp']}, {kib(total - kept['bytes'], '+')} since")
        if kept["toolchain"] != TOOLCHAIN:
            print(f"kept by {kept['toolchain']} and this by {TOOLCHAIN}, so part of that is the compiler's")
        print_growth(kept["modules"], modules)

    image = {"bytes": args.image, "stand_in": total} if args.image else kept.get("image")
    if args.keep:
        file.parent.mkdir(exist_ok=True)
        file.write_text(json.dumps({
            "beet": revision(ROOT.parent / "beet"),
            "beet_esp": revision(ROOT),
            "toolchain": TOOLCHAIN,
            "bytes": total,
            "image": image,
            "modules": dict(sorted(modules.items())),
        }, indent="\t") + "\n")
        print(f"kept in {file.relative_to(ROOT)}")

    if not image:
        print("held to no budget until `--keep --image` tells what the image is")
    elif budget:
        estimate = image["bytes"] + int((total - image["stand_in"]) * ON_THE_CHIP)
        print(f"the image is about {estimate:,} bytes, of a budget of {budget:,}")
        if estimate > budget:
            sys.exit(f"`{args.runtime}` is about {kib(estimate - budget)} over its budget: cut what it holds")


if __name__ == "__main__":
    main()
