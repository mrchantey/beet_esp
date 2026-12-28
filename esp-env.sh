# The Xtensa toolchain environment every beet_esp build sources, from the repo
# root: espup's own `~/export-esp.sh` (PATH, LIBCLANG_PATH), plus the GCC sysroot
# bindgen reads newlib's headers from (`rquickjs-sys`), taken from the active
# espup GCC so it follows whatever toolchain espup installed rather than a
# version pinned here.
. "$HOME/export-esp.sh"
export BINDGEN_EXTRA_CLANG_ARGS_xtensa_esp32s3_none_elf="--target=xtensa-esp-elf --sysroot=$(xtensa-esp-elf-gcc -print-sysroot)"
# bindgen names no target when it builds for its own host, trusting libclang's
# default, which is Xtensa in espup's (`littlefs2-sys`, in the host tests).
export BINDGEN_EXTRA_CLANG_ARGS_x86_64_unknown_linux_gnu="--target=x86_64-unknown-linux-gnu"
