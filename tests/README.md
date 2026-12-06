# Reproduce the compatibility fixtures

Run from the `logind-compat` checkout on an x86-64 Linux build host with the
normal dependencies of the tested Artix clients. These are private-bus and
nested-Wayland tests, not an installation or a boot test. They use the host's
baseline shared libraries, plus the pinned Artix client archives and the
explicitly staged SGLogin libraries. Use a recent bubblewrap with Linux overlay
support, libarchive (`bsdtar`), D-Bus tools, Python with `dbus` and GI, and
`util-linux` (`setpriv`), and a writable cgroup v2 mount. The runner must
exclusively create `/sys/fs/cgroup/sglogin-tests`; each namespace sees only
its own empty subtree of that root. It never adopts a pre-existing root.
For the desktop use Weston with the headless backend, Mesa software EGL and
fonts. Exit 77 means prerequisites are unavailable, not that a test passed.

## Build and run

```sh
# From this repository, as an ordinary user:
cargo fmt --all -- --check
cargo test --locked --workspace --all-targets
cargo clippy --locked --workspace --all-targets -- -D warnings
make
cargo build --locked -p elogind-backend --example facts-fixture

# Choose the multiseatd checkout or the seat-powerd package being tested:
export MULTISEATD_SRC=/absolute/path/to/multiseatd
cargo build --locked --manifest-path "$MULTISEATD_SRC/Cargo.toml" -p seat-powerd
export SGLOGIN_SEAT_POWERD="$MULTISEATD_SRC/target/debug/seat-powerd"

export SGLOGIN_ROOT_RUNNER=sudo  # sudo -n; used only for disposable namespaces
export CACHE="$HOME/.cache/sglogin-artix-fixtures"
tests/run-artix-fixtures.sh fetch "$CACHE"
tests/run-artix-fixtures.sh base "$CACHE"  # On Artix with stock D-Bus and stock PAM
tests/run-artix-fixtures.sh private "$CACHE"
tests/run-artix-fixtures.sh polkit "$CACHE"
tests/run-artix-fixtures.sh networkmanager "$CACHE"
tests/run-artix-fixtures.sh networkmanager-startup "$CACHE"  # Requires s6 and s6-rc
tests/run-artix-fixtures.sh upower "$CACHE"
```

`base` uses an isolated stock Artix D-Bus broker and PAM configuration to
check `at_console` before and after the daemon creates the marker, across
reload, and on read errors; it then checks stock `pam_limits` counting. An
absolute `SGLOGIN_STOCK_DBUS_DAEMON` path can select an extracted Artix broker
instead of the host binary. For `base`, `SGLOGIN_STOCK_PAM_LIMITS` can supply the
matching extracted PAM module. `private` does not download
anything; it includes credential snapshots and automatic bus routing plus the
monitor and recording effect regressions. Alternate outputs can be supplied
via absolute `SGLOGIN_LIBELOGIND`, `SGLOGIN_LIBELOGIND_INCLUDE` (the directory
containing `systemd/sd-bus.h`), `SGLOGIN_COMPATD`, `SGLOGIN_LOGINCTL`, and
`SGLOGIN_FACTS_FIXTURE`. A caller-supplied `SGLOGIN_FIXTURE_DEPS` can point at
the `usr` subtree of extracted, matching distro dependencies for Python, GI
and clients; no installation is needed.

`networkmanager-startup` uses a disposable s6 supervisor and private bus.
It delays the real recording `seat-powerd` service (which must support
`--ready-fd`), verifies login1 and stock NetworkManager have not started,
then lets s6 start them and verifies NetworkManager's first sleep inhibitor
succeeds without a retry. `networkmanager-dinit-startup` performs the same
check with dinit and an explicit NetworkManager dependency on `logind`.
Set `SGLOGIN_DINIT_TOOLS` to the absolute directory containing `dinit` and
`dinitctl` from the extracted Artix `dinit-base` package. Neither mode starts
or stops host services.

For the native PAM integration, pass a pinned sessiond checkout explicitly:

```sh
tests/prepare-sessiond-fixture.sh /absolute/path/to/sessiond /absolute/new/stage
SGLOGIN_SESSIOND_FIXTURE_DIR=/absolute/new/stage tests/run-artix-fixtures.sh pam "$CACHE"
```

This opens real PAM transactions and an isolated sessiond/private user manager
with stock Artix `pam_limits` and `pam_motd`. The launcher is a foreground
fixture. It tests a supplied greetd-style class and opens classless sessions
using stock `login` on a private PTY and stock OpenSSH on private loopback. Its
PAM files, accounts, limits, banner and test keys are disposable; this does
not change host PAM or exercise a physical VT or greeter. For final package
validation, set `SGLOGIN_SESSIOND_PACKAGE` to the absolute sessiond package
archive when preparing the fixture. The runner then tests its extracted
binaries/modules and substitutes only the fixture manager at the installed
manager path inside the namespace.

To test the stock zram utility without touching a host block device, give the
runner a readable boot kernel matching the local module tree and a staged
SDK. It boots a diskless QEMU guest with networking disabled and exercises
initialization, an exclusive-lock collision, and reset:

```sh
tests/zram-guest.sh "$PWD/target/elogind/stage/usr/lib/libelogind.so.0" /boot/vmlinuz-linux
```

`QEMU`, `QEMU_DATA` and `KERNEL_RELEASE` can select an extracted QEMU, its
firmware directory and the matching installed kernel module release. The default archive cache survives deletion of
`/tmp`. Archive versions and SHA-256 digests are in `artix-x86_64.lock` and
verified before unpacking. Use `SGLOGIN_ARTIX_MIRROR` to select another mirror
ending in `/repos`; if mirrors have rotated, place the exact archives in the
cache. An empty `SGLOGIN_ARTIX_MIRROR` disables downloads.

`desktop` (or `all`) uses the locked, unmodified Artix `sdbus-cpp` archive.
Also build the `libseat` and `seat-contextd` Artix archives using the SGLogin
Artix recipes' build-only instructions. Do not install them; pass their
absolute paths as `SGLOGIN_LIBSEAT_PACKAGE` and `SGLOGIN_SEAT_CONTEXTD_PACKAGE`.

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
