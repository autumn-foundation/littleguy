---
status: done
---

The main chat gives jobs to side threads: it opens one with a brief, writes to
it, stops it and archives it. The end of the job wakes the main chat with a
report, and `take_thread_files` merges the files of the thread back. The owner
sends a thread of their own with "Send to main chat" or `lg threads send`. A
thread never has more rights than the run that asked, and the mark of outside
text goes with each message ([ADR: a littleguy has side
threads](../adr/a-littleguy-has-side-threads.md))
