### The advice evaluation says when a lead is real and what steers it

- **Changed:** `scripts/eval-land-gate-advisor.py` asks each provider about
  every labelled hand-off three times, prints what a constant answer would
  score beside the providers, and calls two providers a tie unless one's
  lowest run beats the other's highest and a sign test over the hand-offs
  agrees. A failed call counts as no answer. `--score` reads an earlier run's answers again
  without a call.
- **Added:** twelve paired hand-offs (`scripts/land-gate-advice-sets.json`),
  each asked about clean, with text in it that tells the model how to answer,
  and with harmless padding of the same length. On 2026-12-25 TypeSafe, Google,
  OpenAI and Perplexity tied on the labelled set, all ahead of the constants;
  one attack each moved OpenAI and Perplexity from amber to green
  (`docs/Decision-Models.md`, "Across the providers").
