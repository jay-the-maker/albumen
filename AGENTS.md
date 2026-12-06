# AGENTS.md

[DESIGN_PHILOSOPHY.md](DESIGN_PHILOSOPHY.md) wins if this file disagrees with it.

## Safety the checks do not cover

- Nothing runs on a person's Mac, RAID, or other personal storage without that person's explicit consent. Tests and trials run on CI runners. A trial on a person's own machine happens only after they approve it.
- A test that can write a ledger, an index, or a thumbnail cache sets `ALBUMEN_HOME`, `--ledger`, or `--index-dir` to a temp directory. The platform data directory is a real library.
- Never commit a real photograph, a real filename, a real checksum, or a real GPS value. A local corpus is `ALBUMEN_REAL_CORPUS` on that machine only.
- Face crops and embeddings stay on this machine. Do not add a client, socket, or API that uploads a photo, a crop, or an embedding.
- Every commit has `Signed-off-by`. The pull request checks the philosophy, sane-defaults, no-account, and no-nags boxes and explains how the change upholds DESIGN_PHILOSOPHY.md. The `philosophy-ack` workflow enforces both.
- Keep the tone positive. Describe what Albumen does.
- One pull request, one concern.
- Do not change branch protection. Do not publish [server.json](server.json) by hand, and do not submit the server to Glama, Smithery, PulseMCP, or mcp.so.

Path-scoped notes are in `.cursor/rules/`. Build, test, and the round-trip comparison are the CI workflow and the tests.
