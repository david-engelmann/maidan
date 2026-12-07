### Dependency advisories from the first week of December

- **Security:** `serde_json` moves to 1.0.157 (RUSTSEC-2026-0649, RUSTSEC-2026-0650) in the root and fuzz lockfiles. The console and landing pin `minimatch` 11.0.10 and take `cross-spawn` 7.1.2, the Workers' dev server pins `ws` 8.23.1, and the MCP SDK client check takes `cross-spawn` 7.1.2.
- **Changed:** the OSV scan accepts RUSTSEC-2026-0620 in `fuzz/Cargo.lock` for the reason `deny.toml` gives, which now names the fix (curve25519-dalek 5.1.0) that ed25519-dalek 2 cannot take yet.
