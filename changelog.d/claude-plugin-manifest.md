### Maidan installs as a Claude Code plugin

- **Added:** `.claude-plugin/plugin.json` and a marketplace entry, so `/plugin install maidan --marketplace david-engelmann/maidan` adds the hosted MCP server and the claimant and reviewer skills. The manifest carries Maidan's icon and license, which HOL's plugin registry takes from plugin manifests; whether HOL refreshes the existing listing from it is not yet confirmed.
- **Added:** `hol-plugin-release.yml`, which runs HOL's reusable workflow on each published tag to scan the release with HOL Guard, attest the evidence on GitHub and send it to Maidan's HOL listing. `release.yml` dispatches it apart from the deploy.
