# Scoped login1 compatibility for SGLogin

This provides the Artix libelogind client ABI and a scoped login1 service, not
a drop-in replacement for the elogind daemon. Keep the SGLogin session/seat
daemons and C libseat for device access.
Run exactly one provider of `org.freedesktop.login1` on the system bus.

| Workspace crate | Output |
| --- | --- |
| `login-facts` | Local session reader and synchronous seat translation; never calls login1 |
| `elogind-backend` | Private static Rust backend linked into upstream `libelogind.so.0` |
| `logind-compatd` | System bus login1 façade; polkit checks the original caller and seat-powerd owns actions and inhibitors |
| `loginctl` | `poweroff`, `reboot`, and `suspend`, optionally `--no-ask-password`; no fallback or override |

A public seatless session is active. A seated session requires a verified
effective context for the recorded seat and exact master. `sd_session_is_active`
returns **0** when it cannot verify activity: stock polkit can treat a negative
result as active. See the [library contract](docs/libelogind.md) and
[translation guide](docs/systemd-sglogin-translation.md).

The service can notify a supervisor with `--ready-fd 3`: write one newline and
close the inherited pipe after acquiring the login1 name. No context IDs or
session IDs are credentials. This daemon does not execute machine effects itself.
Internal kernel backlights may be controlled by the authorized foreground
session, without per-seat output mapping in this profile.

Only `sleep` and `shutdown` block/delay inhibitors are supported. On a powerd
restart existing inhibitor FDs cease to protect transitions until clients
reacquire. Restarting compatd alone does not drop FDs already transferred to
clients. Lock-before-suspend is not guaranteed after powerd loss or if the
locker starts before login1 is available and does not subscribe. In either
case a graphical session itself need not end.

## Build and validation

Build with Rust, Meson, Ninja, a C toolchain, Git and upstream elogind's build
dependencies (including libdbus and libudev development files). `make sdk` builds
the client library, separate NSS module, and public headers; `make tools` builds
the daemon and CLI. `cargo build` alone cannot link the final client DSO.

```sh
cargo fmt --all -- --check
cargo test --workspace --all-targets
cargo clippy --workspace --all-targets -- -D warnings
make
make install DESTDIR=/absolute/disposable/stage
```

See [reproducible compatibility fixtures](tests/README.md) for the isolated
runner and the SHA-256-locked Artix cohort. The fixtures cover the monitor and
recording power backend, stock polkit, NetworkManager and UPower, and Niri /
Noctalia on nested Wayland. Never run them against live services.

The original code and changes in this repository are licensed under GPL-3.0-only.

This repository incorporates code from elogind v257.16 (commit
`1b62c6de143abafee70ab66b0470b4b6cbe3f798`). For the hybrid client library,
NSS module, and public headers, we apply GPL version 3 only to the eligible
LGPL code in our build copy under LGPL §3.

All build outputs are distributed under GPL-3.0-only, including the
`logind-compatd` and `loginctl` binaries, hybrid `libelogind`, NSS module, and
public SDK headers, etc. Applicable third-party notices are preserved. The
unmodified `make sdk-stock` reference build retains upstream licenses. See
the [elogind source and license audit](elogind/README.md).
