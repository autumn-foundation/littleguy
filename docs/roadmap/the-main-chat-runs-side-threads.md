---
status: done
---

The main chat gives jobs to side threads: it opens one with a brief, writes to
it, stops it and archives it. The end of the job wakes the main chat with a
report. By default the files wait in the thread until the owner writes again.
With `[permissions] unattended = ["workspace"]`, the main chat can call
`take_thread_files` on the wake itself. The owner
sends a thread of their own with "Send to main chat" or `lg threads send`. A
thread never has more rights than the run that asked, and the mark of outside
text goes with each message ([ADR: a littleguy has side
threads](../adr/a-littleguy-has-side-threads.md))
