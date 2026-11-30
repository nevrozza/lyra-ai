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
    return request;
}
