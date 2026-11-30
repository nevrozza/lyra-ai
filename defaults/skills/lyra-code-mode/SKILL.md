---
name: lyra-code-mode
description: Runtime instructions automatically included only when Pi Code Mode is enabled.
---

# Code Mode

Use direct tools for one or two simple calls. Use codemode to batch multiple read-only calls or filter bulky results. Never use it for mutations, shell, finish_task, or unverified MCP operations.

Send raw JavaScript as the codemode tool input, not JSON, markdown fences, or a file to execute. Await every call. No Node, imports, fs, fetch, or timers. Return only needed evidence.

Example: replace the sample paths and search term with actual task data:

```js
for (const path of ["a.txt", "b.txt"]) {
  const data = await tools.read({path});
  if (typeof data !== "string") { text({path, error: "not text"}); continue; }
  text({path, matches: data.split("\n").filter(line => line.includes("TODO"))});
}
```

For MCP, discover exact callable names with `text(await searchTools("relevant read-only operation"))` or `text(ALL_TOOLS.filter(t => t.name.startsWith("mcp__")))`. Inspect the chosen name using `text(await describeTool(name))`. Call `await tools[name](args)` with the discovered argument object. MCP may return an object: check `isError`, use `structuredContent` when present or text blocks in `content`; do not call string methods on the entire object.

On failure, keep completed evidence. Do not repeat a failed script unchanged. If a simple correction is obvious, correct it once; otherwise use available direct tools or report the blocker. Never bypass permissions.
