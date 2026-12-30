# AGENTS.md

[DESIGN_PHILOSOPHY.md](DESIGN_PHILOSOPHY.md) wins if this file disagrees with it.

## Safety the checks do not cover

- Nothing runs on a person's Mac, RAID, or other personal storage without that person's explicit consent. Tests and trials run on CI runners. A trial on a person's own machine happens only after they approve it.
- A test that can write a ledger, an index, or a thumbnail cache sets `ALBUMEN_HOME`, `--ledger`, or `--index-dir` to a temp directory. The platform data directory is a real library.
- Never commit a real photograph, a real filename, a real checksum, or a real GPS value. A local corpus is `ALBUMEN_REAL_CORPUS` on that machine only.
- Face crops and embeddings stay on this machine. Do not add a client, socket, or API that uploads a photo, a crop, or an embedding.
- Every commit has `Signed-off-by`. The pull request checks the philosophy, sane-defaults, no-account, and no-nags boxes and explains how the change upholds DESIGN_PHILOSOPHY.md. The DCO check enforces the sign-off.
- Keep the tone positive. Describe what Albumen does.
- One pull request, one concern.
- Do not change branch protection. Do not publish [server.json](server.json) by hand, and do not submit the server to Glama, Smithery, PulseMCP, or mcp.so.

Path-scoped notes are in `.cursor/rules/`. Build, test, and the round-trip comparison are the CI workflow and the tests.

## Where a check lives

| Drift | Check |
| --- | --- |
| Toolchain pin, local-only CI env, `VOLATILE_TAGS`, `server.json` publish, face HTTP, vendored library source, tracked media | `scripts/check-agent-gates.py` |
| Library-scale targets copied outside `docs/performance-budgets.md`, or the runner list copied outside the workflow matrix | `scripts/library-scale.py`, run from the gate |
| More than three macOS jobs starting from a pull request | `scripts/check-macos-pr-jobs.py`, run from the gate |
| A backtick path in `.cursor/rules` | `scripts/check-agent-gates.py` |
| A job that names `--test` and also runs `cargo test --all-targets` | `scripts/check-agent-gates.py` |
| The Apple quit check using Application Support | `scripts/test-apple.sh --self-test`, run from the gate |
| An `ort`, `ort-sys`, or `ureq` license exception missing from the `license-exceptions` block | `scripts/check-agent-gates.py` |
| Mac library described as absent in `docs/architecture.md` | `scripts/check-agent-gates.py` |
| A doc that fetches or switches to a `cursor/` branch | `scripts/check-agent-gates.py` |
