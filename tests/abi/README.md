# Artix libelogind ABI baseline

The stock reference is the signed x86-64 Artix `libelogind 257.16-1` archive
pinned by `artix-x86_64.json`. It is distinct from the upstream Git pin in
`elogind/upstream.lock`. Build from the recipe and toolchain in the stock
archive's `.BUILDINFO` when reproducing the baseline. The recipe's preparation
step changes only the daemon's default `RemoveIPC`; no backports are selected.

```sh
python3 tests/abi/check.py /path/to/stock.pkg.tar.zst > stock-abi.json
python3 tests/abi/check.py /path/to/stock.pkg.tar.zst /path/to/stage --smoke
```

The manifest compares both DSOs' architectures, SONAMEs, dynamic dependencies,
export names/default versions, binding, type, visibility and data sizes,
version definitions, and the headers and pkg-config metadata. The header
comparison normalizes only the known LGPL-to-GPLv3 notice changes; the SDK
build separately verifies that the staged headers carry the converted terms.
`--smoke` compiles and runs a C caller with eager relocation and opens the NSS
module directly, without changing the host's `nsswitch.conf`. `--consumers` takes ELF
paths and prints imports attributed to `libelogind.so.0` by ELF version index,
not merely by the `LIBSYSTEMD_*` prefix. Keep the environment private when
using the staged library; do not publish it on the host's loader path.

The upstream-only x86-64 Artix build matched the manifest and passed the C
smoke test. It used the Artix recipe's Meson options and makepkg compiler/linker
flags, building only `libelogind.so.0.40.0`, `libnss_elogind.so.2` and the `.pc`
file. A tag-limited Meson install must also run upstream's header alias script
(the full Meson install normally runs it). The makepkg C flags matter: without
`-fexceptions` both DSOs lacked stock's `libgcc_s.so.1` dependency.

The read-only installed-input scan covered readable regular ELF files under
`/usr/bin` and `/usr/lib` on the Artix test system, including `dbus-daemon`,
`pam_timestamp_check`, `swaybar`, `zramctl`, `libaccountsservice`, `libmount`,
`libpolkit-gobject-1`, `libproc2`, `polkitd`, `pam_issue`, `pam_limits`,
`pam_timestamp`, the SPA v4l2 plugin and the WirePlumber logind module. It did
not cover desktop tools not installed on that system or unreadable files.
These are baseline results, not hybrid library or deployment acceptance.
