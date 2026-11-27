# Live proof — deterministic chat audit (2026-11-27)

This records the live deployment of ADR-0028. It does **not** claim that `/audit`
was exercised in the group; no test message was sent.

- The new binary was built with `cargo build -p wa-app --features live`.
- Checks completed before replacement: `cargo fmt --all -- --check`,
  `cargo clippy --workspace --all-targets --all-features -- -D warnings`,
  `cargo test --workspace --all-features`,
  `cargo check --workspace --no-default-features`, `./scripts/check-independent.sh`,
  and the live build.
- The old PID `1071865` was stopped with `SIGTERM` and waited out. No unlink,
  pair-code flow, or session DB replacement was used.
- The new binary started from `/tmp/opencode/wa-live-e2e` with the same `.env`
  and `var/whatsapp.db`, new PID `1095307`.
- `GET /health` and `GET /ready` both returned `200`.
- The bridge logged `Successfully authenticated with WhatsApp servers!` and
  `WhatsApp connected` at `2026-11-27T08:09:27Z`, with offline sync count `0`.
- The authenticated settings endpoint reported `control_senders =
  ["2348106356842"]`, so the new hot-reloadable field is active in the live
  config.
- No test WhatsApp message was injected, no destructive action was performed,
  and the 08:14 WAT capability answer remains an untouched audit probe.

The deterministic `/audit` path is therefore armed for the configured sender.
When that sender sends a real `/audit` or bounded `/audit N`, the reply will be
quote-bound, sanitized, and audited as `control.audit`; other senders and
malformed forms will continue through the normal driver.
