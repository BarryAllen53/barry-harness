# Repository maintenance

Dependabot checks Cargo and GitHub Actions every weekday. Security fixes have their own groups. Routine minor and patch updates are grouped by ecosystem. Major releases get separate pull requests.

The hourly dependency job selects one eligible pull request. It requires a same-repository Dependabot branch targeting main, successful Windows CI and dependency review, no failed or pending checks, no requested changes, and changes confined to dependency manifests, the lockfile or workflow files. It reruns CI against a local merge of the PR head into the workflow's main revision with read-only permissions and verifies the PR head and main revisions again before squash-merging. The write job uses the trusted maintenance script from main and never runs the proposed code. Use the label `hold`, `no-automerge` or `do not merge` to pause a PR.

The weekly Rust quality job applies rustfmt and machine-applicable Clippy suggestions to main in an isolated read-only job. It checks the WebAssembly frontend, workspace tests, dependency policy and repository lints before exporting a patch. A separate job can fast-forward main with that patch only for existing Rust source files under the allowed directories. Build scripts, file creations, deletions, mode changes and patches over 200 files are rejected. A concurrent change to main stops publication.

CodeQL scans Rust and Actions with extended queries. The daily security job requests Copilot Autofix suggestions for open CodeQL alerts when supported. It never dismisses alerts or applies generated security patches without review. Dependabot handles dependency remediation. Unsupported fixes, breaking changes, merge conflicts and failed checks remain visible in GitHub.

Use the Actions tab to run the maintenance workflows manually or disable them. Scheduled runs depend on GitHub Actions availability. No personal access token or approval bot is required.
