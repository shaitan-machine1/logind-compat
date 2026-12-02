# Upstream elogind input

`upstream.lock` pins the upstream tag object and peeled commit. The stock
Artix binary reference is separately pinned in `tests/abi/`.

## Redistribution audit

The upstream-only Artix build traced the C and header inputs of the two DSOs
with Ninja's dependency list. The bulk of the client input is
LGPL-2.1-or-later (including legacy `LGPL-2.1+` and equivalent prose notices);
`utf8.c` permits LGPL-2.0 or later. Use LGPL-2.1 §3 for the corresponding copy
incorporated into the combined DSO. Patch `0004` updates the audited files'
license notices while preserving copyright and attribution text. It applies
only to the hybrid source snapshot, not the upstream or NSS source tree.
The identified exceptions are upstream Linux UAPI headers carrying the Linux
syscall exception; MIT `sparse-endian.h`; CC0 SipHash; and the public-domain
SHA1, MurmurHash2 and `musl_missing.h`. Preserve those notices rather than
mechanically converting the entire checkout. The stock header family contains
LGPL notices. The separate NSS build is not part of the Rust combination.

For the hybrid release configuration, `ninja -C BUILD -t deps` listed 368
checkout inputs to the two C archives used in the DSO: 354 with notices
changed by `0004`, 13 with preserved upstream exceptions as described above,
and the project-owned bridge header. The patch also covers the filesystem
hash table's gperf input and the linker's version script, which aren't
compiler dependencies. The generated inputs were `config.h`, `version.h`,
the filesystem list and hash, and capability and errno tables. Their inputs
are the checked-in Meson, gperf and generator files and the toolchain's
Linux/libc definitions; generation scripts are build tools, not linked objects.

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
plus the applicable third-party notices. Distribute the unchanged headers
and NSS with upstream notices separately from the combined DSO's GPLv3
notice. A matching ELF export manifest is not a redistribution review.
