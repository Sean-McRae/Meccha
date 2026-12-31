# Connect a model

Meccha works with the model you choose: one that runs on your own computer, or
a service on the web. `/provider` in a session asks for what it needs and tries
the connection. The rest of this page is for doing it by hand.

## Set it up

Meccha speaks two HTTP protocols: `anthropic` (Messages API) and `openai` (Chat Completions API). Both stream responses and tool calls.

Keyless local server:

```bash
meccha config set-provider \
  --protocol anthropic \
  --base-url http://127.0.0.1:8731 \
  --model local-model \
  --small-model local-model \
  --auth none \
  --max-tokens 32000 \
  --context-window 524288
```

Hosted API with an environment variable for the key:

```bash
meccha config set-provider \
  --protocol openai \
  --base-url https://api.openai.com/v1 \
  --model your-model \
  --api-key-env OPENAI_API_KEY
```

Other servers work the same way as long as they speak one of the two protocols, for example Ollama (`http://localhost:11434/v1`), LM Studio, llama.cpp and vLLM on your own computer, or OpenRouter (`https://openrouter.ai/api/v1`) on the web.

Then check it:

```bash
meccha doctor --full
```

`doctor` prints the resolved provider (never secrets), checks the model list, optionally runs a live chat completion and a live tool-call test, checks MCP servers, and reports context counts. `--json` gives machine-readable output; the exit code is non-zero if any required check fails.

`meccha doctor --model` shows what Meccha knows about the model: its window, output, reasoning, which tools load at the start, and where each setting comes from. `--probe` also runs short live tests and remembers what it finds.

## Which settings win

Precedence, applied in order:

1. Built-in defaults (Anthropic protocol, `https://api.anthropic.com`, `ANTHROPIC_API_KEY`).
2. The standard vendor variables your shell exports: `ANTHROPIC_BASE_URL`, `ANTHROPIC_API_KEY`, `ANTHROPIC_AUTH_TOKEN`, `ANTHROPIC_MODEL`, `ANTHROPIC_SMALL_FAST_MODEL`, `OPENAI_BASE_URL`, `OPENAI_API_KEY`, `OPENAI_MODEL`. They serve when no provider is saved. If `ANTHROPIC_BASE_URL` is set, the protocol defaults to Anthropic; if only `OPENAI_BASE_URL` is set, it defaults to OpenAI unless `MECCHA_PROTOCOL` overrides it.
3. Persistent `config.json` (`meccha config set-provider`, `/provider`; its folder is `MECCHA_CONFIG_DIR`), then `MECCHA_MODEL` and `MECCHA_PROTOCOL` (another protocol than the saved one uses the shell's provider of that protocol).
4. Command-line flags: `--provider`/`--protocol`, `--base-url`, `--api-key`, `--model`, `--small-model`, `--max-tokens`, `--effort`. These win and are reported as source `cli`.

Endpoint building accepts a host root, a `/v1` root, or a full endpoint:

- Anthropic: `BASE/v1/messages`
- OpenAI: `BASE/v1/chat/completions` (or `BASE/chat/completions` when `BASE` already ends in `/v1`)

Auth styles:

- `none` — send no auth header (keyless local servers).
- `bearer` — `Authorization: Bearer <key>`.
- `x-api-key` — `x-api-key: <key>` (default for Anthropic).
- When `auth` is unset, Anthropic uses `x-api-key` and OpenAI uses `bearer`.
- A key goes only to the server it was set for. A saved provider without a key gets the shell's `OPENAI_API_KEY` or `ANTHROPIC_API_KEY` only when its address is that vendor's own API or the exported `…_BASE_URL`; for any other server, name the variable with `--api-key-env`. Saving a different host forgets the old host's key.
- Prefer a variable (`api_key_env`) over a key written into the config. `doctor`, `config show`, and `/provider` never print secrets.

## Prices

Meccha never invents prices. With `provider.pricing` in `config.json` (per million input, output, cache-read and cache-creation tokens) `/cost` and `total_cost_usd` show an estimate and `--max-budget-usd` works; without it the cost stays `$0.00` and `--max-budget-usd` refuses to run.

## Several agents at once

How many agents may use the model at the same time is measured for a local server and begins at 8 for a hosted one; see [Swarm scheduling](agents.md#swarm-scheduling).

## When a server fails

- Streaming SSE parsing handles UTF-8 boundaries, arbitrary chunk splits, SSE comments/multiple data lines, and CRLF. If a provider stream yields no usable events, Meccha falls back to a non-stream completion request.
- Retries use exponential backoff with jitter (capped at 60 s) for transient network errors, streams cut off mid-reply, and HTTP 408/409/425/429/5xx, with `Retry-After` support, unlimited by default in sessions and missions and for 10 minutes with `-p` (`max_retries` / `MECCHA_MAX_RETRIES` or, with `-p`, `--max-retry-time` cap them). Looping or malformed output is resampled twice. Request errors include status and response body excerpt. Headless runs report each retry on stderr (text and json) or as `{"type":"system","subtype":"api_retry",...}` (stream-json).
- Tool calls are assembled from streaming deltas across Anthropic (`input_json_delta`) and OpenAI (`tool_calls` deltas with index-based argument accumulation).
- Tool arguments that are invalid JSON or fail schema expectations become tool errors the model can recover from; they do not crash the CLI.
- Streaming errors and max-turn exhaustion return structured error results with non-zero exit code in headless mode.
- For OpenAI, tool results become `role: "tool"` messages; for Anthropic they become `tool_result` blocks in user messages. Provider protocols are converted without leaking provider-specific fields into the agent loop.
