### The Claude Code plugin has its own folder

- **Changed:** the Claude Code plugin moved to `plugins/maidan/`, and the root `.claude-plugin/marketplace.json` offers it from there; the install command is unchanged. HOL's release workflow scans the folder it is given and no repository policy, so at the root it graded the whole repository (C, on 118 test fixtures the plugin does not install). The folder holds the manifest, the two skills, the icon, and copies of the license and security policy, checks clean at grade A, and `claude_plugin_manifest` holds every copy to its source.
- **Removed:** `.plugin-scanner.toml`, which HOL's release scan does not read.
