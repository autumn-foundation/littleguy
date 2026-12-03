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

  // The chat: the news poll says whether the tab is hidden. A hidden tab
  // gets the news, but the owner has not seen it yet.
  document.body.addEventListener("htmx:configRequest", (event) => {
    if (event.detail.elt.id === "news") {
      event.detail.parameters.hidden = document.hidden ? "1" : "0";
    }
  });
  // When the tab shows again, the poll runs at once and marks the news
  // seen.
  document.addEventListener("visibilitychange", () => {
    const news = document.getElementById("news");
    if (!document.hidden && news) {
      htmx.trigger(news, "lg-visible");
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
    });
  }
  document.body.addEventListener("htmx:load", (event) => {
    const fresh = Number(event.detail.elt.dataset?.fresh ?? "0");
    if (event.detail.elt.id !== "news" || fresh === 0) {
      return;
    }
    document.querySelector("#thread > .empty")?.remove();
    if (document.hidden && canNotify && Notification.permission === "granted") {
      new Notification("littleguy", { body: `${fresh} new from littleguy` });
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
  // who scrolls up to read keeps the place.
  let follow = true;
  scroller.addEventListener("scroll", () => {
    const gap = scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight;
    follow = gap < 48;
  });
  const toBottom = () => {
    scroller.scrollTop = scroller.scrollHeight;
  };
  const keepUp = () => {
    if (follow) {
      toBottom();
    }
  };

  // The box grows with its text, up to the height that the CSS allows.
  const fit = () => {
    box.style.height = "auto";
    box.style.height = `${box.scrollHeight}px`;
  };

  // From the send until the answer settles, the chat is busy. The dots
  // show until the first text of the answer.
  let busy = false;
  const setBusy = (on) => {
    busy = on;
    send.disabled = on;
    thinking.classList.toggle("on", on);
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

  // htmx reads the form before this event, so the box can clear here. The
  // message is text, so it goes in with textContent and never as HTML.
  form.addEventListener("htmx:beforeRequest", () => {
    const message = document.createElement("div");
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
    toBottom();
  });

  // A send that fails gets no answer to wait for.
  form.addEventListener("htmx:responseError", () => setBusy(false));
  form.addEventListener("htmx:sendError", () => setBusy(false));

  // The calls that wait show as cards under the thread. An answer may
  // leave one, so the cards load again after each answer.
  const cards = () => {
    if (document.getElementById("pending")) {
      htmx.ajax("GET", "/chat/pending", { target: "#pending", swap: "outerHTML" });
    }
  };

  // The answer settles with its whole text, or fails.
  const settle = () => {
    setBusy(false);
    cards();
    keepUp();
    box.focus();
  };
  thread.addEventListener("markstream:done", settle);
  thread.addEventListener("markstream:error", settle);

  // Each piece of text changes the thread. Text hides the dots. A model
  // call that starts again, after a tool, clears the text, so the dots
  // show again.
  new MutationObserver(() => {
    const live = thread.querySelector('[data-markstream-state="streaming"]');
    if (live) {
      thinking.classList.toggle("on", busy && live.textContent.trim() === "");
    }
    keepUp();
  }).observe(scroller, { childList: true, subtree: true, characterData: true });

  toBottom();
  box.focus();
})();
