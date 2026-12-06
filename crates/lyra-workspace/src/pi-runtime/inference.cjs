// Trusted Node preload. Pi's OpenAI-compatible provider uses fetch; redirect
// it into the private Lyra RPC stream, never the network. The OS sandbox
// (when enabled) is the security boundary, not this JavaScript shim.
"use strict";

// Node's JS realpath walks each ancestor with lstat, which can fail
// in a capability-free Windows AppContainer even for accessible files.
// Retry only a denied drive-root lstat using Node/libuv's native realpath,
// which opens the target and resolves its actual final path by handle.
// Never return an unchecked input path or suppress a native error. The OS
// still enforces the same ACLs. Install before Pi or graceful-fs loads, so
// both CJS copies and ESM named imports see the same implementation.
if (process.platform === "win32") {
    const fs = require("node:fs");
    const realpath = fs.realpath;
    const realpathSync = fs.realpathSync;
    const rootDenied = (error) => error?.code === "EPERM"
        && error.syscall === "lstat"
        && typeof error.path === "string"
        && /^(?:\\\\\?\\)?[a-z]:\\$/i.test(error.path);

    fs.realpathSync = function (file, options) {
        try {
            return realpathSync(file, options);
        } catch (error) {
            if (!rootDenied(error)) throw error;
            return realpathSync.native(file, options);
        }
    };
    fs.realpathSync.native = realpathSync.native;

    fs.realpath = function (file, options, callback) {
        if (typeof options === "function") {
            callback = options;
            options = undefined;
        }
        // Keep Node's argument validation for invalid callbacks.
        if (typeof callback !== "function") return realpath(file, options, callback);
        return realpath(file, options, (error, resolved) => {
            if (rootDenied(error)) return realpath.native(file, options, callback);
            callback(error, resolved);
        });
    };
    fs.realpath.native = realpath.native;
    require("node:module").syncBuiltinESMExports();
}
// Node workers inherit --require from the protected Pi CLI. They have
// their own internal stdio forwarding; replacing process.stdin there can
// crash the entire Node process (not just the worker). Only the main Pi
// thread owns the host RPC channel. Keep the OS sandbox and refuse broker
// access from workers; image processing needs neither network nor RPC.
if (!require("node:worker_threads").isMainThread) {
    globalThis.fetch = async () => {
        throw new Error("Protected Pi worker has no inference broker");
    };
    return;
}

// Capture the original private RPC pipe before Pi loads. Pi RPC mode
// takes over process.stdout.write and redirects ordinary extension output
// to stderr. Broker frames are protocol records, not extension diagnostics;
// using the mutable stdout method would silently send the entire prompt to
// stderr and leave the worker waiting for a reply that can never arrive.
const writeRpc = process.stdout.write.bind(process.stdout);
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
        try {
            writeRpc(JSON.stringify({ type: "lyra_inference_request", id, operation, ...data }) + "\n", (error) => {
                if (error && pending.delete(id)) reject(error);
            });
        } catch (error) {
            pending.delete(id);
            reject(error);
        }
    });
    return { id, promise };
}

const ENDPOINT = process.env.LYRA_PI_BROKER_PROVIDER === "lyra-responses"
    ? "http://lyra-inference.invalid/v1/responses"
    : "http://lyra-inference.invalid/v1/chat/completions";
const NativeRequest = globalThis.Request;
const NativeResponse = globalThis.Response;
const NativeStream = globalThis.ReadableStream;
async function brokerFetch(input, init) {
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
}

// Keep an explicit reference independent of Pi's HTTP dispatcher and SDK
// initialization. The trusted remote extension passes this exact function
// to the OpenAI-compatible provider, rather than relying on global fetch.
// No network fallback; the Rust broker still validates every request.
Object.defineProperty(globalThis, Symbol.for("lyra.protectedInferenceFetch"), {
    value: brokerFetch,
});
globalThis.fetch = brokerFetch;
