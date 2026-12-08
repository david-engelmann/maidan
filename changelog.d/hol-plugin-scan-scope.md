### HOL plugin scan scope

- **Fixed:** HOL's release scan covers what the plugin installs. `.plugin-scanner.toml` leaves the server, console, deploy files and scripts out of HOL Guard's findings and `examples/` out of the Plugin Kit, whose skills the `skills/` copies are made from; the `v488.0.0` scan failed on those duplicates and on test fixtures, and the same tree now checks clean.
- **Changed:** the Claude Code, Cursor, Copilot and Gemini plugin manifests carry the release as their version, and the release record moves it with the other pins, so HOL files a scanned tag under the version the registry lists.
