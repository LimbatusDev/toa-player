.PHONY: format lint check build help
.DEFAULT_GOAL := help

format:
	cargo fmt --all

lint:
	cargo clippy --workspace --all-targets -- -D warnings

check:
	cargo check --workspace

build:
	cargo build --workspace

help:
	@echo "make format  Format Rust sources"
	@echo "make lint    Run Clippy"
	@echo "make check   Type-check the workspace"
	@echo "make build   Build Toa"
