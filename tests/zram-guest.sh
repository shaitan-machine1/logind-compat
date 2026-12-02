#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
# Boot a RAM-only VM; never load zram or open a block device on the build host.
set -euo pipefail
[[ $# == 2 && $EUID != 0 && $1 == /* && $2 == /* ]] || {
    echo 'usage (unprivileged): zram-guest.sh /absolute/path/libelogind.so.0 /absolute/path/vmlinuz' >&2
    exit 2
}
sdk=$1 kernel=$2
qemu=${QEMU:-qemu-system-x86_64}
for tool in "$qemu" cpio modprobe ldd timeout; do
    command -v "$tool" >/dev/null || { echo "SKIP: $tool is unavailable" >&2; exit 77; }
done
test -r "$sdk" && test -r "$kernel"
work=$(mktemp -d "${TMPDIR:-/tmp}/sglogin-zram-guest.XXXXXXXX")
trap 'rm -rf -- "$work"' EXIT
root=$work/root
mkdir -p "$root"/{etc,proc,sys,dev,run,tmp,modules,hybrid,lib64,usr/bin,usr/lib}
ln -s usr/lib "$root/lib"
ln -s usr/bin "$root/bin"
ln -s usr/bin "$root/sbin"

stage() {
    local input=$1 output=$2 dep
    install -Dm755 "$input" "$root$output"
    # The fixture deliberately uses the host Artix versions of these tools.
    ldd "$input" >"$work/ldd"
    ! grep -F 'not found' "$work/ldd"
    while read -r dep; do
        install -Dm755 "$dep" "$root$dep"
    done < <(awk '{ for(i=1; i<=NF; i++) if ($i ~ /^\//) print $i }' "$work/ldd")
}
for tool in bash mount insmod flock grep sleep readlink udevd udevadm zramctl; do
    path=$(command -v "$tool") || { echo "SKIP: missing Artix tool $tool" >&2; exit 77; }
    stage "$path" "/usr/bin/$tool"
done
stage "$sdk" /hybrid/libelogind.so.0
# Drop the stock libelogind even if another tool linked it directly. The guest
# uses only the candidate; no library can fall back to the installed copy.
rm -f -- "$root/usr/lib/libelogind.so.0"
printf '%s\n' 'root:x:0:0:root:/root:/bin/bash' > "$root/etc/passwd"
printf '%s\n' 'root:x:0:' 'disk:x:6:' > "$root/etc/group"
modprobe --set-version "${KERNEL_RELEASE:-$(uname -r)}" --show-depends zram > "$work/modules" || exit 77
index=0
while read -r action path extra; do
    [[ $action == insmod && -f $path && -z $extra ]] || continue
    index=$((index + 1))
    install -m644 -- "$path" "$root/modules/$index.ko${path#*.ko}"
done < "$work/modules"
(( index > 0 )) || { echo 'SKIP: no modular zram in the test kernel' >&2; exit 77; }
install -m755 "$(dirname -- "$0")/zram-init.sh" "$root/init"
(cd "$root"; find . -print0 | cpio --quiet --null -o -H newc) > "$work/initramfs"
firmware=()
[[ -z ${QEMU_DATA-} ]] || firmware=(-L "$QEMU_DATA")
# No disk, network, host shares, user config, or host devices (other than KVM).
if ! timeout 45 "$qemu" -no-user-config -nodefaults -machine accel=kvm:tcg -m 256 \
        -display none -serial stdio -monitor none -nic none -no-reboot "${firmware[@]}" \
        -kernel "$kernel" -initrd "$work/initramfs" \
        -append 'console=ttyS0 rdinit=/init loglevel=3 panic=1 sglogin_zram_guest' \
        > "$work/console" 2>&1 || ! grep -q '^SGLOGIN_ZRAM_GUEST_OK' "$work/console"; then
    tail -100 "$work/console" >&2
    exit 1
fi
grep '^SGLOGIN_ZRAM_GUEST_OK' "$work/console"
