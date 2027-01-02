# ADR: A side thread goes on after an early stop

## Status

Accepted, 2027-01-02. It extends ADR
`a-side-thread-keeps-an-unanswered-message`.

## Context

A turn can end before its work is done and not fail: it used up the tool
rounds of `max_steps`, the loop guard stopped it, or the model ended with no
text. The chat shows the reason once, to the person who wrote the message. The
transcript does not hold it.

So when the main chat passes a message on to ten threads and one of them runs
out of rounds halfway, that thread shows "idle" and nothing else (issue 911).
`lg threads resend` said that each message got its answer. A message that the
owner typed lost its reason too, at the next load of the page.

To send the message again is the wrong help here. The steps of the turn are in
the transcript, and the work would start over.

## Decision

- **The thread keeps why its last turn stopped.** The end of the turn notes the
  reason in the same transaction as the phase of the thread. It does not matter
  who wrote the message. The note goes when the next turn ends.
- **The owner sees it where the thread is.** The page of the thread shows the
  reason under the turns, the list beside the chat says "stopped early", and
  `lg threads` prints both.
- **Go on is one press.** The button and `lg threads go-on 3` send a short
  message, "Go on from where you stopped.", to the thread. `lg threads go-on`
  does it for each thread that can.
- **Only work that can go on offers it.** The kernel `early_stop::next` says
  which ends do: used-up rounds, used-up tokens, an answer at its length limit,
  and an answer with no text. After a loop or a full conversation, the same
  words would end the same way, so the page asks for other words. A turn that a
  person stopped shows nothing.
- **One press is one turn.** The message is a row of the queue, written in the
  transaction that checks the thread. The kernel `early_stop::may_go_on`
  refuses a press while a message waits or a turn runs. Verus proves both
  kernels.
- **The work gets no more rights.** The message keeps whether a person watched
  the turn that stopped. So a wake that stopped early goes on as a run that
  nobody watches. A message that the owner types is watched, as before.
- **The main chat learns the reason.** `threads` with `list` gives it, so the
  main chat can name the threads that are not done. The words are those of
  `lg`, never text of the thread.

The feature is `thread-go-on`, on by default. It needs `thread-resend`, which
keeps a press whose own turn fails.

## Options

- **Keep the message as one with no answer.** Then **Send again** starts the
  work over, and the thread holds the message twice.
- **Go on automatically.** `max_steps` is the bound that the owner set for one
  message. Going on without a press would take that bound away.
- **Offer it after a loop too.** The model made the same calls with the same
  results. It needs to hear something new.

## Consequences

- `SubthreadEntry` has a new field, `early_stop`, which is left out when there
  is none. zerg can show it.
- Schema 62 adds the reason to a thread. A turn that ended before the upgrade
  shows none.
- `lg threads resend` with nothing to send says "no open thread has a message
  to send again". It makes no claim about answers.
- An answer that an early stop cut short shows in the chat, and the thread says
  "stopped early" beside it.
