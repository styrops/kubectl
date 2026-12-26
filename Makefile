.PHONY: build package test

# Where cellsh was built.
CELLSH ?= $(CURDIR)/../cellsh/bin/cellsh
KEY ?= $(or $(XDG_CONFIG_HOME),$(HOME)/.config)/cellsh/key
VERSION ?= $(shell sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)

build:
	cargo build --release --target wasm32-wasip1

# A signed package. The key is made the first time.
package: build
	@package/build.sh $(CELLSH) "$(KEY)" "$(VERSION)" "$(CURDIR)/bin/kubectl-$(VERSION).bank"

test: build
	CELLSH=$(CELLSH) cargo test
