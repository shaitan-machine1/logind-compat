# Mapping SGLogin sessions and seats to login1 and `sd-login`

**A valid `XDG_SEAT` attribute recorded by `sessiond` means the session is
seated on that seat. It does not mean the session is active.** A known session
with no recorded `XDG_SEAT` is seatless and counts as active, matching
systemd-logind and elogind. These are the compatibility rules for this layer;
the current partial SDK still reports seatless sessions as inactive.

## Sources of truth

- **Session identity and owner** come from `sessiond`. Use its session ID and
  UID. A seat context ID, D-Bus sender, VT number, or process UID is not a
  session ID. Multiple sessions can belong to the same UID.
- **Session existence** is what `sessiond` and `lib-sessiond` report publicly.
  A scope or a locally allocated SID does not make a session public. The
  daemon prepares the per-user runtime directory and ensures the eligible
  user service manager, then publishes the protected session attribute
  `ready=1` after validating the scope and its exact live master. Public
  lookups also require that master to still be live. There are no separate
  public `opening` or `closing` states: a session being opened does not yet
  exist publicly, and requesting teardown does not by itself make an existing
  session disappear. It remains visible while it still passes public validation.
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
existence and recorded seat facts from `sessiond`, not context activity. If implemented
for the system D-Bus broker, use an off-bus read from `sessiond`: the broker
must not synchronously call itself while evaluating connection policy.

`lib-sglogin`'s verified native seat/locality getters answer a different
question: they require a matching live context. Do not import that requirement
into the compatibility layer's recorded seat membership rule.
