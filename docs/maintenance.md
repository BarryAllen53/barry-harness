# Repository maintenance

Dependabot checks Cargo and GitHub Actions every weekday. Security fixes have their own groups. Routine minor and patch updates are grouped by ecosystem. Major releases get separate pull requests.

The hourly dependency job selects one eligible pull request. It requires a same-repository Dependabot branch targeting main, successful Windows CI and dependency review, no failed or pending checks, no requested changes, and changes confined to Cargo manifests or Cargo.lock. It reruns CI against a local merge of the PR head into the workflow's main revision with read-only permissions and verifies the PR head and main revisions again before squash-merging. The write job uses the trusted maintenance script from main and never runs the proposed code. Use the label `hold`, `no-automerge` or `do not merge` to pause a PR.

Workflow edits require additional GitHub permissions. A separate local Codex schedule uses the signed-in GitHub CLI and the maintenance script's merge-actions command. It accepts only full SHA changes to existing action references in workflow files, requires main to be an ancestor of the PR head and rechecks the same PR and check requirements before merging. It needs the local Codex app and GitHub CLI authentication. Without them these PRs stay open. Changes to action names or other workflow logic need review.

The weekly Rust quality job applies rustfmt and machine-applicable Clippy suggestions to main in an isolated read-only job. It checks the WebAssembly frontend, workspace tests, dependency policy and repository lints before exporting a patch. A separate job can fast-forward main with that patch only for existing Rust source files under the allowed directories. Build scripts, file creations, deletions, mode changes and patches over 200 files are rejected. A concurrent change to main stops publication.

CodeQL scans Rust and Actions with extended queries. The daily security job requests Copilot Autofix suggestions for open CodeQL alerts when supported. It never dismisses alerts or applies generated security patches without review. Dependabot handles dependency remediation. Unsupported fixes, breaking changes, merge conflicts and failed checks remain visible in GitHub.

The daily TinyASR job checks the speech program in the speech folder against its source. It tests a new version in a read-only job, pushes it to a branch and opens an issue with the result and a link to open the pull request. It never merges the change. Add manual changes to that branch when the checks fail.

Use the Actions tab to run the maintenance workflows manually or disable them. Scheduled runs depend on GitHub Actions availability. No personal access token or approval bot is required.
