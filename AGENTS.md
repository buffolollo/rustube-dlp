# AGENTS.md — Workspace Boundaries & Strict Containment Rules

## 1. Exclusive Project Directory Rule

- **Strict Workspace Scope:** All file reads, writes, edits, creations, deletions, builds, tests, and shell commands MUST remain strictly inside the project root directory and its subdirectories.
- **No Parent or External Access:** Never read, inspect, modify, create, or delete files outside the project root directory (`..`, absolute paths outside the repo, system directories, home directories, or other repositories).

## 2. Strict Ban on `/tmp` and External Temp Directories

- **No `/tmp` Usage:** NEVER write to, read from, or create temporary files, scripts, downloads, caches, or test artifacts in `/tmp`, `/var/tmp`, or any directory outside the project workspace.
- **Workspace-Local Temp Only:** If temporary files are ever needed during development or testing, keep them strictly inside a project-local directory (e.g., `.tmp/` inside the project root) and clean them up when finished. Ensure `.tmp/` is ignored in `.gitignore`.

## 3. Command & Tool Execution Boundaries

- **Working Directory:** Always execute commands with the project root as the current working directory (`cwd`).
- **Path Discipline:** Reject or avoid any tool call, flag, or command argument that targets paths outside the project root.
- **No System-Wide Side Effects:** Do not modify system configuration files, global binaries, cron jobs, systemd units on the host system, or environment files outside the project folder unless explicitly instructed in a dedicated task.
