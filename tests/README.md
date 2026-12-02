# Reproduce the compatibility fixtures

Run from the `logind-compat` checkout on an x86-64 Linux build host with the
normal dependencies of the tested Artix clients. These are private-bus and
nested-Wayland tests, not an installation or a boot test. They use the host's
baseline shared libraries, plus the pinned Artix client archives and the
explicitly staged SGLogin libraries. Use a recent bubblewrap with Linux overlay
support, libarchive (`bsdtar`), D-Bus tools, Python with `dbus` and GI, and
`util-linux` (`setpriv`). For the desktop use Weston with the headless backend,
Mesa software EGL and fonts. Exit 77 means prerequisites are unavailable,
not that a test passed.

## Build and run

```sh
# From this repository, as an ordinary user:
cargo fmt --all -- --check
cargo test --locked --workspace --all-targets
cargo clippy --locked --workspace --all-targets -- -D warnings
make
cargo build --locked -p libelogind --example facts-fixture

# Choose the multiseatd checkout or the seat-powerd package being tested:
export MULTISEATD_SRC=/absolute/path/to/multiseatd
cargo build --locked --manifest-path "$MULTISEATD_SRC/Cargo.toml" -p seat-powerd
export SGLOGIN_SEAT_POWERD="$MULTISEATD_SRC/target/debug/seat-powerd"

export SGLOGIN_ROOT_RUNNER=sudo  # sudo -n; used only for disposable namespaces
export CACHE="$HOME/.cache/sglogin-artix-fixtures"
tests/run-artix-fixtures.sh fetch "$CACHE"
tests/run-artix-fixtures.sh private "$CACHE"
tests/run-artix-fixtures.sh polkit "$CACHE"
tests/run-artix-fixtures.sh networkmanager "$CACHE"
tests/run-artix-fixtures.sh upower "$CACHE"
```

`private` does not download anything and is sufficient for local monitor and
recording effect regression tests. `SGLOGIN_LIBELOGIND`, `SGLOGIN_COMPATD`,
`SGLOGIN_LOGINCTL`, and `SGLOGIN_FACTS_FIXTURE` can point at alternate build
outputs by absolute path. The default archive cache survives deletion of
`/tmp`. Archive versions and SHA-256 digests are in `artix-x86_64.lock` and
verified before unpacking. Use `SGLOGIN_ARTIX_MIRROR` to select another mirror
ending in `/repos`; if mirrors have rotated, place the exact archives in the
cache. An empty `SGLOGIN_ARTIX_MIRROR` disables downloads.

For `desktop` (or `all`), also build the `sglogin-sdbus-cpp`, `libseat`, and
`seat-contextd` Artix archives from the SGLogin Artix recipes using that
repository's build-only instructions. Do not install them. Pass their absolute
archive paths as `SGLOGIN_SDBUS_CPP_PACKAGE`, `SGLOGIN_LIBSEAT_PACKAGE`, and
`SGLOGIN_SEAT_CONTEXTD_PACKAGE`, respectively:

```sh
tests/run-artix-fixtures.sh desktop "$CACHE"
# Or run all suites (private, polkit, NetworkManager, both UPower cases, desktop):
tests/run-artix-fixtures.sh all "$CACHE"
```

A successful desktop run checks vanilla Niri and Noctalia on nested Wayland:
startup before login1, the Wayland Caffeine fallback, a compositor lock
acknowledgment and ready frame before releasing the real delay FD, the locked
hint, and FD reacquisition on simulated resume. It does not exercise the DRM
backend, physical input, ReGreet, hardware brightness, or real suspend.

The polkit test includes stock Artix rules. The activity-sensitive check uses
`suspend-multiple-sessions`: its inactive or unverifiable cases must not be
allowed. The unmodified Artix `99-artix.rules` independently grants ordinary
`suspend`, `power-off`, and `reboot` even without an active session. The test
checks that this rule was actually loaded. The Artix profile retains that
stock rule without installing a copy. UPower uses its shipped root activation
and override rule; a separate phase rejects its flagged call with a fixture
authority and verifies that the subsequent stock retry still cannot pass a held block.
