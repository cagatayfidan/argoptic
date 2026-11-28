# Contributing to Argoptic

Argoptic tracks its work entirely in GitHub Issues on this repo and follows a branch-per-issue workflow. This doc covers the practical conventions: how a change gets from issue to merged PR, what the labels mean, and how this project happens to be developed (with Claude Code agents) in case that context is useful.

## Workflow: one issue, one branch, one PR

1. **Every change starts as a GitHub issue.** Find or file the issue describing the work before writing code.
2. **Create a branch off `master`** named `issue-<N>-<short-slug>`, e.g. `issue-33-readme-contributing`. Work happens only on that branch — never commit directly to `master`.
3. **Open a PR** from that branch back into `master` once the work is ready, with a `Closes #N` reference in the PR body so the issue closes automatically on merge.
4. **Review happens on the PR diff**, as a separate step from implementation — the person/agent who wrote the code is not the one who signs off on it. See "Labels" below for how review is tracked as its own issue.
5. Once review is approved, the PR is merged (squash) and the issue closes.

If you're picking up an issue, check whether it's marked `status:blocked` first — that means an open architectural or security concern (logged in `BLOCKERS.md`) affects it directly.

## Labels

- **`area:rust-backend`, `area:plugin-runtime`, `area:frontend`, `area:design-system`, `area:sdk`, `area:qa`** — implementation issues, scoped to a specific part of the codebase (main Tauri/axum process, the `plugin-host` binary, the React app, the shared design system, plugin-author tooling, or tests, respectively).
- **`architecture`** — the issue needs a structural decision (new subsystem, protocol choice, isolation boundary, a library/framework tradeoff) before or instead of implementation. Decisions land in `architecture-notes.md`.
- **`security`** — touches the plugin sandbox boundary: `plugin-host`/extism internals, the manifest/permission model, the IPC protocol, Windows Job Object limits, the axum `/plugins` or `/api` routes, the iframe/CSP/postMessage bridge, or the design-system allowlist. These get a dedicated, independent review pass rather than being waved through with the implementation PR.
- **`design`** — visual/UX design input (layout, component choice, accessibility, consistency). Decisions land in `design-guidelines.md`.
- **`kind:review`** — this issue is *not* a new piece of work; it's a sign-off sub-issue tied to a parent implementation issue (e.g. "security review: PR #25"). Its resolution (`review:approved` or `review:changes-requested`) gates whatever comes next.

A single implementation issue typically has a matching `kind:review` sub-issue opened alongside it, so progress always depends on an independent review rather than self-attestation.

## How this project is actually built

Argoptic is developed with a set of persistent Claude Code agents, defined in [`.claude/agents/`](./.claude/agents/) — things like `rust-backend-engineer`, `plugin-runtime-engineer`, `frontend-engineer`, `architect`, `security`, `ui-designer`, `qa-engineer`, and this doc's own author, `technical-writer`. Each agent has a narrow, defined area of responsibility (for example, `rust-backend-engineer` owns the trusted main process and permission decisions, while `plugin-runtime-engineer` owns the less-trusted `plugin-host` binary and never makes policy decisions itself) and follows the same branch-per-issue workflow and [`CODING_STANDARDS.md`](./CODING_STANDARDS.md) as any other contributor. Review is deliberately kept separate from implementation — an agent never reviews its own work, matching the workflow described above.

This is mentioned here for transparency, not as a requirement: human contributions follow the exact same issue/branch/PR/review process described in this document.

## License

License: TBD — license terms are being finalized.
