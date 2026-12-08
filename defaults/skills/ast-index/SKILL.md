---
name: ast-index
description: Structural source exploration with ast-index for symbols, references, callers, implementations and outlines when ordinary file reads or text search are insufficient.
---

# Search source with ast-index

Use direct read/grep for known files, exact strings or a small local change; do not build an index just to open one known path. For structural discovery in Client Work, prefer the typed `ast_index` tool when advertised. It queries an existing index in the primary root (`operation`, `query`, optional `limit`); `stats` takes no query, and `outline` takes a primary-root relative path. It is read-only, offline, subject to the normal terminal approval policy, and cannot rebuild an index. Verify results against guarded source reads. For setup or other roots use the authorized native terminal (or `run_command` in legacy runtimes) in the relevant working folder:

1. `ast-index stats`; if missing, `ast-index rebuild`; update only if stale after changes. If index creation would write shared source/configuration or a command is denied, use read/grep/find instead.
2. `ast-index symbol "Name" --limit 10`, `ast-index search "Name" --limit 10`, `ast-index usages "Name"`, `ast-index callers "Name"`, `ast-index implementations "Name"`, or `ast-index outline "path/to/file"` as relevant. Search separate roots separately. For another registered root use a correctly quoted absolute path with PowerShell Set-Location or sh cd.
3. Read actual relevant source at the result before drawing conclusions or editing. Keep result scope small.

If ast-index is unavailable, denied, or misses code, fall back to ordinary tools. Do not rerun failed indexing blindly.

[ast-index command reference](https://github.com/defendend/Claude-ast-index-search/blob/main/USER_GUIDE.md)
