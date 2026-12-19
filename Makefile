.PHONY: all bootstrap selfhost runtime runtime-musl stage0 acorn bmdock test test-selfhost test-acorn test-examples test-bmdock test-website test-registry test-runtime test-stage0 clean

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
	rm -f $(ROOT)/bin/acorn
	BITMUNK_HOME="$(ROOT)" $(ROOT)/bin/bitmunk build "$(ROOT)/acorn" --release -o $(ROOT)/bin/acorn --emit-c $(BOOTSTRAP_DIR)/acorn.c
	@echo "Self-hosted rebuild complete: bin/bitmunk + standalone bin/acorn (fixed-point verified)"

runtime:
	@mkdir -p $(ROOT)/lib
	cargo build --release --manifest-path $(ROOT)/runtime/Cargo.toml
	cp $(ROOT)/runtime/target/release/libbitmunk_rt.a $(ROOT)/lib/libbitmunk_rt.a
	cp $(ROOT)/runtime/target/release/libbitmunk_ai.a $(ROOT)/lib/libbitmunk_ai.a

runtime-musl:
	@mkdir -p $(ROOT)/lib/musl
	cargo build --release --target x86_64-unknown-linux-musl --manifest-path $(ROOT)/runtime/Cargo.toml
	cp $(ROOT)/runtime/target/x86_64-unknown-linux-musl/release/libbitmunk_rt.a $(ROOT)/lib/musl/libbitmunk_rt.a
	cp $(ROOT)/runtime/target/x86_64-unknown-linux-musl/release/libbitmunk_ai.a $(ROOT)/lib/musl/libbitmunk_ai.a

stage0:
	@mkdir -p $(ROOT)/bin
	cargo build --release --manifest-path $(ROOT)/stage0/Cargo.toml
	cp $(ROOT)/stage0/target/release/bitmunk-stage0 $(ROOT)/bin/bitmunk-stage0

acorn:
	@mkdir -p $(ROOT)/bin $(BOOTSTRAP_DIR)
	rm -f $(ROOT)/bin/acorn
	BITMUNK_HOME="$(ROOT)" $(ROOT)/bin/bitmunk build "$(ROOT)/acorn" --release -o $(ROOT)/bin/acorn --emit-c $(BOOTSTRAP_DIR)/acorn.c

bmdock:
	@mkdir -p $(ROOT)/bin
	BITMUNK_HOME="$(ROOT)" $(ROOT)/bin/acorn build bmdock --release -o $(ROOT)/bin/bmdock

test: test-selfhost test-acorn test-examples test-bmdock test-website test-registry test-runtime test-stage0

test-selfhost:
	BITMUNK_HOME="$(ROOT)" $(ROOT)/bin/bitmunk check "$(ROOT)" --json
	BITMUNK_HOME="$(ROOT)" $(ROOT)/bin/bitmunk test "$(ROOT)"

test-acorn:
	BITMUNK_HOME="$(ROOT)" $(ROOT)/bin/bitmunk check "$(ROOT)/acorn" --json
	BITMUNK_HOME="$(ROOT)" $(ROOT)/bin/bitmunk test "$(ROOT)/acorn"

test-examples:
	BITMUNK_HOME="$(ROOT)" $(ROOT)/bin/acorn test examples/bm_web_kit --json
	BITMUNK_HOME="$(ROOT)" $(ROOT)/bin/acorn verify examples/web_primitives_poc --json
	BITMUNK_HOME="$(ROOT)" $(ROOT)/bin/acorn test examples/web_primitives_poc --json
	BITMUNK_HOME="$(ROOT)" $(ROOT)/bin/acorn test examples/ai_triage_engine --json

test-bmdock:
	BITMUNK_HOME="$(ROOT)" $(ROOT)/bin/acorn test bmdock --json

test-website:
	BITMUNK_HOME="$(ROOT)" $(ROOT)/bin/acorn verify website --json
	BITMUNK_HOME="$(ROOT)" $(ROOT)/bin/acorn test website --json

test-registry:
	BITMUNK_HOME="$(ROOT)" $(ROOT)/bin/acorn verify registry --json
	BITMUNK_HOME="$(ROOT)" $(ROOT)/bin/acorn test registry --json

test-runtime:
	cargo test --manifest-path $(ROOT)/runtime/Cargo.toml

test-stage0:
	cargo test --manifest-path $(ROOT)/stage0/Cargo.toml

clean:
	rm -rf $(ROOT)/bin $(ROOT)/lib $(ROOT)/target $(ROOT)/runtime/target $(ROOT)/stage0/target $(ROOT)/acorn/target $(ROOT)/bmdock/target
