import { Type } from "@sinclair/typebox";

export default async function (pi) {
    const textOnly = process.env.LYRA_PI_TEXT_ONLY === "1";
    const remote = process.env.LYRA_PI_REMOTE_WORKSPACE === "1";
    if (remote) {
        const fetch = globalThis[Symbol.for("lyra.protectedInferenceFetch")];
        const provider = process.env.LYRA_PI_BROKER_PROVIDER;
        if (typeof fetch !== "function" || !["ollama", "rustingstrata", "lyra-compatible", "lyra-responses"].includes(provider)) {
            throw new Error("Protected Pi inference broker is not configured");
        }
        // Reuse Pi's own OpenAI-compatible conversion, tools, usage and SSE
        // handling. Override only the transport, keeping models.json metadata.
        // An explicit fetch option survives undici.install() and SDK defaults.
        const responses = provider === "lyra-responses";
        const api = responses ? "openai-responses" : "openai-completions";
        // SDK versions before the API modules were split export named
        // functions at the package root. New versions use explicit subpaths.
        let streamSimple;
        try {
            const implementation = responses
                ? await import("@earendil-works/pi-ai/api/openai-responses")
                : await import("@earendil-works/pi-ai/api/openai-completions");
            streamSimple = implementation.streamSimple;
        } catch (error) {
            if (!["ERR_PACKAGE_PATH_NOT_EXPORTED", "ERR_MODULE_NOT_FOUND", "MODULE_NOT_FOUND"].includes(error?.code)) throw error;
            const implementation = await import("@earendil-works/pi-ai");
            streamSimple = responses ? implementation.streamSimpleOpenAIResponses : implementation.streamSimpleOpenAICompletions;
        }
        if (typeof streamSimple !== "function") throw new Error("Protected Pi streaming API unavailable: " + api);
        pi.registerProvider(provider, {
            api,
            streamSimple: (model, context, options) =>
                streamSimple(model, context, { ...options, fetch, maxRetries: 0, cacheRetention: "none" }),
        });
    }
    const clientImageQuality = remote && !textOnly && process.env.LYRA_PI_CLIENT_IMAGE_QUALITY === "1";
    const chatImageQuality = remote && textOnly ? process.env.LYRA_PI_CHAT_IMAGE_QUALITY : undefined;
    let imageResizer;
    if(clientImageQuality || chatImageQuality){
        try{
            const sdk=await import("@earendil-works/pi-coding-agent");
            if(typeof sdk.resizeImage==="function")imageResizer=sdk.resizeImage;
        }catch{/* An older runtime may not expose the resizer. Report exact fallback quality. */}
    }
    if(chatImageQuality){
        const {createHash}=await import("node:crypto");
        pi.on("input",async(event,ctx)=>{
            const prepared=await chatVisualPrompt(event.text,event.images,chatImageQuality,imageResizer,ctx.model?.input?.includes("image")===true);
            const hashes=prepared.images.map(image=>createHash("sha256").update("data:"+image.mimeType+";base64,"+image.data).digest("hex"));
            // The host checks these exact image URLs before any egress.
            // No base64 or user text is emitted in the diagnostic.
            ctx.ui.notify("lyra:chat-images-prepared:"+JSON.stringify(hashes));
            return {action:"transform",text:prepared.text,images:prepared.images};
        });
    }
    // Photon is an installed dependency of Pi. Resolve only the fixed
    // package inside the protected runtime, never an agent-supplied path.
    let cropperPromise;
    function loadImageCropper(){
        return cropperPromise??=(async()=>{
            try{
                const module=await import("@silvia-odwyer/photon-node");
                if(typeof module.crop==="function")return module;
                if(typeof module.default?.crop==="function")return module.default;
            }catch{}
            try{
                const {createRequire}=await import("node:module");
                if(process.argv[1])return createRequire(process.argv[1])("@silvia-odwyer/photon-node");
            }catch{}
            return null;
        })();
    }
    const multiRoot = remote && !textOnly && process.env.LYRA_PI_MULTI_ROOT === "1";
    const groupContext = remote && !textOnly && process.env.LYRA_PI_GROUP_CONTEXT === "1";
    const clientSkills = remote && !textOnly && process.env.LYRA_PI_CLIENT_SKILLS === "1";
    const nativeChecks = remote && process.env.LYRA_PI_NATIVE_CHECKS === "1";
    const review = process.env.LYRA_PI_REVIEW === "1" && !textOnly;
    const isolatedNetwork = nativeChecks && !review && process.env.LYRA_PI_TERMINAL_ISOLATED_NETWORK === "1";
    const terminalPublication = isolatedNetwork && process.env.LYRA_PI_TERMINAL_PUBLICATION === "1";
    const terminalLan = nativeChecks && !review && process.env.LYRA_PI_TERMINAL_LAN === "1";
    const terminalInternet = nativeChecks && !review && process.env.LYRA_PI_TERMINAL_INTERNET === "1";
    const terminalMaxSecs = nativeChecks && !review && process.env.LYRA_PI_TERMINAL_LONG === "1" ? 3600 : 300;
    const clientMcp = remote && !textOnly && !review && process.env.LYRA_PI_CLIENT_MCP === "1";
    const nativeBuilds = nativeChecks && !review && process.env.LYRA_PI_NATIVE_BUILDS === "1";
    const fileWrite = !review && process.env.LYRA_PI_CLIENT_DENY_WRITE !== "1";
    const fileDelete = fileWrite && process.env.LYRA_PI_CLIENT_DENY_DELETE !== "1";
    const prepareWrite = remote && fileWrite && !textOnly && process.env.LYRA_PI_PREPARE_WRITE === "1";
    const guardedWrite = process.env.LYRA_PI_GUARDED_WRITE === "1" && !textOnly && !review;
    const origin = process.env.LYRA_MESSAGE_ORIGIN;
    const mcpEnabled = process.env.LYRA_PI_MCP === "1" && !textOnly && !review;
    const codeMode = process.env.LYRA_PI_CODE_MODE === "1" && !textOnly && !review && guardedWrite;
    const directOnly = codeMode ? { exposure: "model-only" } : {};
    if (codeMode) registerCodeModeGuidance(pi);
    const mcpResources = new Set(["list_mcp_resources", "list_mcp_resource_templates", "read_mcp_resource"]);
    const isMcpTool = (name) => mcpEnabled && (name.startsWith("mcp__") || mcpResources.has(name));
    let reportedMcpTools = "";
    pi.on("before_provider_request", ({ payload }, ctx) => {
        if (mcpEnabled) {
            const active = pi.getActiveTools().filter(isMcpTool).sort().join(", ");
            if (active && active !== reportedMcpTools) ctx.ui.notify("lyra:mcp-tools:" + active);
            reportedMcpTools = active;
        }
        const request = prepareProviderRequest(payload);
        // Never log prompt content or credentials. This is the payload returned
        // by the last Lyra hook, not a capture of the downstream HTTP transport.
        ctx?.ui?.notify("lyra:provider-request:" + JSON.stringify({
            original_max_tokens: payload?.max_tokens ?? null,
            original_max_completion_tokens: payload?.max_completion_tokens ?? null,
            max_tokens: request.max_tokens ?? null,
            max_completion_tokens: request.max_completion_tokens ?? null,
            context_window: ctx?.model?.contextWindow ?? null,
        }));
        return request;
    });
    let earlierMessages = [];
    let promptTimestamp;
    const guardedDescriptions = new Map();
    if (guardedWrite && !remote) {
        const path = Type.String({ description: "Exact file path, relative to the primary working folder or absolute" });
        const definitions = [
            ["read", "Read a file and record its version. Optional 1-based offset and line limit.", Type.Object({
                path, offset: Type.Optional(Type.Integer({ minimum: 1 })), limit: Type.Optional(Type.Integer({ minimum: 1 })),
            }), "Read current file contents before editing. Use offset and limit for large files."],
            ["write", "Create a new file or replace a fully read current file. Before generating content, read existing files completely; prefer targeted edit for small changes. Parent directories are automatic. Generate content directly here, not in thinking.", Type.Object({ path, content: Type.String() }), "Create a new file or replace a fully read file."],
            ["copy_skill_resource", "Copy a resource from an available Lyra skill package to a new file in the project. Preserves binary bytes, including fonts and images. Never overwrites existing files; source is relative to the skill package root.", Type.Object({
                skill: Type.String({ description: "Exact name of an available skill" }),
                source: Type.String({ description: "Relative resource path within the package, e.g. assets/fonts/Example.ttf" }),
                path,
            }), "Copy a skill asset to a new project file without reading its binary contents."],
            ["mkdir", "Create a directory and missing parents within the registered workspace. For a fresh folderless project with an empty internal workspace and no queued work, the first mkdir can create a new directory under an existing authorized parent at any absolute path and bind it as the only project workspace. End the turn after binding.", Type.Object({ path }), "Create an empty or nested directory; write already creates parents for files."],
            ["edit", "Replace exact, unique, non-overlapping text in a file freshly read this run. Read relevant lines before generating replacements; never reconstruct the whole file for a small change.", Type.Object({
                path,
                edits: Type.Array(Type.Object({ oldText: Type.String(), newText: Type.String() }), { minItems: 1 }),
            }), "Apply exact oldText/newText replacements to a file you have read."],
        ];
        for (const [name, description, parameters, snippet] of definitions) {
            guardedDescriptions.set(name, description);
            pi.registerTool({
                name, label: name, description, parameters, executionMode: "sequential",
                ...(name === "read" ? {} : directOnly),
                promptSnippet: snippet,
                promptGuidelines: [
                    "Before generating write/edit arguments, read the current file (complete read for replacement; relevant lines for edit). Inspect the parent before creating a new file.",
                    "READ_REQUIRED: read before generating again. FILE_CHANGED: reread and reconcile a minimal patch, never replay the old body. FILE_LOCKED: work elsewhere or report the dependency; never spin or bypass."
                ],
                async execute(id, args, signal, _onUpdate, ctx) {
                    const started = performance.now();
                    const request = JSON.stringify({ ...args, tool: name, tool_call_id: id });
                    const value = await ctx.ui.input("lyra:guarded-file", request, { signal });
                    ctx.ui.notify("lyra:tool-rpc:" + JSON.stringify({ id, ms: Math.max(0, Math.round(performance.now() - started)) }));
                    if (value === undefined) throw new Error("Lyra did not return a file result");
                    const result = JSON.parse(value);
                    if (!result.ok) throw new Error(result.message);
                    if (name === "read") {
                        const content = guardedVisualContent(name, result) ?? [{ type: "text", text: result.text }];
                        return { content, details: {} };
                    }
                    if (result.workspace_bound) return { content: [{ type: "text", text: `Directory ready: ${result.workspace_bound}. This is now the project's only workspace. Finish the task and end this turn; the next run starts there.` }], details: result };
                    return { content: [{ type: "text", text: name === "mkdir" ? `Directory ready: ${args.path}` : `Updated ${args.path}` }], details: result };
                },
            });
        }
    }
    if (remote && !textOnly) {
        const path = Type.String({ description: multiRoot ? "Root ID / relative path, e.g. primary/src/main.rs. Use . to list all roots or primary/. to list one root. No parent traversal." : "Relative path within the remote workspace; no absolute paths or parent traversal" });
        const definitions = [
            ["read", "Read a remote file, recording its version. For a whole-file read, pass only path: omit offset and limit. The reader returns up to 128 KiB of text and explicitly indicates any continuation. If GUARDED_RESULT_TOO_LARGE is returned, retry with a smaller line range; the rejected read does not record a new file version. Only specify a range for targeted inspection or continue at the returned offset when needed. Do not reread already returned ranges without a reason. Set for_delete=true to inspect a file including binary data without returning contents; only authorizes deletion, not editing.", Type.Object({ path, offset: Type.Optional(Type.Integer({ minimum: 1, description: "1-based starting line; omit for a whole-file read unless continuing a truncated result." })), limit: Type.Optional(Type.Integer({ minimum: 1, maximum: 2000, description: "Only for an intentionally bounded range. Omit for a whole-file read." })), for_delete:Type.Optional(Type.Boolean()) })],
            ["ls", "List a remote directory. Use . for the workspace root.", Type.Object({ path })],
            ...(clientImageQuality ? [["list_work_images","List up to 32 recent saved image IDs and original sizes from the current Work chat, including earlier messages. Use this to identify a previously captured frame without replaying MCP.",Type.Object({})],["read_image_quality","Reopen a saved original from this Work chat using its exact image_id. Use list_work_images to discover recent saved images from earlier messages. preview is economical; high requests more detail; original requests byte-identical pixels with no Lyra compression if they fit the provider transport. Use when fine details, pixel accuracy or user requests require it. For large static PNG files use original with region {x,y,width,height} to obtain a lossless unscaled pixel crop. Convert preview coordinates to original coordinates first. If too large, request smaller regions. Never replay a capture tool to obtain higher quality. Inspect the returned metadata and report omitted pixels honestly.",Type.Object({image_id:Type.String({minLength:64,maxLength:64}),quality:Type.Union([Type.Literal("preview"),Type.Literal("high"),Type.Literal("original")]),region:Type.Optional(Type.Object({x:Type.Integer({minimum:0,maximum:16383}),y:Type.Integer({minimum:0,maximum:16383}),width:Type.Integer({minimum:1,maximum:2048}),height:Type.Integer({minimum:1,maximum:2048})},{additionalProperties:false,description:"Only with original quality, static PNG. Coordinates in original pixels, top left origin, width*height <= 1048576."}))})]] : []),
            ...(groupContext ? [["read_group_context","Read current shared CONTEXT.md and its revision for this chat group only.",Type.Object({})], ...(!review ? [["update_group_context","Replace shared Markdown using the current revision. On conflict reread and merge; preserve other workers notes. Keep only verified relevant facts, no secrets. Maximum 8192 UTF-8 bytes.",Type.Object({revision:Type.Integer({minimum:0}),text:Type.String({maxLength:8192})})]] : [])] : []),
            ...(clientSkills ? [["load_skill","Read an enabled Client skill manifest or relative UTF-8 package resource. Offset is a byte position; use next_offset to continue. No binary copies or script execution.",Type.Object({name:Type.String(),resource:Type.Optional(Type.String()),offset:Type.Optional(Type.Integer({minimum:0}))})]] : []),
            ...(clientMcp ? [
                ["list_mcp_tools","List live tools from owner-verified Client MCP servers. Keeps the same server session throughout Work. After a tool changes toolsets, list again before calling newly enabled tools. For large catalogs use optional server and offset=next_offset until null. Complete argument schemas are returned.",Type.Object({server:Type.Optional(Type.String()),offset:Type.Optional(Type.Integer({minimum:0,maximum:8192}))})],
                ["call_mcp_tool","Invoke one currently advertised external Client MCP tool or resource operation with exact arguments on the same live session; follows the configured access policy. After changing toolsets, refresh with list_mcp_tools. Do not retry or bypass project restrictions.",Type.Object({server:Type.String(),name:Type.String(),arguments:Type.Record(Type.String(),Type.Unknown())})],
            ] : []),
            ...(prepareWrite ? [["prepare_write", "Before generating mutation content, reserve this exact file for the current session and validate the read version. Read first for edit/replace; list parent for create. No file is changed. Wait for success in a separate call, then call write/edit directly. File remains reserved until session ends.", Type.Object({ path, intent: Type.Union([Type.Literal("create"), Type.Literal("edit"), Type.Literal("replace")]) })]] : []),
            ...(!review ? [
                ["write", "Create a remote file or replace a completely read current file. Before generating content, read existing file or list new file parent; if prepare_write is advertised, call it and wait for success first. Prefer edit for small changes. Generate the code once, directly in content; never draft it in thinking.", Type.Object({ path, content: Type.String({description:"Final file content, generated directly here without a separate draft."}) })],
                ["edit", "Replace exact unique text in a freshly read remote file. Before generating replacements, read relevant lines and if advertised call prepare_write with edit intent and wait for success. Generate replacements directly in newText, not in thinking.", Type.Object({ path, edits: Type.Array(Type.Object({ oldText: Type.String(), newText: Type.String({description:"Replacement code generated only here, without a separate draft."}) }), { minItems: 1 }) })],
                ["mkdir", "Create a remote directory inside the workspace.", Type.Object({ path })],
                ["delete", "Delete one explicitly intended file or empty directory inside the project, without separate owner confirmation. Inspect the file first with read (for_delete=true for binary files) to record its current version; list a directory before removing its intended contents individually. Never delete unrelated files, Git metadata or use recursive shell deletion.", Type.Object({path,kind:Type.Union([Type.Literal("file"),Type.Literal("directory")])})],
            ] : []),
        ];
        for (const [name, description, parameters] of definitions) {
            if (name === "delete" && !fileDelete || ["write","edit","mkdir","prepare_write"].includes(name) && !fileWrite) continue;
            guardedDescriptions.set(name, description);
            pi.registerTool({
                name, label: name, description, parameters, executionMode: "sequential",
                promptGuidelines: ["Read current contents BEFORE generating edit/write payloads. Complete read required for whole-file replacement. Prefer targeted edits.", ...(prepareWrite && !review ? ["Call prepare_write separately after reading or listing and wait for success before generating mutation arguments."] : []), "FILE_LOCKED: do independent work or report the dependency. FILE_CHANGED: reread and reconcile a minimal patch. READ_REQUIRED: read first. Never spin or bypass."],
                async execute(id, args, signal, _onUpdate, ctx) {
                    const value = await ctx.ui.input("lyra:remote-file", JSON.stringify({ ...args, tool: name, tool_call_id: id }), { signal });
                    if (value === undefined) throw new Error("Remote Node did not return a result");
                    const result = JSON.parse(value);
                    if (!result.ok) throw new Error([result.message || result.error || "Guarded operation rejected", result.guidance, result.loop_warning].filter(Boolean).join("\n"));
                    const content = (clientImageQuality ? await guardedQualityContent(name,result,imageResizer,ctx.model?.input?.includes("image")===true,loadImageCropper) : guardedVisualContent(name, result)) ?? [{ type: "text", text: ["load_skill","list_mcp_tools","call_mcp_tool","read_group_context","update_group_context","list_work_images","read_image_quality"].includes(name) ? JSON.stringify(result) : name === "read" ? result.text : name === "ls" ? JSON.stringify(result.entries) + (result.truncated ? "\n[Listing truncated]" : "") : name === "prepare_write" ? "Reserved " + args.path + " for " + args.intent + "; no file changed. Call write/edit now, generating the code only inside its arguments." : name === "delete" ? "Deleted " + args.path : "Updated " + args.path }];
                    return { content: result.loop_warning ? [...content, {type: "text", text: result.loop_warning}] : content, details: {} };
                },
            });
        }
    }
    // Optional supplemental tool: no loadout hiding or arbitrary nested tool dispatch.
    const clientCodeMode = remote && !textOnly && !review && process.env.LYRA_PI_CLIENT_CODE_MODE === "1";
    if (clientCodeMode) {
        pi.registerTool({
            name: "lyra_codemode", label: "Code Mode",
            description: "Optional: batch several read-only file operations or filter large text/JSON with JavaScript in QuickJS. Ordinary read and ls stay available; prefer them for one or two simple calls. Run this tool alone in a tool round. The only tools exposed in scripts are await tools.read({path, offset?, limit?}) returning text and await tools.ls({path}) returning entries and truncated. Use text(value) or return for compact evidence. Await calls sequentially; no mutations, shell, MCP, network, Node or finish_task. If unavailable or a script fails, preserve results and use direct tools.",
            parameters: Type.Object({ code: Type.String({ minLength: 1, maxLength: 16384, description: "Raw JavaScript async function body, without markdown fences." }) }),
            executionMode: "sequential",
            async execute(id, { code }, signal, _onUpdate, ctx) {
                let sandbox;
                try {
                    const { CodemodeSandbox } = await import("@earendil-works/pi-codemode");
                    if (typeof CodemodeSandbox !== "function") throw new Error("Installed Pi has no compatible QuickJS runtime");
                    const started = await ctx.ui.input("lyra:code-start", JSON.stringify({ id, code }), { signal });
                    if (started === undefined || !JSON.parse(started).ok) throw new Error("Code Mode admission rejected");
                    let busy = false;
                    let calls = 0;
                    const read = async (tool, args, callSignal) => {
                        if (busy) throw new Error("Await guarded reads sequentially");
                        if (++calls > 32) throw new Error("Code Mode read budget exhausted");
                        if (signal?.aborted || callSignal?.aborted) throw new Error("Code Mode cancelled");
                        if (!args || typeof args !== "object" || Array.isArray(args) || typeof args.path !== "string" || !args.path ||
                            Object.keys(args).some(key => key !== "path" && (tool !== "read" || !["offset", "limit"].includes(key)))) throw new Error("Invalid guarded read arguments");
                        busy = true;
                        try {
                            const value = await ctx.ui.input("lyra:code-read", JSON.stringify({ id, tool, arguments: args }), { signal: callSignal ?? signal });
                            if (value === undefined) throw new Error("Guarded read cancelled");
                            const result = JSON.parse(value);
                            if (!result.ok) throw new Error(result.message || "Guarded read rejected");
                            if (tool === "ls") return { entries: result.entries, truncated: Boolean(result.truncated) };
                            if (typeof result.text !== "string") throw new Error("Use direct read for non-text files");
                            return result.text;
                        } finally { busy = false; }
                    };
                    sandbox = new CodemodeSandbox({
                        timeoutMs: 30000, memoryLimitBytes: 64 * 1024 * 1024,
                        tools: [
                            { name: "read", description: "Read a guarded text file", execute: (args, { signal }) => read("read", args, signal) },
                            { name: "ls", description: "List a guarded directory", execute: (args, { signal }) => read("ls", args, signal) },
                        ],
                    });
                    const result = await sandbox.execute(code, { signal });
                    const output = (result.output ?? []).filter(item => item.type === "text").map(item => item.text).join("\n");
                    const value = result.ok && result.value !== undefined ? "\n" + JSON.stringify(result.value) : "";
                    const error = result.ok ? "" : "\nScript error: " + String(result.error?.message ?? "unknown error").slice(0, 1000);
                    const body = output + value;
                    const content = (result.ok ? "Script completed" : "Script failed") + "\n" + body.slice(0, 24000) + (body.length > 24000 ? "\n[Output truncated]" : "") + error;
                    if (!result.ok) throw new Error(content + "\nPreserve evidence and use direct guarded tools.");
                    return { content: [{ type: "text", text: content }], details: {} };
                } catch (error) {
                    throw new Error(String(error).slice(0, 26000) + "\nUse direct guarded tools; do not replay the failed script.");
                } finally { if (sandbox) await sandbox.close(); }
            },
        });
    }
    if (nativeChecks && !textOnly) for (const name of ["run_sandboxed_check", ...(nativeBuilds ? ["run_sandboxed_build"] : [])]) {
        const description = name === "run_sandboxed_build"
            ? "Run a native offline build on the remote device. Only owner-authorized output directories and private scratch are writable; no network or unrestricted fallback. Edit source through guarded tools. The laptop owner may need to approve this exact command. Do not retry denied, expired or stopped commands without new owner authorization."
            : "Run a native offline shell check on the remote device in its OS sandbox. Read the actual workspace, write only private scratch (TMPDIR), no network or native unsandboxed fallback. Source changes require guarded file tools. The laptop owner may need to approve this exact command. Do not retry denied, expired or stopped commands without new owner authorization.";
        guardedDescriptions.set(name, description);
        pi.registerTool({
            name, label: name === "run_sandboxed_build" ? "Run sandboxed build" : "Run native sandboxed check", description, executionMode: "sequential",
            parameters: Type.Object({ command: Type.String({ minLength: 1, maxLength: 4000 }) }),
            async execute(id, args, signal, _onUpdate, ctx) {
                const value = await ctx.ui.input("lyra:remote-file", JSON.stringify({ ...args, tool: name, tool_call_id: id }), { signal });
                if (value === undefined) throw new Error("Remote Node did not return a check result");
                const result = JSON.parse(value);
                if (!result.ok || result.status !== "exited" || result.exit_code !== 0) throw new Error(value);
                return { content: [{ type: "text", text: value }], details: result };
            },
        });
    }
    const terminalTools = nativeChecks && !textOnly ? [
        ["terminal_exec", "Start one sandboxed native command with access to all owner-approved project roots. Project writes and deletes are available only when allowed by the owner; Review and locked projects are read-only. Returns session id after approval. Default timeout is 300 seconds; longer deadlines are available only with the project owner grant. All commands are stopped at task end; no detached services. No host network or unrestricted fallback. If internet is advertised, internet=true requests filtered public network access for this command (macOS: proxy-aware CONNECT clients only) and requires owner approval; otherwise downloads are offline. If lan is advertised, lan=true requests the exact owner-configured private IPv4 TCP endpoint (macOS: authenticated CONNECT to numeric IP only); never selects an arbitrary destination. If isolated_network is advertised, true enables Linux private loopback or macOS command-private Unix sockets in LYRA_LOCAL_SOCKET_DIR. If publish_port is advertised, requesting a single port together with isolated_network=true allows an inbound bridge only after explicit owner approval; on macOS bind the application to LYRA_LOCAL_SOCKET, not a TCP port. Optional stdin requires an explicit grant. Do not replay denied or uncertain commands.",
            Type.Object({command:Type.String({minLength:1,maxLength:4000}),stdin:Type.Optional(Type.Boolean()),timeout_secs:Type.Optional(Type.Integer({minimum:1,maximum:terminalMaxSecs})),...(isolatedNetwork?{isolated_network:Type.Optional(Type.Boolean())}:{}),...(terminalPublication?{publish_port:Type.Optional(Type.Integer({minimum:1024,maximum:65535}))}:{}),...(terminalInternet?{internet:Type.Optional(Type.Boolean())}:{}),...(terminalLan?{lan:Type.Optional(Type.Boolean())}:{})})],
        ["terminal_poll", "Get terminal status, exit code and available log byte counts. Use wait_ms=30000 for slow commands. Returns early on exit or cancellation; avoid busy polling.",
            Type.Object({id:Type.Integer({minimum:1}),wait_ms:Type.Optional(Type.Integer({minimum:0,maximum:30000}))})],
        ["terminal_read", "Read a bounded terminal log page; use next_offset for more. Prefer relevant output only.",
            Type.Object({id:Type.Integer({minimum:1}),stream:Type.Union([Type.Literal("stdout"),Type.Literal("stderr")]),offset:Type.Optional(Type.Integer({minimum:0})),limit:Type.Optional(Type.Integer({minimum:1,maximum:4096}))})],
        ["terminal_list", "List terminal sessions owned by this run.",Type.Object({})],
        ["terminal_stop", "Stop this run's terminal process and its supervised descendants. Poll to confirm cleanup.",Type.Object({id:Type.Integer({minimum:1})})],
        ["terminal_forget", "Release a completed session and its model-facing logs after collecting the needed evidence. The owner's separate history archive is retained when available. Never discard an active session.",Type.Object({id:Type.Integer({minimum:1})})],
        ...(!review ? [["terminal_stdin","Send text or EOF to a session with an explicit interactive stdin grant. Never send input to bypass approval.",
            Type.Object({id:Type.Integer({minimum:1}),text:Type.Optional(Type.String({maxLength:4096})),eof:Type.Optional(Type.Literal(true))})]] : []),
    ] : [];
    for (const [name, description, parameters] of terminalTools) {
        guardedDescriptions.set(name, description);
        pi.registerTool({
            name, label:name.replaceAll("_"," "), description, parameters, executionMode:"sequential", ...directOnly,
            async execute(id,args,signal,_onUpdate,ctx) {
                const value=await ctx.ui.input("lyra:remote-file",JSON.stringify({...args,tool:name,tool_call_id:id}),{signal});
                if (value===undefined) throw new Error("Client did not return terminal result");
                const result=JSON.parse(value);
                if (!result.ok) throw new Error(value);
                return {content:[{type:"text",text:value}],details:result};
            },
        });
    }
    if (!textOnly) {
        const completionDescription = "Permanently finish the assignment as completed or blocked. Include verified changed paths, actual checks and blockers in summary. Once accepted, no project tools are permitted. The following short answer is only a human-facing report.";
        guardedDescriptions.set("finish_task", completionDescription);
        pi.registerTool({
            name: "finish_task", label: "Report task outcome", description: completionDescription,
            ...directOnly,
            parameters: Type.Object({
                status: Type.Union([Type.Literal("completed"), Type.Literal("blocked")]),
                summary: Type.String({ minLength: 1, maxLength: 2000, description: "Actual changes, checks and unresolved requirements." }),
            }),
            promptSnippet: "Record your task outcome before the final answer.",
            executionMode: "sequential",
            async execute(_id, args, signal, _onUpdate, ctx) {
                const value = await ctx.ui.input("lyra:finish-task", JSON.stringify(args), { signal });
                if (value === undefined) throw new Error("Lyra did not return a task outcome result");
                const result = JSON.parse(value);
                if (!result.ok) throw new Error(result.message);
                // Only the new Client's durable receipt authorizes this transition.
                // The Rust runner and workspace seal enforce the same lock independently.
                if (remote && result.worker_receipt) {
                    await pi.setActiveTools([]);
                }
                return { content: [{ type: "text", text: "Outcome recorded." }], details: result };
            },
        });
        if (!remote) {
        const description = "Load the instructions of an available Lyra skill by exact name, without guessing its file path. Returns SKILL.md text and the real package directory for referenced resources.";
        guardedDescriptions.set("load_skill", description);
        pi.registerTool({
            name: "load_skill", label: "Load skill", description,
            parameters: Type.Object({
                name: Type.String({ description: "Exact skill name from the available Lyra skills catalog, e.g. canvas-design" }),
                offset: Type.Optional(Type.Integer({ minimum: 1 })),
                limit: Type.Optional(Type.Integer({ minimum: 1 })),
            }),
            promptSnippet: "Load a relevant skill by name from the available catalog.",
            promptGuidelines: ["Load a requested or relevant listed skill once by name, not a guessed path. Follow relevant continuation ranges; resolve references relative to the returned package directory."],
            executionMode: "sequential",
            async execute(_id, args, signal, _onUpdate, ctx) {
                const value = await ctx.ui.input("lyra:load-skill", JSON.stringify(args), { signal });
                if (value === undefined) throw new Error("Lyra did not return a skill result");
                const result = JSON.parse(value);
                if (!result.ok) throw new Error(result.message);
                return {
                    content: [{ type: "text", text: `Skill: ${result.name}\nManifest: ${result.path}\nPackage directory: ${result.directory}\n\n${result.text}` }],
                    details: { name: result.name, path: result.path, directory: result.directory },
                };
            },
        });
        const shell = process.platform === "win32" ? "Windows PowerShell" : "/bin/sh";
        pi.registerTool({
            name: "run_command",
            ...directOnly,
            label: "Run project command",
            description: `Request a non-interactive ${shell} command in the project root for inspection, tests or builds. NEVER modify shared source/configuration files through run_command, including via shell redirection, scripts, generators, formatters, git or subprocesses. Never bypass read/write/edit version checks, file locks or read-only review restrictions, even after a tool error. Avoid conflicting build outputs. If a required mutation is blocked, report it. Lyra may wait for user approval. Returns bounded stdout, stderr, and the exit code. Do not retry denied or stopped commands without asking the user.`,
            promptSnippet: "Run a project check or build through Lyra. Never use shell commands to bypass guarded file changes.",
            parameters: Type.Object({ command: Type.String({ minLength: 1, maxLength: 4000 }) }),
            executionMode: "sequential",
            async execute(_id, { command }, signal, _onUpdate, ctx) {
                const result = await ctx.ui.input("lyra:run-command", command, { signal });
                if (result === undefined) throw new Error("Lyra did not return a command result");
                const details = JSON.parse(result);
                if (details.status !== "exited" || details.exit_code !== 0) throw new Error(result);
                return { content: [{ type: "text", text: result }], details };
            },
        });
        }
    }
    const reviewTools = [];
    if (review && !remote) {
        for (const [name, title, description, parameters, argument] of [
            ["inspect_review_resources", "lyra:review-resources",
                "Get a current CPU, system RAM, GPU VRAM, and Ollama residency sample. Use it to decide whether to overlap a build with diff review.",
                Type.Object({}), () => ""],
            ["start_background_command", "lyra:start-background-command",
                "Submit one background build or check through Lyra's standard command approval. NEVER modify source/configuration files or bypass the read-only review or guarded file rules through this command. Continue inspecting files or the Git diff while it runs.",
                Type.Object({ command: Type.String({ minLength: 1, maxLength: 4000 }) }), args => args.command],
            ["wait_background_command", "lyra:wait-background-command",
                "Collect the background command's exit code and bounded logs. Collect the result before giving a review verdict.",
                Type.Object({}), () => ""],
            ["read_review_diff", "lyra:read-review-diff",
                "Read the Git diff during a background build. Start with changed and untracked views, then use diff with each tracked path. Continue with the returned next_offset to read more. Read new untracked files with the file reader.",
                Type.Object({
                    view: Type.Union([Type.Literal("changed"), Type.Literal("untracked"), Type.Literal("diff")]),
                    path: Type.Optional(Type.String()),
                    offset: Type.Optional(Type.Integer({ minimum: 0 })),
                }), args => JSON.stringify(args)],
        ]) {
            reviewTools.push(name);
            pi.registerTool({
                name, label: name, description, parameters, executionMode: "sequential",
                async execute(_id, args, signal, _onUpdate, ctx) {
                    const value = await ctx.ui.input(title, argument(args), { signal });
                    if (value === undefined) throw new Error("Lyra did not return a result");
                    return { content: [{ type: "text", text: value }], details: JSON.parse(value) };
                },
            });
        }
    }
    const tools = ["read", "grep", "find", "ls", "run_command", "load_skill", "finish_task"];
    const expected = textOnly ? [] : remote ? ["read", "ls", "finish_task", ...(clientImageQuality ? ["read_image_quality","list_work_images"] : []), ...(groupContext ? ["read_group_context", ...(!review ? ["update_group_context"] : [])] : []), ...(clientSkills ? ["load_skill"] : []), ...(clientMcp ? ["list_mcp_tools","call_mcp_tool"] : []), ...(nativeChecks ? ["run_sandboxed_check",...terminalTools.map(([name])=>name)] : []), ...(nativeBuilds ? ["run_sandboxed_build"] : []), ...(fileWrite ? ["write", "edit", "mkdir"] : []), ...(fileDelete ? ["delete"] : []), ...(prepareWrite ? ["prepare_write"] : []), ...(clientCodeMode ? ["lyra_codemode"] : [])] : review ? [...tools, ...reviewTools] : [...tools, "write", "edit", ...(guardedWrite ? ["mkdir", "copy_skill_resource"] : []), ...(codeMode ? ["codemode"] : [])];
    async function verifyTools() {
        await pi.setActiveTools([...expected, ...pi.getActiveTools().filter(isMcpTool)]);
        const active = pi.getActiveTools();
        const missing = expected.filter(name => !active.includes(name));
        const unexpected = active.filter(name => !expected.includes(name) && !isMcpTool(name));
        const all = pi.getAllTools();
        const unguarded = [...guardedDescriptions].filter(([name, description]) =>
            !all.some(tool => tool.name === name && tool.description === description)).map(([name]) => name);
        if (missing.length || unexpected.length || unguarded.length) {
            throw new Error("Pi tool configuration mismatch: missing=" + missing.join(",") +
                "; unexpected=" + unexpected.join(",") + "; unverified guarded=" + unguarded.join(","));
        }
        return active;
    }
    pi.on("session_start", async (_event, ctx) => {
        try {
            const active = await verifyTools();
            if (origin) earlierMessages = savedMessages(ctx.sessionManager);
            ctx.ui.notify("lyra:active-tools:" + active.join(","));
            ctx.ui.notify(ctx.mode === "rpc" ? "lyra:commands-ready" : "lyra:commands-ready-legacy");
        } catch (error) {
            ctx.ui.notify("lyra:tools-error:" + String(error));
            ctx.shutdown();
        }
    });
    if (origin) {
        pi.on("message_end", ({ message }) => {
            if (message.role === "user") {
                promptTimestamp = message.timestamp;
                pi.appendEntry("lyra-message-origin", {
                    origin,
                    messageTimestamp: message.timestamp,
                    requestId: process.env.LYRA_MESSAGE_REQUEST_ID,
                    model: process.env.LYRA_CHAT_MODEL,
                });
            }
        });
        let reportedNearLimit = false;
        pi.on("session_before_compact", (_event, ctx) => ctx.ui.notify("lyra:context-compacting"));
        pi.on("session_compact", (_event, ctx) => {
            // The new native summary supersedes the pre-run fallback.
            // Do not keep old tool payloads alive or resurrect them later.
            earlierMessages = [];
            ctx.ui.notify("lyra:context-compacted");
        });
        pi.on("session_compact_failed", ({ aborted }, ctx) => {
            if (!aborted) ctx.ui.notify("lyra:context-near-limit");
        });
        pi.on("context", ({ messages }, ctx) => {
            const usage = ctx.getContextUsage?.();
            if (!reportedNearLimit && usage?.percent >= 90) {
                reportedNearLimit = true;
                ctx.ui.notify("lyra:context-near-limit");
            }
            const promptIndex = messages.findLastIndex(message => message.role === "user" &&
                message.timestamp === promptTimestamp);
            const earlierKeys = new Set(earlierMessages.map(message => message.role + ":" + message.timestamp));
            const historyPresent = messages.some(message => message.role === "compactionSummary" ||
                earlierKeys.has(message.role + ":" + message.timestamp));
            if (promptIndex < 0) return { messages };
            if (historyPresent) {
                earlierMessages = [];
            } else if (earlierMessages.length) {
                messages = [...messages.slice(0, promptIndex), ...earlierMessages, ...messages.slice(promptIndex)];
            }
            // A previous process may have died between a tool call and its
            // result being persisted. Represent that as an unknown outcome in
            // model context only; never execute or fabricate a successful result.
            if (!textOnly) messages = interruptedToolContext(messages, promptTimestamp);
            return { messages: conversationContext(messages, promptTimestamp, textOnly, !!chatImageQuality) };
        });
    }
    pi.on("agent_end", (_event, ctx) => {
        // Finish the original agent run. No completion-check message or extra generation.
        ctx.shutdown();
    });
}

// Only repair earlier turns, not the current in-flight tool batch. Pi's
// session tree remains unchanged; actual recorded tool results win.
function interruptedToolContext(messages, promptTimestamp) {
    const promptIndex = messages.findLastIndex(message => message.role === "user" &&
        message.timestamp === promptTimestamp);
    if (promptIndex < 1) return messages;
    let repaired;
    for (let i = 0; i < promptIndex; i++) {
        const message = messages[i];
        if (message.role !== "assistant" || !Array.isArray(message.content)) continue;
        const calls = message.content.filter(block => block.type === "toolCall" &&
            typeof block.id === "string" && typeof block.name === "string");
        if (!calls.length) continue;
        let end = i + 1;
        const results = new Set();
        while (end < promptIndex && messages[end].role === "toolResult") {
            results.add(messages[end].toolCallId);
            end++;
        }
        const missing = calls.filter(call => !results.has(call.id));
        if (missing.length) {
            if (!repaired) repaired = messages.slice();
            // Index against the original list; account for already inserted results.
            const offset = repaired.length - messages.length;
            repaired.splice(end + offset, 0, ...missing.map(call => ({
                role: "toolResult", toolCallId: call.id, toolName: call.name,
                content: [{ type: "text", text: "Previous execution was interrupted before a result was saved. Its side effects are unknown. Do not repeat this call automatically; inspect current workspace state before any new mutation." }],
                isError: true, timestamp: message.timestamp,
            })));
        }
        i = end - 1;
    }
    return repaired ?? messages;
}

function conversationContext(messages, promptTimestamp, textOnly, allowCurrentImages=false) {
    const conversation = textOnly ? messages.flatMap(message => {
        if (["system", "compactionSummary", "branchSummary"].includes(message.role)) return [message];
        // Only the current explicitly attached user prompt may contain
        // image blocks. Previous Chat history stays text-only.
        if(allowCurrentImages&&message.role==="user"&&message.timestamp===promptTimestamp&&Array.isArray(message.content)){
            const content=message.content.filter(block=>block.type==="text"||block.type==="image");
            return [{...message,content}];
        }
        const text = textMessage(message);
        return text ? [text] : [];
    }) : messages;
    const promptIndex = conversation.findLastIndex(message => message.role === "user" &&
        message.timestamp === promptTimestamp);
    const hasHistory = conversation.slice(0, Math.max(promptIndex, 0)).some(message =>
        ["user", "assistant", "compactionSummary", "branchSummary"].includes(message.role));
    if (!hasHistory) return conversation;

    const prompt = conversation[promptIndex];
    // Keep every preceding turn in its original role, including native compaction summaries.
    const continuation = {
        type: "text",
        text: "This is the next message in the same Lyra chat. Use the preceding messages and any saved summary when answering, including when asked to recall earlier turns.\n\nLatest user message\n",
    };
    const content = typeof prompt.content === "string"
        ? [{ type: "text", text: prompt.content }] : prompt.content;
    return [...conversation.slice(0, promptIndex), { ...prompt, content: [continuation, ...content] },
        ...conversation.slice(promptIndex + 1)];
}

function textMessage(message) {
    if (message.role !== "user" && message.role !== "assistant") return;
    const text = typeof message.content === "string" ? message.content
        : message.content?.filter(block => block.type === "text").map(block => block.text).join("\n");
    if (!text?.trim()) return;
    const content = [{ type: "text", text }];
    return message.role === "assistant" ? { ...message, content, stopReason: "stop" } : { ...message, content };
}

function savedMessages(sessionManager) {
    const branch = sessionManager?.getBranch?.() ?? [];
    // Honor a saved compaction or explicit context edit instead of restoring raw entries.
    if (branch.some(entry => entry.type === "compaction" || entry.type === "context_edit")) return [];
    return branch.flatMap(entry => entry.type === "message" ? [entry.message] : []);
}
