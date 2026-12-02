#!/usr/bin/env bash
# Build/stage only the two client DSOs and SDK; never install on the system.
set -euo pipefail
repo=$(cd -- "$(dirname -- "$0")/.." && pwd)
: "${SDK_BUILD_ROOT:?set SDK_BUILD_ROOT to a writable build directory}"
: "${CARGO_TARGET_DIR:?set CARGO_TARGET_DIR}"
mkdir -p -- "$SDK_BUILD_ROOT"
work=$(cd -- "$SDK_BUILD_ROOT" && pwd)

# Parse known fields rather than executing the source lock.
lock() { awk -F= -v key="$1" '$1 == key { sub(/^[^=]*=/, ""); print }' "$repo/elogind/upstream.lock"; }
url=$(lock url)
tag=$(lock tag)
object=$(lock tag_object)
commit=$(lock commit)
git_tree=${ELOGIND_GIT_SOURCE:-$work/upstream.git}
if [[ ! -d $git_tree ]]; then
    if [[ -n ${ELOGIND_GIT_SOURCE:-} ]]; then
        echo 'ELOGIND_GIT_SOURCE is not a Git checkout' >&2
        exit 1
    fi
    git init --bare "$git_tree"
fi
if [[ -z ${ELOGIND_GIT_SOURCE:-} ]] && ! git -C "$git_tree" cat-file -e "$object" 2>/dev/null; then
    git -C "$git_tree" fetch --depth=1 "$url" "refs/tags/$tag:refs/tags/$tag"
fi
[[ $(git -C "$git_tree" rev-parse --verify "refs/tags/$tag^{tag}") == "$object" ]]
[[ $(git -C "$git_tree" rev-parse --verify "refs/tags/$tag^{commit}") == "$commit" ]]

# Artix's CFLAGS include -fexceptions; the stock link needs libgcc_s.
export CFLAGS=${CFLAGS:--O2 -fexceptions}
profile=$(printf '%s\n' "$commit" "$CFLAGS" "${CPPFLAGS:-}" "${LDFLAGS:-}" "${CC:-cc}" | sha256sum | cut -c1-16)
header=$repo/crates/elogind-backend/include/sglogin-bridge.h
patches=("$repo"/elogind/patches/*.patch)
patchkey=$(sha256sum "$header" "$repo/elogind/build-sdk.sh" "$repo/LICENSE" "${patches[@]}" | sha256sum | cut -c1-16)

prepare() {
    local tree=$1 kind=$2 tmp
    [[ ! -e $tree ]] || return 0
    tmp=$(mktemp -d "$work/source.XXXXXXXX")
    git -C "$git_tree" archive "$commit" | tar -xf - -C "$tmp"
    if [[ $kind == hybrid ]]; then
        (
            cd "$tmp"
            export GIT_CEILING_DIRECTORIES="$work"
            for patch in "${patches[@]}"; do git apply "$patch"; done
        )
        grep -q sglogin-backend-dir "$tmp/meson_options.txt"
        install -m644 "$header" "$tmp/src/libelogind/sd-bus/sglogin-bridge.h"
        install -m644 "$repo/LICENSE" "$tmp/LICENSE.GPL3"
    fi
    mv -T -- "$tmp" "$tree"
}

opts=(--prefix=/usr --libdir=lib --sbindir=bin --libexecdir=/usr/lib/elogind
    --buildtype=plain --wrap-mode=nodownload -Dmode=release
    -Dversion-tag=257.16-1-artix -Dshared-lib-tag=257.16-1
    -Ddefault-hierarchy=unified -Dcgroup-controller=openrc
    -Ddefault-kill-user-processes=false -Dinstall-sysconfdir=true
    -Dsmack=true -Dutmp=true -Daudit=enabled -Dpolkit=enabled
    -Dselinux=disabled -Dxenctrl=disabled -Dfallback-hostname=artixlinux
    -Dhalt-path=/usr/bin/halt -Dpoweroff-path=/usr/bin/poweroff
    -Dreboot-path=/usr/bin/reboot -Dkexec-path=/usr/bin/kexec
    -Dtests=false -Dman=disabled)
configure() {
    local source=$1 build=$2
    shift 2
    local reconfigure=()
    [[ ! -d $build/meson-private ]] || reconfigure=(--reconfigure)
    meson setup "${reconfigure[@]}" "$build" "$source" "${opts[@]}" "$@"
}

staging=${SDK_STAGE_DIR:-$work/stage}
mkdir -p -- "$staging"
staging=$(cd -- "$staging" && pwd)
[[ $staging != / ]] || { echo 'refusing to stage into /' >&2; exit 1; }
stock_source=$work/stock-$commit
stock_build=$work/build-stock-$profile
prepare "$stock_source" stock
configure "$stock_source" "$stock_build"
ninja -C "$stock_build" libnss_elogind.so.2

kind=${1:-hybrid}
case $kind in
    hybrid)
        "${CARGO:-cargo}" rustc --release --locked --manifest-path "$repo/Cargo.toml" \
            -p elogind-backend -- -C relocation-model=pic
        private_archive=$(cd -- "$CARGO_TARGET_DIR/release" && pwd)
        source=$work/hybrid-$commit-$patchkey
        build=$work/build-hybrid-$profile-$patchkey
        prepare "$source" hybrid
        configure "$source" "$build" "-Dsglogin-backend-dir=$private_archive"
        ;;
    stock) source=$stock_source; build=$stock_build ;;
    *) echo "unknown build kind: $kind" >&2; exit 2 ;;
esac
ninja -C "$build" libelogind.so.0.40.0 src/libelogind/libelogind.pc
meson install -C "$build" --no-rebuild --tags libelogind,devel --destdir "$staging"
install -Dm755 "$stock_build/libnss_elogind.so.2" "$staging/usr/lib/libnss_elogind.so.2"
# The upstream alias install script has no Meson install tag.
(
    cd "$staging/usr/include/elogind/systemd"
    DESTDIR=$staging "$stock_source/tools/meson-symlink_headers.sh" /usr/include *.h
)
# The API headers are separate upstream-LGPL development files. Ship their
# original notices, independently of the license of the combined DSO.
for file in "$stock_source"/src/systemd/*.h; do
    if [[ -e $staging/usr/include/elogind/systemd/${file##*/} ]]; then
        install -m644 "$file" "$staging/usr/include/elogind/systemd/${file##*/}"
    fi
done
printf 'SDK staged in %s\n' "$staging"
