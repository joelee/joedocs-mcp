// JoeDocs document page: keeps the latest revision of a document live
// (JD-65 D-07). Loaded with `defer`, only on a document's latest revision,
// whose page wrapper carries `data-live` (the stream) and `data-revision`.
//
// `GET /admin/documents/{id}/stream?revision=<n>` sends `event: revision`
// with the document's new revision when it changes, and `event: gone` when
// it is archived. The page then fetches its own address again and swaps the
// wrapper's content in place, keeping the page's scroll position and the
// right panel's (JD-156 AMD01-01). A swap waits while a dialog or a menu is
// open, or text in the page is selected; the check is made again when the
// reply arrives (JD-66 MED-02). A fetch that fails is tried again, with
// growing pauses (MED-01). The stream is closed
// while the tab is hidden and opened again when it is shown, from the
// revision the page holds, so a change in between is sent at once; a stream
// refused on opening is followed by one fetch of the page, which says
// whether the document is gone or the session ended (MED-05). A page's
// first Mermaid diagram needs a reload, for Pele and its content policy
// (MED-03): the page asks for it, and the person reloads (JD-148
// AMD02-D-04).
"use strict";

(() => {
  const page = () => document.querySelector("[data-doc-page][data-live]");
  if (!page()) {
    return;
  }
  const streamPath = page().dataset.live;

  // As the Board's (board.js): the first retry, the longest pause, and how
  // long a fetch may take before it counts as failed.
  const RETRY_FIRST_MS = 2000;
  const RETRY_MAX_MS = 30000;
  const FETCH_TIMEOUT_MS = 10000;

  let source = null;
  let ended = false;
  // A fetch of the page is on its way.
  let busy = false;
  // An update is owed: a change was announced and not yet shown.
  let pending = false;
  let retryDelay = 0;
  let retryTimer = null;
  let reopenDelay = 0;
  let reopenTimer = null;

  const announce = (text) => {
    const region = document.getElementById("live-region");
    if (region) {
      region.textContent = text;
    }
  };

  // Shown once, at the top of the page, when the page stops updating.
  const stop = (text) => {
    ended = true;
    pending = false;
    close();
    clearTimeout(retryTimer);
    clearTimeout(reopenTimer);
    const wrapper = page();
    if (wrapper && !wrapper.querySelector("[data-live-notice]")) {
      const note = document.createElement("p");
      note.className = "notice";
      note.setAttribute("role", "status");
      note.dataset.liveNotice = "";
      note.textContent = text;
      wrapper.prepend(note);
    }
    announce(text);
  };

  // Stops for good and shows a reload notice at the top of the page, its
  // Reload button taking focus when focus was lost (JD-148 AMD02-D-04).
  const reloadFor = (text) => {
    ended = true;
    pending = false;
    close();
    clearTimeout(retryTimer);
    clearTimeout(reopenTimer);
    const wrapper = page();
    const notice = window.JoeDocs?.reloadNotice(text);
    if (wrapper && notice && !wrapper.querySelector("[data-reload-notice]")) {
      wrapper.prepend(notice);
      if (!document.activeElement || document.activeElement === document.body) {
        notice.querySelector("[data-reload]")?.focus({ preventScroll: true });
      }
    }
    announce(text);
  };

  // Something the reader is doing that a swap would undo.
  const inTheWay = () => {
    const wrapper = page();
    if (!wrapper) {
      return false;
    }
    // The Actions menu (a popover in the page) or any open dialog: the
    // Convert, Move and Archive dialogs, and the diagram viewer, which
    // app.js puts at the end of the body (JD-84 amendment 01).
    if (wrapper.querySelector(":popover-open") || document.querySelector("dialog[open]")) {
      return true;
    }
    const selection = window.getSelection();
    return Boolean(
      selection && !selection.isCollapsed && selection.anchorNode && wrapper.contains(selection.anchorNode),
    );
  };

  // The boxes of the page that scroll on their own: the right panel and its
  // Revisions list (JD-156 AMD01-01).
  const SCROLLERS = [".doc-side", ".doc-side .revisions"];

  // How far `el` is from the visible part of `box`: 0 when it is in sight,
  // else how much to add to the box's scroll position to show it.
  const outOfSight = (el, box) => {
    const at = el.getBoundingClientRect();
    const seen = box.getBoundingClientRect();
    if (at.top < seen.top) {
      return at.top - seen.top;
    }
    return Math.max(0, at.bottom - seen.bottom);
  };

  // Swaps the fetched page in when it is newer than the one shown, and says
  // so; an equal or older one changes nothing.
  const swap = (html) => {
    const next = new DOMParser().parseFromString(html, "text/html");
    const fresh = next.querySelector("[data-doc-page]");
    const wrapper = page();
    if (!fresh || !wrapper) {
      return;
    }
    if (Number(fresh.dataset.revision || 0) <= Number(wrapper.dataset.revision || 0)) {
      return;
    }
    // The page's first Mermaid diagram (JD-66 MED-03): Pele and the
    // content policy that lets it style its drawing come only with a whole
    // page, so the page stops updating and asks for a reload, which the
    // person makes (JD-148 AMD02-D-04: a reload by itself would count as
    // their use of the session). A page that had a diagram when it opened
    // has both, and swaps.
    if (typeof pele === "undefined" && fresh.querySelector(".diagram.mermaid")) {
      reloadFor("A diagram was added: reload to show it.");
      return;
    }
    const y = window.scrollY;
    const active = document.activeElement;
    const activeHref = active instanceof HTMLAnchorElement ? active.getAttribute("href") : null;
    // Where each scrolling box is, and whether the focused link was in sight
    // in it: one the reader scrolled away from does not pull the box back.
    const places = SCROLLERS.map((selector) => {
      const box = wrapper.querySelector(selector);
      return {
        selector,
        top: box?.scrollTop || 0,
        kept: Boolean(activeHref && box?.contains(active) && Math.abs(outOfSight(active, box)) < 1),
      };
    });
    const inPanel = Boolean(active?.closest(".doc-side"));
    wrapper.replaceChildren(...fresh.childNodes);
    for (const name of ["revision", "live"]) {
      if (fresh.dataset[name] === undefined) {
        delete wrapper.dataset[name];
      } else {
        wrapper.dataset[name] = fresh.dataset[name];
      }
    }
    document.title = next.title || document.title;
    // htmx wires up the new content's own `hx-` markup (the star toggle),
    // as it does for content it swaps in itself.
    if (typeof htmx !== "undefined") {
      htmx.process(wrapper);
    }
    window.scrollTo(0, y);
    // app.js draws diagrams, sets up sorting and the Files panel's folds;
    // answers.js takes the parts that stand outside the wrapper.
    wrapper.dispatchEvent(new CustomEvent("joedocs:swapped", { bubbles: true, detail: { page: next } }));
    // After the folds, which change the panel's height; the browser keeps a
    // position past a shorter box's end at its end.
    for (const place of places) {
      const box = wrapper.querySelector(place.selector);
      if (box) {
        box.scrollTop = place.top;
      }
    }
    if (activeHref) {
      // The panel's own link, when the focus was in the panel: the text can
      // link to the same address.
      const same = [...wrapper.querySelectorAll("a[href]")].filter((a) => a.getAttribute("href") === activeHref);
      const again = same.find((a) => Boolean(a.closest(".doc-side")) === inPanel) || same[0];
      again?.focus({ preventScroll: true });
      // The inner box first: scrolling it moves the link in the outer one.
      for (const place of [...places].reverse()) {
        const box = place.kept && again?.closest(place.selector);
        if (box) {
          box.scrollTop += outOfSight(again, box);
        }
      }
    }
    announce(`Updated to revision ${wrapper.dataset.revision}`);
  };

  const loginPage = (res) => res.redirected && new URL(res.url).pathname === "/admin/login";

  // Fetches the page and swaps it in. Resolves `false` when the fetch
  // failed (an error reply, no reply in time, the network), `true`
  // otherwise; a sign-in redirect, `404` or `409` stops the page.
  const fetchPage = () => {
    busy = true;
    const controller = new AbortController();
    const timeout = setTimeout(() => controller.abort(), FETCH_TIMEOUT_MS);
    // Always the script's own reload, never the reader's: it does not keep
    // the session from its idle limit (JD-148 AMD01-REQ-03).
    return fetch(location.href, {
      credentials: "same-origin",
      signal: controller.signal,
      headers: { "X-JoeDocs-Refresh": "auto" },
    })
      .then((res) => {
        if (loginPage(res)) {
          stop("Signed out: reload to sign in.");
          return null;
        }
        if (res.status === 404 || res.status === 409) {
          stop("This document was archived or this file moved: it no longer updates.");
          return null;
        }
        if (!res.ok) {
          throw new Error(`HTTP ${res.status}`);
        }
        return res.text();
      })
      .then((html) => {
        if (html === null || ended) {
          return true;
        }
        // The reader may have opened something, or left the tab, while the
        // reply was on its way: nothing changes, and the update stays owed.
        if (document.hidden || inTheWay()) {
          pending = true;
          return true;
        }
        swap(html);
        return true;
      })
      .catch(() => false)
      .finally(() => {
        clearTimeout(timeout);
        busy = false;
      });
  };

  const retryLater = () => {
    pending = true;
    retryDelay = retryDelay ? Math.min(retryDelay * 2, RETRY_MAX_MS) : RETRY_FIRST_MS;
    clearTimeout(retryTimer);
    retryTimer = setTimeout(() => {
      retryTimer = null;
      update();
    }, retryDelay);
  };

  // Brings the page up to date, or leaves the update owed while a fetch is
  // on its way, a retry waits, the tab is hidden or the reader is busy.
  function update() {
    if (ended) {
      return;
    }
    if (busy || retryTimer || document.hidden || inTheWay()) {
      pending = true;
      return;
    }
    pending = false;
    fetchPage().then((fetched) => {
      if (ended) {
        return;
      }
      if (fetched) {
        retryDelay = 0;
      } else {
        retryLater();
      }
    });
  }

  // An owed update goes ahead once the way is clear.
  setInterval(() => {
    if (pending && !busy && !retryTimer && !document.hidden && !inTheWay()) {
      update();
    }
  }, 1000);

  function close() {
    if (source) {
      source.close();
      source = null;
    }
  }

  const reopenLater = () => {
    reopenDelay = reopenDelay ? Math.min(reopenDelay * 2, RETRY_MAX_MS) : RETRY_FIRST_MS;
    clearTimeout(reopenTimer);
    reopenTimer = setTimeout(() => {
      reopenTimer = null;
      open();
    }, reopenDelay);
  };

  // The stream was refused on opening (archived, signed out, too many open
  // pages, the server away): the page itself says which (D-04). A page that
  // still loads catches up, and the stream is opened again after a pause.
  const diagnose = () => {
    if (ended) {
      return;
    }
    if (busy) {
      reopenLater();
      return;
    }
    fetchPage().then(() => {
      if (!ended) {
        reopenLater();
      }
    });
  };

  function open() {
    if (ended || source || document.hidden) {
      return;
    }
    const revision = page()?.dataset.revision || "0";
    source = new EventSource(`${streamPath}?revision=${encodeURIComponent(revision)}`);
    source.addEventListener("open", () => {
      reopenDelay = 0;
    });
    source.addEventListener("revision", (event) => {
      if (Number(event.data) > Number(page()?.dataset.revision || 0)) {
        update();
      }
    });
    source.addEventListener("gone", () => {
      stop("This document was archived: it no longer updates.");
    });
    source.addEventListener("expired", () => {
      stop("Signed out: reload to sign in.");
    });
    // A dropped connection the browser retries by itself; a refusal closes
    // the stream, and the page is asked why.
    source.addEventListener("error", () => {
      if (source?.readyState === EventSource.CLOSED) {
        close();
        diagnose();
      }
    });
  }

  document.addEventListener("visibilitychange", () => {
    if (document.hidden) {
      close();
    } else {
      open();
      // An update owed while hidden is fetched at once, a waiting retry
      // included (D-02).
      if (pending) {
        clearTimeout(retryTimer);
        retryTimer = null;
        update();
      }
    }
  });
  open();
})();
