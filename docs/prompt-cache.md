# Prompt cache

This guide describes what ev records about a provider's prompt cache
for each model call, so that a cache miss can be told from a request
that changed.

## What a call records

A provider may reuse a matching prefix from an earlier request. A stable
prefix can help, but does not guarantee a cache hit. Changes to instructions,
offered tools, conversation history, or compaction can shorten that prefix.
Next to its [usage](context.md#token-usage-and-cost),
the `call` of an assistant `message` event records the available cache data.

| Field of `call` | Meaning |
| --- | --- |
| `cache_reported` | `read` and `write`: whether the answer held a count of the input read from the cache, and of the input written to it. The journal leaves a count of zero out of `usage`, so `false` means the provider sent no count, and `true` without a count means it counted zero |
| `images_left_out` | How many images, the earliest, the request replaced with a note to fit its limits. A request shows at most 8 images and 18 MiB of them. Images leave four at a time, except that the byte limit can cut off the grid, since the newest image always stays: of images of 1, 1, 16, and 16 MiB, three are left out. A change from the call before means the request rewrote its history from the first of those images on, which can shorten the prefix the provider is able to reuse. Whether it read less from its cache shows only in `cached_input_tokens` |
| `cache_breakpoints` | `marked`: the request marked cache breakpoints, as ev does for Anthropic models on `openrouter` and `router`. `unmarked`: the connection asks for none. `refused`: it asks for them, its endpoint refused them, and the request went without |
| `record_end` | On a turn's reply and a diagram repair: how many message records the session held when it built the request, which sent none after them |

The `codex`, `chat`, `openrouter`, and `router` adapters fill the first
three, also on a finished `compact.attempt`. A `claude` session records
no `call`, and a journal from before these fields has none of them. An
absent field means unknown: it is not a zero and not `false`. After
retries, `usage` sums every attempt, and these fields describe the
attempt that answered.

## Related

- [Context](context.md#token-usage-and-cost): token usage, including
  `cached_input_tokens` and `cache_write_tokens`
- [Model providers and settings](providers.md): adapters and connections
- Source: [images.rs](../crates/ev-provider/src/images.rs),
  [chat.rs](../crates/ev-provider/src/chat.rs),
  [codex.rs](../crates/ev-provider/src/codex.rs)
