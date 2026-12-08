export function conversationContext(messages, promptTimestamp, textOnly, allowCurrentImages=false) {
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
    // Keep historical user messages byte-identical as the current turn changes.
    // RustingStrata and other prefix caches can reuse the unchanged prefix.
    return conversation;
}

function textMessage(message) {
    if (message.role !== "user" && message.role !== "assistant") return;
    const text = typeof message.content === "string" ? message.content
        : message.content?.filter(block => block.type === "text").map(block => block.text).join("\n");
    if (!text?.trim()) return;
    const content = [{ type: "text", text }];
    return message.role === "assistant" ? { ...message, content, stopReason: "stop" } : { ...message, content };
}

