---
name: lyra-fix
description: Resolve one evidenced finding from Lyra's local review.
---

# Fix one finding

Read the finding's technical assignment, current affected code, immediate callers/tests and relevant predecessor result. Confirm the defect before editing. Follow the intended correction and preserve other behavior; make the smallest sufficient fix.

If the finding is already resolved, verify and report that instead of changing it again. If stale evidence or a conflicting contract makes the proposed fix unsafe, report the blocker; do not invent a new task.

Run the focused regression check when available. Report changed paths, actual result and remaining limitations. Honor the supplied JSON verdict; the independent reviewer rechecks the assembled change.
