# Client agent benchmark protocol proposal

Existing V5 fixed comparison and native context profiles remain engine measurements. Legacy Pi agent results are historical, not evidence that the present Client tool path works.

## Proposed next protocol
Run versioned deterministic fixture tasks through the current guarded Client Work path (read/search, implement, bug fix, refactor, review, long context). Each repeat starts from a fresh isolated fixture and independently checks the resulting files and required behavior. No user project writes, no external MCP, no network/native side effects. Run comparable repeats at the same context and engine/model identity, separating cold and warm runs. Use only advertised thinking modes; do not conflate Code Mode OFF with thinking OFF.

Record monotonic time from dispatch to first authorized tool call, successive tool intervals (separate tool execution time), and durable finish_task receipt. Exclude queue and UI-only report time; record timeout, cancellation, denied tools and failed validation separately. Count all attempted runs in success rate; compare median successful task duration alongside failure rate and sample count. Record reported token counts across pre-finish rounds, retaining unknown as unknown; measure long-context retrieval accuracy and prefill throughput at a verified common context. Record model digest, engine/runtime version, requested/effective thinking, fixture revision, code mode, context, cache and hardware. Do not compare unlike protocols or fabricate absent measurements.

The first version should reuse existing deterministic task fixtures and terminal receipts, but the Client runner, independent verifier, storage and UI for this new protocol are not implemented by the strategy PR.
