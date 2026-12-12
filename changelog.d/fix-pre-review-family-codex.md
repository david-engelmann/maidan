### Pre-review status for a Codex seat

- **Fixed:** a pre-review reported before its usage now gets its `pre-review` commit status when the result names its family: by its `served` provider and model first, else by its `result_kind` prefix, which may now be a word Maidan already names a family by (`codex.redteam/1` is OpenAI). A Codex seat reports its usage after its result, so its status was refused as `pre_review_family_unknown`. A `served` naming another family outranks the harness word, so Claude Code driving GLM is still `zhipu`.
