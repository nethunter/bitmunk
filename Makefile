.PHONY: all bootstrap selfhost runtime stage0 test test-selfhost test-examples test-runtime test-stage0 clean

ROOT := $(CURDIR)
BOOTSTRAP_DIR := $(ROOT)/target/bootstrap

all: bootstrap

bootstrap:
	@./scripts/bootstrap.sh

selfhost:
	@mkdir -p $(BOOTSTRAP_DIR) $(ROOT)/bin
	BITMUNK_HOME="$(ROOT)" $(ROOT)/bin/bitmunk test "$(ROOT)"
	BITMUNK_HOME="$(ROOT)" $(ROOT)/bin/bitmunk build "$(ROOT)" -o $(BOOTSTRAP_DIR)/bitmunk-next --emit-c $(BOOTSTRAP_DIR)/next.c
	BITMUNK_HOME="$(ROOT)" $(BOOTSTRAP_DIR)/bitmunk-next build "$(ROOT)" -o $(BOOTSTRAP_DIR)/bitmunk-verify --emit-c $(BOOTSTRAP_DIR)/verify.c
	diff -u $(BOOTSTRAP_DIR)/next.c $(BOOTSTRAP_DIR)/verify.c
	cp $(BOOTSTRAP_DIR)/bitmunk-next $(ROOT)/bin/bitmunk
	@echo "Self-hosted rebuild complete: bin/bitmunk (fixed-point verified)"

runtime:
	@mkdir -p $(ROOT)/lib
	cargo build --release --manifest-path $(ROOT)/runtime/Cargo.toml
	cp $(ROOT)/runtime/target/release/libbitmunk_rt.a $(ROOT)/lib/libbitmunk_rt.a
	cp $(ROOT)/runtime/target/release/libbitmunk_ai.a $(ROOT)/lib/libbitmunk_ai.a

stage0:
	@mkdir -p $(ROOT)/bin
	cargo build --release --manifest-path $(ROOT)/stage0/Cargo.toml
	cp $(ROOT)/stage0/target/release/bitmunk-stage0 $(ROOT)/bin/bitmunk-stage0
	cp $(ROOT)/stage0/target/release/acorn $(ROOT)/bin/acorn

test: test-selfhost test-examples test-runtime test-stage0

test-selfhost:
	BITMUNK_HOME="$(ROOT)" $(ROOT)/bin/bitmunk check "$(ROOT)" --json
	BITMUNK_HOME="$(ROOT)" $(ROOT)/bin/bitmunk test "$(ROOT)"

test-examples:
	BITMUNK_HOME="$(ROOT)" $(ROOT)/bin/acorn test examples/bm_web_kit --json
	BITMUNK_HOME="$(ROOT)" $(ROOT)/bin/acorn verify examples/web_primitives_poc --json
	BITMUNK_HOME="$(ROOT)" $(ROOT)/bin/acorn test examples/web_primitives_poc --json
	BITMUNK_HOME="$(ROOT)" $(ROOT)/bin/acorn test examples/ai_triage_engine --json

test-runtime:
	cargo test --manifest-path $(ROOT)/runtime/Cargo.toml

test-stage0:
	cargo test --manifest-path $(ROOT)/stage0/Cargo.toml

clean:
	rm -rf $(ROOT)/bin $(ROOT)/lib $(ROOT)/target $(ROOT)/runtime/target $(ROOT)/stage0/target
