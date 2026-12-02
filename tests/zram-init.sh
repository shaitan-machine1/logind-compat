#!/usr/bin/bash
# SPDX-License-Identifier: GPL-3.0-only
set -euo pipefail
# Do not operate if invoked on the build host or outside the diskless initramfs.
[[ $$ == 1 && -d /modules && -r /hybrid/libelogind.so.0 ]] || exit 1
export PATH=/usr/bin LD_LIBRARY_PATH=/hybrid LD_BIND_NOW=1
mount -t proc proc /proc
[[ $(</proc/cmdline) == *sglogin_zram_guest* ]]
trap 'echo "SGLOGIN_ZRAM_GUEST_FAILED: line $LINENO"; echo b > /proc/sysrq-trigger' ERR
mount -t sysfs sysfs /sys
mount -t devtmpfs devtmpfs /dev
mount -t tmpfs tmpfs /run
[[ ! -e /dev/zram0 ]]
for module in /modules/*.ko*; do insmod "$module"; done
[[ -b /dev/zram0 ]]
udevd --daemon
udevadm trigger --action=add --subsystem-match=block --sysname-match=zram0
udevadm settle --timeout=10
udevadm info --query=property --name=/dev/zram0

# The device is guest-only. While another open file description has flock,
# setup must wait. A nonblocking reset must fail without changing its size.
exec {held}</dev/zram0
flock -x "$held"
( exec {held}<&-; LD_DEBUG=bindings zramctl /dev/zram0 --size 8MiB 2>/run/zramctl.bindings ) &
setup=$!
sleep .25
kill -0 "$setup"
[[ $(</sys/block/zram0/disksize) == 0 ]]
exec {held}<&-
wait "$setup"
grep -E 'libelogind\.so\.0.*sd_device_open' /run/zramctl.bindings
[[ $(</sys/block/zram0/disksize) == 8388608 ]]
zramctl /dev/zram0 --bytes --noheadings --output NAME,DISKSIZE
exec {held}</dev/zram0
flock -x "$held"
if ( exec {held}<&-; zramctl --reset /dev/zram0 ); then
    echo 'zram reset succeeded despite the fixture lock' >&2
    false
fi
[[ $(</sys/block/zram0/disksize) == 8388608 ]]
flock -u "$held"
exec {held}<&-
zramctl --reset /dev/zram0
# Some util-linux releases hot-remove a successfully reset device.
[[ ! -e /sys/block/zram0 || $(</sys/block/zram0/disksize) == 0 ]]
echo 'SGLOGIN_ZRAM_GUEST_OK: initialization and lock-protected reset with hybrid libelogind'
echo b > /proc/sysrq-trigger
