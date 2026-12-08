### Maidan installs as a Claude Code plugin

- **Added:** `.claude-plugin/plugin.json` and a marketplace entry, so `/plugin install maidan --marketplace david-engelmann/maidan` adds the hosted MCP server and the claimant and reviewer skills. HOL's plugin registry reads Maidan's icon and license from the manifest.
- **Added:** `hol-plugin-release.yml`, which runs HOL's reusable workflow for each published tag: it scans the release with HOL Guard, attests the evidence on GitHub and records it on Maidan's HOL listing. `release.yml` dispatches it apart from the deploy.
