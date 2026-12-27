### The checks on a delivered commit are evidence

- **Added:** A review packet's manifest carries `ci`: how the checks stood on each open pull request the task delivers, as Maidan read them from GitHub for that commit. It is part of the evidence root, so an approval names it. A pass is `verified` only when a GitHub Actions job succeeded under the base branch's own workflows. A posted commit status, a skipped job or an edited workflow is the work's own account, and `unproven` says which.
- **Added:** When checks end while a task is in review and nobody has approved it, Maidan writes the next packet with what they said (`after_checks`), so the reviewer is not left with "running".
- **Added:** Land-gate advice reads the checks before the agent's account. A failed check is red with no model asked (`ci_failed`), a running one is never green (`ci_running`), a pass under edited workflows is amber (`ci_workflows_differ`), and a proven pass stands in for a missing test report. The answer lists them under `checks`.
- **Added:** The console shows the checks beside the rest of the evidence on a review and names the ones that failed in the advice panel.
- **Changed:** In an advice answer `id` and `key_source` are absent when no model was asked. In a manifest's attestation `attested_by` is absent for `ci`.
- **Fixed:** The console forgot a choice of Perplexity or Cloudflare as the advice provider.
