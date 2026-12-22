#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
set -euo pipefail
cd "$(dirname -- "${BASH_SOURCE[0]}")/.."
repo=$PWD

usage() {
    echo 'usage: run-artix-fixtures.sh fetch|base|pam|private|polkit|networkmanager|networkmanager-startup|networkmanager-dinit-startup|upower|desktop|all [absolute archive cache]' >&2
    exit 2
}
mode=${1:-}
case "$mode" in fetch|base|pam|private|polkit|networkmanager|networkmanager-startup|networkmanager-dinit-startup|upower|desktop|all) ;; *) usage ;; esac
(( $# <= 2 )) || usage
cache=${2:-${XDG_CACHE_HOME:-$HOME/.cache}/sglogin-artix-fixtures}
[[ $cache == /* ]] || usage
mkdir -p -- "$cache"
mirror=${SGLOGIN_ARTIX_MIRROR-https://mirror.clarkson.edu/artix-linux/repos}

fetch() {
    local channel=$1 stem=$2 digest=$3 archive input
    archive="$cache/$stem-x86_64.pkg.tar.zst"
    input=$archive
    if [[ ! -f $archive ]]; then
        [[ -n $mirror ]] || { echo "Offline cache is missing $archive" >&2; return 1; }
        input=$(mktemp "$cache/.artix-download.XXXXXXXX")
        local name=${stem%-*-*}
        if ! curl -fLSs --retry 2 --max-time 90 \
                "${mirror%/}/$channel/os/x86_64/${archive##*/}" -o "$input" &&
           ! curl -fLSs --retry 2 --max-time 90 \
                "https://archive.artixlinux.org/packages/${name:0:1}/$name/${archive##*/}" -o "$input"; then
            rm -f -- "$input"
            echo "Supply the pinned archive manually at $archive" >&2
            return 1
        fi
    fi
    if ! printf '%s  %s\n' "$digest" "$input" | sha256sum --check --status; then
        [[ $input == "$archive" ]] || rm -f -- "$input"
        echo "Wrong SHA-256 for ${archive##*/}; only the locked cohort is supported" >&2
        return 1
    fi
    [[ $input == "$archive" ]] || mv -- "$input" "$archive"
    printf '%s\n' "$archive"
}

if [[ $mode == fetch ]]; then
    while read -r channel stem digest; do
        [[ -z $channel || $channel == '#'* ]] || fetch "$channel" "$stem" "$digest"
    done < tests/artix-x86_64.lock
    exit 0
fi
if [[ $(uname -m) != x86_64 ]]; then
    echo 'SKIP: the locked Artix cohort is x86-64' >&2
    exit 77
fi
root=()
if (( EUID != 0 )); then
    if [[ ${SGLOGIN_ROOT_RUNNER-} != sudo ]]; then
        echo 'SKIP: set SGLOGIN_ROOT_RUNNER=sudo for passwordless isolated root fixtures' >&2
        exit 77
    fi
    root=(sudo -n)
fi
for command in bwrap bsdtar python dbus-daemon dbus-monitor; do
    command -v "$command" >/dev/null || { echo "SKIP: missing $command" >&2; exit 77; }
done
if ! "${root[@]}" bwrap --unshare-pid --unshare-net --unshare-ipc --die-with-parent \
        --ro-bind /usr /usr --symlink usr/lib /lib --symlink usr/lib /lib64 /usr/bin/true; then
    echo 'SKIP: disposable root namespaces are unavailable' >&2
    exit 77
fi

target=${CARGO_TARGET_DIR:-$repo/target}
[[ $target == /* ]] || target=$repo/$target
facts=${SGLOGIN_FACTS_FIXTURE:-$target/debug/examples/facts-fixture}
compat=${SGLOGIN_COMPATD:-$target/release/logind-compatd}
sdk=${SGLOGIN_LIBELOGIND:-$target/elogind/stage/usr/lib/libelogind.so.0}
cli=${SGLOGIN_LOGINCTL:-$target/release/loginctl}
native=${SGLOGIN_SEAT_POWERD-}
require_path() {
    [[ $2 == /* && -e $2 ]] || { echo "Set $1 to an existing absolute path (got '$2')" >&2; exit 2; }
}
[[ $mode == base || $mode == pam ]] || require_path SGLOGIN_FACTS_FIXTURE "$facts"
require_path SGLOGIN_LIBELOGIND "$sdk"
if [[ $mode == pam ]]; then
    require_path SGLOGIN_SESSIOND_FIXTURE_DIR "${SGLOGIN_SESSIOND_FIXTURE_DIR-}"
fi
if [[ $mode != polkit && $mode != base && $mode != pam ]]; then
    require_path SGLOGIN_COMPATD "$compat"
    require_path SGLOGIN_SEAT_POWERD "$native"
elif [[ $mode == base ]]; then
    require_path SGLOGIN_COMPATD "$compat"
fi
if [[ $mode == private || $mode == all ]]; then
    require_path SGLOGIN_LOGINCTL "$cli"
fi
if [[ $mode == desktop || $mode == all ]]; then
    require_path SGLOGIN_LIBSEAT_PACKAGE "${SGLOGIN_LIBSEAT_PACKAGE-}"
    require_path SGLOGIN_SEAT_CONTEXTD_PACKAGE "${SGLOGIN_SEAT_CONTEXTD_PACKAGE-}"
    command -v weston >/dev/null || { echo 'SKIP: Weston required for nested desktop' >&2; exit 77; }
fi

stage=$(mktemp -d "${TMPDIR:-/tmp}/sglogin-artix-fixtures.XXXXXXXX")
fixture=/sys/fs/cgroup/sglogin-tests
if [[ $(stat -f -c %T /sys/fs/cgroup) != cgroup2fs ]] || ! "${root[@]}" mkdir -- "$fixture"; then
    rmdir -- "$stage"
    echo 'SKIP: could not exclusively allocate the real test cgroup root' >&2
    exit 77
fi
cleanup() {
    local rc=$?
    trap - EXIT
    rm -rf -- "$stage"
    if ! "${root[@]}" find "$fixture" -depth -type d -exec rmdir -- '{}' \;; then rc=1; fi
    if [[ -e $fixture ]]; then echo "Fixture cleanup incomplete: $fixture" >&2; rc=1; fi
    exit "$rc"
}
trap cleanup EXIT
fixture_count=0
extract() {
    local channel stem digest archive
    while read -r channel stem digest; do
        if [[ $stem == "$1"-* ]]; then
            archive=$(fetch "$channel" "$stem" "$digest")
            mkdir -- "$stage/$1"
            bsdtar -xf "$archive" -C "$stage/$1"
            return
        fi
    done < tests/artix-x86_64.lock
    echo "No pinned archive for $1" >&2
    return 1
}
if [[ $mode != private && $mode != base && $mode != pam ]]; then extract polkit; fi
broker=${SGLOGIN_STOCK_DBUS_DAEMON:-/usr/bin/dbus-daemon}
require_path SGLOGIN_STOCK_DBUS_DAEMON "$broker"
if [[ $mode == base || $mode == pam ]] && ! readelf -Wd "$broker" | grep -F 'Shared library: [libelogind.so.0]' >/dev/null; then
    echo 'SKIP: use stock Artix D-Bus linked to libelogind for the base-OS policy fixture' >&2
    exit 77
fi
mkdir -p "$stage/policy/usr/share/polkit-1/actions" "$stage/policy/usr/share/polkit-1/rules.d" \
    "$stage/policy/etc/polkit-1/rules.d"
install -m644 crates/logind-compatd/dist/org.freedesktop.login1.policy "$stage/policy/usr/share/polkit-1/actions/"
if [[ $mode != private && $mode != base && $mode != pam ]]; then
    cp "$stage/polkit/usr/share/polkit-1/rules.d/50-default.rules" "$stage/policy/usr/share/polkit-1/rules.d/"
    cp "$stage/polkit/etc/polkit-1/rules.d/99-artix.rules" "$stage/policy/etc/polkit-1/rules.d/"
fi
tester_shell=/bin/sh
[[ $mode != pam ]] || tester_shell=/fixture-shell/login-shell
printf '%s\n' 'root:x:0:0:root:/root:/bin/sh' 'polkitd:x:102:102:polkitd:/:/usr/bin/nologin' \
    'nobody:x:65534:65534:nobody:/var/empty:/usr/bin/nologin' \
    "tester:x:1000:1000:tester:/home/test:$tester_shell" > "$stage/passwd"
printf '%s\n' 'root:x:0:' 'wheel:x:10:' 'nobody:x:65534:' 'polkitd:x:102:' 'tester:x:1000:' > "$stage/group"
usr_view=(--ro-bind /usr /usr)
if [[ $mode == pam && -f $SGLOGIN_SESSIOND_FIXTURE_DIR/packaged-launcher ]]; then
    # The package's launcher has a fixed /usr/libexec path. Overlay the
    # fixture provider without requiring /usr/libexec to exist on the host.
    install -Dm755 "$SGLOGIN_SESSIOND_FIXTURE_DIR/manager" "$stage/fixture-usr/libexec/user-service-manager"
    usr_view=(--overlay-src /usr --overlay-src "$stage/fixture-usr" --ro-overlay /usr)
fi
common=(--unshare-pid --unshare-net --unshare-ipc --die-with-parent --new-session
    "${usr_view[@]}" --symlink usr/bin /bin --symlink usr/lib /lib --symlink usr/lib /lib64
    --proc /proc --dev /dev --tmpfs /dev/shm --tmpfs /run --tmpfs /tmp --tmpfs /sys --tmpfs /var --tmpfs /home
    --dir /etc --ro-bind "$stage/passwd" /etc/passwd --ro-bind "$stage/group" /etc/group
    --perms 0755 --dir /compat-lib
    --ro-bind "$sdk" /compat-lib/libelogind.so.0
    --ro-bind "$repo/tests/fixture_scopes.py" /fixture_scopes.py
    --chdir / --clearenv --setenv PATH /usr/bin --setenv PYTHONDONTWRITEBYTECODE 1)
[[ $broker == /usr/bin/dbus-daemon ]] || common+=(--ro-bind "$broker" /usr/bin/dbus-daemon)
if [[ $mode == base && -n ${SGLOGIN_STOCK_PAM_LIMITS-} ]]; then
    require_path SGLOGIN_STOCK_PAM_LIMITS "$SGLOGIN_STOCK_PAM_LIMITS"
    common+=(--ro-bind "$SGLOGIN_STOCK_PAM_LIMITS" /usr/lib/security/pam_limits.so)
fi
[[ $mode == base || $mode == pam ]] || common+=(--ro-bind "$facts" /facts)
if [[ -n ${SGLOGIN_FIXTURE_DEPS-} ]]; then
    require_path SGLOGIN_FIXTURE_DEPS "$SGLOGIN_FIXTURE_DEPS"
    pyver=$(python -c 'import sys; print(f"{sys.version_info.major}.{sys.version_info.minor}")')
    common+=(--ro-bind "$SGLOGIN_FIXTURE_DEPS" /fixture-deps
        --setenv PYTHONPATH "/fixture-deps/lib/python$pyver/site-packages"
        --setenv GI_TYPELIB_PATH /fixture-deps/lib/girepository-1.0)
fi
if [[ $mode != private && $mode != base && $mode != pam ]]; then
    common+=(--ro-bind "$stage/policy/etc/polkit-1" /etc/polkit-1
        --ro-bind "$stage/polkit/usr/lib/polkit-1/polkitd" /polkitd
        --ro-bind "$stage/polkit/usr/lib" /polkit-lib)
fi
[[ $mode == polkit || $mode == pam ]] || common+=(--ro-bind "$compat" /compat)
[[ $mode == polkit || $mode == base || $mode == pam ]] || common+=(--ro-bind "$native" /native)
policy=(--overlay-src "$stage/policy/usr/share" --overlay-src /usr/share --ro-overlay /usr/share
    --ro-bind "$stage/policy/usr/share/polkit-1" /usr/share/polkit-1)
loader=/compat-lib:/polkit-lib${SGLOGIN_FIXTURE_DEPS:+:/fixture-deps/lib}
fixtures=crates/logind-compatd/tests
run() {
    fixture_count=$((fixture_count + 1))
    local scope=$fixture/run-$fixture_count
    "${root[@]}" mkdir -- "$scope"
    if [[ $mode == pam ]]; then
        # Only the PAM lifecycle probe needs writable hierarchy-root movement.
        # Enter the owned leaf first and mount its cgroup namespace root in a
        # private mount namespace, then pass that view into the sandbox.
        "${root[@]}" bash -euc '
            scope=$1 count=$2; shift 2
            inode=$(stat -Lc %i -- "$scope")
            outer=$(readlink /proc/self/ns/cgroup)
            printf "%s\n" "$$" > "$scope/cgroup.procs"
            exec unshare --cgroup --mount --propagation private bash -euc '\''
                inode=$1 outer=$2 count=$3; shift 3
                ns=$(readlink /proc/self/ns/cgroup)
                [[ $ns != "$outer" && $(findmnt -no PROPAGATION /) == private ]]
                [[ $(< /proc/self/cgroup) == 0::/ ]]
                mount -t cgroup2 none /sys/fs/cgroup
                [[ $(stat -Lc %i /sys/fs/cgroup) == "$inode" ]]
                opts=("${@:1:count}"); shift "$count"
                exec bwrap "${opts[@]}" --cap-add CAP_SYS_ADMIN --perms 0755 --dir /sys/fs \
                    --bind /sys/fs/cgroup /sys/fs/cgroup \
                    --setenv SGLOGIN_FIXTURE_CGROUP_NS "$ns" \
                    --setenv SGLOGIN_FIXTURE_CGROUP_INODE "$inode" "$@"
            '\'' fixture "$inode" "$outer" "$count" "$@"
        ' fixture "$scope" "${#common[@]}" "${common[@]}" "$@"
    else
        "${root[@]}" bwrap "${common[@]}" --perms 0755 --dir /sys/fs --bind "$scope" /sys/fs/cgroup "$@"
    fi
}
build_probe() {
    local include=${SGLOGIN_LIBELOGIND_INCLUDE:-$(dirname -- "$sdk")/../include/elogind}
    cc -Wall -Wextra -Werror -I"$include" -L"$(dirname -- "$sdk")" \
        "$repo/tests/base-abi.c" -l:libelogind.so.0 -lpam -o "$stage/probe"
}
credential_probe() {
    build_probe
    run --ro-bind "$stage/probe" /probe --ro-bind "$repo/tests/base-abi.py" /base.py \
        --setenv LD_LIBRARY_PATH /compat-lib --setenv LD_BIND_NOW 1 /usr/bin/python /base.py "$1"
}
base() {
    credential_probe artix
}
pam() {
    build_probe
    local fixture_pam=$stage/pam.d line
    for command in login ssh sshd ssh-keygen ip; do
        command -v "$command" >/dev/null || { echo "SKIP: $command is required for frontend probes" >&2; return 77; }
    done
    mkdir -- "$fixture_pam"
    install -m755 "$repo/tests/pam-observer.sh" "$stage/fixture-login-shell"
    while IFS= read -r line; do
        line=${line/pam_sessiond.so/\/sessiond-fixture\/libpam_sessiond.so}
        printf '%s\n' "$line"
    done < "$SGLOGIN_SESSIOND_FIXTURE_DIR/sessiond-session" > "$fixture_pam/sessiond-session"
    while IFS= read -r line; do
        printf '%s\n' "${line/pam_limits.so/pam_limits.so conf=\/run\/sessiond-stage\/limits}"
    done < "$SGLOGIN_SESSIOND_FIXTURE_DIR/sessiond-user" > "$fixture_pam/sessiond-user"
    printf '%s\n' 'session include sessiond-session' \
        'session required pam_limits.so conf=/run/sessiond-stage/limits' \
        'session optional pam_motd.so motd=/run/sessiond-stage/banner motd_dir=/run/sessiond-stage/empty' \
        > "$fixture_pam/fixture"
    for service in login sshd; do
        printf '%s\n' 'auth required pam_permit.so' 'account required pam_permit.so' \
            'session include fixture' > "$fixture_pam/$service"
    done
    printf '%s\n' /fixture-shell/login-shell > "$stage/shells"
    run --ro-bind "$SGLOGIN_SESSIOND_FIXTURE_DIR" /sessiond-fixture \
        --ro-bind "$fixture_pam" /etc/pam.d --ro-bind "$stage/probe" /probe \
        --perms 0755 --dir /fixture-shell --ro-bind "$stage/fixture-login-shell" /fixture-shell/login-shell \
        --ro-bind "$stage/shells" /etc/shells \
        --ro-bind "$repo/tests/pam-integration.py" /pam.py \
        --setenv LD_LIBRARY_PATH /compat-lib --setenv LD_BIND_NOW 1 /usr/bin/python /pam.py
}
private() {
    credential_probe local
    run --ro-bind "$repo/crates/elogind-backend/tests/private-bus.py" /test.py \
        /usr/bin/python /test.py /compat-lib/libelogind.so.0 /facts
    run --ro-bind "$repo/$fixtures/private-bus.py" /test.py --ro-bind "$cli" /loginctl \
        /usr/bin/python /test.py /compat /native /facts /loginctl
    echo 'private ABI monitor and login1 recording tests passed'
}
polkit() {
    run "${policy[@]}" --ro-bind "$repo/crates/elogind-backend/tests/stock-polkit.py" /test.py \
        --setenv LD_LIBRARY_PATH "$loader" /usr/bin/python /test.py /polkitd /facts
}
networkmanager() {
    local extra=()
    if [[ ${1:-default} == s6-startup ]]; then
        for command in s6-rc-compile s6-rc-init s6-rc s6-svscan s6-svscanctl; do
            command -v "$command" >/dev/null || { echo "SKIP: missing $command" >&2; return 77; }
        done
    elif [[ ${1:-default} == dinit-startup ]]; then
        local tools=${SGLOGIN_DINIT_TOOLS-}
        if [[ $tools != /* || ! -x $tools/dinit || ! -x $tools/dinitctl ]]; then
            echo 'SKIP: set SGLOGIN_DINIT_TOOLS to an absolute directory with dinit and dinitctl' >&2
            return 77
        fi
        extra=(--ro-bind "$tools" /dinit-tools)
    fi
    extract networkmanager
    extract libnm
    run "${extra[@]}" --ro-bind "$stage/networkmanager/usr/bin/NetworkManager" /nm \
        --ro-bind "$stage/libnm/usr/lib" /libnm --ro-bind "$repo/$fixtures/stock-networkmanager.py" /test.py \
        --setenv LD_LIBRARY_PATH "$loader:/libnm" /usr/bin/python /test.py /nm /compat /native /facts "${1:-default}"
}
networkmanager-startup() {
    networkmanager s6-startup
}
networkmanager-dinit-startup() {
    networkmanager dinit-startup
}
upower() {
    extract upower
    extract umockdev
    cp "$stage/upower/usr/share/polkit-1/rules.d/org.freedesktop.upower.rules" "$stage/policy/usr/share/polkit-1/rules.d/"
    local verdict
    for verdict in allow reject; do
        run "${policy[@]}" --overlay-src "$stage/upower/usr/lib" --overlay-src /usr/lib --ro-overlay /usr/lib \
            --ro-bind "$stage/upower/usr/share/dbus-1/system-services" /services \
            --ro-bind "$stage/umockdev/usr/lib" /mock-lib --ro-bind "$repo/$fixtures/stock-upower.py" /test.py \
            --setenv LD_LIBRARY_PATH "$loader:/mock-lib" --setenv LD_PRELOAD /mock-lib/libumockdev-preload.so.0 \
            --setenv GI_TYPELIB_PATH /mock-lib/girepository-1.0 \
            /usr/bin/python /test.py /polkitd /compat /native /facts /services /mock-lib/libumockdev-preload.so.0 "$verdict"
    done
}
desktop() {
    extract niri
    extract noctalia
    extract sdbus-cpp
    mkdir "$stage/desktop-libs"
    mkdir -p "$stage/desktop-libs/usr/lib"
    cp -a "$stage/sdbus-cpp/usr/lib/." "$stage/desktop-libs/usr/lib/"
    for archive in "$SGLOGIN_LIBSEAT_PACKAGE" "$SGLOGIN_SEAT_CONTEXTD_PACKAGE"; do
        bsdtar -xf "$archive" -C "$stage/desktop-libs"
    done
    local fonts=()
    [[ ! -d /etc/fonts ]] || fonts=(--ro-bind /etc/fonts /etc/fonts)
    run --overlay-src "$stage/policy/usr/share" --overlay-src "$stage/noctalia/usr/share" \
        --overlay-src /usr/share --ro-overlay /usr/share "${fonts[@]}" \
        --ro-bind "$stage/policy/usr/share/polkit-1" /usr/share/polkit-1 \
        --ro-bind "$stage/desktop-libs/usr/lib" /desktop-libs \
        --ro-bind "$stage/niri/usr/bin/niri" /niri \
        --ro-bind "$stage/niri/usr/share/doc/niri/default-config.kdl" /niri.kdl \
        --ro-bind "$stage/noctalia/usr/bin/noctalia" /noctalia \
        --ro-bind "$repo/$fixtures/nested-desktop.py" /test.py --setenv LD_LIBRARY_PATH "$loader:/desktop-libs" \
        /usr/bin/python /test.py /usr/bin/weston /niri /niri.kdl /noctalia /polkitd /facts /native /compat
}
if [[ $mode == all ]]; then
    private; polkit; networkmanager; upower; desktop
else
    "$mode"
fi
