// Pure conversion for the post-admission guarded Pi RPC result.
// Keep image data in Pi image blocks, never in the JSON text summary.
export function guardedVisualContent(name, result) {
    if (name === "read" && typeof result.image === "string") {
        return [{ type: "image", data: result.image, mimeType: result.mime }];
    }
    if (name !== "call_mcp_tool" || !Array.isArray(result.result?.images)) return undefined;
    // pi_request unwraps the outer guarded result. The actual envelope
    // is {ok, server, name, result:{images,...}}.
    const payload = result.result;
    const images = payload.images;
    const summary = {...result,result:{...payload,images:images.map(({mimeType})=>({mimeType}))}};
    return [{type:"text",text:JSON.stringify(summary)}, ...images.map(({data,mimeType})=>({type:"image",data,mimeType}))];
}
