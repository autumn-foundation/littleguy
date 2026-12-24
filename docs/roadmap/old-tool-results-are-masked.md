---
status: done
---

Old tool results are masked: a tool result of more than
`mask_tool_results_over` characters (1000 by default) leaves each model
call as a placeholder once the model answered the message that called
it. A string of that size in the arguments of the call does too. The mask
moves only when a message ends, so the cache holds inside
an op. A skill body and the restored notes stay in full
([ADR: old tool results are masked](../adr/old-tool-results-are-masked.md))
