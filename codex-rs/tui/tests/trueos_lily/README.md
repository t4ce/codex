# TRUEOS Lily response client checks

This fixture compiles the production `tui/src/trueos_lily.rs` on the host.
It checks bounded Unicode response text, delivery once per completed turn,
service protocol and backend readiness, and FIFO transport over loopback.

```sh
cargo test --manifest-path codex-rs/tui/tests/trueos_lily/Cargo.toml
cargo clippy --manifest-path codex-rs/tui/tests/trueos_lily/Cargo.toml --all-targets -- -D warnings
```

The worker probes `127.0.0.1:9771/health`, requests Apps with
`launch --headless lily2vec\n` when needed, then posts completed turns with
`{source, sequence, text}` to `/v1/turns`. The terminal buffers response text
and continues rendering while the worker handles readiness and retries.
