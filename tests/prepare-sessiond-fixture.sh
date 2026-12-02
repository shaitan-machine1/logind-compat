#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
# Build native components without installing them. The destination is disposable.
set -euo pipefail
[[ $# == 2 && $EUID != 0 && $1 == /* && $2 == /* ]] || {
    echo 'usage: prepare-sessiond-fixture.sh /absolute/sessiond-checkout /absolute/new-build-directory' >&2
    exit 2
}
src=$1
out=$2
mkdir -- "$out"
cc -Wall -Wextra -Werror -DTEST_UID=1000 -DTEST_GID=1000 "$src/tests/root-manager.c" -o "$out/manager"
export CARGO_TARGET_DIR="$out/build" SESSIOND_USER_SERVICE_MANAGER=/sessiond-fixture/manager
cargo build --manifest-path "$src/Cargo.toml" --locked
for f in sessiond sessiond-user-launcher libpam_sessiond_core.so libpam_sessiond_ready.so; do
    install -m755 "$out/build/debug/$f" "$out/$f"
done
install -m644 "$src/dist/pam/sessiond-user" "$out/sessiond-user"
install -m644 "$src/dist/pam/sessiond-session" "$out/sessiond-session"
install -m644 "$src/dist/dbus/org.SGLogin.Sessiond1.conf" "$out/sessiond-policy.conf"
