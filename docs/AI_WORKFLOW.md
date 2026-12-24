# Multi-Session AI Ticket Workflow

This fork (`by-xyz/PixelPerch`) uses a **ticket-driven, one-PR-per-phase** workflow so every feature phase stays isolated and self-contained. A fresh AI session should be able to pick up any open GitHub Issue without needing prior chat history.

## 1. Before Starting a Ticket

1. List open issues and check dependencies:
   ```powershell
   gh issue list -R by-xyz/PixelPerch --state open --limit 30
   gh issue view <N> -R by-xyz/PixelPerch
   ```
   Do not start a ticket whose listed dependency issues are still open.
2. Read `CLAUDE.md` to follow PixelPerch's architecture, conventions, and Windows 10/11 notes.
3. Sync local `main` and create a feature branch:
   ```powershell
   git checkout main
   git pull origin main
   git checkout -b feat/issue-<N>-<short-slug>
   ```
   (Use `chore/<short-slug>` for maintenance/CI changes.)

## 2. Implementing the Ticket

- Stay strictly within the ticket's **Scope & Files** and **Acceptance Criteria**.
- Reuse existing PixelPerch subsystems (listed in the ticket) rather than re-implementing them.
- Preserve **CRLF** line endings and the repository's existing style.
- If you add or change any user-facing English string (`tr("...")` / `k!("...")`), add the matching key to every file in `src\i18n\lang\` and run:
  ```powershell
  $env:NP_WRITE_KEYS="1"; cargo test keys_txt
  ```

## 3. Verification Before Pushing

- Run unit tests when a local Rust toolchain is available:
  ```powershell
  cargo test --quiet
  ```
- Review `git diff` to ensure no unrelated changes, temporary files, or secrets are included.
- Commit messages **must NOT include `Co-Authored-By:` lines naming AI tools** (`.github/workflows/pr-check.yml` rejects them).

## 4. Push, PR, CI, and Auto-Merge

1. Push the branch to `origin` (`by-xyz/PixelPerch`):
   ```powershell
   git push -u origin <branch-name>
   ```
2. Open a Pull Request targeting `main` using `.github/pull_request_template.md`. The description **must** include all three exact headings:
   - `## What does this change?` (include `Closes #<N>` so the issue closes automatically on merge)
   - `## How was it tested?`
   - `## Checklist`
   ```powershell
   gh pr create -R by-xyz/PixelPerch --base main --head <branch-name> --title "..." --body "..."
   ```
3. Wait until **all** checks (`PR check` and `CI`) pass:
   ```powershell
   gh pr checks <PR> -R by-xyz/PixelPerch --watch
   ```
   If a check fails, inspect logs (`gh run view <run-id> -R by-xyz/PixelPerch --log-failed`), fix on the same branch, push again, and re-check.
4. Once green, squash-merge and delete the remote branch:
   ```powershell
   gh pr merge <PR> -R by-xyz/PixelPerch --squash --delete-branch
   ```
5. Sync local `main` and clean up the local branch:
   ```powershell
   git checkout main
   git pull origin main
   git branch -D <branch-name>
   ```

## 5. Syncing Upstream Updates (`Rover1218/PixelPerch`)

To pull updates from the original repository into this fork:
```powershell
git fetch upstream
git checkout main
git merge upstream/main
git push origin main
```
