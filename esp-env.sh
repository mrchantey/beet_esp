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
# The C compiler by its whole path, over `.cargo/config.toml`'s bare name: cargo
# builds C again when this variable changes and never when the compiler behind a
# name does, so an espup install would leave the last GCC's objects in the image.
export CC_xtensa_esp32s3_none_elf="$(command -v xtensa-esp32s3-elf-gcc)"
