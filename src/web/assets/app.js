// JoeDocs admin web interface. Loaded with `defer` from the same origin;
// the Content-Security-Policy allows no inline script and no eval, so all
// behaviour is wired here with event listeners.
"use strict";

(() => {
  // Scripts run: features that only work with them (filters that apply as
  // they change) can hide what is there for browsers without them.
  document.documentElement.classList.add("js");

  // The page shows what its address says (JD-178). htmx marks the history
  // entries it makes and loads the page again on Back and Forward between
  // them, but only from the moment it listens. Pressed before that, on a
  // page still loading, they change nothing but the address: so the address
  // the page was loaded from is compared with the one it has now, here and
  // once htmx listens, and the page is loaded again when they differ.
  const catchUpWithAddress = () => {
    const loaded = performance.getEntriesByType("navigation")[0]?.name ?? "";
    if (!history.state?.htmx || !loaded.startsWith(`${location.origin}/`)) {
      return;
    }
    const { pathname, search } = new URL(loaded);
    if (pathname !== location.pathname || search !== location.search) {
      location.reload();
    }
  };
  catchUpWithAddress();
  document.addEventListener("htmx:after:process", (event) => {
    // The whole page is processed once, right after htmx starts to listen;
    // later it is the part a request replaced, when the addresses may differ.
    if (event.target === document.body) {
      catchUpWithAddress();
    }
  });

  const THEME_KEY = "joedocs-theme";
  const WIDTH_KEY = "joedocs-width";
  const MENU_KEY = "joedocs-menu";
  // Whether buttons open dialogs by themselves (invoker commands).
  const NATIVE_COMMANDS = "command" in HTMLButtonElement.prototype;

  // A dialog the server sends open (a form it refused, with its message)
  // becomes a modal one, as its button opens it: focus moves into it, the
  // page behind is inert, and Escape cancels (JD-89).
  for (const dialog of document.querySelectorAll("dialog[open]")) {
    dialog.close();
    dialog.showModal();
  }

  // localStorage holds the theme choice and the remembered Board and
  // Documents views; sessionStorage holds the Files panel's folds (below).
  // Either can be unavailable (private windows, blocked storage); the page
  // works anyway, and nothing is remembered.
  const storedTheme = () => {
    try {
      return localStorage.getItem(THEME_KEY);
    } catch {
      return null;
    }
  };

  const applyTheme = (theme) => {
    if (theme === "light" || theme === "dark") {
      document.documentElement.dataset.theme = theme;
    } else {
      delete document.documentElement.dataset.theme;
    }
  };

  // The width choice (JD-103): "full" fills the window beside the menu;
  // anything else is the fixed width. Kept in the browser as the theme is.
  const storedWidth = () => {
    try {
      return localStorage.getItem(WIDTH_KEY);
    } catch {
      return null;
    }
  };

  const applyWidth = (width) => {
    const full = width === "full";
    if (full) {
      document.documentElement.dataset.width = "full";
    } else {
      delete document.documentElement.dataset.width;
    }
    for (const button of document.querySelectorAll("[data-width-toggle]")) {
      button.setAttribute("aria-pressed", String(full));
    }
  };

  // The menu choice (JD-108): "collapsed" folds the side menu to its
  // icons on the wide layout; anything else shows it whole. Kept in the
  // browser as the width is, on <html>, which htmx's history swaps keep;
  // the button's state is set again after each swap.
  const storedMenu = () => {
    try {
      return localStorage.getItem(MENU_KEY);
    } catch {
      return null;
    }
  };

  const syncMenuButtons = () => {
    const collapsed = document.documentElement.dataset.menu === "collapsed";
    const label = collapsed ? "Expand the menu" : "Collapse the menu";
    for (const button of document.querySelectorAll("[data-menu-toggle]")) {
      button.setAttribute("aria-expanded", String(!collapsed));
      button.setAttribute("aria-label", label);
      button.title = label;
    }
  };

  const applyMenu = (menu) => {
    if (menu === "collapsed") {
      document.documentElement.dataset.menu = "collapsed";
    } else {
      delete document.documentElement.dataset.menu;
    }
    syncMenuButtons();
  };

  // A document's text stops at admin.web_text_width characters (JD-103):
  // the server gives the number, and the style sheet uses it as
  // --text-width (an inline style attribute would break the CSP). It runs
  // at start and again on a live update's new text (JD-118), which comes
  // without the property.
  const applyTextWidth = (root) => {
    const texts = [...root.querySelectorAll("[data-text-width]")];
    if (root instanceof Element && root.matches("[data-text-width]")) {
      texts.push(root);
    }
    for (const text of texts) {
      const width = Number(text.dataset.textWidth);
      if (width > 0) {
        text.style.setProperty("--text-width", `${width}ch`);
      }
    }
  };
  applyTextWidth(document);

  // Relative times (`<time data-ago>`, its full time as its title): the
  // Board's cards and the link map's (JD-122 D-11). board.js, loaded
  // before this script, calls it through `window.JoeDocs` for what it
  // swaps in; this script fills the page at start and after a live update.
  const ago = new Intl.RelativeTimeFormat(undefined, { numeric: "auto", style: "short" });
  const fillAgo = (root) => {
    const now = Date.now();
    for (const el of root.querySelectorAll("time[data-ago]")) {
      const then = Date.parse(el.getAttribute("datetime"));
      if (Number.isNaN(then)) {
        continue;
      }
      const s = Math.round((then - now) / 1000);
      const abs = Math.abs(s);
      el.textContent =
        abs < 60 ? ago.format(s, "second")
        : abs < 3600 ? ago.format(Math.round(s / 60), "minute")
        : abs < 86400 ? ago.format(Math.round(s / 3600), "hour")
        : abs < 86400 * 30 ? ago.format(Math.round(s / 86400), "day")
        : abs < 86400 * 365 ? ago.format(Math.round(s / (86400 * 30)), "month")
        : ago.format(Math.round(s / (86400 * 365)), "year");
    }
  };
  // The caption (JD-134): `JoeDocs.caption.show(text, options)` and
  // `JoeDocs.caption.hide()`, for scripted demos and, later, tutorials. Only
  // code in the page shows one (no server channel), and its text is always
  // text, never HTML. One element, made on the first show; nothing runs on
  // a page that never calls it. While shown it follows its element through
  // resizes, scrolls and DOM changes (the Board's live update), looking the
  // selector up again each time; a MutationObserver's callback runs before
  // a view transition takes its new picture, so the caption moves with the
  // cards. With `type` (ms a character, JD-136) its text appears one
  // character at a time, the box laid out at its full size from the start
  // (the rest of the text kept in it, unseen) and a screen reader given the
  // whole text once; under reduced motion it shows whole. `show` returns a
  // promise that resolves once the text is whole, or once a later `show`
  // or `hide` stops it. A `show` while a caption is shown fades the old
  // one out first, then shows the new one (JD-136 amendment 02), so the
  // two are never seen together; a `show` or `hide` during that fade-out
  // gives the waiting one up. An internal hook, not a stable interface.
  const caption = (() => {
    const PLACEMENTS = ["below", "above", "left", "right"];
    const GAP = 8; // from its element
    const EDGE = 8; // from the window's edges
    const BOTTOM = 24; // above the window's bottom, with no place given
    const FADE = 150; // ms, as .caption's transition in app.css
    const reduced = matchMedia("(prefers-reduced-motion: reduce)");
    let box = null;
    let place = {};
    let removal = 0;
    let observer = null;
    // The caption being typed: its next step's timer and its promise's
    // resolve, or null.
    let typing = null;
    // A `show` waiting for the caption shown to fade out: its token, with
    // the resolve of its promise, or null.
    let waiting = null;

    // Stops the typing, if any, and resolves its promise.
    const stopTyping = () => {
      if (typing) {
        clearTimeout(typing.timer);
        const { done } = typing;
        typing = null;
        done();
      }
    };

    // The options as given, checked: a TypeError for anything else, before
    // anything changes.
    const check = (text, options) => {
      if (typeof text !== "string") {
        throw new TypeError("JoeDocs.caption.show: the text must be a string");
      }
      if (options === undefined || options === null) {
        return {};
      }
      if (typeof options !== "object" || Array.isArray(options)) {
        throw new TypeError("JoeDocs.caption.show: options must be an object");
      }
      const { at, placement, x, y, type } = options;
      if (at !== undefined) {
        if (typeof at !== "string") {
          throw new TypeError("JoeDocs.caption.show: at must be a CSS selector");
        }
        try {
          document.querySelector(at);
        } catch {
          throw new TypeError(`JoeDocs.caption.show: "${at}" is not a CSS selector`);
        }
      }
      if (placement !== undefined && !PLACEMENTS.includes(placement)) {
        throw new TypeError(`JoeDocs.caption.show: placement must be one of ${PLACEMENTS.join(", ")}`);
      }
      for (const [name, value] of [["x", x], ["y", y]]) {
        if (value !== undefined && !(typeof value === "number" && value >= 0 && value <= 1)) {
          throw new TypeError(`JoeDocs.caption.show: ${name} must be a number from 0 to 1`);
        }
      }
      if (type !== undefined && !(Number.isInteger(type) && type >= 1 && type <= 1000)) {
        throw new TypeError("JoeDocs.caption.show: type must be a whole number of milliseconds from 1 to 1000");
      }
      return { at, placement: placement ?? "below", x, y, type };
    };

    const clamp = (value, low, high) => Math.max(low, Math.min(value, Math.max(low, high)));

    // Puts the caption where its options say, inside the window.
    const position = () => {
      if (!box || !box.isConnected) {
        return;
      }
      const vw = document.documentElement.clientWidth;
      const vh = document.documentElement.clientHeight;
      const { width, height } = box.getBoundingClientRect();
      const anchor = place.at ? document.querySelector(place.at) : null;
      let left;
      let top;
      if (anchor) {
        const r = anchor.getBoundingClientRect();
        const midX = r.left + r.width / 2 - width / 2;
        const midY = r.top + r.height / 2 - height / 2;
        [left, top] = {
          below: [midX, r.bottom + GAP],
          above: [midX, r.top - GAP - height],
          left: [r.left - GAP - width, midY],
          right: [r.right + GAP, midY],
        }[place.placement];
      } else if (!place.at && (place.x !== undefined || place.y !== undefined)) {
        left = (place.x ?? 0.5) * vw - width / 2;
        top = (place.y ?? 0.5) * vh - height / 2;
      } else {
        left = (vw - width) / 2;
        top = vh - BOTTOM - height;
      }
      box.style.left = `${clamp(left, EDGE, vw - EDGE - width)}px`;
      box.style.top = `${clamp(top, EDGE, vh - EDGE - height)}px`;
    };

    const follow = () => {
      if (observer) {
        return;
      }
      window.addEventListener("resize", position);
      window.addEventListener("scroll", position, { capture: true, passive: true });
      observer = new MutationObserver((records) => {
        if (records.some((record) => !box.contains(record.target))) {
          position();
        }
      });
      observer.observe(document.body, { childList: true, subtree: true });
    };

    const unfollow = () => {
      window.removeEventListener("resize", position);
      window.removeEventListener("scroll", position, { capture: true });
      observer?.disconnect();
      observer = null;
    };

    // Puts the text in the box: whole, or, typed, the whole text for
    // screen readers and, hidden from them, the letters shown so far and
    // the rest, kept in the box but unseen so it has its full size at once.
    // Returns the function that shows the first `n` letters.
    const fill = (text, typed) => {
      if (!typed) {
        box.textContent = text;
        return null;
      }
      const letters = Array.from(text);
      const spoken = document.createElement("span");
      spoken.className = "visually-hidden";
      spoken.textContent = text;
      const shown = document.createElement("span");
      shown.setAttribute("aria-hidden", "true");
      const rest = document.createElement("span");
      rest.className = "caption-rest";
      rest.setAttribute("aria-hidden", "true");
      box.replaceChildren(spoken, shown, rest);
      return (n) => {
        shown.textContent = letters.slice(0, n).join("");
        rest.textContent = letters.slice(n).join("");
      };
    };

    // Gives up the `show` waiting for a fade-out, if any, and resolves its
    // promise.
    const giveUpWaiting = () => {
      if (waiting) {
        const { done } = waiting;
        waiting = null;
        done();
      }
    };

    // Fades the caption shown out; resolves once its opacity is 0 (at once
    // when it is not seen), or after twice the fade at the latest.
    const fadeOut = () => {
      box.classList.remove("caption-on");
      // getAnimations brings the style up to date, so the fade has begun.
      const fades = box
        .getAnimations()
        .filter((a) => a instanceof CSSTransition && a.transitionProperty === "opacity")
        .map((a) => a.finished.catch(() => {}));
      return Promise.race([
        Promise.all(fades),
        new Promise((done) => setTimeout(done, FADE * 2)),
      ]);
    };

    // Puts `text` in the caption at its place and fades it in, typed or
    // whole; returns the promise `show` gives.
    const put = (text, checked) => {
      if (!box) {
        box = document.createElement("div");
        box.className = "caption";
        box.setAttribute("role", "status");
        box.setAttribute("aria-live", "polite");
      }
      const fresh = !box.isConnected;
      if (fresh) {
        document.body.append(box);
      }
      const length = Array.from(text).length;
      const typed = checked.type !== undefined && !reduced.matches && length > 1;
      const reveal = fill(text, typed);
      reveal?.(1);
      place = checked;
      position();
      follow();
      if (fresh) {
        // Shown at its place first, then faded in.
        box.getBoundingClientRect();
      }
      box.classList.add("caption-on");
      if (!reveal) {
        return Promise.resolve();
      }
      // One letter more every `type` ms from the first, counted from the
      // start so a late timer does not slow it down.
      return new Promise((done) => {
        const started = performance.now();
        typing = { timer: 0, done };
        const step = () => {
          const elapsed = performance.now() - started;
          const n = Math.min(length, 1 + Math.floor(elapsed / checked.type));
          reveal(n);
          if (n >= length) {
            typing = null;
            done();
            return;
          }
          typing.timer = setTimeout(step, checked.type - (elapsed % checked.type));
        };
        typing.timer = setTimeout(step, checked.type);
      });
    };

    const show = (text, options) => {
      const checked = check(text, options);
      stopTyping();
      giveUpWaiting();
      clearTimeout(removal);
      if (box && box.isConnected && !reduced.matches) {
        // The old caption goes first; only the latest `show` then appears.
        return new Promise((done) => {
          const token = { done };
          waiting = token;
          fadeOut().then(() => {
            if (waiting === token) {
              waiting = null;
              put(text, checked).then(done);
            }
          });
        });
      }
      return put(text, checked);
    };

    const hide = () => {
      stopTyping();
      giveUpWaiting();
      if (!box || !box.isConnected) {
        return;
      }
      unfollow();
      box.classList.remove("caption-on");
      clearTimeout(removal);
      const gone = box;
      removal = setTimeout(() => gone.remove(), reduced.matches ? 0 : FADE);
    };

    return Object.freeze({ show, hide });
  })();

  // A reload notice for a page that has stopped updating by itself (JD-148
  // AMD02-D-04): what happened, and a Reload button (`data-reload`, handled
  // below as the server's reload notice is). No page reloads itself: a
  // reload could not say it was automatic, so it would count as the
  // person's use of the session; their click does.
  const reloadNotice = (text) => {
    const notice = document.createElement("div");
    notice.className = "notice warn";
    notice.dataset.reloadNotice = "";
    const said = document.createElement("p");
    said.textContent = text;
    const button = document.createElement("button");
    button.type = "button";
    button.dataset.reload = "";
    button.textContent = "Reload";
    const holder = document.createElement("p");
    holder.append(button);
    notice.append(said, holder);
    return notice;
  };

  window.JoeDocs = Object.freeze({ ...window.JoeDocs, fillAgo, caption, reloadNotice });
  fillAgo(document);

  // The print page (JD-84) is always light and its own width: neither
  // choice is applied.
  if (!document.documentElement.hasAttribute("data-print")) {
    applyTheme(storedTheme());
    applyWidth(storedWidth());
    applyMenu(storedMenu());
    // Folding moves only once the page shows as chosen.
    requestAnimationFrame(() =>
      requestAnimationFrame(() => document.documentElement.classList.add("menu-ready")),
    );
  }
  document.addEventListener("htmx:after:swap", syncMenuButtons);
  document.addEventListener("click", (event) => {
    if (event.target instanceof Element && event.target.closest("[data-print-button]")) {
      window.print();
    }
  });

  // The navigation is open in the page, so it shows without this script;
  // on a narrow screen it folds behind the top bar's "JoeDocs menu" button
  // (JD-103), and opens again when the screen is wide enough to show it
  // beside the page. Both are looked up each time: Back and Forward between
  // pages htmx added to the history swap in a new body, with a new
  // navigation.
  const narrow = matchMedia("(max-width: 720px)");
  const navParts = () => {
    const menu = document.querySelector(".nav-menu");
    const button = document.querySelector("[data-nav-button]");
    return menu instanceof HTMLDetailsElement ? { menu, button } : null;
  };
  // Open on a narrow screen, the menu is a panel fixed under the top bar
  // (JD-111): --nav-top is the bar's bottom edge, which changes with the
  // window's width (the search box wraps).
  const placeNav = () => {
    const bar = document.querySelector(".topbar");
    if (bar && narrow.matches) {
      const bottom = Math.max(0, Math.round(bar.getBoundingClientRect().bottom));
      document.documentElement.style.setProperty("--nav-top", `${bottom}px`);
    }
  };
  const setNav = (open) => {
    const parts = navParts();
    if (parts) {
      if (open) {
        placeNav();
      }
      parts.menu.open = open;
      parts.button?.setAttribute("aria-expanded", String(open && narrow.matches));
    }
  };
  const fitNav = () => setNav(!narrow.matches);
  const toggleNav = () => setNav(!navParts()?.menu.open);
  // Escape closes the open menu on a narrow screen and returns focus to its
  // button, while focus is on the button or in the menu.
  document.addEventListener("keydown", (event) => {
    const parts = navParts();
    if (event.key !== "Escape" || event.defaultPrevented || !narrow.matches || !parts?.menu.open) {
      return;
    }
    const at = document.activeElement;
    if (at && (parts.menu.contains(at) || at === parts.button)) {
      event.preventDefault();
      setNav(false);
      parts.button?.focus();
    }
  });
  // A tap or click outside the open menu closes it (JD-111). Outside the
  // top bar it does nothing else, so a tap meant to close the menu never
  // follows a link behind it; in the top bar it goes on to its control.
  // A choice in the menu closes it too.
  document.addEventListener(
    "click",
    (event) => {
      const parts = navParts();
      const target = event.target instanceof Element ? event.target : null;
      if (!target || !narrow.matches || !parts?.menu.open) {
        return;
      }
      if (target.closest(".sidenav")) {
        if (target.closest("a[href]")) {
          setNav(false);
        }
        return;
      }
      if (target.closest("[data-nav-button]")) {
        return;
      }
      setNav(false);
      if (!target.closest(".topbar")) {
        event.preventDefault();
        event.stopPropagation();
      }
    },
    true,
  );
  addEventListener("resize", () => {
    if (navParts()?.menu.open) {
      placeNav();
    }
  });
  fitNav();
  narrow.addEventListener("change", fitNav);

  // The back-to-top button (layout.html) shows once the page has scrolled
  // more than one window height. It is looked up each time, as the
  // navigation is: Back and Forward swap in a new body.
  const reduceMotion = matchMedia("(prefers-reduced-motion: reduce)");
  let toTopQueued = false;
  const fitToTop = () => {
    toTopQueued = false;
    const button = document.querySelector("[data-to-top]");
    if (button instanceof HTMLElement) {
      button.hidden = window.scrollY <= window.innerHeight;
    }
  };
  const queueToTop = () => {
    if (!toTopQueued) {
      toTopQueued = true;
      requestAnimationFrame(fitToTop);
    }
  };
  addEventListener("scroll", queueToTop, { passive: true });
  addEventListener("resize", queueToTop, { passive: true });
  fitToTop();

  // Back to the top, with focus on the content as the skip link gives it.
  const toTop = () => {
    scrollTo({ top: 0, behavior: reduceMotion.matches ? "auto" : "smooth" });
    document.getElementById("main")?.focus({ preventScroll: true });
  };

  // The document page's side panel (JD-84 REQ-10): each section folds by
  // its heading, and Expand all and Collapse all act on every one. Their
  // states are kept for the viewer across documents (localStorage,
  // `joedocs-doc-panel`, `{ "<section>": true | false }`).
  const PANEL_KEY = "joedocs-doc-panel";
  const readPanel = () => {
    try {
      const folds = JSON.parse(localStorage.getItem(PANEL_KEY) || "{}");
      return folds && typeof folds === "object" ? folds : {};
    } catch {
      return {};
    }
  };
  const savePanel = () => {
    const folds = readPanel();
    for (const fold of document.querySelectorAll("details[data-fold]")) {
      folds[fold.dataset.fold] = fold.open;
    }
    try {
      localStorage.setItem(PANEL_KEY, JSON.stringify(folds));
    } catch {
      // Nothing is remembered.
    }
  };
  let restoringPanel = false;
  const setUpPanel = (root) => {
    const folds = readPanel();
    restoringPanel = true;
    for (const fold of root.querySelectorAll("details[data-fold]")) {
      const open = folds[fold.dataset.fold];
      if (typeof open === "boolean") {
        fold.open = open;
      }
    }
    // `toggle` events for these changes come later; they save nothing.
    setTimeout(() => {
      restoringPanel = false;
    });
  };
  document.addEventListener(
    "toggle",
    (event) => {
      if (!restoringPanel && event.target instanceof HTMLDetailsElement && event.target.dataset.fold) {
        savePanel();
      }
    },
    true,
  );
  document.addEventListener("click", (event) => {
    const button = event.target instanceof Element ? event.target.closest("[data-folds]") : null;
    if (!button) {
      return;
    }
    const open = button.dataset.folds === "open";
    for (const fold of document.querySelectorAll("details[data-fold]")) {
      fold.open = open;
    }
    savePanel();
    announce(open ? "Every section expanded" : "Every section collapsed");
  });

  // The Files panel of a multi-file document: each directory folds. What
  // was opened or closed is kept for the tab (sessionStorage), per
  // document, as `{ "<dir path>": true | false }`; a directory holding the
  // file shown is always open. Unavailable storage changes nothing.
  const filesKey = (panel) => `joedocs-files-${panel.dataset.files}`;
  const readFolds = (panel) => {
    try {
      const folds = JSON.parse(sessionStorage.getItem(filesKey(panel)) || "{}");
      return folds && typeof folds === "object" ? folds : {};
    } catch {
      return {};
    }
  };
  const setUpFiles = (root) => {
    for (const panel of root.querySelectorAll("[data-files]")) {
      const folds = readFolds(panel);
      for (const dir of panel.querySelectorAll("details[data-dir]")) {
        const open = folds[dir.dataset.dir];
        if (typeof open === "boolean" && !dir.hasAttribute("data-holds-current")) {
          dir.open = open;
        }
      }
    }
  };
  // `toggle` does not bubble, so it is caught on the way down.
  document.addEventListener(
    "toggle",
    (event) => {
      const dir = event.target instanceof HTMLDetailsElement ? event.target : null;
      const panel = dir?.dataset.dir !== undefined ? dir.closest("[data-files]") : null;
      if (!panel) {
        return;
      }
      const folds = readFolds(panel);
      folds[dir.dataset.dir] = dir.open;
      try {
        sessionStorage.setItem(filesKey(panel), JSON.stringify(folds));
      } catch {
        // Kept for this page only.
      }
    },
    true,
  );

  // Remembered views: the Board and Documents keep their last filters and
  // order as a query string in localStorage (`joedocs-<view>-view`, or
  // `joedocs-<view>-view-<set ID>` under a project set), and
  // the menu links marked `data-remember` lead back to it. An address with
  // a query shows what it says; a bare one shows the defaults. "Reset
  // view" (Board) and "Reset filters" (Documents) forget the view. A view
  // is remembered only from a page with its filter form (`form`), so an
  // error page at the same address, such as a 400 refusal, leaves the
  // remembered view alone (JD-74). A view's `personal` keys belong to a
  // signed-in user (Documents' "Only starred", JD-84): they are saved only
  // from a form that has their control, and a menu link restores them only
  // when it is marked `data-stars`, so an admin token's session sharing the
  // browser is never led to an address it would be refused.
  const VIEWS = {
    board: {
      path: "/admin/board",
      form: "form[data-board-filters]",
      keys: ["project", "type", "status", "attention", "starred", "group", "sort", "dir", "collapse", "filters"],
      personal: ["starred"],
    },
    documents: {
      path: "/admin/documents",
      form: "#documents-filters",
      keys: ["project", "type", "status", "filters", "starred", "sort", "dir", "limit"],
      personal: ["starred"],
    },
  };
  // Each project set keeps its own views (JD-100 REQ-19): the key carries
  // the set's ID from the page's token (`<id>.<fingerprint>`, never its
  // name), so a view never crosses sets and editing a set's projects keeps
  // its view. All Projects, a user with no sets and an admin token's
  // session keep the key from before sets, so no view is lost.
  const setId = (document.querySelector("main")?.dataset.projectSet || "all").split(".")[0];
  const viewKey = (view) => (setId === "all" ? `joedocs-${view}-view` : `joedocs-${view}-view-${setId}`);
  const storedView = (view) => {
    try {
      return localStorage.getItem(viewKey(view)) || "";
    } catch {
      return "";
    }
  };
  // The view's own keys of a query string, without empty values, copied
  // as written: a comma-separated list (`status=draft,done`, JD-71) keeps
  // its commas, which the server splits before decoding.
  // Without `personal`, the view's personal keys are left out too.
  const viewQuery = (view, search, personal = true) => {
    const skip = personal ? [] : VIEWS[view].personal || [];
    const out = [];
    for (const pair of search.replace(/^\?/, "").split("&")) {
      const at = pair.indexOf("=");
      if (at < 1 || at === pair.length - 1) {
        continue;
      }
      let key;
      try {
        key = decodeURIComponent(pair.slice(0, at).replace(/\+/g, " "));
      } catch {
        continue;
      }
      if (VIEWS[view].keys.includes(key) && !skip.includes(key)) {
        out.push(pair);
      }
    }
    return out.join("&");
  };
  // The address of a filter form marked `data-filter-address` (Documents,
  // JD-81): the filter parts' query (comma-separated lists, defaults left
  // out), with the order written as the page's column links write it:
  // nothing for the default order (the attribute, e.g. "updated desc"),
  // else `sort`, and `dir=desc` only when descending. `limit` comes from
  // the address, as the page size has no control.
  const filterAddress = (form) => {
    const [defaultSort, defaultDir] = (form.dataset.filterAddress || "").split(" ");
    const parts = [];
    let sort = defaultSort;
    let dir = defaultDir;
    for (const pair of form.joedocsFilters.query().split("&")) {
      const [key, value] = pair.split("=");
      if (key === "sort") {
        sort = decodeURIComponent(value);
      } else if (key === "dir") {
        dir = decodeURIComponent(value);
      } else if (pair) {
        parts.push(pair);
      }
    }
    if (sort !== defaultSort || dir !== defaultDir) {
      parts.push(`sort=${encodeURIComponent(sort)}`);
      if (dir === "desc") {
        parts.push("dir=desc");
      }
    }
    const limit = new URLSearchParams(location.search).get("limit");
    if (limit) {
      parts.push(`limit=${encodeURIComponent(limit)}`);
    }
    return parts.join("&");
  };
  // htmx sends such a form's address instead of its fields (repeated keys,
  // every default), so the address it pushes is the comma form.
  document.addEventListener("htmx:config:request", (event) => {
    const ctx = event.detail?.ctx;
    const form = ctx?.sourceElement;
    if (!(form instanceof HTMLFormElement) || !form.hasAttribute("data-filter-address") || !form.joedocsFilters) {
      return;
    }
    let query = filterAddress(form);
    // A request still due when an earlier search is only shown in Words is
    // for the empty box it was called up in (JD-164 AMD01-D-14).
    if (recalled?.box.form === form) {
      query = query.split("&").filter((pair) => !pair.startsWith("q=")).join("&");
    }
    const path = form.getAttribute("hx-get") || location.pathname;
    ctx.request.action = query ? `${path}?${query}` : path;
    ctx.request.body = new FormData();
  });
  // The filter parts change the form without a `change` event (a chip's x,
  // Clear all, a pill's All): such a form reloads its results then too.
  document.addEventListener("filters:changed", (event) => {
    const form = event.target;
    if (form instanceof HTMLFormElement && form.hasAttribute("data-filter-address")) {
      form.requestSubmit();
    }
  });
  // Whether this page's filter form for `view` has its personal controls.
  const personalHere = (view) => {
    const { form, personal = [] } = VIEWS[view];
    return personal.every((key) => document.querySelector(`${form} [name="${key}"]`));
  };
  const rememberLinks = () => {
    for (const link of document.querySelectorAll("a[data-remember]")) {
      const view = VIEWS[link.dataset.remember];
      if (view) {
        const query = viewQuery(link.dataset.remember, storedView(link.dataset.remember), link.hasAttribute("data-stars"));
        link.href = query ? `${view.path}?${query}` : view.path;
      }
    }
  };
  const saveView = (view, query) => {
    try {
      if (query) {
        localStorage.setItem(viewKey(view), query);
      } else {
        localStorage.removeItem(viewKey(view));
      }
    } catch {
      // Not remembered.
    }
    rememberLinks();
  };
  // A view's own page opened with a view in its address remembers it.
  for (const [view, { path, form }] of Object.entries(VIEWS)) {
    const own = location.pathname === path && document.querySelector(form);
    const query = own ? viewQuery(view, location.search, personalHere(view)) : "";
    if (query) {
      saveView(view, query);
    }
  }
  rememberLinks();
  // The Board's script says when its view changed (it has put it in the
  // address by then).
  document.addEventListener("joedocs:view-changed", (event) => {
    const view = event.detail?.view;
    if (VIEWS[view]) {
      saveView(view, viewQuery(view, location.search, personalHere(view)));
    }
  });

  const toggleTheme = () => {
    const current =
      document.documentElement.dataset.theme ||
      (matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light");
    const next = current === "dark" ? "light" : "dark";
    applyTheme(next);
    try {
      localStorage.setItem(THEME_KEY, next);
    } catch {
      // The choice lasts for this page only.
    }
  };

  // The Appearance tab (JD-108 amendment 01): choosing a theme shows it at
  // once, in its mode (a dark theme chosen on a light page switches to
  // dark, and the reverse, remembered as the top bar's button does), and
  // saves both choices with the form's own POST. A refused or failed save
  // puts the selects back as they were at the last save that succeeded,
  // and the mode as it was before the first change still unconfirmed, so a
  // switch made with the top bar's button between saves stays (amendments
  // 02 and 03). Saves go one after another in the order chosen; only the
  // latest one's answer is shown.
  const themeForm = {
    // Each form's state: the confirmed choice (at first the options the
    // server marked selected, then each save that succeeds, in order); the
    // mode to go back to (the stored mode, none when the system's
    // preference rules, and the theme shown), taken when a change starts
    // with no save in flight and replaced by each save that succeeds; and
    // the saves in flight.
    saved: new WeakMap(),
    latest: 0,
    queue: Promise.resolve(),
  };
  const themeChoice = (form, initial = false) => {
    const choice = {};
    for (const select of form.querySelectorAll("select[data-mode]")) {
      const option = initial
        ? [...select.options].find((o) => o.defaultSelected) ?? select.options[0]
        : select.selectedOptions[0];
      choice[select.dataset.mode] = option?.value ?? "";
    }
    return choice;
  };
  const showThemes = (form, choice) => {
    for (const select of form.querySelectorAll("select[data-mode]")) {
      const mode = select.dataset.mode;
      select.value = choice[mode];
      document.documentElement.dataset[mode] = choice[mode] || select.dataset.default;
    }
  };
  const setMode = (mode) => {
    applyTheme(mode);
    try {
      if (mode) {
        localStorage.setItem(THEME_KEY, mode);
      } else {
        localStorage.removeItem(THEME_KEY);
      }
    } catch {
      // The choice lasts for this page only.
    }
  };
  // The message of a refused save, from the page the server sends back.
  const refusal = async (response) => {
    try {
      const page = new DOMParser().parseFromString(await response.text(), "text/html");
      const message = page.querySelector(".notice.error[role=alert]")?.textContent?.trim();
      if (message) {
        return message;
      }
    } catch {
      // Fall through to the general message.
    }
    return "Your theme could not be saved; reload the page and try again.";
  };
  const saveTheme = async (select) => {
    const form = select.closest("form[data-theme-form]");
    const status = form.querySelector("[data-theme-status]");
    const error = form.querySelector("[data-theme-error]");
    const mode = select.dataset.mode;
    let state = themeForm.saved.get(form);
    if (!state) {
      state = { choice: themeChoice(form, true), pending: 0 };
      themeForm.saved.set(form, state);
    }
    if (state.pending === 0) {
      state.mode = storedTheme();
      state.shown = document.documentElement.dataset.theme;
    }
    state.pending += 1;
    const choice = themeChoice(form);
    showThemes(form, choice);
    setMode(mode);
    const label = select.selectedOptions[0]?.textContent ?? select.value;
    const sequence = ++themeForm.latest;
    status.textContent = "";
    error.hidden = true;
    const body = new URLSearchParams(new FormData(form));
    const send = async () => {
      try {
        const response = await fetch(form.action, {
          method: "POST",
          body,
          credentials: "same-origin",
        });
        const saved = response.ok && new URL(response.url).searchParams.has("saved_themes");
        return saved ? null : await refusal(response);
      } catch {
        return "Your theme could not be confirmed: the server did not answer. Reload the page to see the theme it has saved.";
      }
    };
    const sent = themeForm.queue.then(send);
    themeForm.queue = sent.then(
      () => undefined,
      () => undefined,
    );
    const message = await sent;
    state.pending -= 1;
    if (message === null) {
      Object.assign(state, { choice, mode, shown: mode });
    }
    if (sequence !== themeForm.latest) {
      return;
    }
    if (message === null) {
      status.textContent = `Saved your ${mode} theme: ${label}.`;
      return;
    }
    showThemes(form, state.choice);
    setMode(state.mode);
    applyTheme(state.shown);
    error.textContent = message;
    error.hidden = false;
  };
  document.addEventListener("change", (event) => {
    const select = event.target instanceof Element ? event.target : null;
    if (select?.matches("form[data-theme-form] select[data-mode]")) {
      saveTheme(select);
    }
  });

  const toggleWidth = () => {
    const next = document.documentElement.dataset.width === "full" ? "fixed" : "full";
    applyWidth(next);
    try {
      localStorage.setItem(WIDTH_KEY, next);
    } catch {
      // The choice lasts for this page only.
    }
  };

  const toggleMenu = () => {
    const next = document.documentElement.dataset.menu === "collapsed" ? "expanded" : "collapsed";
    applyMenu(next);
    try {
      localStorage.setItem(MENU_KEY, next);
    } catch {
      // The choice lasts for this page only.
    }
  };

  const announce = (text) => {
    const region = document.getElementById("live-region");
    if (region) {
      region.textContent = text;
    }
  };

  document.addEventListener("click", (event) => {
    const target = event.target instanceof Element ? event.target : null;
    if (!target) {
      return;
    }
    if (target.closest("[data-theme-toggle]")) {
      toggleTheme();
      return;
    }
    if (target.closest("[data-menu-toggle]")) {
      toggleMenu();
      return;
    }
    if (target.closest("[data-width-toggle]")) {
      toggleWidth();
      return;
    }
    if (target.closest("[data-nav-button]")) {
      toggleNav();
      return;
    }
    if (target.closest("[data-to-top]")) {
      toTop();
      return;
    }
    // The Filters toggle of a `data-filter-address` form (Documents) opens
    // or shuts the panel, as the Board's does: `filters=closed` in the form
    // and the address, with no new results.
    const panelToggle = target.closest("form[data-filter-address] [data-filter-toggle]");
    if (panelToggle) {
      const form = panelToggle.closest("form");
      const panel = form.querySelector("[data-filter-panel]");
      const open = panelToggle.getAttribute("aria-expanded") !== "true";
      panelToggle.setAttribute("aria-expanded", String(open));
      if (panel) {
        panel.hidden = !open;
      }
      const held = form.querySelector("input[data-filters-closed]");
      if (open) {
        held?.remove();
      } else if (!held) {
        const input = document.createElement("input");
        input.type = "hidden";
        input.name = "filters";
        input.value = "closed";
        input.dataset.filtersClosed = "";
        form.append(input);
      }
      if (form.joedocsFilters) {
        const query = filterAddress(form);
        history.replaceState(history.state, "", query ? `${location.pathname}?${query}` : location.pathname);
        document.dispatchEvent(new CustomEvent("joedocs:view-changed", { detail: { view: "documents" } }));
      }
      return;
    }
    const reset = target.closest("[data-reset-view]");
    if (reset && VIEWS[reset.dataset.resetView]) {
      saveView(reset.dataset.resetView, "");
      // A link goes to the bare page by itself.
      if (!(reset instanceof HTMLAnchorElement)) {
        location.assign(VIEWS[reset.dataset.resetView].path);
      }
      return;
    }
    const copy = target.closest("[data-copy]");
    if (copy) {
      const source = document.getElementById(copy.dataset.copy);
      if (source && navigator.clipboard) {
        navigator.clipboard.writeText(source.textContent.trim()).then(
          () => announce("Copied"),
          () => announce("Could not copy; select the text and copy it"),
        );
      }
      return;
    }
    // Dialogs open and close with the browser's own invoker commands
    // (`commandfor`, `command="show-modal"` and, on Cancel,
    // `command="close"`). Cancel is not a submit button, so Enter in a
    // field sends the form with its one submit button, and Escape cancels
    // (JD-89). This only closes a menu the opener sits in, and opens or
    // closes the dialog itself in a browser without invoker commands.
    const opener = target.closest("[commandfor][command=show-modal]");
    if (opener) {
      opener.closest("details")?.removeAttribute("open");
      const dialog = document.getElementById(opener.getAttribute("commandfor"));
      if (!NATIVE_COMMANDS && dialog instanceof HTMLDialogElement && !dialog.open) {
        dialog.showModal();
      }
    }
    const closer = target.closest("[commandfor][command=close]");
    if (closer && !NATIVE_COMMANDS) {
      const dialog = document.getElementById(closer.getAttribute("commandfor"));
      if (dialog instanceof HTMLDialogElement) {
        dialog.close();
      }
    }
  });

  // Popover menus (`[data-menu]`, JD-84): the button that opens one
  // (`popovertarget`) toggles it, and the browser closes it on a click
  // outside it or Escape and gives focus back. Here it opens below its
  // button, inside the window, with focus on its first item; the arrow
  // keys move between items (the project set choices, `menuitemradio`,
  // and the `/` switch, `menuitemcheckbox`, among them), and choosing one
  // closes it. A menu is `[data-menu]` with `popover`: the side menu's
  // choice is `data-menu="collapsed"` on <html> (JD-108), which must not
  // count as one, or these handlers take the arrow keys, Home and End
  // from the whole page (JD-113).
  const MENU = "[data-menu][popover]";
  // A question beside its button (`[data-confirm-pop]`, JD-156): placed
  // the same way, with focus on its button by the browser (`autofocus`).
  const CONFIRM_POP = "[data-confirm-pop][popover]";
  const MENU_ITEM = "[role=menuitem], [role=menuitemradio], [role=menuitemcheckbox]";
  const menuItems = (menu) => [...menu.querySelectorAll(MENU_ITEM)];
  const placeMenu = (menu) => {
    const opener = document.querySelector(`[popovertarget="${menu.id}"]`);
    if (!opener) {
      return;
    }
    const r = opener.getBoundingClientRect();
    const left = Math.max(8, Math.min(r.right - menu.offsetWidth, innerWidth - menu.offsetWidth - 8));
    const down = r.bottom + 6;
    const top =
      down + menu.offsetHeight > innerHeight - 8 ? Math.max(8, r.top - menu.offsetHeight - 6) : down;
    menu.style.left = `${left}px`;
    menu.style.top = `${top}px`;
  };
  document.addEventListener(
    "toggle",
    (event) => {
      const menu = event.target;
      if (menu instanceof HTMLElement && menu.matches(CONFIRM_POP)) {
        if (event.newState === "open") {
          placeMenu(menu);
          return;
        }
        // Escape gives focus back; a click elsewhere drops it on what holds
        // the button (the page, or `main`), unless it reached a control.
        const opener = document.querySelector(`[popovertarget="${menu.id}"]`);
        if (opener && document.activeElement?.contains(opener)) {
          opener.focus();
        }
        return;
      }
      if (!(menu instanceof HTMLElement) || !menu.matches(MENU)) {
        return;
      }
      if (event.newState === "open") {
        placeMenu(menu);
        menuItems(menu)[0]?.focus();
      }
    },
    true,
  );
  document.addEventListener("keydown", (event) => {
    const menu = event.target instanceof Element ? event.target.closest(MENU) : null;
    if (!menu || !["ArrowDown", "ArrowUp", "Home", "End"].includes(event.key)) {
      return;
    }
    const items = menuItems(menu);
    const at = items.indexOf(document.activeElement);
    const next = {
      ArrowDown: (at + 1) % items.length,
      ArrowUp: (at - 1 + items.length) % items.length,
      Home: 0,
      End: items.length - 1,
    }[event.key];
    event.preventDefault();
    items[next]?.focus();
  });
  document.addEventListener("click", (event) => {
    const item =
      event.target instanceof Element
        ? event.target.closest(`${MENU} :is(${MENU_ITEM})`)
        : null;
    item?.closest(MENU)?.hidePopover();
  });

  // The page a successful save lands on names the editor draft it is done
  // with (JD-141 amendment 01 D-02), and it is removed here.
  const doneMain = document.querySelector("main[data-draft-done]");
  const doneDraft = doneMain?.dataset.draftDone;
  // Only the draft this save's send marked goes, by its ID: one written
  // after the save (in another tab, or before this page was loaded again),
  // or marked by a later send that never arrived, stays (JD-141 AMD02-D-02,
  // AMD03-D-04).
  const doneSent = doneMain?.dataset.draftSent;
  if (doneDraft && doneSent) {
    try {
      const raw = localStorage.getItem(doneDraft);
      if (raw !== null && JSON.parse(raw)?.sent === doneSent) {
        localStorage.removeItem(doneDraft);
      }
    } catch {
      // Without storage there are no drafts; a value that is not JSON is
      // not a draft this page sent.
    }
  }

  // Signing out removes every editor draft kept in this browser (JD-141
  // D-12): `joedocs-draft:` keys, which `editor.js` writes; every list of
  // earlier searches (JD-164 AMD01-D-10): `joedocs-searches:` keys; and the
  // answers the server does not have yet (JD-179 D-13): `joedocs-answers:`
  // keys, which `answers.js` writes.
  document.addEventListener("submit", (event) => {
    const form = event.target;
    if (!(form instanceof HTMLFormElement) || form.getAttribute("action") !== "/admin/logout") {
      return;
    }
    try {
      const kept = [];
      for (let i = 0; i < localStorage.length; i += 1) {
        const key = localStorage.key(i);
        if (key?.startsWith("joedocs-draft:") || key?.startsWith("joedocs-searches:") || key?.startsWith("joedocs-answers:")) {
          kept.push(key);
        }
      }
      for (const key of kept) {
        localStorage.removeItem(key);
      }
    } catch {
      // Without storage there are none.
    }
  });

  // The project set switch in the username menu (JD-100 D-08): the chosen
  // set's name is kept for this tab, and the page the switch returns to
  // announces it once. The button beside the username shows it anyway.
  const SWITCHED = "joedocs:set-switched";
  document.addEventListener("submit", (event) => {
    const form = event.target;
    if (!(form instanceof HTMLFormElement) || !form.matches("[data-set-switch]")) {
      return;
    }
    // The neutral page's button says what it does; it names its set in
    // `data-set-name`. It also returns to the whole address, query kept,
    // taken from the window here so the page's HTML never holds it.
    const name = event.submitter?.dataset.setName || event.submitter?.textContent?.trim();
    const open = form.querySelector("[data-open-here]");
    if (open instanceof HTMLInputElement) {
      open.value = location.pathname + location.search;
    }
    try {
      if (name) {
        sessionStorage.setItem(SWITCHED, name);
      }
    } catch {
      // Without storage the switch is not announced; the button shows it.
    }
  });
  try {
    const switched = sessionStorage.getItem(SWITCHED);
    if (switched) {
      sessionStorage.removeItem(SWITCHED);
      // After a moment, so a screen reader has found the live region.
      setTimeout(() => announce(`Showing ${switched}`), 500);
    }
  } catch {
    // Storage is off: nothing to announce.
  }

  // The reload notice (JD-100 REQ-09): a later request of a page shown
  // under another project set gets it in place of its content. It is
  // announced, focus goes to its Reload button when focus was lost, and
  // the button reloads the page under the set active now.
  document.addEventListener("click", (event) => {
    if (event.target instanceof Element && event.target.closest("[data-reload]")) {
      location.reload();
    }
  });
  // The Pin button of project `name`, as it is now.
  const pinForm = (name) => [...document.querySelectorAll(".pin-form")].find((form) => form.dataset.pin === name);
  // The notice a swap of `target` brought, if any: inside it, or in its
  // place where the target is replaced whole, as the Overview's two panels
  // and a Pin button are. A Pin button still there got no notice: one on
  // the page then is another button's.
  const setNotice = (target) => {
    if (target.dataset.pin && pinForm(target.dataset.pin)) {
      return null;
    }
    const replaced = target.matches(".ov-pair, [data-pin]");
    return (replaced ? document.getElementById("main") : target)?.querySelector("[data-set-changed]");
  };
  document.addEventListener("htmx:after:swap", (event) => {
    const target = event.detail && event.detail.ctx ? event.detail.ctx.target : null;
    const notice = target instanceof HTMLElement ? setNotice(target) : null;
    if (!notice) {
      return;
    }
    announce(notice.querySelector("p")?.textContent || "Your project set changed.");
    if (!document.activeElement || document.activeElement === document.body) {
      notice.querySelector("[data-reload]")?.focus({ preventScroll: true });
    }
  });

  // The diagram viewer (JD-84 REQ-09): a drawn Mermaid diagram or a
  // PlantUML image opens full-window, from its Expand button or a click,
  // to zoom (buttons, wheel, pinch, + and -) and move (drag, arrow keys);
  // 0 resets and Escape closes, as does a click outside the picture
  // (JD-102 REQ-08), never a drag or a pinch. One dialog, built on first use; its
  // transform is set through the CSSOM (the CSP allows no style attribute).
  const printing = document.documentElement.hasAttribute("data-print");
  let viewer = null;
  // The Expand button of the diagram shown, given focus back on close.
  let opener = null;
  const view = { scale: 1, x: 0, y: 0, fit: 1 };
  const clampScale = (s) => Math.min(Math.max(s, view.fit / 4), view.fit * 16);
  const paint = () => {
    const content = viewer?.querySelector(".viewer-content");
    if (content) {
      content.style.transform = `translate(${view.x}px, ${view.y}px) scale(${view.scale})`;
    }
  };
  // Zooms by `factor` around the stage point (`px`, `py`).
  const zoomAt = (factor, px, py) => {
    const next = clampScale(view.scale * factor);
    view.x = px - ((px - view.x) * next) / view.scale;
    view.y = py - ((py - view.y) * next) / view.scale;
    view.scale = next;
    paint();
  };
  const stageCentre = () => {
    const r = viewer.querySelector(".viewer-stage").getBoundingClientRect();
    return [r.width / 2, r.height / 2];
  };
  const resetView = () => {
    const stage = viewer.querySelector(".viewer-stage").getBoundingClientRect();
    const content = viewer.querySelector(".viewer-content");
    content.style.transform = "none";
    const w = content.scrollWidth || 1;
    const h = content.scrollHeight || 1;
    view.fit = Math.min((stage.width - 32) / w, (stage.height - 32) / h, 2);
    view.scale = view.fit;
    view.x = (stage.width - w * view.scale) / 2;
    view.y = (stage.height - h * view.scale) / 2;
    paint();
  };
  const buildViewer = () => {
    const dialog = document.createElement("dialog");
    dialog.className = "diagram-viewer";
    dialog.setAttribute("aria-label", "Diagram");
    const bar = document.createElement("div");
    bar.className = "viewer-bar";
    for (const [act, label, text] of [
      ["in", "Zoom in", "+"],
      ["out", "Zoom out", "−"],
      ["reset", "Reset the view", "Reset"],
      ["close", "Close the diagram", "Close"],
    ]) {
      const button = document.createElement("button");
      button.type = "button";
      button.className = "secondary";
      button.dataset.viewer = act;
      button.setAttribute("aria-label", label);
      button.textContent = text;
      bar.append(button);
    }
    const hint = document.createElement("p");
    hint.className = "viewer-hint";
    hint.textContent = "Drag to move, wheel or pinch to zoom; keys: + − 0 and the arrows.";
    bar.append(hint);
    const stage = document.createElement("div");
    stage.className = "viewer-stage";
    stage.tabIndex = 0;
    stage.setAttribute("role", "img");
    const content = document.createElement("div");
    content.className = "viewer-content";
    stage.append(content);
    dialog.append(bar, stage);
    document.body.append(dialog);

    bar.addEventListener("click", (event) => {
      const act = event.target instanceof Element ? event.target.closest("[data-viewer]")?.dataset.viewer : null;
      if (act === "close") {
        dialog.close();
      } else if (act === "reset") {
        resetView();
      } else if (act === "in" || act === "out") {
        zoomAt(act === "in" ? 1.25 : 0.8, ...stageCentre());
      }
    });
    stage.addEventListener(
      "wheel",
      (event) => {
        event.preventDefault();
        const r = stage.getBoundingClientRect();
        zoomAt(event.deltaY < 0 ? 1.15 : 1 / 1.15, event.clientX - r.left, event.clientY - r.top);
      },
      { passive: false },
    );
    // One pointer drags; two pinch, around their midpoint. A press that
    // ends where it began (one pointer, moved under 5 px) outside the
    // picture is a click outside: it closes. The stage holds the pointer,
    // so where it is comes from coordinates, not the event's target.
    const pointers = new Map();
    let pinch = null;
    let press = null;
    stage.addEventListener("pointerdown", (event) => {
      stage.setPointerCapture(event.pointerId);
      pointers.set(event.pointerId, { x: event.clientX, y: event.clientY });
      stage.classList.add("dragging");
      if (pointers.size === 1) {
        press = event.button === 0 ? { x: event.clientX, y: event.clientY } : null;
      } else {
        press = null;
      }
    });
    const outsidePicture = (x, y) => {
      const picture = content.firstElementChild;
      if (!picture) {
        return true;
      }
      const r = picture.getBoundingClientRect();
      return x < r.left || x > r.right || y < r.top || y > r.bottom;
    };
    stage.addEventListener("pointerup", (event) => {
      const start = pointers.size === 1 ? press : null;
      press = null;
      if (start && Math.hypot(event.clientX - start.x, event.clientY - start.y) < 5 && outsidePicture(event.clientX, event.clientY)) {
        dialog.close();
      }
    });
    // The dialog itself is hit only on its backdrop.
    dialog.addEventListener("click", (event) => {
      if (event.target === dialog) {
        dialog.close();
      }
    });
    stage.addEventListener("pointermove", (event) => {
      const last = pointers.get(event.pointerId);
      if (!last) {
        return;
      }
      const now = { x: event.clientX, y: event.clientY };
      pointers.set(event.pointerId, now);
      if (pointers.size === 1) {
        view.x += now.x - last.x;
        view.y += now.y - last.y;
        paint();
      } else if (pointers.size === 2) {
        const [a, b] = [...pointers.values()];
        const distance = Math.hypot(a.x - b.x, a.y - b.y);
        const r = stage.getBoundingClientRect();
        const mid = [(a.x + b.x) / 2 - r.left, (a.y + b.y) / 2 - r.top];
        if (pinch) {
          zoomAt(distance / pinch, ...mid);
        }
        pinch = distance;
      }
    });
    const lift = (event) => {
      pointers.delete(event.pointerId);
      pinch = null;
      if (pointers.size === 0) {
        stage.classList.remove("dragging");
      }
    };
    stage.addEventListener("pointerup", lift);
    stage.addEventListener("pointercancel", lift);
    dialog.addEventListener("keydown", (event) => {
      const step = 40;
      const moves = { ArrowLeft: [step, 0], ArrowRight: [-step, 0], ArrowUp: [0, step], ArrowDown: [0, -step] };
      if (event.key === "+" || event.key === "=") {
        zoomAt(1.25, ...stageCentre());
      } else if (event.key === "-" || event.key === "_") {
        zoomAt(0.8, ...stageCentre());
      } else if (event.key === "0") {
        resetView();
      } else if (moves[event.key] && !(event.target instanceof HTMLButtonElement)) {
        view.x += moves[event.key][0];
        view.y += moves[event.key][1];
        paint();
      } else {
        return;
      }
      event.preventDefault();
    });
    dialog.addEventListener("close", () => {
      content.replaceChildren();
      if (opener?.isConnected) {
        opener.focus();
      }
      opener = null;
    });
    return dialog;
  };
  // Opens `picture` (a drawn SVG, or an image) in the viewer.
  const openViewer = (picture, label, from) => {
    viewer = viewer || buildViewer();
    opener = from;
    const copy = picture.cloneNode(true);
    if (copy instanceof SVGSVGElement) {
      const box = copy.viewBox?.baseVal;
      if (box && box.width && box.height) {
        copy.setAttribute("width", String(box.width));
        copy.setAttribute("height", String(box.height));
      }
      copy.style.maxWidth = "none";
      copy.style.width = "";
      copy.style.height = "";
    } else if (copy instanceof HTMLImageElement) {
      copy.removeAttribute("loading");
    }
    const content = viewer.querySelector(".viewer-content");
    content.replaceChildren(copy);
    viewer.querySelector(".viewer-stage").setAttribute("aria-label", label);
    viewer.showModal();
    const ready = () => {
      resetView();
      viewer.querySelector(".viewer-stage").focus();
    };
    if (copy instanceof HTMLImageElement && !copy.complete) {
      copy.addEventListener("load", ready, { once: true });
    } else {
      requestAnimationFrame(ready);
    }
  };
  // The diagram a block shows: Mermaid's drawn SVG, or PlantUML's image.
  // Pele may also draw small icons, so the largest SVG is the diagram.
  const pictureOf = (block) => {
    if (!block.matches(".diagram.mermaid")) {
      return block.querySelector("img");
    }
    const area = (svg) => {
      const r = svg.getBoundingClientRect();
      return r.width * r.height;
    };
    return [...block.querySelectorAll(".diagram-canvas svg")].sort((a, b) => area(b) - area(a))[0] || null;
  };
  // Gives `block` an Expand button, once; `target` is where a click opens it.
  const addExpander = (block, target) => {
    if (printing || block.querySelector(".diagram-expand")) {
      return;
    }
    const button = document.createElement("button");
    button.type = "button";
    button.className = "secondary diagram-expand";
    button.textContent = "Expand";
    button.setAttribute("aria-label", "Expand the diagram to fill the window");
    block.append(button);
    target.classList.add("diagram-zoomable");
  };
  document.addEventListener("click", (event) => {
    const hit = event.target instanceof Element ? event.target : null;
    const block = hit?.closest(".diagram-expand, .diagram-zoomable")?.closest(".diagram");
    const picture = block ? pictureOf(block) : null;
    if (picture) {
      openViewer(picture, block.matches(".mermaid") ? "Mermaid diagram" : "PlantUML diagram", block.querySelector(".diagram-expand"));
    }
  });
  // A PlantUML drawing gets Expand only once its image has loaded: one
  // that failed (the server could not draw it) has nothing to show
  // (JD-84 REQ-09, amendment 01). A lazy image waits for its load.
  const expandImages = (root) => {
    for (const figure of root.querySelectorAll("figure.diagram.plantuml")) {
      const img = figure.querySelector("img");
      if (!img) {
        continue;
      }
      const loaded = () => {
        if (img.naturalWidth > 0) {
          addExpander(figure, img);
        }
      };
      if (img.complete) {
        loaded();
      } else {
        img.addEventListener("load", loaded, { once: true });
      }
    }
  };

  // Code highlighting (JD-141 amendment 01 D-09): a fenced block that
  // names its language comes as `<code class="language-…">`, inside an
  // element whose `data-highlight-src` is highlight.js's address when the
  // server's `admin.web_code_highlighting` is on. highlight.js is loaded
  // from it the first time a page or a preview has such a block, and
  // colours each block in a language it knows, with `hljs-*` classes and
  // no `style`; others, and a block over 100 000 characters, stay plain.
  const HIGHLIGHT_LIMIT = 100000;
  let highlighter = null;
  const loadHighlighter = (src) => {
    if (typeof hljs !== "undefined") {
      return Promise.resolve(true);
    }
    if (!highlighter) {
      highlighter = new Promise((resolve) => {
        const script = document.createElement("script");
        script.src = src;
        script.addEventListener("load", () => resolve(true), { once: true });
        script.addEventListener("error", () => {
          highlighter = null;
          resolve(false);
        }, { once: true });
        document.head.append(script);
      });
    }
    return highlighter;
  };
  const highlightCode = (root) => {
    const holders = [...root.querySelectorAll("[data-highlight-src]")];
    const own = root instanceof Element ? root.closest("[data-highlight-src]") : null;
    if (own) {
      holders.push(own);
    }
    const blocks = holders.flatMap((holder) => [
      ...holder.querySelectorAll('pre > code[class^="language-"]:not([data-highlighted])'),
    ]);
    if (blocks.length === 0) {
      return;
    }
    loadHighlighter(holders[0].dataset.highlightSrc).then((loaded) => {
      if (!loaded) {
        return;
      }
      for (const code of blocks) {
        if (!code.isConnected || code.dataset.highlighted) {
          continue;
        }
        const language = code.className.slice("language-".length);
        const text = code.textContent;
        if (!hljs.getLanguage(language) || text.length > HIGHLIGHT_LIMIT) {
          code.dataset.highlighted = "plain";
          continue;
        }
        // highlight.js escapes the text it returns, and adds only spans
        // with classes.
        code.innerHTML = hljs.highlight(text, { language, ignoreIllegals: true }).value;
        code.classList.add("hljs");
        code.dataset.highlighted = "yes";
      }
    });
  };

  // Mermaid diagrams: the server sends each as its source in a
  // `.diagram.mermaid` block; Pele draws it beside the source, with links
  // and images off. If it cannot draw, the source stays shown with the
  // message (as text: it may quote the diagram).
  const drawDiagrams = (root) => {
    if (typeof pele === "undefined") {
      return;
    }
    for (const block of root.querySelectorAll(".diagram.mermaid:not([data-drawn])")) {
      block.dataset.drawn = "true";
      const source = block.querySelector(".diagram-source");
      const text = source ? source.textContent : "";
      const canvas = document.createElement("div");
      canvas.className = "diagram-canvas";
      block.prepend(canvas);
      const toggle = document.createElement("button");
      toggle.type = "button";
      toggle.className = "secondary diagram-toggle";
      toggle.textContent = "Show source";
      toggle.setAttribute("aria-expanded", "false");
      toggle.addEventListener("click", () => {
        const shown = block.classList.toggle("show-source");
        toggle.textContent = shown ? "Hide source" : "Show source";
        toggle.setAttribute("aria-expanded", String(shown));
      });
      // Pele also writes its own error line into the canvas; the failed
      // block hides the canvas so the message is shown once.
      const failed = (error) => {
        block.classList.remove("drawn");
        block.classList.add("diagram-failed");
        toggle.remove();
        let note = block.querySelector(".diagram-error");
        if (!note) {
          note = document.createElement("p");
          note.className = "diagram-error";
          block.append(note);
        }
        note.textContent = `This diagram could not be drawn: ${error && error.message ? error.message : error}`;
      };
      try {
        const mounted = pele.mount(canvas, text, {
          links: false,
          images: false,
          onError: failed,
        });
        if (mounted && mounted.error) {
          failed(mounted.error);
        } else {
          block.classList.add("drawn");
          block.append(toggle);
          addExpander(block, canvas);
        }
      } catch (error) {
        failed(error);
      }
    }
  };

  // A form marked `data-max-bytes` (the comment page, JD-137 AMD01-REQ-04;
  // every form that carries a large text, JD-141 REQ-04)
  // is not sent when its body would be over the server's request limit,
  // counted as the browser sends it: `application/x-www-form-urlencoded`,
  // UTF-8, with line breaks as CRLF. The page says so in the form's
  // `data-too-long` alert and keeps the draft and the focus in its text;
  // the busy state below never starts. Registered before it, so it runs
  // first.
  const lineBreaks = (text) => text.replace(/\r\n|\r|\n/g, "\r\n");
  const encodedSize = (form, submitter) => {
    const pairs = new URLSearchParams();
    for (const [name, value] of new FormData(form, submitter)) {
      if (typeof value === "string") {
        pairs.append(lineBreaks(name), lineBreaks(value));
      }
    }
    return pairs.toString().length;
  };
  document.addEventListener("submit", (event) => {
    const form = event.target instanceof HTMLFormElement ? event.target : null;
    const limit = Number(form?.dataset.maxBytes);
    if (!form || !limit) {
      return;
    }
    const alert = form.querySelector("[data-too-long]");
    const size = encodedSize(form, event.submitter);
    if (size <= limit) {
      if (alert) {
        alert.hidden = true;
      }
      return;
    }
    event.preventDefault();
    if (alert) {
      alert.textContent =
        `This is too long to send: ${size} bytes once encoded, over the limit of ${limit} bytes (${Math.floor(limit / 1024)} KiB). ` +
        "Spaces, ASCII letters and digits, and * - . _ take 1 byte each, a line break 6, " +
        "and every other character 3 bytes for each byte of its UTF-8: é takes 6, € 9 and an emoji 12. " +
        "Your text is kept here: shorten it, then send it again.";
      alert.hidden = false;
    }
    form.querySelector("textarea")?.focus();
  });

  // The upload dialog (`templates/upload_dialog.html`, JD-159
  // AMD01-REQ-04): choosing a file sends it. The script checks its name,
  // its size and that it is UTF-8, and sends its text as a form field; a
  // file it refuses stays here, with the reason. The server checks again,
  // answers with the page filled in, and stores nothing. The listeners are
  // the document's, as a live update can replace the dialog.
  {
    const uploadForm = (target) =>
      target instanceof Element ? target.closest("dialog")?.querySelector("form[data-upload-dialog]") : null;
    document.addEventListener("change", async (event) => {
      const form = uploadForm(event.target);
      const chooser = event.target;
      if (!form || chooser.type !== "file") {
        return;
      }
      const refusal = form.querySelector("[data-upload-refused]");
      const refuse = (text) => {
        refusal.textContent = text;
        refusal.hidden = false;
        chooser.value = "";
      };
      const file = chooser.files[0];
      refusal.hidden = true;
      if (!file) {
        return;
      }
      if (!/.\.md$/i.test(file.name)) {
        refuse(`"${file.name}" is not a Markdown file: choose one whose name ends in .md.`);
        return;
      }
      const limit = Number(form.dataset.maxDocumentBytes);
      const tooLarge = (size) => refuse(`"${file.name}" is ${size} bytes, over the limit of ${limit}.`);
      // Too large however its lines end, with a byte order mark or not, so
      // it is not read.
      if (file.size > 2 * limit + 3) {
        tooLarge(file.size);
        return;
      }
      let text;
      try {
        text = new TextDecoder("utf-8", { fatal: true }).decode(await file.arrayBuffer());
      } catch (error) {
        refuse(
          error instanceof TypeError
            ? `"${file.name}" is not text in UTF-8: save it as UTF-8, then choose it again.`
            : `"${file.name}" could not be read.`,
        );
        return;
      }
      // Cancelled, or another file chosen, while this one was read.
      if (!form.closest("dialog").open || chooser.files[0] !== file) {
        return;
      }
      // As the server counts it (`size_of` in upload.rs): a line break is
      // one byte, and the decoder dropped the byte order mark.
      const size = new TextEncoder().encode(text.replaceAll("\r\n", "\n")).length;
      if (size > limit) {
        tooLarge(size);
        return;
      }
      // The browser takes the fields before `requestSubmit` returns, so
      // they are emptied at once.
      const fields = form.elements;
      fields.chosen_name.value = file.name;
      fields.upload.value = text;
      form.requestSubmit();
      fields.chosen_name.value = "";
      fields.upload.value = "";
      chooser.value = "";
    });
    // `close` does not bubble.
    document.addEventListener("close", (event) => {
      const form = uploadForm(event.target);
      if (form) {
        form.querySelector("[data-upload-refused]").hidden = true;
        form.querySelector("input[type=file]").value = "";
      }
    }, true);
  }

  // A field marked `data-needs-text` needs more than spaces, which
  // `required` accepts (JD-157 LOW-04): the browser says the field's message
  // beside it and gives it the focus, and nothing is sent. Typing takes the
  // message away; the next send checks again.
  document.addEventListener("submit", (event) => {
    const form = event.target instanceof HTMLFormElement ? event.target : null;
    if (!form || event.defaultPrevented) {
      return;
    }
    const blank = [...form.querySelectorAll("[data-needs-text]")].find((field) => !field.value.trim());
    if (blank) {
      event.preventDefault();
      blank.setCustomValidity(blank.dataset.needsText);
      blank.reportValidity();
    }
  });
  document.addEventListener("input", (event) => {
    if (event.target instanceof HTMLInputElement && event.target.dataset.needsText) {
      event.target.setCustomValidity("");
    }
  });

  // A form marked `data-busy` shows it is working: the button that sent it
  // is disabled and says so until the next page arrives. A submission that
  // only closes a dialog (`method="dialog"`) is not work, nor one a check
  // above stopped.
  document.addEventListener("submit", (event) => {
    const form = event.target instanceof HTMLFormElement ? event.target : null;
    if (!form || !form.dataset.busy || event.defaultPrevented) {
      return;
    }
    const button = event.submitter instanceof HTMLButtonElement ? event.submitter : null;
    const closesDialog =
      form.getAttribute("method") === "dialog" ||
      (button && button.getAttribute("formmethod") === "dialog");
    if (closesDialog) {
      return;
    }
    if (button) {
      button.setAttribute("aria-busy", "true");
      button.textContent = form.dataset.busy;
      // Disabled after this tick, so the submission itself goes ahead.
      setTimeout(() => {
        button.disabled = true;
      });
    }
    announce(form.dataset.busy);
  });

  // Tables marked `data-sortable` show every row, so they sort here: each
  // header marked `data-sort` becomes a button that cycles ascending,
  // descending and the order the server sent. A cell sorts by its
  // `data-sort-value` when it has one (times), a `.num` column as numbers,
  // and any other as text with numbers in it compared by value (JD-9
  // before JD-10). `data-sort="ascending"` or `"descending"` starts the
  // table so sorted. Without this script the headers are plain text.
  const collator = new Intl.Collator(undefined, { numeric: true, sensitivity: "base" });
  const cellValue = (row, index) => {
    const cell = row.cells[index];
    if (!cell) {
      return "";
    }
    return cell.dataset.sortValue !== undefined ? cell.dataset.sortValue : cell.textContent.trim();
  };
  const setUpSorting = (root) => {
    for (const table of root.querySelectorAll("table[data-sortable]:not([data-sort-ready])")) {
      table.dataset.sortReady = "true";
      const body = table.tBodies[0];
      const head = table.tHead ? table.tHead.rows[0] : null;
      if (!body || !head) {
        continue;
      }
      const original = [...body.rows];
      const headers = [...head.cells];
      headers.forEach((th, index) => {
        if (!th.hasAttribute("data-sort")) {
          return;
        }
        const label = th.textContent.trim();
        const button = document.createElement("button");
        button.type = "button";
        button.className = "sort-button";
        button.textContent = label;
        th.replaceChildren(button);
        const numeric = th.classList.contains("num");
        const sortTo = (next) => {
          for (const other of headers) {
            other.removeAttribute("aria-sort");
          }
          const rows = original.slice();
          if (next) {
            th.setAttribute("aria-sort", next);
            const sign = next === "ascending" ? 1 : -1;
            rows.sort((a, b) => {
              const x = cellValue(a, index);
              const y = cellValue(b, index);
              const order = numeric ? (Number(x) || 0) - (Number(y) || 0) : collator.compare(x, y);
              return sign * order;
            });
          }
          body.append(...rows);
        };
        if (th.dataset.sort) {
          sortTo(th.dataset.sort);
        }
        button.addEventListener("click", () => {
          const state = th.getAttribute("aria-sort");
          const next =
            state === "ascending" ? "descending" : state === "descending" ? null : "ascending";
          sortTo(next);
          announce(next ? `Sorted by ${label}, ${next}` : "Original order");
        });
      });
    }
  };

  drawDiagrams(document);
  highlightCode(document);
  expandImages(document);
  setUpSorting(document);
  setUpFiles(document);
  setUpPanel(document);

  // A live document page (document.js) swapped in its latest revision.
  document.addEventListener("joedocs:swapped", (event) => {
    const region = event.target instanceof Element ? event.target : null;
    if (region) {
      applyTextWidth(region);
      fillAgo(region);
      applyMapFold(region);
      drawDiagrams(region);
      highlightCode(region);
      expandImages(region);
      setUpSorting(region);
      setUpFiles(region);
      setUpPanel(region);
    }
  });
  // answers.js put a part of the page in place.
  document.addEventListener("joedocs:placed", (event) => {
    if (event.target instanceof Element) {
      drawDiagrams(event.target);
      highlightCode(event.target);
      expandImages(event.target);
      setUpPanel(event.target);
    }
  });

  // The link map's detail cards (JD-122 REQ-06): each node names
  // its card, rendered by the server and hidden. A card opens when the
  // pointer rests on a node, when a node has focus, and on a first tap on a
  // touch screen (the tap then follows the link only when its card is
  // already open); it closes on Escape, on leaving, and on a live update.
  // Listeners sit on the document, so swapped content needs nothing.
  const MAP_REST_MS = 350;
  let mapCard = null;
  let mapNode = null;
  let mapTimer = 0;
  let mapTouch = false;
  // The node whose card was open when a touch went down: a tap opens the
  // card first, even where the browser focuses the link on the way.
  let mapTapFrom = null;

  const closeMapCard = () => {
    clearTimeout(mapTimer);
    if (mapCard) {
      mapCard.hidden = true;
    }
    mapCard = null;
    mapNode = null;
  };

  // Places `box` (a card or a pop-up) through the CSSOM (the content
  // policy allows no style attribute): beside `anchor`, inside `map`, kept
  // in the window; below it when neither side has room.
  const placeInMap = (box, anchor, map) => {
    const frame = map.getBoundingClientRect();
    const at = anchor.getBoundingClientRect();
    const width = box.offsetWidth;
    const right = at.right - frame.left + 8;
    const left = at.left - frame.left - width - 8;
    const fitsRight = right + width <= frame.width && at.right + 8 + width <= window.innerWidth;
    const fitsLeft = left >= 0 && at.left - width - 8 >= 0;
    if (fitsRight || fitsLeft) {
      box.style.left = `${fitsRight ? right : left}px`;
      box.style.top = `${at.top - frame.top}px`;
    } else {
      box.style.left = `${Math.max(0, Math.min(at.left - frame.left, frame.width - width))}px`;
      box.style.top = `${at.bottom - frame.top + 6}px`;
    }
  };

  const openMapCard = (node) => {
    const map = node.closest("[data-link-map]");
    const card = map && document.getElementById(node.dataset.card || "");
    if (!map || !card) {
      return;
    }
    if (mapCard && mapCard !== card) {
      mapCard.hidden = true;
    }
    mapCard = card;
    mapNode = node;
    card.hidden = false;
    placeInMap(card, node, map);
  };

  const mapNodeOf = (target) =>
    target instanceof Element ? target.closest("[data-link-map] a[data-card]") : null;

  document.addEventListener("pointerover", (event) => {
    if (event.pointerType === "touch") {
      return;
    }
    const node = mapNodeOf(event.target);
    if (node) {
      clearTimeout(mapTimer);
      if (node !== mapNode) {
        mapTimer = setTimeout(() => openMapCard(node), MAP_REST_MS);
      }
    } else if (event.target instanceof Element && event.target.closest(".lm-card")) {
      clearTimeout(mapTimer);
    }
  });
  document.addEventListener("pointerout", (event) => {
    if (event.pointerType === "touch") {
      return;
    }
    const from = event.target instanceof Element ? event.target.closest("[data-link-map] a[data-card], .lm-card") : null;
    const to = event.relatedTarget instanceof Element ? event.relatedTarget.closest("[data-link-map] a[data-card], .lm-card") : null;
    if (from && !to) {
      clearTimeout(mapTimer);
      mapTimer = setTimeout(closeMapCard, MAP_REST_MS);
    }
  });
  document.addEventListener("focusin", (event) => {
    const node = mapNodeOf(event.target);
    if (node) {
      clearTimeout(mapTimer);
      openMapCard(node);
    } else if (!(event.target instanceof Element && event.target.closest(".lm-card"))) {
      closeMapCard();
    }
  });
  document.addEventListener("pointerdown", (event) => {
    mapTouch = event.pointerType === "touch";
    mapTapFrom = mapNode;
  });
  document.addEventListener("click", (event) => {
    const node = mapNodeOf(event.target);
    if (node && mapTouch && mapTapFrom !== node) {
      // The first tap shows the card; its Open link, or a second tap,
      // opens the document.
      event.preventDefault();
      openMapCard(node);
      return;
    }
    if (!node && mapCard && !(event.target instanceof Element && event.target.closest(".lm-card"))) {
      closeMapCard();
    }
  });
  document.addEventListener("keydown", (event) => {
    if (event.key === "Escape" && mapCard) {
      const node = mapNode;
      closeMapCard();
      if (node && node.matches(":focus") === false && document.activeElement?.closest(".lm-card")) {
        node.focus();
      }
    }
  });
  document.addEventListener("joedocs:swapped", closeMapCard);
  // A change of width can swap the drawing under an open card: close it.
  // Height alone changes as a phone's address bar hides, so it does not.
  let mapWidth = window.innerWidth;
  window.addEventListener("resize", () => {
    if (window.innerWidth !== mapWidth) {
      mapWidth = window.innerWidth;
      closeMapCard();
      closeMapPop(false);
    }
  });

  // The map's fold (D-13): open at first, then as the viewer left it, kept
  // under its own key, so the side panel's Expand all and Collapse all
  // (which act on `details[data-fold]`) leave it alone.
  const MAP_FOLD_KEY = "joedocs-link-map";
  function applyMapFold(root) {
    let stored = null;
    try {
      stored = localStorage.getItem(MAP_FOLD_KEY);
    } catch {
      // Nothing is remembered.
    }
    for (const fold of root.querySelectorAll("details[data-link-map-fold]")) {
      if (stored === "closed" || stored === "open") {
        fold.open = stored === "open";
      }
    }
  }
  applyMapFold(document);
  document.addEventListener("click", (event) => {
    const summary = event.target instanceof Element ? event.target.closest("[data-link-map-fold] > summary") : null;
    const fold = summary?.parentElement;
    if (!(fold instanceof HTMLDetailsElement)) {
      return;
    }
    // The click toggles the fold after this listener: save what it becomes.
    try {
      localStorage.setItem(MAP_FOLD_KEY, fold.open ? "closed" : "open");
    } catch {
      // Nothing is remembered.
    }
  });

  // A group's "+N more" pop-up (JD-122 CHECKPOINT 1): the button
  // (`[data-pop]`, one in each drawing) opens the list the server rendered
  // hidden, beside it, with focus on its first link. Escape and Close shut
  // it and give focus back to the button; a click or tap elsewhere, focus
  // moving out, and a change of width shut it. A live update opens it
  // again from the new markup (each group's pop-up keeps its ID), with
  // focus where it was.
  let mapPop = null;
  let mapPopFrom = null;
  let mapPopFocus = null;

  const popButtons = (pop) =>
    document.querySelectorAll(`[data-link-map] [data-pop="${CSS.escape(pop.id)}"]`);

  function closeMapPop(refocus) {
    if (!mapPop) {
      return;
    }
    mapPop.hidden = true;
    for (const button of popButtons(mapPop)) {
      button.setAttribute("aria-expanded", "false");
    }
    const from = mapPopFrom;
    mapPop = null;
    mapPopFrom = null;
    mapPopFocus = null;
    if (refocus && from?.isConnected) {
      from.focus();
    }
  }

  const openMapPop = (button, focus, keepScroll) => {
    const map = button.closest("[data-link-map]");
    const pop = map && document.getElementById(button.dataset.pop || "");
    if (!map || !pop) {
      return;
    }
    closeMapPop(false);
    closeMapCard();
    mapPop = pop;
    mapPopFrom = button;
    pop.hidden = false;
    for (const other of popButtons(pop)) {
      other.setAttribute("aria-expanded", "true");
    }
    placeInMap(pop, button, map);
    const links = [...pop.querySelectorAll("a[href]")];
    const target =
      (focus === "close" && pop.querySelector("[data-pop-close]")) ||
      links.find((a) => a.getAttribute("href") === focus) ||
      links[0] ||
      pop.querySelector("[data-pop-close]");
    // Focus scrolls the list into view, except when a live update opens
    // it again where it was.
    target?.focus({ preventScroll: keepScroll });
  };

  const popButtonOf = (target) =>
    target instanceof Element ? target.closest("[data-link-map] [data-pop]") : null;

  const togglePop = (button) => {
    if (mapPop && mapPopFrom === button) {
      closeMapPop(true);
    } else {
      openMapPop(button, null, false);
    }
  };

  document.addEventListener("click", (event) => {
    const target = event.target instanceof Element ? event.target : null;
    const button = popButtonOf(target);
    if (button) {
      event.preventDefault();
      togglePop(button);
      return;
    }
    if (target?.closest("[data-pop-close]") && mapPop?.contains(target)) {
      closeMapPop(true);
      return;
    }
    if (mapPop && !(target && mapPop.contains(target))) {
      closeMapPop(false);
    }
  });
  document.addEventListener("keydown", (event) => {
    const button = popButtonOf(event.target);
    if (button && (event.key === "Enter" || event.key === " ")) {
      event.preventDefault();
      togglePop(button);
    } else if (event.key === "Escape" && mapPop) {
      event.preventDefault();
      closeMapPop(true);
    }
  });
  document.addEventListener("focusin", (event) => {
    if (!mapPop) {
      return;
    }
    const target = event.target instanceof Element ? event.target : null;
    if (target && mapPop.contains(target)) {
      mapPopFocus = target.matches("[data-pop-close]") ? "close" : target.getAttribute("href");
    } else if (target !== mapPopFrom) {
      closeMapPop(false);
    }
  });
  document.addEventListener("joedocs:swapped", (event) => {
    if (!mapPop) {
      return;
    }
    const key = mapPop.id;
    const focus = mapPopFocus;
    mapPop = null;
    mapPopFrom = null;
    mapPopFocus = null;
    const region = event.target instanceof Element ? event.target : document;
    const button = [...region.querySelectorAll(`[data-link-map] [data-pop="${CSS.escape(key)}"]`)].find(
      (b) => b.getClientRects().length > 0,
    );
    if (button) {
      openMapPop(button, focus, true);
    }
  });

  // A quick link closes itself in the search boxes, the top bar's and Words
  // on the Search page (JD-164 AMD01-D-04, D-05). A `(` typed to make `((`,
  // at the end of the text or before a space, gets `))` after the cursor;
  // one typed over selected text (AMD02-D-10), pasted, dropped or being
  // composed does not. Until the cursor leaves the link, typing `)` moves
  // past the `))` added, so that a link typed whole is not closed twice, and
  // Backspace straight after the closing takes it away. This listener comes
  // before the suggestions', which then see the text as it is left.
  const searchBox = (target) =>
    target instanceof HTMLInputElement && target.matches("[data-search-box]") ? target : null;
  // Replaces `from`..`to` of `box` with `text`, the cursor then at `at`;
  // with `execCommand`, as `editor.js`, so that Ctrl+Z undoes it.
  const editBox = (box, [from, to], text, at) => {
    const edited = box.value.slice(0, from) + text + box.value.slice(to);
    box.setSelectionRange(from, to);
    try {
      document.execCommand(text === "" ? "delete" : "insertText", false, text);
    } catch {
      // Left to the next lines.
    }
    if (box.value !== edited) {
      box.value = edited;
      box.dispatchEvent(new Event("input", { bubbles: true }));
    }
    box.setSelectionRange(at, at);
  };
  // The link closed last: its box, where its inside starts, how many of the
  // `)` added the cursor has not passed, and the text after them.
  let closedLink = null;
  // Where the first of those `)` is, while they stand; else -1.
  const addedAt = () => {
    if (!closedLink) {
      return -1;
    }
    const { box, from, left, rest } = closedLink;
    const at = box.value.length - rest.length - left;
    const stands = at >= from && box.value.slice(from - 2, from) === "((" && box.value.slice(at) === ")".repeat(left) + rest;
    return stands ? at : -1;
  };
  const passAdded = () => {
    closedLink.left -= 1;
    if (closedLink.left === 0) {
      closedLink = null;
    }
  };
  // Whether the next `input` replaces selected text, which it no longer
  // shows itself.
  let replaces = false;
  document.addEventListener("beforeinput", (event) => {
    const box = searchBox(event.target);
    replaces = box !== null && box.selectionStart !== box.selectionEnd;
    const at = box && box === closedLink?.box ? addedAt() : -1;
    if (
      at >= 0 &&
      event.cancelable &&
      event.inputType === "insertText" &&
      event.data === ")" &&
      box.selectionStart === at &&
      box.selectionEnd === at
    ) {
      event.preventDefault();
      box.setSelectionRange(at + 1, at + 1);
      passAdded();
    }
  });
  document.addEventListener("input", (event) => {
    const box = searchBox(event.target);
    const replaced = replaces;
    replaces = false;
    if (!box || event.isComposing) {
      return;
    }
    const cursor = box.selectionStart;
    const [before, after] = [box.value.slice(0, cursor), box.value.slice(box.selectionEnd)];
    const typed = event.inputType === "insertText" ? event.data : null;
    if (typed === "(" && !replaced && /(^|[^(])\(\($/.test(before) && /^(\s|$)/.test(after)) {
      closedLink = null;
      editBox(box, [cursor, cursor], "))", cursor);
      closedLink = { box, from: cursor, left: 2, rest: after };
    } else if (box !== closedLink?.box) {
      closedLink = null;
    } else if (typed === ")" && cursor === addedAt()) {
      // A keyboard whose typing could not be stopped first.
      editBox(box, [cursor, cursor + 1], "", cursor);
      passAdded();
    } else if (
      event.inputType === "deleteContentBackward" &&
      cursor === closedLink.from - 1 &&
      closedLink.left === 2 &&
      after === `))${closedLink.rest}`
    ) {
      closedLink = null;
      editBox(box, [cursor, cursor + 2], "", cursor);
    }
  });
  const leaveLink = (event) => {
    const at = addedAt();
    const box = closedLink?.box;
    if (event.type === "focusout" || at < 0 || box.selectionStart < closedLink.from || box.selectionEnd > at) {
      closedLink = null;
    }
  };
  // On the box in some browsers, on the document in others.
  document.addEventListener("selectionchange", leaveLink, true);
  document.addEventListener("focusout", leaveLink);

  // Earlier searches on the arrow keys (JD-164 AMD01-D-07 to D-10, D-13,
  // D-14), in both search boxes. In an empty box Up shows the last search
  // and again older ones, stopping at the oldest; Down comes back to newer
  // ones, and after the newest to the empty box, as Escape does at once.
  // A search shown fires no `input` event, so no suggestion or result is
  // asked for. The right arrow selects it by firing one; Space, and any
  // other typing, fires its own; from then on the box holds a text of its
  // own, whose keys are the suggestions'. Enter sends the search shown as
  // it stands. Leaving the box ends it, and the text stays. The list is in
  // localStorage, for one login under one project set (`data-searches`),
  // newest first; without storage there is none, and the box still
  // searches.
  const SEARCHES_KEPT = 50;
  const SEARCH_MAX_CHARS = 1000; // `MAX_QUERY_CHARS`: the server refuses more.
  const keptSearches = (box) => {
    try {
      const kept = JSON.parse(localStorage.getItem(box.dataset.searches));
      return Array.isArray(kept) && kept.every((words) => typeof words === "string") ? kept : [];
    } catch {
      return [];
    }
  };
  const keepSearch = (box, typed) => {
    const words = typed.trim();
    if (words === "" || [...words].length > SEARCH_MAX_CHARS) {
      return;
    }
    // Read again here: another tab may have kept one meanwhile.
    const kept = [words, ...keptSearches(box).filter((each) => each !== words)];
    try {
      localStorage.setItem(box.dataset.searches, JSON.stringify(kept.slice(0, SEARCHES_KEPT)));
    } catch {
      // Not kept.
    }
  };
  // The box an earlier search is shown in, the list as it was when that
  // began, and which one it is.
  let recalled = null;
  const showSearch = (at) => {
    const { box, kept } = recalled;
    if (at >= 0) {
      closeTips();
    }
    box.value = at < 0 ? "" : kept[at];
    box.setSelectionRange(box.value.length, box.value.length);
    announce(at < 0 ? "Search box empty" : `Search ${at + 1} of ${kept.length}`);
    recalled = at < 0 ? null : { box, kept, at };
  };
  document.addEventListener("keydown", (event) => {
    const box = searchBox(event.target);
    const held = event.shiftKey || event.ctrlKey || event.altKey || event.metaKey;
    if (!box || held || event.isComposing || event.defaultPrevented) {
      return;
    }
    if (recalled?.box !== box) {
      const kept = event.key === "ArrowUp" && box.value === "" ? keptSearches(box) : [];
      if (kept.length === 0) {
        return;
      }
      recalled = { box, kept, at: -1 };
    }
    const { kept, at } = recalled;
    if (event.key === "ArrowUp") {
      event.preventDefault();
      showSearch(Math.min(at + 1, kept.length - 1));
    } else if (event.key === "ArrowDown") {
      event.preventDefault();
      showSearch(at - 1);
    } else if (event.key === "Escape") {
      event.preventDefault();
      showSearch(-1);
    } else if (event.key === "ArrowRight") {
      box.dispatchEvent(new Event("input", { bubbles: true }));
    }
  });
  document.addEventListener("input", (event) => {
    if (event.target === recalled?.box) {
      recalled = null;
    }
  });
  // On leaving the box, or with Enter, a browser may first say that its
  // text changed, which would ask for the results of a search only shown.
  document.addEventListener(
    "change",
    (event) => {
      if (event.target === recalled?.box) {
        event.stopPropagation();
      }
    },
    true,
  );
  document.addEventListener("focusout", (event) => {
    if (event.target === recalled?.box) {
      recalled = null;
    }
  });
  // A search is kept when it is sent, before htmx or the browser sends it.
  // A filter's change also sends the Search page's form, with no button:
  // the words may then be half typed.
  document.addEventListener(
    "submit",
    (event) => {
      const form = event.target;
      const box = form instanceof HTMLFormElement ? form.querySelector("[data-search-box]") : null;
      if (!box) {
        return;
      }
      if (event.submitter || !form.hasAttribute("data-filter-form")) {
        keepSearch(box, box.value);
      }
      recalled = null;
    },
    true,
  );
  // And when a suggestion, or a result on the Search page, is opened, in
  // this tab or a new one. The page's address says what its results are
  // for; the box may hold newer words.
  const keepOpened = (event) => {
    const link = event.target instanceof Element ? event.target.closest("a[href]") : null;
    if (!link || event.defaultPrevented || event.button > 1) {
      return;
    }
    const result = link.closest("#results .hit-head") !== null;
    if (!result && !link.closest("#suggest-list")) {
      return;
    }
    const box = document.getElementById(result ? "s-q" : "global-search");
    if (box) {
      keepSearch(box, result ? (new URLSearchParams(location.search).get("q") ?? "") : box.value);
    }
  };
  document.addEventListener("click", keepOpened);
  document.addEventListener("auxclick", keepOpened);

  // Search tips (JD-168 amendment 01): while the top bar's box is empty, a
  // click in it, `/` or Down shows them where the suggestions show, already
  // in the page, so nothing is asked for. Tab only passing by does not. Any
  // text closes them, an earlier search too, and so does all that closes
  // the suggestions; deleting the text does not bring them back. Tab goes
  // to their one link.
  const searchTips = () => document.getElementById("search-tips");
  const tipsShown = () => searchTips()?.hidden === false;
  const closeTips = () => {
    const tips = searchTips();
    if (tips) {
      tips.hidden = true;
    }
  };
  const showTips = () => {
    const parts = suggestParts();
    const tips = searchTips();
    if (!parts || !tips || parts.box.value !== "" || !tips.hidden || suggestNotice(parts)?.hidden === false) {
      return;
    }
    placeNav();
    tips.hidden = false;
    tips.scrollTop = 0;
    announce("Search tips shown. Press Tab for all search syntax.");
  };
  document.addEventListener("click", (event) => {
    if (event.target === suggestParts()?.box) {
      showTips();
    }
  });
  document.addEventListener("keydown", (event) => {
    if (event.key === "Escape" && event.target instanceof Element && event.target.closest("#search-tips")) {
      event.preventDefault();
      suggestParts()?.box.focus();
      closeTips();
    }
  });
  // Their link opens the Search page's section on the syntax: there and
  // then on that page, which keeps what is chosen on it, or on arriving.
  const openSyntax = () => {
    const syntax = document.getElementById("search-syntax");
    if (syntax instanceof HTMLDetailsElement) {
      syntax.open = true;
      syntax.scrollIntoView();
      syntax.querySelector("summary")?.focus({ preventScroll: true });
    }
    return syntax !== null;
  };
  if (location.hash === "#search-syntax") {
    openSyntax();
  }
  document.addEventListener("click", (event) => {
    const link = event.target instanceof Element ? event.target.closest("[data-search-syntax]") : null;
    if (link && !(event.ctrlKey || event.metaKey || event.shiftKey || event.altKey) && openSyntax()) {
      event.preventDefault();
    }
  });

  // The top bar's suggestions (JD-112 REQ-06, D-07): the search box is a
  // combobox over a listbox the server fills (/admin/search/suggest). From
  // two characters, every change asks again at once: the request still
  // running is cancelled, and a reply to an older query is dropped. The
  // arrow keys move through the options while focus stays in the box
  // (aria-activedescendant); any change to the text clears the chosen
  // option at once, so Enter before the new reply searches the new text
  // (JD-112 AMD01-REQ-07), and marks the rows shown stale (aria-busy) until
  // the reply for the new text replaces them: a click or the arrow keys
  // then pass them by, so nothing found for the old text opens (JD-119).
  // Enter opens the active option, or with none the
  // form searches as before; Escape closes the list and stops a reply on
  // its way, keeping the text, and so do a click outside the search form
  // and focus leaving it. The parts are looked up
  // each time: Back and Forward swap in a new body. Each request carries
  // the page's project set token (JD-112 AMD01-D-05); a page shown under
  // another set, or before its set changed, gets the reload notice, shown
  // where the list shows but outside it (a listbox holds options only),
  // announced, its Reload button next by Tab. The notice closes as the
  // list does, and a list shown later replaces it (AMD02-D-03).
  const SUGGEST_MIN_CHARS = 2;
  let suggestAsked = 0;
  let suggestAbort = null;
  const suggestParts = () => {
    const box = document.querySelector("input[data-suggest]");
    const list = box ? document.getElementById(box.getAttribute("aria-controls") || "") : null;
    return box instanceof HTMLInputElement && list ? { box, list } : null;
  };
  const suggestOptions = (list) => [...list.querySelectorAll('[role="option"]')];
  const suggestStale = (list) => list.getAttribute("aria-busy") === "true";
  const suggestNotice = (parts) => {
    const next = parts.list.nextElementSibling;
    return next instanceof HTMLElement && next.matches("[data-suggest-notice]") ? next : null;
  };
  const setSuggestActive = (parts, option) => {
    for (const each of suggestOptions(parts.list)) {
      each.setAttribute("aria-selected", String(each === option));
    }
    if (option) {
      parts.box.setAttribute("aria-activedescendant", option.id);
      option.scrollIntoView({ block: "nearest" });
    } else {
      parts.box.removeAttribute("aria-activedescendant");
    }
  };
  // Closes the list and the tips; a request still running is cancelled and
  // its reply dropped.
  const closeSuggest = (parts = suggestParts()) => {
    suggestAbort?.abort();
    suggestAbort = null;
    suggestAsked += 1;
    closeTips();
    if (parts) {
      parts.list.hidden = true;
      parts.list.removeAttribute("aria-busy");
      parts.box.setAttribute("aria-expanded", "false");
      parts.box.removeAttribute("aria-activedescendant");
      const notice = suggestNotice(parts);
      if (notice) {
        notice.hidden = true;
      }
    }
  };
  const showSetChanged = (parts, notice) => {
    closeSuggest(parts);
    parts.list.replaceChildren();
    let holder = suggestNotice(parts);
    if (!holder) {
      holder = document.createElement("div");
      holder.className = "suggest-notice";
      holder.dataset.suggestNotice = "";
      parts.list.after(holder);
    }
    holder.replaceChildren(notice);
    placeNav();
    holder.hidden = false;
    announce(notice.querySelector("p")?.textContent || "Your project set changed.");
  };
  const showSuggest = (parts, html) => {
    const reply = new DOMParser().parseFromString(html, "text/html");
    const changed = reply.querySelector("[data-set-changed]");
    if (changed) {
      showSetChanged(parts, document.importNode(changed, true));
      return;
    }
    const fresh = reply.getElementById("suggest-list");
    if (!fresh) {
      closeSuggest(parts);
      return;
    }
    const notice = suggestNotice(parts);
    if (notice) {
      notice.hidden = true;
    }
    parts.list.replaceChildren(...fresh.childNodes);
    parts.list.removeAttribute("aria-busy");
    // On a narrow screen the list is fixed under the top bar, as the menu.
    placeNav();
    parts.list.scrollTop = 0;
    parts.list.hidden = false;
    parts.box.setAttribute("aria-expanded", "true");
    parts.box.removeAttribute("aria-activedescendant");
    const found = parts.list.querySelectorAll('[role="option"]:not([data-id="search"])').length;
    const none = parts.list.querySelector(".suggest-none");
    // Without rows or that line, a filter is still being typed (JD-168).
    announce(found === 0 ? none?.textContent || "" : found === 1 ? "1 suggestion" : `${found} suggestions`);
  };
  const askSuggest = (parts) => {
    const query = parts.box.value;
    // Nothing is asked for a quick link with nothing in it yet.
    if ([...query.trim()].length < SUGGEST_MIN_CHARS || /^\(\(\s*\)\)$/.test(query.trim())) {
      closeSuggest(parts);
      parts.list.replaceChildren();
      return;
    }
    suggestAbort?.abort();
    // The rows shown, if any, are for other text until the reply comes.
    parts.list.setAttribute("aria-busy", "true");
    const abort = new AbortController();
    suggestAbort = abort;
    suggestAsked += 1;
    const asked = suggestAsked;
    const params = new URLSearchParams({ q: query });
    const setToken = document.querySelector("main")?.dataset.projectSet;
    if (setToken) {
      params.set("set", setToken);
    }
    fetch(`/admin/search/suggest?${params}`, {
      signal: abort.signal,
      credentials: "same-origin",
      headers: { Accept: "text/html" },
    })
      .then((reply) => (reply.ok ? reply.text() : Promise.reject(new Error(`suggest ${reply.status}`))))
      .then((html) => {
        const now = suggestParts();
        if (asked === suggestAsked && now && now.box.value === query) {
          showSuggest(now, html);
        }
      })
      .finally(() => {
        if (suggestAbort === abort) {
          suggestAbort = null;
        }
      })
      .catch((error) => {
        // Cancelled for a newer query: nothing to do. Refused or failed:
        // the list closes, and the box still searches on Enter.
        if (error?.name !== "AbortError" && asked === suggestAsked) {
          closeSuggest();
        }
      });
  };
  document.addEventListener("input", (event) => {
    const parts = suggestParts();
    if (parts && event.target === parts.box) {
      setSuggestActive(parts, null);
      closeTips();
      askSuggest(parts);
    }
  });
  document.addEventListener("keydown", (event) => {
    const parts = suggestParts();
    if (!parts || event.target !== parts.box || event.isComposing || event.defaultPrevented) {
      return;
    }
    // While an earlier search is shown, the keys are its own (above).
    if (recalled?.box === parts.box) {
      return;
    }
    const open = !parts.list.hidden;
    const options = open && !suggestStale(parts.list) ? suggestOptions(parts.list) : [];
    const at = options.findIndex((option) => option.getAttribute("aria-selected") === "true");
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      event.preventDefault();
      if (!open && parts.box.value === "") {
        if (event.key === "ArrowDown") {
          showTips();
        }
      } else if (!open) {
        askSuggest(parts);
      } else if (options.length > 0) {
        const down = event.key === "ArrowDown";
        const next = down ? (at + 1) % options.length : at <= 0 ? options.length - 1 : at - 1;
        setSuggestActive(parts, options[next]);
      }
    } else if (event.key === "Enter" && at >= 0) {
      event.preventDefault();
      options[at].click();
    } else if (event.key === "Escape" && (suggestAbort || suggestShown(parts))) {
      event.preventDefault();
      closeSuggest(parts);
    }
  });
  // A press in the list, or on the tips, keeps focus in the box, so it
  // stays open until the chosen link is followed.
  document.addEventListener("mousedown", (event) => {
    const parts = suggestParts();
    if (
      parts &&
      event.target instanceof Node &&
      (parts.list.contains(event.target) || searchTips()?.contains(event.target))
    ) {
      event.preventDefault();
    }
  });
  // A click on a stale row follows nothing; the reply for the new text is
  // on its way.
  document.addEventListener(
    "click",
    (event) => {
      const parts = suggestParts();
      if (parts && suggestStale(parts.list) && event.target instanceof Node && parts.list.contains(event.target)) {
        event.preventDefault();
      }
    },
    true,
  );
  // Focus leaving the search form, from the box or the notice's Reload
  // button or the tips' link, closes the list, the notice and the tips.
  const suggestShown = (parts) => !parts.list.hidden || suggestNotice(parts)?.hidden === false || tipsShown();
  document.addEventListener("focusout", (event) => {
    const parts = suggestParts();
    const form = parts?.box.form;
    if (!parts || !form || !(event.target instanceof Node && form.contains(event.target))) {
      return;
    }
    const next = event.relatedTarget;
    if (!(next instanceof Node && form.contains(next))) {
      closeSuggest(parts);
    }
  });
  document.addEventListener("click", (event) => {
    const parts = suggestParts();
    if (parts && suggestShown(parts) && !(event.target instanceof Node && parts.box.form?.contains(event.target))) {
      closeSuggest(parts);
    }
  });
  addEventListener("resize", () => {
    if (!suggestParts()?.list.hidden || tipsShown()) {
      placeNav();
    }
  });
  // A page shown again from the browser's cache, or a body htmx restores,
  // never shows a list from before.
  addEventListener("pageshow", () => closeSuggest());
  document.addEventListener("htmx:after:swap", (event) => {
    if (event.detail?.ctx?.target === document.body) {
      closeSuggest();
    }
  });

  // The `/` shortcut (JD-112 REQ-07, D-09): `/` moves focus to the search
  // box, unless focus is in a field or an editable element, a modifier
  // other than Shift is held, or a modal dialog is open; it then stops the
  // browser's own action (Firefox's Quick Find). The username menu's
  // switch turns it off and on for this browser (WCAG 2.1.4), kept in
  // localStorage as the theme is; without storage it stays on for the
  // page. The placeholder says whether it is on. The switch and the box
  // are set again after htmx swaps in a new body.
  const SLASH_KEY = "joedocs-slash-search";
  let slashOn = (() => {
    try {
      return localStorage.getItem(SLASH_KEY) !== "off";
    } catch {
      return true;
    }
  })();
  const applySlash = () => {
    for (const toggle of document.querySelectorAll("[data-slash-toggle]")) {
      toggle.setAttribute("aria-checked", String(slashOn));
    }
    const box = document.getElementById("global-search");
    if (box instanceof HTMLInputElement) {
      box.placeholder = slashOn ? "Press / to search" : "Search documents";
    }
    for (const tip of document.querySelectorAll("[data-slash-tip]")) {
      tip.hidden = !slashOn;
    }
  };
  applySlash();
  document.addEventListener("htmx:after:swap", applySlash);
  document.addEventListener("click", (event) => {
    if (!(event.target instanceof Element && event.target.closest("[data-slash-toggle]"))) {
      return;
    }
    slashOn = !slashOn;
    try {
      localStorage.setItem(SLASH_KEY, slashOn ? "on" : "off");
    } catch {
      // The choice lasts for this page only.
    }
    applySlash();
    announce(slashOn ? "Keyboard shortcut / to search on" : "Keyboard shortcut / to search off");
  });
  const typingIn = (target) =>
    target instanceof HTMLElement &&
    (target.isContentEditable || target.closest("input, textarea, select, [contenteditable]") !== null);
  document.addEventListener("keydown", (event) => {
    if (
      !slashOn ||
      event.key !== "/" ||
      event.ctrlKey ||
      event.altKey ||
      event.metaKey ||
      event.isComposing ||
      event.defaultPrevented ||
      typingIn(event.target) ||
      document.querySelector("dialog:modal")
    ) {
      return;
    }
    const box = document.getElementById("global-search");
    if (box instanceof HTMLInputElement) {
      event.preventDefault();
      box.focus();
      box.select();
      showTips();
    }
  });

  // An unstar on the Overview (JD-156 AMD01-REQ-06) replaces Starred and
  // Recently viewed, and nothing else. What the user had there is noted
  // first: the sort chosen in each panel, and the row the star was in.
  // Then the sorts are set again, and the focus goes to the star now in
  // that row, else to the last one, else to what is left.
  const OV_PANELS = [".ov-starred", ".ov-viewed"];
  let before = null;
  document.addEventListener("htmx:before:swap", (event) => {
    const { target, sourceElement } = event.detail?.ctx ?? {};
    if (!(target instanceof Element) || !target.matches(".ov-pair")) {
      return;
    }
    const row = sourceElement instanceof Element ? sourceElement.closest("tr") : null;
    before = {
      row: row ? [...row.parentElement.rows].indexOf(row) : 0,
      sorts: OV_PANELS.map((panel) => {
        const th = target.querySelector(`${panel} th[aria-sort]`);
        return th && { index: th.cellIndex, order: th.getAttribute("aria-sort") };
      }),
    };
  });
  const unstarred = (failed) => {
    const focusOn = (el) => {
      if (el && !el.matches("button")) {
        el.setAttribute("tabindex", "-1");
      }
      el?.focus({ preventScroll: true });
    };
    if (failed) {
      // The refusal took the panels' place, and is an alert of its own.
      focusOn(document.querySelector(".error-page"));
      return;
    }
    OV_PANELS.forEach((panel, n) => {
      const sort = before?.sorts[n];
      const th = sort && document.querySelector(`${panel} thead`)?.rows[0].cells[sort.index];
      if (th) {
        th.dataset.sort = sort.order;
      }
    });
    const pair = document.querySelector(".ov-pair");
    if (pair) {
      setUpSorting(pair);
    }
    const stars = [...document.querySelectorAll(".ov-starred .star-toggle")];
    focusOn(
      stars[before?.row ?? 0] ??
        stars.at(-1) ??
        document.getElementById("viewed-heading") ??
        document.querySelector("main h1"),
    );
    announce("Star removed");
  };

  // After htmx swaps a region in, move focus there so keyboard and
  // screen-reader users land on the new content, and announce it. htmx 4
  // fires the event on the element that made the request; the swapped
  // region is `detail.ctx.target`. A region marked `data-focus="keep"`
  // (search results, which reload while the user types) leaves focus where
  // it is.
  // A control marked `data-focus-key` that htmx replaces (a sort header
  // link inside the results it reloads) gets focus back on its new copy.
  let focusKey = null;
  document.addEventListener("focusin", (event) => {
    const target = event.target instanceof Element ? event.target : null;
    const keyed = target ? target.closest("[data-focus-key]") : null;
    focusKey = keyed ? keyed.dataset.focusKey : null;
  });

  document.addEventListener("htmx:after:swap", (event) => {
    const target = event.detail && event.detail.ctx ? event.detail.ctx.target : null;
    const region = target instanceof HTMLElement ? target : null;
    if (!region) {
      return;
    }
    // The star toggle (JD-84) replaces itself: focus goes to the new one,
    // and the change is announced.
    if (region.classList.contains("star-form")) {
      const toggle = document.querySelector(".star-form .star-toggle");
      toggle?.focus({ preventScroll: true });
      announce(toggle?.getAttribute("aria-pressed") === "true" ? "Starred" : "Star removed");
      return;
    }
    // The reload notice in place of the content: its own handler above
    // announced it and placed focus, so nothing here may say otherwise.
    if (setNotice(region)) {
      return;
    }
    // A project's Pin button (JD-159) replaces itself too, and brings the
    // menu's Projects item with it. A refused pin says why by the button.
    if (region.dataset.pin) {
      const form = pinForm(region.dataset.pin);
      form?.querySelector(".pin-toggle")?.focus({ preventScroll: true });
      announce(
        form?.querySelector(".pin-message")?.textContent ??
          (form?.querySelector('input[name="pinned"]')?.value === "0" ? "Pinned to the menu" : "Unpinned"),
      );
      return;
    }
    if (region.classList.contains("ov-pair")) {
      unstarred(event.detail.ctx.response?.status >= 400);
      return;
    }
    const lost = !document.activeElement || document.activeElement === document.body;
    const again = focusKey
      ? [...region.querySelectorAll("[data-focus-key]")].find((el) => el.dataset.focusKey === focusKey)
      : null;
    if (lost && again instanceof HTMLElement) {
      again.focus({ preventScroll: true });
    } else if (region.dataset.focus !== "keep") {
      if (!region.hasAttribute("tabindex")) {
        region.setAttribute("tabindex", "-1");
      }
      region.focus({ preventScroll: false });
    }
    // A whole new body (Back or Forward) brings a navigation that has not
    // been fitted to the screen. Results alone leave the Menu as it is.
    if (region === document.body) {
      fitNav();
      fitToTop();
      rememberLinks();
    }
    // New Documents results: the View menu follows the order they are in
    // (a column header's link may have changed it), and the form then
    // holds the view, written as its address.
    if (region.id === "results" && location.pathname === VIEWS.documents.path) {
      const form = document.getElementById("documents-filters");
      const order = region.querySelector("[data-order]");
      if (form instanceof HTMLFormElement && order instanceof HTMLElement) {
        const sort = form.querySelector('select[name="sort"]');
        if (sort instanceof HTMLSelectElement) {
          sort.value = order.dataset.order;
        }
        const dir = form.querySelector(`input[name="dir"][value="${order.dataset.orderDir}"]`);
        if (dir instanceof HTMLInputElement) {
          dir.checked = true;
        }
        form.joedocsFilters?.refresh();
      }
      if (form instanceof HTMLFormElement && form.joedocsFilters) {
        saveView("documents", viewQuery("documents", filterAddress(form), personalHere("documents")));
      }
    }
    drawDiagrams(region);
    highlightCode(region);
    setUpSorting(region);
    setUpFiles(region);
    // Results can say what changed (the Documents order); otherwise the
    // region's own label is announced.
    const said = region.querySelector(":scope > [data-announcement]");
    const label = said ? said.textContent : region.dataset.announce;
    if (label) {
      announce(label);
    }
  });
})();
