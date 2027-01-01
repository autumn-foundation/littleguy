---
status: done
---

A side thread keeps a message that got no answer. When the model provider
refuses the turn, the message and its error stay on the page of the thread and
in `lg threads show`, and `lg threads` and the main chat say how many there
are. **Send again** on the page and `lg threads resend` send each one again,
once; without a number, the command does it for each thread
([ADR](../adr/a-side-thread-keeps-an-unanswered-message.md)).
