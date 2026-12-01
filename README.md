# Scoped login1 compatibility for SGLogin

This is a partial login1 implementation, not a drop-in replacement for all of
elogind. Keep the SGLogin session/seat daemons and C libseat for device access.
Run exactly one provider of `org.freedesktop.login1` on the system bus.

| Workspace crate | Output |
| --- | --- |
| `login-facts` | Internal synchronous reader of sessiond and seat-contextd; never calls login1 |
| `libelogind` | Partial, symbol-versioned `libelogind.so.0` |
| `logind-compatd` | System bus login1 façade; polkit checks the original caller and seat-powerd owns actions and inhibitors |
| `loginctl` | `poweroff`, `reboot`, and `suspend`, optionally `--no-ask-password`; no fallback or override |

The library reports activity only if it verifies an effective context matching
the recorded seat, master PID and start time. Unlike elogind, its
`sd_session_is_active` returns **0** if verification fails. Stock polkit can
otherwise interpret an error as active. The independent seat/state/UID readers
continue to report errors instead of silently describing absent facts.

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

Build with Rust, a C linker, and libdbus development files. Use `make` to link
the exact ELF versions; `cargo build` alone emits the SDK as a static archive.

```sh
cargo fmt --all -- --check
cargo test --workspace --all-targets
cargo clippy --workspace --all-targets -- -D warnings
make
make install DESTDIR=/absolute/disposable/stage
```

The Python fixtures in `crates/libelogind/tests` and
`crates/logind-compatd/tests` require a private system-bus address, namespace
root and a disposable `/run`. The façade test accepts an explicitly provided
seat-powerd binary and uses its recording backend; it must not run against a
live service. Build the fake native providers with `cargo build --example
facts-fixture`. The stock polkit fixture additionally needs the actual stock
polkit binary and client library on the isolated loader path, a disposable NSS
fixture, and the scoped policy installed only inside the fixture.

GPL-3.0-only.
