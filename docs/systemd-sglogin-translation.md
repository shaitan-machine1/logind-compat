# Mapping SGLogin sessions and seats to login1 and `sd-login`

**A valid `XDG_SEAT` attribute recorded by `sessiond` means the session is
seated on that seat. It does not mean the session is active.** A known session
with no recorded `XDG_SEAT` is seatless and counts as active, matching
systemd-logind and elogind.

## Sources of truth

- **Session identity and owner** come from `sessiond`. Use its session ID and
  UID. A seat context ID, D-Bus sender, VT number, or process UID is not a
  session ID. Multiple sessions can belong to the same UID.
- **Session existence** is what `sessiond` and `lib-sessiond` report publicly.
  A scope or a locally allocated SID does not make a session public. The
  daemon prepares the per-user runtime directory and ensures the eligible
  user service manager, then publishes the protected session attribute
  `ready=1` after validating the scope and its exact live master. Local public
  lookups do not require the master to remain alive. There are no public
  `opening` or `closing` states: publication adds the session, and scope removal
  removes it. Optional metadata is public and immutable after readiness.
- **Seat membership** comes from the session's recorded `XDG_SEAT`. Use the
  attribute from the trusted session record, not `getenv("XDG_SEAT")` in the
  querying process. A valid recorded seat is sufficient: no context lookup or
  separate seat registration is needed. A successful session record lookup
  with no `XDG_SEAT` means seatless; do not default to `seat0`. A missing
  session, malformed seat value, or failed lookup is not proof of seatlessness.
- **Activity for seated sessions** comes from `seat-contextd`. On the recorded
  seat, look up the exact session master PID **and start time** from `sessiond`.
  The session is active only if that matching context is effective. Do not match by UID, VT,
  or context name, or use the context's `active` flag in place of `effective`.
  A non-VT context can be effective. If the lookup is unavailable or ambiguous,
  treat the session as inactive without claiming the context is absent.

| Session facts | Seat membership | Activity |
| --- | --- | --- |
| `XDG_SEAT=seat0`, matching effective context | `seat0` | Active |
| `XDG_SEAT=seat0`, matching ineffective context or confirmed no matching context | `seat0` | Inactive |
| `XDG_SEAT=seat0`, context lookup unavailable | `seat0` | Inactive |
| Known session, no recorded `XDG_SEAT` | Seatless | Active; no context lookup |

`sd_session_get_seat()` uses membership; `sd_session_is_active()` uses activity.
The latter deliberately returns false when the facts needed to establish
activity are unavailable, because stock polkit can treat a negative result as
true on a fallback path. A successful lookup of a seatless session is not a
failure. Do not apply that exception to unrelated getters.

## Online seats are not active seats

For `sd_uid_get_seats(uid, 0, ...)`, a seat is *online for that UID* if at
least one of the UID's publicly existing sessions has that seat recorded in
`XDG_SEAT`. Count each seat only once. Do not count unpublished sessions or
exclude a still-visible session just because teardown was requested. Switching
away from a session does not remove its seat membership.

D-Bus's `at_console` check asks this UID-level question. An SSH session by
itself does not supply a seat, but a connection from SSH can match if the same
UID also has a publicly existing seated session. This check needs session
existence and recorded seat facts from the UID's local `lib-sessiond` subtree,
not context activity. There is no synchronous IPC in this query.

Stock Artix starts D-Bus before the login provider. On every startup,
`logind-compatd` ensures `/run/systemd/seats/` exists before claiming login1 or
signalling readiness. An existing directory or link to one is accepted; the
daemon does not write a session database or remove the marker on exit. Sessions
can start independently of login1, so the marker need not exist before the first
seated session. D-Bus checks the marker and then `sd_uid_get_seats(uid, 0, NULL)` when it builds
or reloads a connection's policy, not on every message. Connections accepted
before the marker can retain their original policy until reload. Changes to
seat membership don't refresh existing connections automatically. Zero seats
is an established negative, not a read error: a negative errno can reject a
new connection or leave the previous policy in place on reload.

## Stock Linux-PAM and polkit

The supplied class is optional: greetd assigns it, but stock SSH and VT login
do not themselves set it. Sessiond does not invent a class or require it for
readiness. Stock `pam_limits` skips existing sessions without a class beginning
with `user` for per-user `maxlogins`, and uses raw public inventory for
`maxsyslogins`. No synthetic manager session is counted. Linux-PAM 1.7.3's
logind path does not enforce `maxlogins=1`; use a limit of at least two when
checking rejection. Enumeration or username lookup failures can also leave the
limit unenforced. This does not justify patching or disabling the module.

Stock polkit checks locality on the subject's session (`sd_session_get_seat`)
and can determine activity from another session of the same UID. An inactive
seated subject can thus be local while a separate seatless SSH session makes
the UID active, even without a recorded class. This is systemd parity, not a
new authorization rule. Stock Artix rules for ordinary power actions are a
separate policy path. `sd_session_is_remote` reports recorded PAM host locality,
not polkit's seat test.

See the [library contract](libelogind.md) for user display, locality, monitor
and credential snapshot details.
