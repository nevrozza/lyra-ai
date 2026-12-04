---
name: lyra-code-mode
description: Optional read-only Code Mode in Client Work.
---

# Code Mode

Use direct tools for one or two simple calls. When lyra_codemode is available, choose it to batch multiple read-only calls or filter bulky results. It is optional; the entire task may use ordinary tools. Call it alone in a tool round. Never use it for mutations, shell, finish_task, or MCP.

Send raw JavaScript in the lyra_codemode code argument, not markdown fences or a file to execute. Await every call sequentially. No Node, imports, fs, fetch, or timers. Return only needed evidence.

Example: replace the sample paths and search term with actual task data:

```js
for (const path of ["a.txt", "b.txt"]) {
  const data = await tools.read({path});
  if (typeof data !== "string") { text({path, error: "not text"}); continue; }
  text({path, matches: data.split("\n").filter(line => line.includes("TODO"))});
}
```

Only tools.read and tools.ls are exposed. A script has at most 32 guarded reads, a 30-second deadline and bounded text output. Use direct tools for MCP and binary files.

On failure, keep completed evidence. Do not repeat a failed script unchanged. If a simple correction is obvious, correct it once; otherwise use available direct tools or report the blocker. Never bypass permissions.
