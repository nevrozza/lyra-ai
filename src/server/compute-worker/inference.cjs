// Trusted Node preload. Pi's OpenAI-compatible provider uses fetch; redirect
// it into the private Lyra RPC stream, never the network. The OS sandbox
// (when enabled) is the security boundary, not this JavaScript shim.
"use strict";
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
