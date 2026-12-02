CARGO ?= cargo
CARGO_TARGET_DIR ?= target
SDK_BUILD_ROOT ?= $(CARGO_TARGET_DIR)/elogind
SDK_STAGE_DIR ?= $(SDK_BUILD_ROOT)/stage
PREFIX ?= /usr

export CARGO CARGO_TARGET_DIR SDK_BUILD_ROOT SDK_STAGE_DIR

.PHONY: all sdk sdk-stock tools install install-sdk install-tools check-dest
all: sdk tools

sdk:
	bash elogind/build-sdk.sh hybrid

sdk-stock:
	bash elogind/build-sdk.sh stock

tools:
	$(CARGO) build --release --locked -p loginctl -p logind-compatd

check-dest:
	@test -n "$(DESTDIR)" && test "$$(realpath -m -- "$(DESTDIR)")" != / || { echo 'Specify a staging DESTDIR' >&2; exit 1; }

install: install-sdk install-tools

install-sdk: check-dest sdk
	mkdir -p "$(DESTDIR)"
	cp -a "$(SDK_STAGE_DIR)/usr" "$(DESTDIR)/"
	install -Dm644 LICENSE "$(DESTDIR)/usr/share/licenses/sglogin-libelogind/LICENSE"

install-tools: check-dest tools
	install -Dm755 "$(CARGO_TARGET_DIR)/release/loginctl" "$(DESTDIR)$(PREFIX)/bin/loginctl"
	install -Dm755 "$(CARGO_TARGET_DIR)/release/logind-compatd" "$(DESTDIR)$(PREFIX)/bin/logind-compatd"
	install -Dm644 crates/logind-compatd/dist/org.freedesktop.login1.conf "$(DESTDIR)$(PREFIX)/share/dbus-1/system.d/org.freedesktop.login1.conf"
	install -Dm644 crates/logind-compatd/dist/org.freedesktop.login1.policy "$(DESTDIR)$(PREFIX)/share/polkit-1/actions/org.freedesktop.login1.policy"
