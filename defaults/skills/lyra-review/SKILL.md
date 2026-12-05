---
name: lyra-review
description: Independently verify the assembled task and prepare actionable fixes without editing files.
---

# Review the assembled change

Review is read-only. Inspect the original acceptance criteria, full relevant diff (including new files), actual callers and tests. Work in bounded chunks. Use the advertised read-only file and diff tools; run applicable checks when authorized. On Client Work, if `terminal_exec` is available, collect the actual exit status with `terminal_poll` and only the relevant log pages with `terminal_read`. Respect the offline read-only sandbox and owner approval; report checks that cannot run. On legacy runtimes, use `inspect_review_resources` before overlapping one build with inspection via `start_background_command`; collect its result with `wait_background_command` before the verdict, otherwise use `run_command` if advertised.

For material criteria distinguish confirmed, violated and unverified. Record concrete evidence and the check method. Source inspection can prove some invariants, not rendered appearance or observed runtime behavior. A missing check is not a defect by itself; if essential verification is unavailable, report blocked. Do not edit files or launch fix workers.

Use the quality criteria from `post-code-review` when available. For automatic review return all distinct evidenced blocking findings using the supplied JSON schema. Each finding is a self-contained fix assignment: verified location/evidence, specific correction steps and invariants, focused regression check, exact eligible model and earlier finding dependencies. Low is only exact mechanical work; Medium or higher for reasoning/code; do not select the reviewer as a fix writer when independence is required. Avoid speculative findings, full code listings and unrelated improvements. Respect the byte limits. For standalone review return equivalent compact findings in prose.

A review can complete with a fixes verdict; that does not certify implementation success. Only pass after required criteria and checks are verified.
