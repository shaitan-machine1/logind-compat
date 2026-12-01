CARGO ?= cargo
CARGO_TARGET_DIR ?= target
BUILD_DIR ?= $(CARGO_TARGET_DIR)/release
PREFIX ?= /usr
LIBDIR ?= $(PREFIX)/lib

.PHONY: all install
all:
	$(CARGO) build --release --locked --target-dir "$(CARGO_TARGET_DIR)"
	$(CC) -shared $(LDFLAGS) -Wl,--no-undefined,-soname,libelogind.so.0,--version-script,crates/libelogind/libelogind.map \
		-o "$(BUILD_DIR)/libelogind.so.0" -Wl,--whole-archive "$(BUILD_DIR)/libelogind_compat.a" \
		-Wl,--no-whole-archive -ldbus-1 -lgcc_s -lutil -lrt -lpthread -lm -ldl -lc

install: all
	install -Dm755 "$(BUILD_DIR)/libelogind.so.0" "$(DESTDIR)$(LIBDIR)/libelogind.so.0"
	install -Dm755 "$(BUILD_DIR)/loginctl" "$(DESTDIR)$(PREFIX)/bin/loginctl"
	install -Dm755 "$(BUILD_DIR)/logind-compatd" "$(DESTDIR)$(PREFIX)/bin/logind-compatd"
	install -Dm644 crates/logind-compatd/dist/org.freedesktop.login1.conf "$(DESTDIR)$(PREFIX)/share/dbus-1/system.d/org.freedesktop.login1.conf"
	install -Dm644 crates/logind-compatd/dist/org.freedesktop.login1.policy "$(DESTDIR)$(PREFIX)/share/polkit-1/actions/org.freedesktop.login1.policy"
