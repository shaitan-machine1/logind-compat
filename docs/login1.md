# Scoped login1 service

`logind-compatd` is independent of the client DSO. It supplies the existing
power and inhibitor operations plus the narrowly scoped session queries,
locked hint and internal backlight behavior exposed by its D-Bus XML.
Session inventory and process association use local lib-sessiond reads;
foreground checks for seated sessions use verified seat-contextd facts.
The compatibility DSO does not turn the daemon into a second native provider.

Stock polkit checks the original caller; seat-powerd owns effects and delay
or block inhibitor lifetimes. Native session/PAM, context, device, and ACL
contracts remain authoritative. `SetLockedHint` requires a caller in the
same session. Brightness requires a verified effective seated session; that
check does not grant brightness access to seatless sessions merely because
logind-compatible activity reports them active.

The service does not provide login1 session creation, device brokerage, seat
or user management, scheduled shutdown, or unimplemented sleep variants.
The retained power-only `loginctl` has no fallback to another policy engine.
