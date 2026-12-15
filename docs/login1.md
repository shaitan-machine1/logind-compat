# Scoped login1 service

`logind-compatd` is independent of the client DSO. It supplies power and
inhibitor operations plus scoped session and seat queries, lock requests,
locked hints and internal backlight behavior. Its D-Bus XML lists the API.
Session inventory and process association use local lib-sessiond reads;
foreground checks for seated sessions use verified seat-contextd facts.
The compatibility DSO does not turn the daemon into a second native provider.

Stock polkit checks the original caller; seat-powerd owns effects and delay
or block inhibitor lifetimes. Native session/PAM, context, device, and ACL
contracts remain authoritative. `SetLockedHint` requires a caller in the
same session. Brightness requires a verified effective seated session; that
check does not grant brightness access to seatless sessions merely because
logind-compatible activity reports them active.

`Session.Seat`, `Session.Active`, `VTNr` and `Seat.ActiveSession` use live
seat-contextd facts joined to exact session masters. The service checks
local inventory for changes even when no session daemon owns a bus name.
`loginctl lock-session [SESSION]` requests a `Session.Lock` signal; an omitted
ID resolves to the caller's session. To target another session, the caller
needs the `lock-sessions` authorization. A request is not proof the screen
locked; the locker publishes `LockedHint` separately.

`ListInhibitors` includes real power holds from seat-powerd and local
FD-backed `handle-lid-switch`, `handle-power-key`, `handle-suspend-key`, and
`handle-hibernate-key` block holds. The latter cannot be mixed with sleep
or shutdown holds, do not dispatch input or lid events, and have no impact
on explicit power operations. They are released on final FD close or a
compatibility daemon restart. Real holds survive a compatibility daemon
restart as long as their FDs and seat-powerd survive. Logind-compat flattens
the System and Access arrays from seat-powerd's System `ListInhibitors` and
appends its local holds. For native inhibition it uses System `InhibitFor`,
so the original login1 caller's UID/PID are listed even after a compatibility
daemon restart.

The service does not provide login1 session creation, device brokerage, seat
or user management, scheduled shutdown, or unimplemented sleep variants.
`loginctl` has no fallback to another policy engine.
