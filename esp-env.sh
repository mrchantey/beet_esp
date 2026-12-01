# The Xtensa toolchain environment every beet_esp build sources, from the repo
# root: espup's own `~/export-esp.sh` (PATH, LIBCLANG_PATH), plus the GCC sysroot
# bindgen reads newlib's headers from (`rquickjs-sys`), taken from the active
# espup GCC so it follows whatever toolchain espup installed rather than a
# version pinned here.
. "$HOME/export-esp.sh"
export BINDGEN_EXTRA_CLANG_ARGS_xtensa_esp32s3_none_elf="--target=xtensa-esp-elf --sysroot=$(xtensa-esp-elf-gcc -print-sysroot)"
