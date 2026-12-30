# sail-proxy-rs

An OpenAI Chat Completions proxy for [Sail Research](https://docs.sailresearch.com), including its background-only `flex` tier.

Sail's flex window only runs as a background job on the Responses API, which existing tooling can't use. This proxy accepts a normal `/v1/chat/completions` request, submits it to Sail with the options given in the [model name](#model-names), and returns the result, streaming it back when requested. Background jobs are polled until they finish. Tool calls are supported.

## Run

```bash
sail-proxy-rs serve
```

| Variable | Default | |
|---|---|---|
| `SAIL_API_BASE` | `https://api.sailresearch.com/v1` | Sail API endpoint. |
| `SAIL_PROXY_ADDRESS` | `0.0.0.0:9090` | Address the proxy listens on. |
| `SAIL_PROXY_GAP_THRESHOLD` | `5` | Seconds between streamed deltas counted as a stall in the request summary. |
| `RUST_LOG` | `info` | Log filter. `RUST_LOG=summary=off` hides the request summaries. |

Each request logs one `key=value` summary line when it ends: IDs, model and tier, request size, timings in seconds since arrival (`upstream_headers`, `created`, `first_reasoning`, `first_text`, `first_tool_call`, `completed` when Sail finished, `total`), Sail token usage, `gen_tps` (first token to `completed`), stream gaps, background `polls`, `finish`, `outcome` (`ok`, `client_error`, `upstream_error`, `client_disconnect`), the proxy's HTTP `status` and Sail's `upstream_status`. On a disconnect, `upstream` says what was left at Sail: `dropped_stream` or `dropped_request` (foreground, streaming or not; Sail may still finish), or `abandoned_background` (`mode=background`; Sail keeps generating). A non-streaming request whose client hangs up after Sail finished, while the proxy writes the response, still logs `ok`. Unknown paths (404s) are not logged. Prompts, outputs and keys are never logged.

The proxy forwards each client's `Authorization: Bearer <token>` header to Sail, so clients authenticate with their own Sail API key. Requests without a bearer token are rejected with `401`.

## Update

On startup the proxy checks for a newer release and prints a notice when there is one. To update in place, run `sail-proxy-rs self-update` and restart the proxy.

## Use

Point any OpenAI-compatible client at `http://localhost:9090/v1`. For example, in opencode:

```json
{
  "provider": {
    "sail": {
      "npm": "@ai-sdk/openai-compatible",
      "options": { "baseURL": "http://localhost:9090/v1" },
      "models": {
        "deepseek-flash": { "id": "deepseek-ai/DeepSeek-V4.1-Flash-1214" },
        "deepseek-flash-flex": { "id": "deepseek-ai/DeepSeek-V4.1-Flash-1214?tier=flex&mode=background" }
      }
    }
  }
}
```

### Model names

Set Sail options as URL parameters on the model ID, in any order:

```
deepseek-ai/DeepSeek-V4.1-Flash-1214
deepseek-ai/DeepSeek-V4.1-Flash-1214?tier=balanced
deepseek-ai/DeepSeek-V4.1-Flash-1214?tier=flex&mode=background
deepseek-ai/DeepSeek-V4.1-Flash-1017?lora=deepseek-flash-security&tier=flex&mode=background
```

| Parameter | Values | |
|---|---|---|
| `tier` | `asap`, `balanced`, `flex` | Sail service tier. Sail picks its default when omitted. |
| `mode` | `background` | Run as a background job and poll for the result. Required by `flex`, not supported by `asap`. |
| `lora` | LoRA name or ID | Sail only serves LoRAs on `flex`. |

Unknown, invalid or repeated parameters are rejected with `400`.

## Limitations

- `mode=background` responses arrive in one go once the job finishes; keep-alives are sent while waiting. Other responses stream token by token.
- `response_format: json_object` and non-function tools are not supported by Sail.
