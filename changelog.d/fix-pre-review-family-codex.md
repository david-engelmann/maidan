### Pre-review status for a Codex seat

- **Fixed:** a pre-review whose `result_kind` starts with a word Maidan already names a family by (`codex.redteam/1` is OpenAI, `claude.…` is Anthropic) now gets its `pre-review` commit status. A Codex seat reports its usage after its result, so the status was decided with no family known and was refused as `pre_review_family_unknown`.
