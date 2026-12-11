CARGO ?= cargo
MODE ?= release
GUI ?= 1
BIN_DIR := bin
PACKAGE := $(shell awk -F'"' '/^name = / { print $$2; exit }' Cargo.toml)
GUI_BINS := hd24connect
BINS := $(filter-out $(GUI_BINS),$(patsubst src/bin/%.rs,%,$(wildcard src/bin/*.rs)))
WIN_TARGET ?= x86_64-pc-windows-gnu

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

.PHONY: all release clean test check winsetup winrelease

all: $(BIN_DIR)
	$(CARGO) build $(CARGO_FLAGS) --bins $(GUI_FLAGS)
	@for bin in $(BINS); do \
		install -m 755 $(TARGET_DIR)/$$bin $(BIN_DIR)/$$bin; \
		echo "  $(BIN_DIR)/$$bin"; \
	done

release:
	$(MAKE) all MODE=release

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

$(BIN_DIR):
	mkdir -p $@

clean:
	$(CARGO) clean
	rm -rf $(BIN_DIR)

test:
	./tools/test.sh $(GUI_FLAGS)

check:
	$(CARGO) fmt --check
	$(CARGO) clippy --all-targets $(GUI_FLAGS) -- -D warnings
