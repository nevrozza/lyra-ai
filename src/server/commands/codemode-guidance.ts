// Appended to both temporary Pi extensions by Lyra. Pure result guidance;
// it never runs tools, changes their outcome, or repeats a failed script.
function codeModeFailureHint(event) {
    if (event.toolName !== "codemode" || event.isError !== true) return undefined;
    const blocks = Array.isArray(event.content) ? event.content : [];
    const error = blocks.filter(block => block.type === "text" && /^Script error:/.test(block.text))
        .map(block => block.text).join("\n").slice(0, 4096);
    let tip = "Use direct read-only tools for the remaining work; preserve any successful results.";
    if (/SyntaxError|unexpected token|parse error|invalid JavaScript|markdown fence/i.test(error)) {
        tip = "Send raw JavaScript, without a JSON wrapper or markdown fence. Await tool calls.";
    } else if (/split is not a function|\.split|\.match|\.includes|not iterable/i.test(error) && !/tools\./i.test(error)) {
        tip = "Read returns text or an image; MCP may return an object. Check the type and use structuredContent or text content blocks.";
    } else if (/not a function|unknown tool|not available|not callable|invalid argument|validation/i.test(error)) {
        tip = "Use the exact callable name from ALL_TOOLS or searchTools; inspect its arguments with describeTool(name). Do not guess names or schemas.";
    } else if (/ReferenceError|not defined/i.test(error)) {
        tip = "Use only documented globals such as tools, text, ALL_TOOLS, searchTools and describeTool. No Node, fs, fetch or timers.";
    }
    return "Lyra Code Mode guidance: " + tip +
        " Do not replay successful calls or repeat the same failing script. If a safe correction is not obvious, fall back to direct tools; never bypass scope or permissions.";
}
function registerCodeModeGuidance(pi) {
    let failures = 0;
    pi.on("tool_result", event => {
        const hint = codeModeFailureHint(event);
        if (!hint) return;
        failures++;
        const message = failures === 1 ? hint :
            "Lyra Code Mode guidance: repeated script error. Preserve completed results; use direct tools for the remaining work or report the blocker.";
        // Keep original content, error flag, structured data, usage and details.
        return { content: [...(event.content ?? []), { type: "text", text: message }],
            ...(event.structuredContent === undefined ? {} : { structuredContent: event.structuredContent }) };
    });
}
