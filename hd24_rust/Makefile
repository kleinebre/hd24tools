CARGO ?= cargo
MODE ?= release
GUI ?= 1
BIN_DIR := bin
PACKAGE := $(shell awk -F'"' '/^name = / { print $$2; exit }' Cargo.toml)
GUI_BINS := hd24connect
BINS := $(filter-out $(GUI_BINS),$(patsubst src/bin/%.rs,%,$(wildcard src/bin/*.rs)))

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

.PHONY: all clean test check

all: $(BIN_DIR)
	$(CARGO) build $(CARGO_FLAGS) --bins $(GUI_FLAGS)
	@for bin in $(BINS); do \
		install -m 755 $(TARGET_DIR)/$$bin $(BIN_DIR)/$$bin; \
		echo "  $(BIN_DIR)/$$bin"; \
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
