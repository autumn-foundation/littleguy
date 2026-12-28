// The chat of littleguy, and the news count of every page.
//
// The page CSP allows no inline script, so this file holds the behaviour of
// the chat. Enter sends the message. Shift+Enter breaks the line. The message
// shows at once. The answer then streams in, and the thread follows it.
(() => {
  "use strict";

  // Every page: the tab title starts with the count of news on the Chat
  // badge. Each answer that brings a new badge sets the title again.
  const base = document.title.replace(/^\(\d+\) /, "");
  const retitle = () => {
    const badge = document.getElementById("unread");
    const count = Number(badge?.dataset.count ?? "0");
    document.title = count > 0 ? `(${count}) ${base}` : base;
  };
  document.body.addEventListener("htmx:load", (event) => {
    if (event.detail.elt.id === "unread") {
      retitle();
    }
  });

  // The chat: the news poll says whether the owner can see the tab. A tab
  // that is hidden, or a window without the focus, gets the news, but the
  // owner has not seen it yet.
  const unseen = () => document.hidden || !document.hasFocus();
  document.body.addEventListener("htmx:configRequest", (event) => {
    if (event.detail.elt.id === "news") {
      event.detail.parameters.hidden = unseen() ? "1" : "0";
    }
  });
  // When the owner looks again, the poll runs at once and marks the news
  // seen. A page from the back-forward cache polls at once too.
  const look = () => {
    const news = document.getElementById("news");
    if (!unseen() && news) {
      htmx.trigger(news, "lg-visible");
    }
  };
  document.addEventListener("visibilitychange", look);
  window.addEventListener("focus", look);
  window.addEventListener("pageshow", (event) => {
    if (event.persisted) {
      look();
    }
  });

  // An optional browser notification for news while the tab is hidden.
  // The browser asks for the permission only on a click of the button.
  const notify = document.getElementById("notify");
  const canNotify = "Notification" in window;
  if (notify && canNotify && Notification.permission === "default") {
    notify.hidden = false;
    notify.addEventListener("click", async () => {
      const answer = await Notification.requestPermission();
      notify.hidden = answer !== "default";
      // The button can go, so the focus goes back to the message box.
      document.querySelector("#composer textarea")?.focus();
    });
  }
  document.body.addEventListener("htmx:load", (event) => {
    const fresh = Number(event.detail.elt.dataset?.fresh ?? "0");
    if (event.detail.elt.id !== "news" || fresh === 0) {
      return;
    }
    document.querySelector("#thread > .empty")?.remove();
    if (unseen() && canNotify && Notification.permission === "granted") {
      // One tag, so a new notification replaces the old one. Some browsers
      // refuse a notification from a page.
      try {
        const shown = new Notification("littleguy", {
          body: `${fresh} new from littleguy`,
          tag: "littleguy-news",
        });
        shown.addEventListener("click", () => {
          window.focus();
          shown.close();
        });
      } catch {
        // The badge and the title still tell the owner.
      }
    }
  });

  const form = document.getElementById("composer");
  const scroller = document.getElementById("scroller");
  const thread = document.getElementById("thread");
  const thinking = document.getElementById("thinking");
  if (!form || !scroller || !thread || !thinking) {
    return;
  }
  const box = form.querySelector("textarea");
  const send = form.querySelector("button");

  // The thread follows new text while the reader is at its end. A reader
  // who scrolls up to read keeps the place. Only a scroll of the reader
  // decides it: the page itself scrolls as the text and the fonts load,
  // and that scroll must not stop the thread from following.
  let follow = true;
  let touched = 0;
  // While the older turns settle, the turn at the top of the view stays
  // where it is. Text that grows below it never moves the reader.
  let anchor = null;
  // A held pointer or finger is a reader gesture until its release, so a
  // long drag of the scrollbar still decides the follow.
  let held = false;
  const touch = () => {
    touched = Date.now();
    anchor = null;
  };
  const hold = () => {
    held = true;
    touch();
  };
  const release = () => {
    if (held) {
      held = false;
      touch();
    }
  };
  for (const kind of ["wheel", "keydown", "touchmove"]) {
    scroller.addEventListener(kind, touch, { passive: true });
  }
  for (const kind of ["touchstart", "pointerdown"]) {
    scroller.addEventListener(kind, hold, { passive: true });
  }
  for (const kind of ["touchend", "touchcancel", "pointerup", "pointercancel"]) {
    window.addEventListener(kind, release, { passive: true });
  }
  const older = () => thread.querySelector(":scope > .older:not([disabled])");
  const toBottom = () => {
    scroller.scrollTop = scroller.scrollHeight;
  };
  // A thread too short to scroll loads its older turns at once. A reader
  // near the top loads them too. A hidden thread, such as one behind
  // another tab on a phone, has no height at all. It loads nothing, or it
  // would load the whole history.
  const more = () => {
    if (scroller.clientHeight === 0) {
      return;
    }
    const button = older();
    const room = scroller.scrollHeight <= scroller.clientHeight;
    if (button && (room || (scroller.scrollTop < 240 && !follow))) {
      htmx.trigger(button, "lg-older");
    }
  };
  scroller.addEventListener("scroll", () => {
    if (held || Date.now() - touched < 1500) {
      const gap = scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight;
      follow = gap < 48;
      more();
    }
  });
  // The turn at the top of the view, and its distance from the top.
  const pin = () => {
    const top = scroller.getBoundingClientRect().top;
    for (const turn of thread.children) {
      if (turn.classList.contains("older")) {
        continue;
      }
      const box = turn.getBoundingClientRect();
      if (box.bottom > top) {
        return { turn, offset: box.top - top };
      }
    }
    return null;
  };
  const keepUp = () => {
    if (anchor !== null && anchor.turn.isConnected) {
      const top = scroller.getBoundingClientRect().top;
      scroller.scrollTop += anchor.turn.getBoundingClientRect().top - top - anchor.offset;
    } else if (follow) {
      toBottom();
    }
  };

  // The box grows with its text, up to the height that the CSS allows.
  const fit = () => {
    box.style.height = "auto";
    box.style.height = `${box.scrollHeight}px`;
  };

  // What the agent does until its answer (ADR the-chat-says-what-it-does).
  // It thinks while a model call runs, and works while a tool call runs.
  // Each tool call is a step, and the last few steps show. zerg and
  // littleguy have the same copy of this part. Change both together.
  const SHOWN_STEPS = 4;
  const QUIET_MS = 2000;
  const label = thinking.querySelector(".label");
  const earlier = thinking.querySelector(".earlier");
  const steps = thinking.querySelector(".steps");
  const running = new Map();
  let gone = 0;
  let written = "";
  let writing = false;
  let quiet = null;
  const stopWriting = () => {
    clearTimeout(quiet);
    writing = false;
  };
  // Text that grows hides the status. Text that stops shows it again, so a
  // long call after a first sentence never looks like the end.
  const show = () => {
    const live = thread.querySelector('[data-markstream-state="streaming"]');
    const text = live ? live.textContent.trim() : "";
    if (text !== written) {
      written = text;
      stopWriting();
      if (text !== "") {
        writing = true;
        quiet = setTimeout(() => {
          writing = false;
          show();
          keepUp();
        }, QUIET_MS);
      }
    }
    thinking.classList.toggle("on", busy && !(writing && running.size === 0));
    const now = running.size > 0 ? thinking.dataset.working : thinking.dataset.thinking;
    // An observer calls this on each change of the thread. So a label that
    // is right already must not change.
    if (label.textContent !== now) {
      label.textContent = now;
    }
  };
  const endStep = (call, phase) => {
    const line = running.get(call);
    if (line) {
      line.className = phase;
      running.delete(call);
    }
  };
  // A running call always stays. So a batch of parallel calls can pass the
  // limit, and the list shrinks as they end.
  const trimSteps = () => {
    while (steps.children.length > SHOWN_STEPS) {
      const old = steps.querySelector(":scope > li:not(.running)");
      if (!old) {
        break;
      }
      old.remove();
      gone += 1;
      earlier.textContent = gone === 1 ? "1 earlier step" : `${gone} earlier steps`;
    }
  };
  // The stream can lose the end of a call. The next model call starts only
  // after each call ended.
  const endSteps = () => {
    for (const call of [...running.keys()]) {
      endStep(call, "done");
    }
    trimSteps();
    show();
  };
  const clearSteps = () => {
    running.clear();
    steps.replaceChildren();
    earlier.textContent = "";
    gone = 0;
    written = "";
    stopWriting();
  };
  const step = (data) => {
    let piece = null;
    try {
      piece = JSON.parse(data);
    } catch {
      return;
    }
    if (!piece) {
      return;
    }
    if (piece.phase === "start") {
      endStep(piece.call, "done");
      const line = document.createElement("li");
      line.className = "running";
      line.textContent = piece.about;
      steps.append(line);
      running.set(piece.call, line);
      stopWriting();
    } else {
      endStep(piece.call, piece.phase);
    }
    trimSteps();
    show();
    keepUp();
  };

  // From the send until the answer settles, the chat is busy.
  let busy = false;
  const setBusy = (on) => {
    busy = on;
    send.disabled = on;
    clearSteps();
    show();
  };

  box.addEventListener("input", fit);

  box.addEventListener("keydown", (event) => {
    // An input method composes a character with Enter. That Enter does not
    // send.
    if (event.key !== "Enter" || event.shiftKey || event.isComposing) {
      return;
    }
    event.preventDefault();
    if (!busy && box.value.trim() !== "") {
      form.requestSubmit();
    }
  });

  // Why the last send failed. It stays until a send goes through.
  const failure = document.getElementById("send-error");
  // The message on its way, and its text, until the daemon takes it.
  let sending = null;

  // htmx reads the form before this event, so the box can clear here. The
  // message is text, so it goes in with textContent and never as HTML.
  form.addEventListener("htmx:beforeRequest", () => {
    sending = { text: box.value, message: null };
    const message = document.createElement("div");
    sending.message = message;
    message.className = "msg you";
    const body = document.createElement("div");
    body.className = "body";
    body.textContent = box.value;
    message.append(body);
    thread.querySelector(".empty")?.remove();
    thread.append(message);
    box.value = "";
    fit();
    setBusy(true);
    follow = true;
    anchor = null;
    toBottom();
  });

  // Why a send failed, in words that say what to do. The daemon answers
  // 401 with the way to sign in again, so that text comes from it.
  const why = (xhr) => {
    const lead = "littleguy did not get this message. ";
    if (!xhr || xhr.status === 0) {
      return `${lead}The daemon does not answer: start it with \`lg serve\`, then send again.`;
    }
    if (xhr.status === 401) {
      const answer = new DOMParser().parseFromString(xhr.responseText, "text/html");
      const text = answer.querySelector(".error")?.textContent.trim();
      return lead + (text || "Sign in again with `lg ui`.");
    }
    if (xhr.status === 403) {
      return `${lead}This page is out of date: reload it, then send again.`;
    }
    return `${lead}The daemon answered with error ${xhr.status}. Send it again.`;
  };

  // A send that fails gets no answer to wait for. The message leaves the
  // thread, its text goes back in the box, and the reason shows above
  // it. Text that the owner typed since then stays: the reason still
  // shows, and the lost message stays in the thread.
  const fail = (event) => {
    setBusy(false);
    if (failure) {
      failure.textContent = why(event.detail.xhr);
    }
    if (sending && box.value === "") {
      sending.message?.remove();
      box.value = sending.text;
      fit();
    }
    sending = null;
    box.focus();
  };
  form.addEventListener("htmx:responseError", fail);
  form.addEventListener("htmx:sendError", fail);
  // A send that goes through clears the reason of the last one.
  form.addEventListener("htmx:afterRequest", (event) => {
    if (event.detail.successful) {
      sending = null;
      if (failure) {
        failure.textContent = "";
      }
    }
  });

  // The calls that wait show as cards under the thread. An answer may
  // leave one, so the cards load again after each answer.
  const cards = () => {
    const src = document.getElementById("pending")?.dataset.src;
    if (src) {
      htmx.ajax("GET", src, { target: "#pending", swap: "outerHTML" });
    }
  };

  // The list of the side threads shows what each one does now.
  const threads = () => {
    const list = document.getElementById("threads");
    if (list) {
      htmx.trigger(list, "lg-threads");
    }
  };

  // A side thread can be in a turn when its page opens. The box waits for
  // the end of that turn, which takes this element away.
  // Until then the element names the tool call that runs now (ADR
  // a-side-thread-says-what-it-does-now).
  let joined = document.getElementById("working") !== null;
  let shownStep = "";
  const follows = () => {
    const { step: about, since = "" } = document.getElementById("working").dataset;
    if (since === shownStep) {
      return;
    }
    shownStep = since;
    endSteps();
    if (about) {
      step(JSON.stringify({ call: since, phase: "start", about }));
    }
  };
  if (joined) {
    setBusy(true);
    follows();
  }
  document.body.addEventListener("htmx:afterSettle", () => {
    if (!joined) {
      return;
    }
    if (document.getElementById("working")) {
      follows();
    } else {
      joined = false;
      settle();
    }
  });

  // The answer settles with its whole text, or fails.
  const settle = () => {
    setBusy(false);
    cards();
    threads();
    keepUp();
    box.focus();
  };

  // An answer streams with a bubble for each model call (ADR 0058). The
  // markstream events change the open bubble. A "step" event makes the
  // open bubble final and opens the next one. This script owns the stream,
  // so a reconnect never starts the answer again.
  const decode = (data) => {
    try {
      const value = JSON.parse(data);
      return typeof value === "string" ? value : null;
    } catch {
      return null;
    }
  };
  const read = (answer) => {
    const src = answer.dataset.lgStream;
    const template = answer.querySelector(":scope > template");
    const api = window.AutumnMarkstream;
    delete answer.dataset.lgStream;
    if (!src || !template || !api) {
      settle();
      return;
    }
    let bubble = null;
    let handle = null;
    const open = () => {
      bubble = template.content.firstElementChild.cloneNode(true);
      answer.append(bubble);
      handle = api.mount(bubble.querySelector("[data-markstream]"));
      // A container with no stream is final. A reset opens it.
      handle.reset("");
    };
    // A bubble that ends with no text goes, so no empty box stays.
    const close = (failed) => {
      if (failed) {
        handle.fail();
      } else {
        handle.finish();
      }
      if (handle.content().trim() === "" && !failed) {
        handle.unmount();
        bubble.remove();
      }
    };
    open();
    const events = new EventSource(src);
    const end = (failed) => {
      events.close();
      close(failed);
      settle();
    };
    events.addEventListener("chunk", (e) => {
      const text = decode(e.data);
      if (text === null) {
        end(true);
      } else {
        handle.append(text);
      }
    });
    events.addEventListener("replace", (e) => {
      const text = decode(e.data);
      if (text === null) {
        end(true);
      } else {
        handle.replace(text);
        endSteps();
      }
    });
    events.addEventListener("step", () => {
      close(false);
      open();
      endSteps();
    });
    events.addEventListener("tool", (e) => step(e.data));
    events.addEventListener("done", () => end(false));
    // It also fires when the connection fails or closes early.
    events.addEventListener("error", () => end(true));
  };
  document.body.addEventListener("htmx:load", (event) => {
    const elt = event.detail.elt;
    const found = elt.matches?.("[data-lg-stream]")
      ? [elt]
      : Array.from(elt.querySelectorAll?.("[data-lg-stream]") ?? []);
    found.forEach(read);
  });

  // The older turns take the place of their button, above the reader.
  document.body.addEventListener("htmx:beforeSwap", (event) => {
    if (event.detail.target?.classList?.contains("older")) {
      anchor = pin();
    }
  });
  document.body.addEventListener("htmx:afterSettle", () => {
    keepUp();
    more();
  });

  // Markdown, fonts and pictures change the height of the thread with no
  // change to its nodes, so a change of size keeps the place too.
  // A thread that shows again checks whether it fills its pane.
  new ResizeObserver(() => {
    keepUp();
    more();
  }).observe(thread);

  // Each piece of text changes the thread. Text hides the status. A model
  // call that starts again, after a tool, clears the text, so the
  // status shows again.
  new MutationObserver(() => {
    show();
    keepUp();
  }).observe(scroller, { childList: true, subtree: true, characterData: true });

  toBottom();
  more();
  box.focus();
})();
