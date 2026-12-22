CARGO ?= cargo
MODE ?= release
GUI ?= 1
BIN_DIR := bin
DIST_DIR := dist
PACKAGE := $(shell awk -F'"' '/^name = / { print $$2; exit }' Cargo.toml)
VERSION := $(shell awk -F'"' '/^version = / { print $$2; exit }' Cargo.toml)
PKG_NAME := hd24tools
GUI_BINS := hd24connect
BINS := $(filter-out $(GUI_BINS),$(patsubst src/bin/%.rs,%,$(wildcard src/bin/*.rs)))
WIN_TARGET ?= x86_64-pc-windows-gnu
HOST_ARCH := $(shell uname -m)

ifeq ($(HOST_ARCH),x86_64)
DEB_ARCH := amd64
RPM_ARCH := x86_64
else ifeq ($(HOST_ARCH),aarch64)
DEB_ARCH := arm64
RPM_ARCH := aarch64
else
DEB_ARCH := $(HOST_ARCH)
RPM_ARCH := $(HOST_ARCH)
endif

ifeq ($(filter $(MODE),release debug),)
$(error MODE must be release or debug)
endif

ifeq ($(MODE),release)
CARGO_FLAGS := --release
TARGET_DIR := target/release
else
CARGO_FLAGS :=
TARGET_DIR := target/debug
endif

ifeq ($(GUI),0)
GUI_FLAGS := --no-default-features
else
GUI_FLAGS :=
BINS += $(GUI_BINS)
endif

.PHONY: all release clean test check winsetup winrelease package-linux package-windows package-deb package-rpm dist

all: $(BIN_DIR)
	$(CARGO) build $(CARGO_FLAGS) --bins $(GUI_FLAGS)
	@for bin in $(BINS); do \
		install -m 755 $(TARGET_DIR)/$$bin $(BIN_DIR)/$$bin; \
		echo "  $(BIN_DIR)/$$bin"; \
	done

release:
	$(MAKE) all MODE=release
	$(MAKE) dist MODE=release GUI=$(GUI)

winsetup:
	@command -v x86_64-w64-mingw32-gcc >/dev/null 2>&1 || { \
		echo "Installing mingw-w64 (sudo)..."; \
		sudo apt-get install -y mingw-w64; \
	}
	@command -v rustup >/dev/null 2>&1 || { echo "rustup not found; install Rust from https://rustup.rs"; exit 1; }
	@rustup target list --installed | grep -qx '$(WIN_TARGET)' || rustup target add $(WIN_TARGET)

winrelease: winsetup $(BIN_DIR)
	$(CARGO) build --release --target $(WIN_TARGET) --bins $(GUI_FLAGS)
	@for bin in $(BINS); do \
		install -m 755 target/$(WIN_TARGET)/release/$$bin.exe $(BIN_DIR)/$$bin.exe; \
		echo "  $(BIN_DIR)/$$bin.exe"; \
	done
	$(MAKE) package-windows MODE=release GUI=$(GUI)

dist:
	@mkdir -p $(DIST_DIR)
	$(MAKE) package-linux MODE=$(MODE) GUI=$(GUI)
	@if command -v x86_64-w64-mingw32-gcc >/dev/null 2>&1 && rustup target list --installed | grep -qx '$(WIN_TARGET)'; then \
		$(MAKE) package-windows MODE=$(MODE) GUI=$(GUI); \
	else \
		echo "  skipping windows package (run 'make winsetup' or 'make winrelease')"; \
	fi
	@if command -v dpkg-deb >/dev/null 2>&1; then \
		$(MAKE) package-deb MODE=$(MODE) GUI=$(GUI); \
	else \
		echo "  skipping deb package (dpkg-deb not found)"; \
	fi
	@if command -v rpmbuild >/dev/null 2>&1; then \
		$(MAKE) package-rpm MODE=$(MODE) GUI=$(GUI); \
	else \
		echo "  skipping rpm package (rpmbuild not found)"; \
	fi

package-linux:
	@mkdir -p $(DIST_DIR)
	@pkgdir="$(DIST_DIR)/$(PKG_NAME)-$(VERSION)-linux-$(HOST_ARCH)"; \
	rm -rf "$$pkgdir"; \
	mkdir -p "$$pkgdir"; \
	for bin in $(BINS); do \
		if [ -f "$(BIN_DIR)/$$bin" ]; then install -m 755 "$(BIN_DIR)/$$bin" "$$pkgdir/$$bin"; fi; \
	done; \
	install -m 644 README.md "$$pkgdir/README.md"; \
	install -m 644 ../LICENSE.txt "$$pkgdir/LICENSE.txt"; \
	tar -C "$(DIST_DIR)" -czf "$(DIST_DIR)/$(PKG_NAME)-$(VERSION)-linux-$(HOST_ARCH).tar.gz" "$(PKG_NAME)-$(VERSION)-linux-$(HOST_ARCH)"; \
	rm -rf "$$pkgdir"; \
	echo "  $(DIST_DIR)/$(PKG_NAME)-$(VERSION)-linux-$(HOST_ARCH).tar.gz"

package-windows:
	@mkdir -p $(DIST_DIR)
	@pkgdir="$(DIST_DIR)/$(PKG_NAME)-$(VERSION)-windows-x86_64"; \
	rm -rf "$$pkgdir"; \
	mkdir -p "$$pkgdir"; \
	for bin in $(BINS); do \
		if [ -f "$(BIN_DIR)/$$bin.exe" ]; then install -m 755 "$(BIN_DIR)/$$bin.exe" "$$pkgdir/$$bin.exe"; fi; \
	done; \
	install -m 644 README.md "$$pkgdir/README.txt"; \
	install -m 644 ../LICENSE.txt "$$pkgdir/LICENSE.txt"; \
	if command -v zip >/dev/null 2>&1; then \
		(cd "$(DIST_DIR)" && rm -f "$(PKG_NAME)-$(VERSION)-windows-x86_64.zip" && zip -qr "$(PKG_NAME)-$(VERSION)-windows-x86_64.zip" "$(PKG_NAME)-$(VERSION)-windows-x86_64)"); \
		echo "  $(DIST_DIR)/$(PKG_NAME)-$(VERSION)-windows-x86_64.zip"; \
	else \
		tar -C "$(DIST_DIR)" -czf "$(DIST_DIR)/$(PKG_NAME)-$(VERSION)-windows-x86_64.tar.gz" "$(PKG_NAME)-$(VERSION)-windows-x86_64"; \
		echo "  $(DIST_DIR)/$(PKG_NAME)-$(VERSION)-windows-x86_64.tar.gz"; \
	fi; \
	rm -rf "$$pkgdir"

package-deb:
	@mkdir -p $(DIST_DIR)
	@pkgroot="$(DIST_DIR)/debroot"; \
	rm -rf "$$pkgroot"; \
	mkdir -p "$$pkgroot/DEBIAN" "$$pkgroot/usr/bin" "$$pkgroot/usr/share/doc/$(PKG_NAME)"; \
	for bin in $(BINS); do \
		if [ -f "$(BIN_DIR)/$$bin" ]; then install -m 755 "$(BIN_DIR)/$$bin" "$$pkgroot/usr/bin/$$bin"; fi; \
	done; \
	install -m 644 README.md "$$pkgroot/usr/share/doc/$(PKG_NAME)/README.md"; \
	install -m 644 ../LICENSE.txt "$$pkgroot/usr/share/doc/$(PKG_NAME)/LICENSE"; \
	size=$$(du -sk "$$pkgroot/usr" | awk '{print $$1}'); \
	printf 'Package: $(PKG_NAME)\nVersion: $(VERSION)\nSection: sound\nPriority: optional\nArchitecture: $(DEB_ARCH)\nInstalled-Size: %s\nMaintainer: Marc Brevoort <mrjb@dnd.utwente.nl>\nHomepage: https://github.com/mrjb/hd24tools\nDescription: Tools for Alesis ADAT HD24/FST drives and images\n CLI and GUI tools for inspecting, exporting, and working with Alesis\n ADAT HD24 drives and FST drive images.\n' "$$size" > "$$pkgroot/DEBIAN/control"; \
	dpkg-deb --build --root-owner-group "$$pkgroot" "$(DIST_DIR)/$(PKG_NAME)_$(VERSION)_$(DEB_ARCH).deb" >/dev/null; \
	rm -rf "$$pkgroot"; \
	echo "  $(DIST_DIR)/$(PKG_NAME)_$(VERSION)_$(DEB_ARCH).deb"

package-rpm:
	@mkdir -p $(DIST_DIR)
	@rpmtop="$(DIST_DIR)/rpmbuild"; \
	rm -rf "$$rpmtop"; \
	mkdir -p "$$rpmtop/BUILD" "$$rpmtop/RPMS" "$$rpmtop/SOURCES" "$$rpmtop/SPECS" "$$rpmtop/SRPMS" "$$rpmtop/BUILDROOT"; \
	stage="$$rpmtop/stage"; \
	mkdir -p "$$stage/usr/bin" "$$stage/usr/share/doc/$(PKG_NAME)"; \
	for bin in $(BINS); do \
		if [ -f "$(BIN_DIR)/$$bin" ]; then install -m 755 "$(BIN_DIR)/$$bin" "$$stage/usr/bin/$$bin"; fi; \
	done; \
	install -m 644 README.md "$$stage/usr/share/doc/$(PKG_NAME)/README.md"; \
	install -m 644 ../LICENSE.txt "$$stage/usr/share/doc/$(PKG_NAME)/LICENSE"; \
	{ \
		echo 'Name: $(PKG_NAME)'; \
		echo 'Version: $(VERSION)'; \
		echo 'Release: 1%{?dist}'; \
		echo 'Summary: Tools for Alesis ADAT HD24/FST drives and images'; \
		echo 'License: GPL-2.0-or-later'; \
		echo 'URL: https://github.com/mrjb/hd24tools'; \
		echo 'BuildArch: $(RPM_ARCH)'; \
		echo ''; \
		echo '%description'; \
		echo 'CLI and GUI tools for inspecting, exporting, and working with Alesis'; \
		echo 'ADAT HD24 drives and FST drive images.'; \
		echo ''; \
		echo '%install'; \
		echo 'rm -rf %{buildroot}'; \
		echo 'mkdir -p %{buildroot}/usr/bin %{buildroot}/usr/share/doc/$(PKG_NAME)'; \
		for bin in $(BINS); do \
			if [ -f "$(BIN_DIR)/$$bin" ]; then echo "install -m 755 $(CURDIR)/$(BIN_DIR)/$$bin %{buildroot}/usr/bin/$$bin"; fi; \
		done; \
		echo 'install -m 644 $(CURDIR)/README.md %{buildroot}/usr/share/doc/$(PKG_NAME)/README.md'; \
		echo 'install -m 644 $(CURDIR)/../LICENSE.txt %{buildroot}/usr/share/doc/$(PKG_NAME)/LICENSE'; \
		echo ''; \
		echo '%files'; \
		for bin in $(BINS); do \
			if [ -f "$(BIN_DIR)/$$bin" ]; then echo "/usr/bin/$$bin"; fi; \
		done; \
		echo '%doc /usr/share/doc/$(PKG_NAME)/README.md'; \
		echo '%license /usr/share/doc/$(PKG_NAME)/LICENSE'; \
	} > "$$rpmtop/SPECS/$(PKG_NAME).spec"; \
	rpmbuild --define "_topdir $$rpmtop" --define "_rpmdir $(DIST_DIR)" --define "__os_install_post %{nil}" -bb "$$rpmtop/SPECS/$(PKG_NAME).spec" >/dev/null; \
	find "$(DIST_DIR)" -maxdepth 2 -name '*.rpm' -not -path "$$rpmtop/*" -print; \
	rm -rf "$$rpmtop"; \
	echo "  $(DIST_DIR)/$(RPM_ARCH)/$(PKG_NAME)-$(VERSION)-1.$(RPM_ARCH).rpm"

$(BIN_DIR):
	mkdir -p $@

clean:
	$(CARGO) clean
	rm -rf $(BIN_DIR) $(DIST_DIR)

test:
	./tools/test.sh $(GUI_FLAGS)

check:
	$(CARGO) fmt --check
	$(CARGO) clippy --all-targets $(GUI_FLAGS) -- -D warnings
