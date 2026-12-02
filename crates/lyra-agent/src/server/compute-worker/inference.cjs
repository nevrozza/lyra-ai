// Trusted Node preload. Pi's OpenAI-compatible provider uses fetch; redirect
// it into the private Lyra RPC stream, never the network. The OS sandbox
// (when enabled) is the security boundary, not this JavaScript shim.
"use strict";

// Pi's FileAuthStorageBackend locks auth.json and models-store.json through
// proper-lockfile. On Windows AppContainer, its default realpath walk can
// fail on the drive root even though the actual private file is accessible.
// These two files live in a fresh, per-run config directory; no other Pi
// process shares them and no owner credential file is ever staged here.
// Keep the real lock and its error handling, just skip alias resolution for
// these exact paths. All other paths retain proper-lockfile's default policy.
if (process.platform === "win32") {
    const path = require("node:path");
    const agentDir = process.env.PI_CODING_AGENT_DIR;
    if (!agentDir || !path.isAbsolute(agentDir)) {
        throw new Error("Protected Pi requires a private absolute agent directory");
    }
    const privateStores = new Set([
        path.join(agentDir, "auth.json"),
        path.join(agentDir, "models-store.json"),
    ]);
    // Resolve from the trusted Pi CLI, not the writable staging directory.
    const piRequire = require("node:module").createRequire(process.argv[1]);
    const lockfile = piRequire("proper-lockfile");
    for (const method of ["lock", "lockSync"]) {
        const original = lockfile[method];
        lockfile[method] = function (file, options) {
            if (privateStores.has(file)) {
                return original.call(this, file, { ...options, realpath: false });
            }
            return original.apply(this, arguments);
        };
    }
}
const { PassThrough } = require("node:stream");
const readline = require("node:readline");
const input = process.stdin;
const forwarded = new PassThrough();
const pending = new Map();
let sequence = 0;
let closed = false;
const reader = readline.createInterface({ input, crlfDelay: Infinity });
reader.on("line", (line) => {
    let reply;
    try { reply = JSON.parse(line); } catch {}
    if (reply?.type === "lyra_inference_reply") {
        const waiter = pending.get(reply.id);
        if (!waiter) return;
        pending.delete(reply.id);
        if (reply.ok) waiter.resolve(reply.result);
        else waiter.reject(new Error(reply.error || "Inference broker rejected request"));
        return;
    }
    // Preserve all ordinary Pi RPC messages.
    if (!forwarded.write(line + "\n")) reader.pause();
});
forwarded.on("drain", () => reader.resume());
reader.on("close", () => {
    closed = true;
    forwarded.end();
    for (const waiter of pending.values()) waiter.reject(new Error("Lyra inference channel closed"));
    pending.clear();
});
Object.defineProperty(process, "stdin", { value: forwarded, configurable: true });
require("node:module").syncBuiltinESMExports();

function send(operation, data = {}) {
    if (closed) throw new Error("Lyra inference channel closed");
    const id = ++sequence;
    const promise = new Promise((resolve, reject) => {
        pending.set(id, { resolve, reject });
        process.stdout.write(JSON.stringify({ type: "lyra_inference_request", id, operation, ...data }) + "\n", (error) => {
            if (error && pending.delete(id)) reject(error);
        });
    });
    return { id, promise };
}

const ENDPOINT = "http://lyra-inference.invalid/v1/chat/completions";
const NativeRequest = globalThis.Request;
const NativeResponse = globalThis.Response;
const NativeStream = globalThis.ReadableStream;
globalThis.fetch = async function (input, init) {
    const request = new NativeRequest(input, init);
    if (request.url !== ENDPOINT || request.method !== "POST") {
        throw new Error("Compute-only Pi may request only its local inference broker");
    }
    if (request.signal.aborted) throw request.signal.reason;
    const body = JSON.parse(await request.text());
    if (request.signal.aborted) throw request.signal.reason;
    const started = send("start", { body });
    let finished = false;
    const cancel = () => {
        if (finished) return;
        finished = true;
        request.signal.removeEventListener("abort", cancel);
        try { send("cancel", { request: started.id }).promise.catch(() => {}); } catch {}
    };
    request.signal.addEventListener("abort", cancel, { once: true });
    let header;
    try {
        header = await started.promise;
        if (request.signal.aborted) throw request.signal.reason;
    } catch (error) {
        cancel();
        throw error;
    }
    const finish = () => {
        finished = true;
        request.signal.removeEventListener("abort", cancel);
    };
    if ([204, 205, 304].includes(header.status)) {
        cancel();
        return new NativeResponse(null, { status: header.status });
    }
    const stream = new NativeStream({
        async pull(controller) {
            if (request.signal.aborted) {
                cancel();
                controller.error(request.signal.reason);
                return;
            }
            try {
                const result = await send("pull", { request: started.id }).promise;
                if (request.signal.aborted) throw request.signal.reason;
                if (result.done) {
                    finish();
                    controller.close();
                } else {
                    if (typeof result.chunk !== "string") throw new Error("Malformed inference chunk");
                    controller.enqueue(Uint8Array.from(Buffer.from(result.chunk, "base64")));
                }
            } catch (error) {
                cancel();
                controller.error(error);
            }
        },
        cancel,
    });
    return new NativeResponse(stream, {
        status: header.status,
        headers: { "content-type": header.content_type || "application/json" },
    });
};
