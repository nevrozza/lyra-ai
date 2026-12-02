function prepareProviderRequest(payload) {
    const request = { ...payload };
    const tokenLimit = process.env.LYRA_PI_TOKEN_LIMIT;
    if (tokenLimit === "minus-one" || tokenLimit === "omit") {
        delete request.max_completion_tokens;
        if (tokenLimit === "minus-one") request.max_tokens = -1;
        else delete request.max_tokens;
    }
    const effort = process.env.LYRA_THINKING_EFFORT;
    if (effort) {
        request.reasoning_effort = effort;
        if (request.reasoning) request.reasoning = { ...request.reasoning, effort };
    }
    const strataThinking = process.env.LYRA_STRATA_THINKING;
    if (strataThinking === "0" || strataThinking === "1") {
        // Upstream reasoning_effort takes precedence over enable_thinking.
        delete request.reasoning_effort;
        delete request.reasoning;
        request.chat_template_kwargs = { ...request.chat_template_kwargs, enable_thinking: strataThinking === "1" };
    }
    return request;
}
