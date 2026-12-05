# Godot MCP visual smoke test

This is an opt-in acceptance test on the owner's existing Client and Godot
editor. The cross-platform CI test `godot_mcp_visual_contract_roundtrip`
uses a deterministic stdio MCP peer with the same PNG image-content
contract, not Godot or a real inference provider.

## Prerequisites

- A disposable or version-controlled Godot project registered in Lyra,
  with the [hybridindie Godot MCP addon and server](https://hybridindie.github.io/godot-mcp/getting-started.html)
  connected to the same editor. Keep the editor visible and drawing.
- Enable the configured MCP server in Client, run its discovery check, and
  authorize the required MCP calls through the existing policy. Keep normal
  project and provider permissions unchanged.
- Choose a Work-capable model that actually supports image input, enable
  Vision for that exact node/model under Client → Agents → Agent tools,
  and use an updated installed Pi runtime. Start with one worker and a
  context window with enough room for several images.
- Enable the upstream editor/runtime toolsets if needed, using its advertised
  discovery tools and skill. The live game capture requires a running game
  and a connected runtime probe. Headless `run_and_capture` returns logs;
  it is not evidence that rendered pixels were captured.

## Procedure

Use a small scene containing recognizable colored shapes/text and an object
that can be moved by a normal input action. No change to production scenes
is needed. Ask the Work model:

> Use the configured Godot MCP server and its current tool schemas. Inspect
> readiness and capture one visible editor frame using
> godot_editor_capture_screenshot. Start the disposable scene with the
> runtime probe, then capture one rendered game frame using
> godot_runtime_capture_game_screenshot. Describe only what you actually see.
> For that same captured game image, report the image ID and actual delivery
> quality, request high quality, then original quality or a small original
> PNG pixel region if the original exceeds the inline budget. Do not recapture
> to increase quality. Report the region's original coordinates. Perform one
> authorized in-game input action, capture a new frame, and compare the
> visible change. Stop the test scene if you started it. Report missing
> readiness, omitted image data or tool errors explicitly. Do not invent
> observations or replay uncertain mutations.

Check that the tool calls are visible in Work, the original screenshot
opens from history, the model's quality receipt distinguishes original,
compressed and omitted pixels, and all quality requests refer to the same
original ID. A new frame after an input action may legitimately have a
different ID. If the editor is not drawing, the runtime probe is disconnected,
or the upstream result indicates capture pending, use its readiness guidance
rather than inventing a frame.

Then explicitly delegate one of the settled message's `available_images`
to a second Work chat through `send_chat_message.image_refs`. Have that worker
describe the same scene without requesting another capture. Check the
original survives Client restart and can still be reopened in both histories.
For the built-in Vision orchestrator, optionally request
`read_orchestrator_image` with that source chat/message/image and quality
`preview`. It must not receive pixels automatically from unrelated chats.

For a text-only worker repeat only the visual inspection with Vision disabled:
it should receive omission metadata, not report seeing pixels. Re-enable
Vision afterward if that model supports it.

## Record the outcome

Record Client build, OS, Pi version, Godot and addon versions, provider/model,
capture tool name, returned image ID, delivered quality and dimensions,
whether the original viewer and delegation worked, and any error. Do not
include Base64, API keys, or private screenshots in a public issue.
Test each provider/engine separately; successful MCP transport does not
establish that every provider accepts multimodal input.

## Automated contract test

With the normal frontend build, Node 22 and the test-only Photon package
installed as in Terminal checks, run:

```sh
cargo +stable test --locked -p lyra-client godot_mcp_visual_contract_roundtrip -- --nocapture
```

The test exercises actual stdio JSON-RPC initialization/discovery/call,
storage, saved history reload, explicit delegation and the shared image
preparation helper with a real PNG region. It tests a small unchanged
preview fallback and exact original; compression profiles have separate
unit tests. Prepared pixels are validated using synthetic Chat Completions
and Responses wire requests. It does not launch a live Godot editor,
a protected Pi model session, or a provider.
