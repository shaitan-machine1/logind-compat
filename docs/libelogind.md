# The libelogind client library

The C DSO is built by upstream Meson from the pinned elogind revision with
an ordered patch series. Meson owns the SONAME, public versioned symbols and
headers. The Rust backend is a PIC static archive with private entry points;
no Rust symbols are exported. The separate NSS module and public headers
come from the same GPLv3-converted source tree as the client library.
Installing the module does not enable its `nsswitch.conf` entry. The SDK installs no competing daemon, PAM module,
`libsystemd.so.0`, or remote/container transport helper.

## Facts and error handling

`sd_get_sessions` and local `sd_pid_*` and `sd_uid_*` inventory reads go to
the scope records through lib-sessiond, independent of the broker and daemon.
`sd_uid_get_seats(uid, 0, ...)` reads only that UID's subtree, deduplicates seat
names, and never opens a bus or queries seat activity. The count-only form has
the same rules. See the [translation guide](systemd-sglogin-translation.md)
for `at_console`, activity, metadata and stock PAM/polkit details.

- A ready scope remains public until the scope is removed. A dead recorded
  master is not a live leader (`sd_session_get_leader` returns `-ENODATA`).
- Session and managed-owner lookup are separate. A managed user-service
  process has an owner but no session. The standalone slice getters alias
  session IDs, not systemd slice names. Socket peer lookups need a kernel peer
  pidfd; a recycled `SO_PEERCRED` PID must not identify the original peer.
- `sd_uid_get_display` considers every public session of the UID. Rank by
  recorded class `user`, then recorded type `wayland`/`x11`/`mir` (equal), then
  smallest SID. Return that SID, not an X11 display string. It is not affected
  by foreground activity or a previously chosen session, unlike elogind's
  tracked election. No candidate returns `-ENODATA`.
- A UID with an active session is `active`; with public sessions but none
  active it is `online`; with none (including manager-only) it is `offline`.
  A seatless public session is active, regardless of PAM class. A seated
  session without a verifiable effective context is inactive, not seatless.
- Explicit invalid parameters, unknown sessions, absent fields and read
  failures are generally distinct. The `sd_session_is_active` predicate
  returns false on unverified data deliberately for stock polkit.
- `sd_session_is_remote` reads `REMOTE_HOST`: absent, empty, or a recognized
  localhost name on a valid record is local. `127.0.0.1` and `::1` are remote
  under this name-based rule; there is no DNS lookup. Class and `REMOTE_USER`
  are independent. Failure to read the session does not establish locality.
- `sd_uid_get_login_time` is available for ELF binding, but a valid call
  returns `-ENXIO`. No UID login epoch or PAM timestamp-cache parity is
  provided. This does not disable ordinary sudo timestamp caching.

Seat enumeration merges configured VT and active context seats with the
native device catalog (not arbitrary tags copied into session records).
`CanTTY` uses the daemon's configured VT ownership; `CanGraphical` requires
an enumerated primary DRM node for that seat, not just a context or devnode
of another class. `sd_seat_get_active` returns only a uniquely attributable
session. Session and UID arrays are parallel, including repeated UIDs.

## Monitor

The monitor FD is stable, nonblocking and pollable with `POLLIN`; no timeout is
required. `session`, `uid`, `seat` and a NULL category receive coalesced public
inventory/activity hints. `machine` does not report SGLogin changes. Signals
are subscribed from verified root provider owners. Wakeups are requests to
query again, not a transaction log. The worker invalidates after provider loss
and again after resubscription so clients can rescan. A queued newer change
is not discarded by a flush after reading an older snapshot. `session` must
wake on context activity changes even with unchanged inventory (polkit uses
it). Master death alone is not session removal. Out-of-band cgroup deletion
may be noticed only on the next query/rescan; do not rely on an immediate
wakeup. Do not inherit a monitor across fork.

## sd-bus

Automatic default bus choice retains upstream starter-type and starter-address
precedence. The fallback uses a local managed-owner query and selects the user
bus for managed processes, including service managers. A user-bus connection
failure doesn't switch to the system bus; explicit opens are unchanged.

A credential object captures requested login fields once. It prefers an
authenticated broker `ProcessFD`; when that is unavailable it keeps elogind's
numeric-PID fallback and can observe a PID recycled *before* capture. Neither
later PID reuse, exit nor cgroup movement changes the saved facts. Getters do
not reopen procfs or contact the broker. The fallback does not apply to
`sd_peer_get_*`.

A captured cgroup path carries requested cgroup-backed mask bits, including
`SESSION` if requested even when there is no session. The session getter
returns the saved ID, `-ENXIO` for known absence, or `-ENODATA` if its bit is
clear. A genuine local field error is saved and returned from that getter so
that unrelated credentials are not lost. Upstream cgroup capture failures
remain on the upstream path. The owner getter tests its own `OWNER_UID` bit.
The two credential slice aliases test `SESSION`; slice-only requests yield
`-ENODATA`. Copied and augmented credentials preserve already captured
requested values and their augmentation provenance.
