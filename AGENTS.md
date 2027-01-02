# Rules for coding agents

These are for every agent. Antigravity reads this file directly, and Claude Code reads it through `CLAUDE.md`.

## Newlines

- Every text file has POSIX newlines (LF), also on Windows. `.gitattributes` makes git check them out that way.
- Some Windows tools write CRLF unless told otherwise. In Python, pass `newline="\n"` when writing text. In Windows
  PowerShell, don't write files of the repository with `Set-Content`, `Out-File` or `>`.
- If a file on disk still has CRLF, from a checkout older than this rule, converting it to LF is fine. `git status`
  then lists it as modified until `git add`, which stages nothing if only the newlines changed.
