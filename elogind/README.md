# Upstream elogind input

`upstream.lock` pins the upstream tag object and peeled commit. The stock
Artix binary reference is separately pinned in `tests/abi/`.

## Redistribution audit

Most upstream inputs are LGPL-2.1-or-later (including legacy `LGPL-2.1+`
and equivalent prose notices); `utf8.c` permits LGPL-2.0 or later. Under
LGPL §3 we apply GPL version 3 only to the eligible code in the build copy.
Patch `0004` converts the hybrid library's inputs; `0005` completes the
conversion for the NSS inputs and public headers and updates equivalent
license prose. Both patches preserve copyright and attribution. `make sdk`
builds `libelogind.so.0` and the separate `libnss_elogind.so.2` from the same
converted source tree, and stages the converted public headers. `make
sdk-stock` is an unmodified upstream reference, not the redistribution build.

`check-sdk-licenses.py` verifies the elogind source and header inputs using
Ninja's dependency log for the C objects and archives feeding both DSOs. The
check also covers the filesystem hash table's gperf input, the two version
scripts, and the staged public headers. The identified exceptions are Linux
UAPI headers with the syscall exception, MIT `sparse-endian.h`, CC0 SipHash,
and public-domain SHA1, MurmurHash2, and `musl_missing.h`. Those files keep
their notices; the SDK stage also includes the MIT permission notice.
Generated inputs include `config.h`, `version.h`, the filesystem list and
hash, and capability and errno tables. Meson and generation scripts are
build tools, not linked objects. Upstream sources outside the converted files,
including the upstream Git input, retain their original licenses.

The `libsglogin_elogind.a` link adds SGLogin GPLv3 sources (including the
pinned native dependencies), Cargo.lock's third-party crates, and Rust
runtime code. In `cargo tree --locked -p elogind-backend --target
x86_64-unknown-linux-gnu -e normal,build`, third-party crates declare MIT or
MIT/Apache choices, with a separate Unicode notice for `unicode-ident`.
Preserve these and the build toolchain's Rust library notices; compiling this
archive does not relicense its third-party sources. The hybrid dynamically
links to the distro's libdbus, libudev, libcap and C/runtime libraries, not a
vendored copy of those DSOs.

Before publishing binaries, repeat the input check on the package builder's
actual target and toolchain. Supply corresponding source and instructions
for the exact pinned sources, patches, build recipe and Rust dependencies,
plus the applicable third-party notices. Distribute the converted hybrid
library, NSS module, and SDK headers with the GPLv3 text and preserved
third-party notices. A matching ELF export manifest is not a redistribution
review.
