# ChatGPT plan model, standalone preview

The owner explicitly chooses `chatgpt-plan`. The model uses the owner's
Sign in with ChatGPT grant on the public streaming Responses API. It does
not read Codex credentials, treat an OpenAI API key as a plan, or switch to
a paid model when the plan refuses or runs out. The agent engine still
owns conversation state, tool approvals, and execution.

Use a single local login owned by the current OS user. The browser
callback binds to 127.0.0.1. Sign-in checks state, PKCE, the signed identity
and plan scopes. Keep a stable host ID and protect credentials on disk.
Rotate and persist refresh credentials together. Do not log secrets or raw
provider errors.

Map the full history, local function calls, and matching results to
Responses items. Only a completed stream yields executable function
calls. Keep timeout, rate limit, revocation, and incomplete stream as
errors. Per-wake billing selection is outside this preview. Zerg holds
the grant for a fleet: see ADR `the-chatgpt-plan-through-a-relay`.

Contract: mock a split SSE stream, text and tool round-trips, a truncated
stream, refusal, and authorization failures. Live acceptance is one
explicit owner sign-in and a harmless standalone `lg run` with a model
from that account. No tests use an owner credential.

## Try one standalone turn

On a Unix host with a build that includes the `chatgpt-plan` feature:

```text
lg chatgpt-login
lg chatgpt-models
lg run --model chatgpt-plan --model-name <model-slug> "Reply with exactly: plan works."
```

Open the sign-in URL locally, choose the account, and allow plan usage.
The listener runs only during sign-in. The credential lives in the local
Littleguy config directory; it is not the Codex CLI's session. Manage or
revoke usage in [ChatGPT Settings → Usage](https://chatgpt.com/settings/usage).
This first pass holds one account per local config directory.
