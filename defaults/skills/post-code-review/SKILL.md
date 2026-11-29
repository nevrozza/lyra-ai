---
name: post-code-review
description: Check completed changes for correctness, readable design, boundaries, reuse and relevant tests.
---

# Review the finished change

Read the task, relevant diff and actual callers. Check the normal entry point and important failures/retries; preserve unrelated behavior. Focus on correctness, clear names/control flow, module responsibilities, reuse of existing logic, and focused existing tests. Avoid unrelated cleanup or speculative findings.

Report concrete evidence and actual checks. Static inspection does not establish runtime or rendered behavior; label missing verification.

**Respect the current role:** in Review, report findings only and never edit files or execute source-mutating commands. In implementation/fix Work, correct evidenced issues only within the assigned scope using guarded tools, then rerun affected checks. If a correction belongs to another worker, report it. Keep raw logs/source local and return concise changed paths, findings and limitations.
