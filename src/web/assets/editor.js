// The Markdown editor (JD-141 REQ-06, REQ-07): a toolbar over the browser's
// own text area, shortcuts, list continuation, a preview the server renders
// (`POST /admin/preview`), full screen, a quick-link picker over the search
// suggestions, and drafts kept in the browser. Every `[data-editor]` on the
// page (`templates/markdown_editor.html`) gets one; nothing else is wired.
//
// Every edit goes through `insert`, which uses `execCommand("insertText")`
// so that Ctrl+Z undoes it in Chrome and Firefox, and falls back to
// `setRangeText` (without undo) where the browser refuses it.
(() => {
  "use strict";

  const NARROW = matchMedia("(max-width: 720px)");

  // --- Editing the text ---------------------------------------------------

  // Replaces `from`..`to` of `area` with `text`, then selects
  // `select` (offsets into `text`), or puts the cursor after it.
  const insert = (area, from, to, text, select) => {
    area.focus();
    area.setSelectionRange(from, to);
    let done = false;
    try {
      done = text === "" ? document.execCommand("delete") : document.execCommand("insertText", false, text);
    } catch {
      done = false;
    }
    if (!done || area.value.slice(from, from + text.length) !== text) {
      area.setRangeText(text, from, to, "end");
      area.dispatchEvent(new Event("input", { bubbles: true }));
    }
    const [start, end] = select ?? [text.length, text.length];
    area.setSelectionRange(from + start, from + end);
  };

  // The start of the line `at` is on, and the end of the line `to` is on.
  const lineStart = (value, at) => value.lastIndexOf("\n", at - 1) + 1;
  const lineEnd = (value, at) => {
    const end = value.indexOf("\n", at);
    return end === -1 ? value.length : end;
  };

  // Wraps the selection in `before` and `after`; with nothing selected,
  // inserts `placeholder` wrapped, and selects it.
  const wrap = (area, before, after, placeholder) => {
    const { selectionStart: from, selectionEnd: to, value } = area;
    const inner = value.slice(from, to) || placeholder;
    insert(area, from, to, before + inner + after, [before.length, before.length + inner.length]);
  };

  // Starts each selected line with `prefix(i)`, the line's number from 0.
  const prefixLines = (area, prefix) => {
    const { selectionStart, selectionEnd, value } = area;
    const from = lineStart(value, selectionStart);
    // A selection that ends just after a line break ends on the line
    // before it.
    const last = selectionEnd > selectionStart && value[selectionEnd - 1] === "\n" ? selectionEnd - 1 : selectionEnd;
    const to = lineEnd(value, last);
    const lines = value.slice(from, to).split("\n");
    const text = lines.map((line, i) => prefix(i) + line).join("\n");
    const single = lines.length === 1;
    insert(area, from, to, text, single ? [text.length, text.length] : [0, text.length]);
  };

  // Puts `block` on lines of its own at the selection, selecting the part
  // `select` names.
  const putBlock = (area, block, select) => {
    const { selectionStart: from, selectionEnd: to, value } = area;
    const before = from > 0 && value[from - 1] !== "\n" ? "\n\n" : from > 1 && value[from - 2] !== "\n" ? "\n" : "";
    const after = to < value.length && value[to] !== "\n" ? "\n\n" : "";
    insert(area, from, to, before + block + after, [before.length + select[0], before.length + select[1]]);
  };

  const CALLOUTS = ["note", "tip", "warning", "danger", "abstract"];

  const ACTIONS = {
    bold: (area) => wrap(area, "**", "**", "bold text"),
    italic: (area) => wrap(area, "_", "_", "italic text"),
    code: (area) => wrap(area, "`", "`", "code"),
    // A heading of the level chosen (amendment 01 D-06): a heading line's
    // own level is replaced.
    heading: (area, { level }) => {
      const marks = `${"#".repeat(Math.min(Math.max(Number(level) || 2, 1), 6))} `;
      const { selectionStart, selectionEnd, value } = area;
      const from = lineStart(value, selectionStart);
      const last = selectionEnd > selectionStart && value[selectionEnd - 1] === "\n" ? selectionEnd - 1 : selectionEnd;
      const to = lineEnd(value, last);
      const lines = value.slice(from, to).split("\n");
      const text = lines.map((line) => marks + line.replace(/^#{1,6}[ \t]+/, "")).join("\n");
      insert(area, from, to, text, lines.length === 1 ? [text.length, text.length] : [0, text.length]);
    },
    quote: (area) => prefixLines(area, () => "> "),
    bullets: (area) => prefixLines(area, () => "- "),
    numbers: (area) => prefixLines(area, (i) => `${i + 1}. `),
    tasks: (area) => prefixLines(area, () => "- [ ] "),
    wiki: (area) => wrap(area, "[[", "]]", "Document title"),
    link: (area) => {
      const { selectionStart: from, selectionEnd: to, value } = area;
      const label = value.slice(from, to) || "link text";
      const text = `[${label}](https://)`;
      insert(area, from, to, text, [label.length + 3, text.length - 1]);
    },
    block: (area) => {
      const { selectionStart: from, selectionEnd: to, value } = area;
      const inner = value.slice(from, to) || "code";
      putBlock(area, "```\n" + inner + "\n```", [4, 4 + inner.length]);
    },
    // A callout of the kind chosen (amendment 01 D-06), its title
    // selected.
    callout: (area, { kind }) => {
      const name = CALLOUTS.includes(kind) ? kind : "note";
      const { selectionStart: from, selectionEnd: to, value } = area;
      const inner = value.slice(from, to) || "Text";
      const body = inner.split("\n").map((line) => `> ${line}`).join("\n");
      const head = `> [!${name}] `;
      putBlock(area, `${head}Title\n${body}`, [head.length, head.length + 5]);
    },
    table: (area) => {
      putBlock(area, "| Column | Column |\n|---|---|\n| Cell | Cell |", [2, 8]);
    },
  };

  // Tab nests a list item one level, by the width of its parent's marker
  // and the space after it (a nested number becomes 1.); Shift+Tab takes
  // it back. With several lines selected every list line moves. Elsewhere
  // Tab is a tab character, and Shift+Tab removes a tab or up to four
  // spaces from the start of the line (amendment 01 D-05).
  const indentOf = (match) => match[1].length;
  const markerWidth = (match) => match[2].length + match[3].length;
  const indent = (area, out) => {
    const { selectionStart, selectionEnd, value } = area;
    const from = lineStart(value, selectionStart);
    const last = selectionEnd > selectionStart && value[selectionEnd - 1] === "\n" ? selectionEnd - 1 : selectionEnd;
    const to = lineEnd(value, last);
    const lines = value.slice(from, to).split("\n");
    const upper = value.slice(0, from).split("\n").slice(0, -1);
    const items = lines.map((line) => LIST_ITEM.exec(line));
    const single = lines.length === 1;
    if (!items.some(Boolean)) {
      if (single && !out) {
        insert(area, selectionStart, selectionEnd, "\t");
        return;
      }
      const text = lines
        .map((line) => (out ? line.replace(/^(?:\t| {1,4})/, "") : `\t${line}`))
        .join("\n");
      if (text !== lines.join("\n")) {
        insert(area, from, to, text, single ? [text.length, text.length] : [0, text.length]);
      }
      return;
    }
    // The nearest list item above line `i` that `fits`, in the text as it
    // was.
    const above = (i, fits) => {
      for (let j = i - 1; j >= -upper.length; j -= 1) {
        const match = LIST_ITEM.exec(j >= 0 ? lines[j] : upper[upper.length + j]);
        if (match && fits(match)) {
          return match;
        }
      }
      return null;
    };
    const moved = lines.map((line, i) => {
      const item = items[i];
      if (!item) {
        return line;
      }
      const level = indentOf(item);
      if (out) {
        const parent = above(i, (m) => indentOf(m) < level);
        const keep = parent ? indentOf(parent) : 0;
        return line.slice(level - keep);
      }
      // A sibling above gives the width; the first item of a list uses
      // its own marker's.
      const sibling = above(i, (m) => indentOf(m) <= level);
      const width = markerWidth(sibling && indentOf(sibling) === level ? sibling : item);
      const marker = item[2].replace(/^\d+/, "1");
      return " ".repeat(width) + item[1] + marker + line.slice(item[1].length + item[2].length);
    });
    const text = moved.join("\n");
    if (text === lines.join("\n")) {
      return;
    }
    const caret = Math.min(Math.max(selectionStart - from + text.length - (to - from), 0), text.length);
    insert(area, from, to, text, single ? [caret, caret] : [0, text.length]);
  };

  // Enter on a list item continues the list; on an empty item, ends it.
  const LIST_ITEM = /^(\s*)([-*+]|\d+[.)])(\s+)(\[[ xX]\]\s+)?/;
  const continueList = (area, event) => {
    const { selectionStart: at, selectionEnd, value } = area;
    if (at !== selectionEnd) {
      return;
    }
    const start = lineStart(value, at);
    const line = value.slice(start, lineEnd(value, at));
    const match = LIST_ITEM.exec(line);
    if (!match || at < start + match[0].length) {
      return;
    }
    event.preventDefault();
    if (line.slice(match[0].length).trim() === "" && at === start + line.length) {
      insert(area, start, at, "");
      return;
    }
    const [, indent, marker, space, task] = match;
    const number = /^\d+/.exec(marker);
    const next = number ? `${Number(number[0]) + 1}${marker.slice(number[0].length)}` : marker;
    insert(area, at, at, `\n${indent}${next}${space}${task ? "[ ] " : ""}`);
  };

  // --- Drafts (D-12, amendment 01 D-01 and D-02) ----------------------------
  //
  // A draft is kept under its editor's `data-draft-key`
  // (`joedocs-draft:v2:<user>:<action><variant>`) as JSON:
  // `{"v": 2, "text", "base", "at"}`, plus `"project"` on the create page.
  // `base` is the form's concurrency token the text was written against.
  // Anything else under a `joedocs-draft:` key (an earlier format) is never
  // shown, and is removed.

  const storage = (() => {
    try {
      const probe = "joedocs-draft-probe";
      localStorage.setItem(probe, "1");
      localStorage.removeItem(probe);
      return localStorage;
    } catch {
      return null;
    }
  })();

  const DRAFT_PREFIX = "joedocs-draft:";
  const DRAFT_V2 = "joedocs-draft:v2:";

  // Drafts kept in an earlier format are dropped: they could be raw text,
  // or another page's JSON, and are never put in a text area.
  if (storage) {
    try {
      const stale = [];
      for (let i = 0; i < storage.length; i += 1) {
        const key = storage.key(i);
        if (key?.startsWith(DRAFT_PREFIX) && !key.startsWith(DRAFT_V2)) {
          stale.push(key);
        }
      }
      for (const key of stale) {
        storage.removeItem(key);
      }
    } catch {
      // Nothing to tidy.
    }
  }

  // The v2 draft under `key`, or null; a value that is not one is removed.
  const readDraft = (key) => {
    if (!storage || !key) {
      return null;
    }
    let raw = null;
    try {
      raw = storage.getItem(key);
    } catch {
      return null;
    }
    if (raw === null) {
      return null;
    }
    let draft = null;
    try {
      draft = JSON.parse(raw);
    } catch {
      draft = null;
    }
    const valid =
      draft !== null &&
      typeof draft === "object" &&
      draft.v === 2 &&
      typeof draft.text === "string" &&
      typeof draft.base === "string" &&
      (draft.project === undefined || typeof draft.project === "string") &&
      (draft.sent === undefined || typeof draft.sent === "boolean" || typeof draft.sent === "string");
    if (!valid) {
      try {
        storage.removeItem(key);
      } catch {
        // Nothing kept to remove.
      }
      return null;
    }
    return draft;
  };

  const dropDraft = (key) => {
    try {
      if (key) {
        storage?.removeItem(key);
      }
    } catch {
      // Nothing kept to remove.
    }
  };

  // Keeps `text` as the draft under `key`, written against `base`, with the
  // create page's `project` when there is one, and `sent`, the send's ID,
  // when its form has just been sent (amendment 02 D-02, AMD03-D-04).
  // False when the browser would not keep it.
  const writeDraft = (key, text, base, project, sent = "") => {
    if (!key) {
      return true;
    }
    if (!storage) {
      return false;
    }
    const draft = { v: 2, text, base, at: Date.now() };
    if (project !== null) {
      draft.project = project;
    }
    if (sent) {
      draft.sent = sent;
    }
    try {
      storage.setItem(key, JSON.stringify(draft));
      return true;
    } catch {
      // Storage full or refused: the editor works without drafts, and says
      // so (amendment 02 D-03).
      return false;
    }
  };

  // --- One editor -------------------------------------------------------------

  const setUp = (editor) => {
    const area = editor.querySelector("textarea");
    const toolbar = editor.querySelector("[data-toolbar]");
    const preview = editor.querySelector("[data-preview]");
    const status = editor.querySelector("[data-editor-status]");
    const form = editor.closest("form");
    // The picker sits after the form (its own form cannot be inside it).
    const picker = document.getElementById(`${area.id}-picker`);
    if (!(area instanceof HTMLTextAreaElement) || !toolbar || !preview || !form) {
      return;
    }
    // The create page keeps a draft per project (amendment 02 D-01): its
    // key is `data-draft-projects` followed by the chosen project's name.
    const perProject = editor.dataset.draftProjects;
    let draftKey = editor.dataset.draftKey;
    // The token the text is written against; a restored stale draft keeps
    // its own (amendment 01 D-03).
    let draftBase = editor.dataset.draftBase ?? "";
    // A page showing a refused save keeps its text as the draft even when
    // unchanged: it is not on the server (D-02).
    // An uploaded file's text counts as typed too (JD-159 AMD01-D-09).
    const uploaded = editor.hasAttribute("data-draft-uploaded");
    const keepAlways = uploaded || editor.hasAttribute("data-draft-keep");
    const projectField = form?.elements.namedItem("project");
    const chosenProject = () =>
      projectField instanceof HTMLSelectElement ? projectField.value : null;
    const keyOf = (project) => `${perProject}${project}`;
    if (perProject !== undefined && projectField instanceof HTMLSelectElement) {
      draftKey = keyOf(projectField.value);
      // Unreleased builds kept one create draft for every project.
      dropDraft(perProject.replace(/\?project=$/, ""));
    }
    // The create page's project whose different draft the user is asked
    // about, while the choice is open (amendment 02 D-01).
    let offered = null;
    // A draft the browser would not keep is said once, under the text.
    const unkept = editor.querySelector("[data-draft-unkept]");
    const keepDraft = (sent = "") => {
      if (!keepAlways && area.value === area.defaultValue) {
        dropDraft(draftKey);
      } else if (
        !writeDraft(draftKey, area.value, draftBase, chosenProject(), sent) &&
        unkept instanceof HTMLElement
      ) {
        unkept.hidden = false;
      }
    };

    // The status line: words and size.
    const encoder = new TextEncoder();
    const describe = () => {
      if (!status) {
        return;
      }
      const words = area.value.trim() ? area.value.trim().split(/\s+/).length : 0;
      const kib = encoder.encode(area.value).length / 1024;
      status.textContent = `${words} ${words === 1 ? "word" : "words"} · ${kib.toFixed(1)} KiB`;
    };

    // The toolbar is one Tab stop; the arrow keys, Home and End move
    // between its buttons, the ones the window shows.
    const buttons = () =>
      [...toolbar.querySelectorAll(":scope > button")].filter((b) => b.getClientRects().length > 0);
    const rove = (to) => {
      const shown = buttons();
      const target = to && shown.includes(to) ? to : shown.find((b) => b.tabIndex === 0) ?? shown[0];
      for (const b of toolbar.querySelectorAll(":scope > button")) {
        b.tabIndex = b === target ? 0 : -1;
      }
      return target;
    };
    rove();
    NARROW.addEventListener("change", () => {
      rove();
      if (NARROW.matches && editor.dataset.view === "side") {
        setView("write");
      }
    });
    toolbar.addEventListener("focusin", (event) => {
      if (event.target instanceof HTMLButtonElement) {
        rove(event.target);
      }
    });
    toolbar.addEventListener("keydown", (event) => {
      const shown = buttons();
      const at = shown.indexOf(document.activeElement);
      const next = {
        ArrowRight: (at + 1) % shown.length,
        ArrowLeft: (at - 1 + shown.length) % shown.length,
        Home: 0,
        End: shown.length - 1,
      }[event.key];
      if (next === undefined || at === -1) {
        return;
      }
      event.preventDefault();
      rove(shown[next])?.focus();
    });

    // The views: Write, Preview, and Side by side over 720 px.
    let asked = 0;
    let renderer = null;
    const loadRenderer = () => {
      if (typeof pele !== "undefined") {
        return Promise.resolve();
      }
      renderer ??= new Promise((resolve) => {
        const script = document.createElement("script");
        script.src = editor.dataset.peleSrc;
        script.addEventListener("load", resolve);
        script.addEventListener("error", resolve);
        document.head.append(script);
      });
      return renderer;
    };
    const csrf = form.querySelector("input[name=csrf]");
    const render = async () => {
      const mine = ++asked;
      const body = new URLSearchParams();
      body.set("csrf", csrf instanceof HTMLInputElement ? csrf.value : "");
      // The create page's project, when it has one, else the editor's.
      const chosen = form?.elements.namedItem("project");
      body.set("project", (chosen instanceof HTMLSelectElement && chosen.value) || editor.dataset.project || "");
      if (editor.dataset.document) {
        body.set("document", editor.dataset.document);
      }
      body.set("content", area.value);
      preview.setAttribute("aria-busy", "true");
      let html;
      let needsPele = false;
      let highlightSrc = null;
      try {
        const reply = await fetch("/admin/preview", {
          method: "POST",
          body,
          headers: { Accept: "text/html" },
          credentials: "same-origin",
        });
        if (!reply.ok) {
          throw new Error(`the server refused the preview (${reply.status})`);
        }
        html = await reply.text();
        needsPele = reply.headers.get("x-joedocs-needs-pele") === "true";
        highlightSrc = reply.headers.get("x-joedocs-highlight-src");
      } catch (error) {
        if (mine === asked) {
          preview.replaceChildren(
            Object.assign(document.createElement("p"), {
              className: "notice error",
              textContent: `No preview: ${error instanceof Error ? error.message : error}. Your text is kept.`,
            }),
          );
          preview.setAttribute("aria-busy", "false");
        }
        return;
      }
      if (needsPele) {
        await loadRenderer();
      }
      if (mine !== asked) {
        return;
      }
      preview.innerHTML = html;
      // Code to colour (amendment 01 D-09): app.js loads highlight.js
      // from this address on the swap below.
      if (highlightSrc) {
        preview.dataset.highlightSrc = highlightSrc;
      } else {
        delete preview.dataset.highlightSrc;
      }
      preview.setAttribute("aria-busy", "false");
      follow();
      preview.dispatchEvent(new CustomEvent("joedocs:swapped", { bubbles: true }));
    };
    // Side by side (amendment 01 D-07): the preview is as high as the
    // text area, following a drag of its grip, and scrolled to the same
    // proportion.
    const follow = () => {
      if (editor.dataset.view !== "side") {
        return;
      }
      const range = area.scrollHeight - area.clientHeight;
      const at = range > 0 ? area.scrollTop / range : 0;
      preview.scrollTop = at * (preview.scrollHeight - preview.clientHeight);
    };
    area.addEventListener("scroll", follow, { passive: true });
    new ResizeObserver(() => {
      if (area.offsetHeight > 0) {
        editor.style.setProperty("--editor-pane-height", `${area.offsetHeight}px`);
        follow();
      }
    }).observe(area);
    const LABELS = { write: "Write", preview: "Preview", side: "Side by side" };
    const viewsLabel = editor.querySelector("[data-views-label]");
    const viewsButton = editor.querySelector("[data-views-button]");
    // `focus` false (the page's first view) leaves the focus where the
    // page put it.
    const setView = (view, focus = true) => {
      const chosen = view === "side" && NARROW.matches ? "write" : view;
      editor.dataset.view = chosen;
      preview.hidden = chosen === "write";
      for (const choice of editor.querySelectorAll("[data-view-choice]")) {
        choice.setAttribute("aria-checked", String(choice.dataset.viewChoice === chosen));
      }
      if (viewsLabel) {
        viewsLabel.textContent = LABELS[chosen];
      }
      viewsButton?.setAttribute("aria-label", `View: ${LABELS[chosen]}`);
      if (chosen !== "write") {
        render();
      }
      if (!focus) {
        return;
      }
      if (chosen === "preview") {
        viewsButton?.focus();
      } else {
        area.focus();
      }
    };
    setView("write", false);
    // After a draft notice's button goes away, the focus goes to the text,
    // or in Preview, where the text is hidden, to the View button, as
    // choosing Preview does; the view stays as chosen (AMD05-D-01).
    const focusText = () => {
      if (editor.dataset.view === "preview") {
        viewsButton?.focus();
      } else {
        area.focus();
      }
    };
    // The create page's project names where the preview's links resolve:
    // a change renders it again (JD-147 LOW-02); `render` drops older
    // replies.
    form.elements.namedItem("project")?.addEventListener("change", () => {
      if (editor.dataset.view !== "write") {
        render();
      }
    });
    let pending = 0;
    // Text the editor replaces itself (a restored draft, Discard) renders
    // again at once in Preview and Side by side; `render` drops older
    // replies, so the preview shows the text the form sends (AMD03-D-03).
    const renderReplaced = () => {
      if (editor.dataset.view !== "write") {
        clearTimeout(pending);
        render();
      }
    };
    area.addEventListener("input", () => {
      describe();
      keepDraft();
      if (editor.dataset.view === "side") {
        clearTimeout(pending);
        pending = setTimeout(render, 300);
      }
    });

    // Full screen, left by its button or Escape.
    const fullButton = editor.querySelector("[data-fullscreen-button]");
    const setFull = (on) => {
      editor.toggleAttribute("data-fullscreen", on);
      document.documentElement.classList.toggle("editor-fullscreen", on);
      fullButton?.setAttribute("aria-pressed", String(on));
      fullButton?.setAttribute("aria-label", on ? "Leave full screen" : "Full screen");
    };

    // The quick-link picker: a modal dialog over the search suggestions.
    let saved = [0, 0];
    let inserted = false;
    const query = picker?.querySelector("[data-picker-query]");
    const list = picker?.querySelector("[data-picker-list]");
    const said = picker?.querySelector("[data-picker-status]");
    let looked = 0;
    let looking = null;
    const options = () => [...(list?.querySelectorAll("[role=option]") ?? [])];
    const activate = (option) => {
      for (const each of options()) {
        each.setAttribute("aria-selected", String(each === option));
      }
      if (option) {
        query?.setAttribute("aria-activedescendant", option.id);
        option.scrollIntoView({ block: "nearest" });
      } else {
        query?.removeAttribute("aria-activedescendant");
      }
    };
    const choose = (option) => {
      const id = option?.dataset.id;
      if (!id || !picker) {
        return;
      }
      inserted = true;
      picker.close();
      area.focus();
      insert(area, saved[0], saved[1], `((${id}))`);
    };
    const look = async () => {
      if (!(query instanceof HTMLInputElement) || !list || !said) {
        return;
      }
      const text = query.value.trim();
      const mine = ++looked;
      looking?.abort();
      activate(null);
      // The old query's rows go at once: Enter, the arrows and a click
      // choose only among this query's (amendment 01, JD-147 MED-03).
      list.replaceChildren();
      query.setAttribute("aria-expanded", "false");
      if (text.length < 2) {
        said.textContent = "Type two characters or more of a title, an ID or the text.";
        return;
      }
      said.textContent = "Searching…";
      looking = new AbortController();
      const address = new URLSearchParams({ q: text });
      const set = document.querySelector("main[data-project-set]")?.dataset.projectSet;
      if (set) {
        address.set("set", set);
      }
      let page;
      try {
        const reply = await fetch(`/admin/search/suggest?${address}`, {
          signal: looking.signal,
          credentials: "same-origin",
        });
        page = new DOMParser().parseFromString(await reply.text(), "text/html");
      } catch {
        if (mine === looked) {
          said.textContent = "The search did not answer: try again.";
        }
        return;
      }
      if (mine !== looked) {
        return;
      }
      if (!page.getElementById("suggest-list")) {
        list.replaceChildren();
        query.setAttribute("aria-expanded", "false");
        said.textContent = (page.body.textContent ?? "").replace(/\s+/g, " ").trim() || "No answer.";
        return;
      }
      const seen = new Set();
      const rows = [];
      for (const row of page.querySelectorAll(".suggest-row[data-id]")) {
        const id = row.dataset.id;
        if (!id || id === "search" || seen.has(id)) {
          continue;
        }
        seen.add(id);
        const option = document.createElement("div");
        option.className = "qpick-option";
        option.setAttribute("role", "option");
        option.setAttribute("aria-selected", "false");
        option.id = `${picker.id}-${rows.length + 1}`;
        option.dataset.id = id;
        const code = Object.assign(document.createElement("code"), { textContent: id });
        const title = Object.assign(document.createElement("span"), {
          className: "qpick-title",
          textContent: row.querySelector(".suggest-title")?.textContent ?? "",
        });
        const meta = Object.assign(document.createElement("span"), {
          className: "qpick-meta",
          textContent: row.querySelector(".suggest-meta")?.textContent.trim() ?? "",
        });
        option.append(code, " ", title, meta);
        rows.push(option);
      }
      list.replaceChildren(...rows);
      query.setAttribute("aria-expanded", String(rows.length > 0));
      said.textContent =
        rows.length === 0 ? `No documents match ‘${text}’.` : `${rows.length} ${rows.length === 1 ? "document" : "documents"}: the arrow keys choose, Enter inserts.`;
      activate(rows[0] ?? null);
    };
    const openPicker = () => {
      if (!(picker instanceof HTMLDialogElement)) {
        return;
      }
      saved = [area.selectionStart, area.selectionEnd];
      inserted = false;
      if (query instanceof HTMLInputElement) {
        query.value = area.value.slice(saved[0], saved[1]).trim().slice(0, 80);
      }
      picker.showModal();
      query?.focus();
      look();
    };
    if (picker instanceof HTMLDialogElement) {
      query?.addEventListener("input", look);
      query?.addEventListener("keydown", (event) => {
        const all = options();
        const at = all.findIndex((o) => o.getAttribute("aria-selected") === "true");
        if (event.key === "ArrowDown" || event.key === "ArrowUp") {
          event.preventDefault();
          if (all.length > 0) {
            const step = event.key === "ArrowDown" ? 1 : -1;
            activate(all[(at + step + all.length) % all.length]);
          }
        }
      });
      // Enter in the box, or Insert: the chosen document, else the first.
      picker.querySelector("[data-picker-form]")?.addEventListener("submit", (event) => {
        event.preventDefault();
        const all = options();
        choose(all.find((o) => o.getAttribute("aria-selected") === "true") ?? all[0]);
      });
      list?.addEventListener("click", (event) => {
        const option = event.target instanceof Element ? event.target.closest("[role=option]") : null;
        choose(option);
      });
      picker.addEventListener("close", () => {
        looking?.abort();
        if (!inserted) {
          area.focus();
          area.setSelectionRange(saved[0], saved[1]);
        }
      });
    }

    // The Markdown help (amendment 01 D-08): a modal dialog, opened by the
    // toolbar's button or More's item; closing it gives the focus back to
    // the toolbar's button, or to More on a narrow screen.
    const help = document.getElementById(`${area.id}-help`);
    const helpButton = toolbar?.querySelector(":scope > [data-help-button]");
    const moreButton = toolbar?.querySelector(":scope > .editor-more-button");
    help?.addEventListener("close", () => {
      const back = helpButton && helpButton.getClientRects().length > 0 ? helpButton : moreButton;
      back?.focus();
    });

    // The toolbar's buttons and the More menu's items.
    const act = (name, choice = {}) => {
      if (editor.dataset.view === "preview") {
        setView("write");
      }
      if (name === "quick") {
        openPicker();
        return;
      }
      ACTIONS[name]?.(area, choice);
    };
    editor.addEventListener("click", (event) => {
      const target = event.target instanceof Element ? event.target : null;
      const md = target?.closest("[data-md]");
      if (md instanceof HTMLElement && md.dataset.md) {
        act(md.dataset.md, { level: md.dataset.level, kind: md.dataset.kind });
        return;
      }
      const opener = target?.closest("[data-help-button]");
      if (opener && help instanceof HTMLDialogElement) {
        opener.closest("[popover]")?.hidePopover();
        help.showModal();
        return;
      }
      const choice = target?.closest("[data-view-choice]");
      if (choice instanceof HTMLElement && choice.dataset.viewChoice) {
        setView(choice.dataset.viewChoice);
        return;
      }
      if (target?.closest("[data-fullscreen-button]")) {
        setFull(!editor.hasAttribute("data-fullscreen"));
      }
    });

    // Shortcuts, list continuation, and Escape out of full screen. Tab
    // indents; Escape, then Tab or Shift+Tab, leaves the text, once, so
    // the focus is never trapped (WCAG 2.1.2).
    let leaving = false;
    area.addEventListener("blur", () => {
      leaving = false;
    });
    area.addEventListener("keydown", (event) => {
      if (event.isComposing) {
        return;
      }
      if (event.key === "Tab" && !event.ctrlKey && !event.metaKey && !event.altKey) {
        if (leaving) {
          leaving = false;
          return;
        }
        event.preventDefault();
        if (editor.dataset.view === "preview") {
          return;
        }
        indent(area, event.shiftKey);
        return;
      }
      if (!["Shift", "Control", "Alt", "Meta"].includes(event.key)) {
        leaving = event.key === "Escape";
      }
      const mod = (event.ctrlKey || event.metaKey) && !event.altKey;
      const key = event.key.toLowerCase();
      if (mod && !event.shiftKey && ["b", "i", "k"].includes(key)) {
        event.preventDefault();
        act({ b: "bold", i: "italic", k: "link" }[key]);
      } else if (event.key === "Enter" && !mod && !event.shiftKey && !event.altKey) {
        continueList(area, event);
      }
    });
    editor.addEventListener("keydown", (event) => {
      if (
        event.key === "Escape" &&
        editor.hasAttribute("data-fullscreen") &&
        !event.defaultPrevented &&
        !(event.target instanceof Element && event.target.closest("[popover], dialog"))
      ) {
        event.preventDefault();
        setFull(false);
      }
    });

    // A field the browser must show (empty, or too long) is never hidden
    // in Preview.
    area.addEventListener("invalid", () => {
      if (editor.dataset.view === "preview") {
        setView("write");
      }
    });
    // Each send has its own ID (AMD03-D-04), set in `draft_sent` here,
    // before the page's checks, so that the size check counts it.
    const sentField = form.elements.namedItem("draft_sent");
    form.addEventListener("submit", (event) => {
      if (sentField instanceof HTMLInputElement) {
        sentField.value = Array.from(crypto.getRandomValues(new Uint8Array(16)), (b) =>
          b.toString(16).padStart(2, "0"),
        ).join("");
      }
      // After the page's own checks (the size check prevents a send), a
      // stopped form stays editable. The draft stays until the page a
      // successful save lands on removes it (amendment 01 D-02).
      setTimeout(() => {
        if (event.defaultPrevented && editor.dataset.view === "preview" && offered === null) {
          setView("write");
        }
      });
    });

    // Once the page lets the form go (a listener on the window runs after
    // the page's own checks on the document), the draft is marked as sent:
    // only the page a successful save lands on removes a marked draft, and
    // any later write clears the mark (amendment 02 D-02). A send of the
    // page's own text leaves the draft key as it is: what it holds may be
    // another tab's text (AMD03-D-02). The mark is the send's own ID, sent
    // in `draft_sent`: its result page removes the draft only while the
    // draft still holds it (AMD03-D-04).
    window.addEventListener("submit", (event) => {
      if (event.target !== form || event.defaultPrevented) {
        return;
      }
      if (
        (keepAlways || area.value !== area.defaultValue) &&
        sentField instanceof HTMLInputElement &&
        sentField.value
      ) {
        keepDraft(sentField.value);
      }
    });

    // A kept draft that differs from the page's text comes back, with a
    // notice offering to discard it. A refused save's page keeps the text
    // and token it was sent instead (amendment 02 D-03).
    const notice = editor.querySelector("[data-draft-notice]");
    const kept = keepAlways ? null : readDraft(draftKey);
    if (kept !== null && kept.text !== area.value) {
      area.value = kept.text;
      if (notice instanceof HTMLElement) {
        notice.hidden = false;
      }
    }
    // Another project chosen on the create page: the text's draft moves
    // with it, never over a different draft of that project without the
    // user's choice (amendment 02 D-01).
    const choice = editor.querySelector("[data-draft-choice]");
    const ask = choice?.querySelector("[data-draft-choice-ask]");
    const gone = editor.querySelector("[data-draft-gone]");
    const offer = (key) => {
      offered = key;
      const name = choice.querySelector("[data-draft-choice-project]");
      if (name) {
        name.textContent = projectField.value || "(not chosen)";
      }
      choice.hidden = false;
    };
    const closeChoice = () => {
      offered = null;
      if (choice instanceof HTMLElement) {
        choice.hidden = true;
      }
      if (ask instanceof HTMLElement) {
        ask.hidden = true;
      }
    };
    const restore = (text) => {
      area.value = text;
      if (notice instanceof HTMLElement) {
        notice.hidden = false;
      }
      area.dispatchEvent(new Event("input", { bubbles: true }));
      renderReplaced();
    };
    if (perProject !== undefined && projectField instanceof HTMLSelectElement) {
      projectField.addEventListener("change", () => {
        closeChoice();
        if (gone instanceof HTMLElement) {
          gone.hidden = true;
        }
        const next = keyOf(projectField.value);
        if (next === draftKey) {
          return;
        }
        const theirs = readDraft(next);
        const typed = keepAlways || area.value !== area.defaultValue;
        if (!typed) {
          draftKey = next;
          if (theirs !== null && theirs.text !== area.value) {
            restore(theirs.text);
          }
        } else if (theirs === null || theirs.text === area.value) {
          dropDraft(draftKey);
          draftKey = next;
          keepDraft();
        } else if (choice instanceof HTMLElement) {
          // Until the user chooses, the text stays under the old key.
          offer(next);
        }
      });
      // An uploaded file's text never replaces a different draft by
      // itself: until the user chooses, it is kept under no key.
      const theirs = uploaded ? readDraft(draftKey) : null;
      if (theirs !== null && theirs.text !== area.value && choice instanceof HTMLElement) {
        offer(draftKey);
        draftKey = "";
      }
      // Restore it reads the chosen project's draft before the choice
      // closes. When another tab saved or discarded it meanwhile, the
      // text's draft moves to that project, as choosing a project that
      // keeps no draft does, and the page says so (AMD04-D-01).
      choice?.querySelector("[data-draft-restore]")?.addEventListener("click", () => {
        const next = offered;
        const theirs = next === null ? null : readDraft(next);
        closeChoice();
        if (next === null) {
          return;
        }
        if (theirs !== null) {
          draftKey = next;
          restore(theirs.text);
        } else {
          dropDraft(draftKey);
          draftKey = next;
          keepDraft();
          if (gone instanceof HTMLElement) {
            const name = gone.querySelector("[data-draft-gone-project]");
            if (name) {
              name.textContent = projectField.value;
            }
            gone.hidden = false;
          }
        }
        focusText();
      });
      // While the choice is open, neither Create nor Enter sends the form:
      // the text would go to one project with its draft under the other
      // (AMD03-D-01). This runs before the page's checks and busy state.
      form.addEventListener("submit", (event) => {
        if (offered === null) {
          return;
        }
        event.preventDefault();
        if (ask instanceof HTMLElement) {
          ask.hidden = false;
        }
        const restoreButton = choice?.querySelector("[data-draft-restore]");
        if (restoreButton instanceof HTMLElement) {
          restoreButton.focus();
        }
      });
      choice?.querySelector("[data-draft-keep-text]")?.addEventListener("click", () => {
        const next = offered;
        closeChoice();
        if (next !== null) {
          dropDraft(draftKey);
          draftKey = next;
          keepDraft();
          focusText();
        }
      });
    }
    // The form's concurrency token: a document's or project's revision, or
    // a comment's `shown` hash (amendment 01 D-03).
    const tokenField = form.elements.namedItem("revision") ?? form.elements.namedItem("shown");
    const pageBase = editor.dataset.draftBase ?? "";
    const stale = editor.querySelector("[data-draft-stale]");
    // Saves against revision `base` from now on: the form, its live
    // warning and the draft follow it.
    const saveAgainst = (base) => {
      draftBase = base;
      if (tokenField instanceof HTMLInputElement) {
        tokenField.value = base;
      }
      if (form.dataset.revision !== undefined) {
        form.dataset.revision = base;
        if (form.dataset.diff) {
          const diff = new URL(form.dataset.diff, location.origin);
          diff.searchParams.set("from", base);
          form.dataset.diff = `${diff.pathname}${diff.search}`;
        }
        form.dispatchEvent(new CustomEvent("joedocs:revision", { detail: base }));
      }
    };
    // A draft written against an older token keeps it, so a save of a file
    // changed since is refused rather than written over it.
    if (kept !== null && kept.base !== "" && pageBase !== "" && kept.base !== pageBase) {
      saveAgainst(kept.base);
      if (stale instanceof HTMLElement) {
        if (tokenField?.name === "revision" && editor.dataset.draftDiff) {
          const diff = new URL(editor.dataset.draftDiff, location.origin);
          diff.searchParams.set("from", kept.base);
          diff.searchParams.set("to", pageBase);
          const link = document.createElement("a");
          link.href = `${diff.pathname}${diff.search}`;
          link.target = "_blank";
          link.rel = "noopener";
          link.textContent = "See what changed";
          const use = document.createElement("button");
          use.type = "button";
          use.className = "secondary";
          use.dataset.useRevision = pageBase;
          use.textContent = `Use revision ${pageBase}`;
          stale.replaceChildren(
            `It was written against revision ${kept.base}, and this is now revision ${pageBase}: saving it is refused if the text changed since. `,
            link,
            " (it opens in a new tab), then ",
            use,
            " to save your text over it.",
          );
        } else {
          stale.replaceChildren(
            "It was written before this changed, so saving it is refused: copy what you need, then discard the draft.",
          );
        }
        stale.hidden = false;
      }
    }
    // Use revision M, on the conflict notice or the stale draft's: the
    // next save replaces M, which the user has seen.
    document.addEventListener("click", (event) => {
      const use = event.target instanceof Element ? event.target.closest("[data-use-revision]") : null;
      if (!(use instanceof HTMLElement) || tokenField?.name !== "revision") {
        return;
      }
      const base = use.dataset.useRevision ?? "";
      saveAgainst(base);
      keepDraft();
      const said = document.createElement("span");
      said.textContent = `Your next save replaces revision ${base}.`;
      use.replaceWith(said);
      focusText();
    });
    if (keepAlways) {
      keepDraft();
    }
    notice?.querySelector("[data-draft-discard]")?.addEventListener("click", () => {
      dropDraft(draftKey);
      saveAgainst(pageBase);
      if (stale instanceof HTMLElement) {
        stale.hidden = true;
      }
      area.value = area.defaultValue;
      if (notice instanceof HTMLElement) {
        notice.hidden = true;
      }
      describe();
      renderReplaced();
      focusText();
    });
    describe();
  };

  for (const editor of document.querySelectorAll("[data-editor]")) {
    setUp(editor);
  }

  // --- The edit page's change warning ----------------------------------------

  // The edit page (`form[data-edit-stream]`, JD-141 REQ-08) follows the
  // document's live stream from the revision it was opened at, and when
  // another write lands, says so above the form with a link to what
  // changed; the text is left as it is. An archive says the document is
  // gone. The stream closes while the tab is hidden and when the form is
  // sent.
  const followChanges = (form) => {
    const notice = document.querySelector("[data-edit-changed]");
    let opened = Number(form.dataset.revision || 0);
    let source = null;
    let ended = false;
    const show = (text, href) => {
      if (!(notice instanceof HTMLElement)) {
        return;
      }
      notice.replaceChildren(text);
      if (href) {
        const link = document.createElement("a");
        link.href = href;
        // A new tab, so the text here stays (amendment 01 D-03).
        link.target = "_blank";
        link.rel = "noopener";
        link.textContent = "See what changed";
        notice.append(" ", link, ".");
      }
      notice.hidden = false;
    };
    const close = () => {
      source?.close();
      source = null;
      delete form.dataset.following;
    };
    const open = () => {
      if (ended || source || document.hidden) {
        return;
      }
      source = new EventSource(`${form.dataset.editStream}?revision=${encodeURIComponent(opened)}`);
      // Marked while the stream is open, so a test can wait for it.
      source.addEventListener("open", () => {
        form.dataset.following = "";
      });
      source.addEventListener("revision", (event) => {
        const now = Number(event.data);
        if (now > opened) {
          show(
            `This document changed since you opened it (revision ${opened}, now ${now}); if this file changed, saving will be refused and your text kept.`,
            `${form.dataset.diff}&to=${encodeURIComponent(now)}`,
          );
        }
      });
      source.addEventListener("gone", () => {
        ended = true;
        close();
        show("This document was archived since you opened it: it can no longer be saved.", null);
      });
      source.addEventListener("error", () => {
        if (source?.readyState === EventSource.CLOSED) {
          // Refused on opening (the session ended): stop, quietly.
          ended = true;
          close();
        }
      });
    };
    document.addEventListener("visibilitychange", () => {
      if (document.hidden) {
        close();
      } else {
        open();
      }
    });
    // The page saves against another revision now (a stale draft, or Use
    // revision): follow from it.
    form.addEventListener("joedocs:revision", (event) => {
      opened = Number(event.detail || 0);
      if (notice instanceof HTMLElement) {
        notice.hidden = true;
      }
      close();
      open();
    });
    // A sent form is done with the stream; one the page stopped (the size
    // check) still follows it (JD-147 MED-06). The other listeners run
    // first, so the check is after the event.
    form.addEventListener("submit", (event) => {
      setTimeout(() => {
        if (!event.defaultPrevented) {
          ended = true;
          close();
        }
      });
    });
    window.addEventListener("pagehide", close);
    open();
  };

  for (const form of document.querySelectorAll("form[data-edit-stream]")) {
    followChanges(form);
  }

  // --- The upload page ---------------------------------------------------------

  // The upload page (JD-159 REQ-05): the script reads the chosen file,
  // checks its name, size and that it is UTF-8, and sends its text as a
  // form field to the preview, which the server answers with the page
  // filled in. The server checks again, and stores nothing until Create.
  const uploadForm = document.querySelector("form[data-upload]");
  if (uploadForm instanceof HTMLFormElement) {
    const fields = uploadForm.elements;
    const chooser = document.getElementById("upload-file");
    const refusal = uploadForm.querySelector("[data-upload-refused]");
    const previewButton = uploadForm.querySelector("[data-upload-preview]");
    const refuse = (text) => {
      refusal.textContent = text;
      refusal.hidden = false;
      chooser.value = "";
    };
    // Sends the form to the preview. The browser takes the fields before
    // `requestSubmit` returns, so they go back at once: a send stopped as
    // too long leaves the page as it was.
    const show = (name, text, busy) => {
      const body = fields.content.value;
      const create = uploadForm.dataset.busy;
      if (name) {
        fields.chosen_name.value = name;
        fields.upload.value = text;
        fields.content.value = "";
      }
      uploadForm.dataset.busy = busy;
      uploadForm.requestSubmit(previewButton);
      uploadForm.dataset.busy = create;
      fields.chosen_name.value = "";
      fields.upload.value = "";
      fields.content.value = body;
    };
    chooser.addEventListener("change", async () => {
      const file = chooser.files[0];
      refusal.hidden = true;
      if (!file) {
        return;
      }
      if (!/.\.md$/i.test(file.name)) {
        refuse(`"${file.name}" is not a Markdown file: choose one whose name ends in .md.`);
        return;
      }
      const limit = Number(uploadForm.dataset.maxDocumentBytes);
      if (file.size > limit) {
        refuse(`"${file.name}" is ${file.size} bytes, over the limit of ${limit}.`);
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
      show(file.name, text, "Reading the file…");
      chooser.value = "";
    });
    // Links resolve in the project, so another project renders again.
    document.getElementById("new-project")?.addEventListener("change", () => {
      if (fields.file_name.value) {
        show("", "", "Rendering again…");
      }
    });
    // The note names the type it was written for.
    document.getElementById("new-type")?.addEventListener("change", () => {
      uploadForm.querySelector("[data-status-note]")?.remove();
    });
    // The heading Title adds above a file's text follows what is typed.
    // (A page shows a text's headings one level down.)
    const heading = uploadForm.querySelector("[data-upload-heading]");
    const title = uploadForm.querySelector("[data-upload-title]");
    title?.addEventListener("input", () => {
      const text = title.value.trim();
      heading?.replaceChildren(...(text ? [Object.assign(document.createElement("h2"), { textContent: text })] : []));
    });
  }

  // --- Tags as capsules --------------------------------------------------------

  // The Tags field (`templates/tags_field.html`, JD-159 AMD01-REQ-03): a
  // comma, Tab or Enter turns the typed text into a capsule. The page's own
  // field stays in the form, hidden, and always holds every tag, the one
  // being typed too, separated by commas: the server reads what it always
  // did.
  const announce = (text) => {
    const region = document.getElementById("live-region");
    if (region) {
      region.textContent = text;
    }
  };
  // The server's rule (`check_tag` in `document/front_matter.rs`); the
  // samples in `document/tag_samples.json` test both.
  const TAG = /^[\p{Alphabetic}\p{N}_/-]+$/u;
  const TAG_RULE = "A tag is letters, digits, _, - or /, and not only digits.";
  const tagAllowed = (tag) => TAG.test(tag) && !/^[0-9]+$/.test(tag);
  // Where the pointer is pressed, a capsule waits for its release: it could
  // move the button under it, and the click would miss.
  let pressed = false;
  document.addEventListener("pointerdown", () => { pressed = true; }, true);
  for (const type of ["pointerup", "pointercancel"]) {
    document.addEventListener(type, () => { pressed = false; }, true);
  }

  const setUpTags = (root) => {
    const field = root.querySelector("input[name=tags]");
    const hint = root.querySelector(".hint");
    if (!(field instanceof HTMLInputElement) || !field.form || !hint) {
      return;
    }
    const entry = document.createElement("input");
    entry.type = "text";
    entry.id = field.id;
    entry.autocomplete = "off";
    entry.autocapitalize = "none";
    entry.spellcheck = false;
    field.id = `${entry.id}-sent`;
    field.type = "hidden";
    const refused = document.createElement("p");
    refused.className = "tag-refused";
    refused.id = `${entry.id}-refused`;
    refused.hidden = true;
    entry.setAttribute("aria-describedby", `${refused.id} ${hint.id}`);
    hint.textContent = "Press comma, Tab or Enter after each tag. Leave it empty for none.";
    const list = document.createElement("ul");
    list.setAttribute("role", "list");
    list.setAttribute("aria-label", "Tags added");
    const box = document.createElement("div");
    box.className = "tag-box";
    box.append(list, entry);
    field.after(box, refused);

    const tags = [];
    const store = () => {
      const typed = entry.value.trim();
      field.value = [...tags, ...(typed ? [typed] : [])].join(", ");
    };
    const check = () => {
      const bad = tags.filter((tag) => !tagAllowed(tag));
      refused.hidden = bad.length === 0;
      refused.textContent = bad.length ? `Not allowed: ${bad.join(", ")}. ${TAG_RULE}` : "";
      entry.setCustomValidity(bad.length ? `Remove the tags that are not allowed. ${TAG_RULE}` : "");
      store();
    };
    const remove = (tag, item) => {
      tags.splice(tags.indexOf(tag), 1);
      item.remove();
      check();
      announce(`Tag ${tag} removed`);
      entry.focus();
    };
    // Adds each of `texts` that is not empty or there already, and says so.
    const add = (texts, quiet = false) => {
      const said = [];
      for (const tag of texts.map((text) => text.trim()).filter(Boolean)) {
        if (tags.includes(tag)) {
          said.push(`${tag} is already there`);
          continue;
        }
        tags.push(tag);
        const item = document.createElement("li");
        const allowed = tagAllowed(tag);
        item.className = allowed ? "tag" : "tag tag-bad";
        const name = document.createElement("span");
        name.textContent = tag;
        const button = document.createElement("button");
        button.type = "button";
        button.textContent = "\u00d7";
        button.title = "Remove";
        button.setAttribute("aria-label", `Remove tag ${tag}${allowed ? "" : ", not allowed"}`);
        button.addEventListener("click", () => remove(tag, item));
        item.append(name, button);
        list.append(item);
        said.push(allowed ? `Tag ${tag} added` : `Tag ${tag} is not allowed. ${TAG_RULE}`);
      }
      check();
      if (!quiet && said.length) {
        announce(said.join(". "));
      }
    };
    const take = () => {
      const typed = entry.value;
      entry.value = "";
      add(typed.split(","));
    };
    // The comma is taken from the text, not from a key: a phone's keyboard
    // names none, and a paste has none. A paste of several is taken whole.
    const split = (pasted) => {
      if (!entry.value.includes(",")) {
        store();
        return;
      }
      const parts = entry.value.split(",");
      entry.value = pasted ? "" : parts.pop().trimStart();
      add(parts);
    };
    entry.addEventListener("input", (event) => {
      if (event.isComposing) {
        store();
      } else {
        split(event.inputType === "insertFromPaste");
      }
    });
    entry.addEventListener("compositionend", () => split(false));
    entry.addEventListener("keydown", (event) => {
      if (event.isComposing || event.ctrlKey || event.altKey || event.metaKey) {
        return;
      }
      if ((event.key === "Enter" || (event.key === "Tab" && !event.shiftKey)) && entry.value.trim()) {
        event.preventDefault();
        take();
      } else if (event.key === "Backspace" && !entry.value && !event.repeat && tags.length) {
        event.preventDefault();
        remove(tags[tags.length - 1], list.lastElementChild);
      }
    });
    entry.addEventListener("blur", () => {
      if (!pressed) {
        take();
        return;
      }
      const later = () => setTimeout(() => {
        if (document.activeElement !== entry) {
          take();
        }
      });
      document.addEventListener("pointerup", later, { once: true });
    });
    box.addEventListener("click", (event) => {
      if (event.target === box) {
        entry.focus();
      }
    });
    // Before the page's own checks and busy state.
    field.form.addEventListener("submit", (event) => {
      take();
      if (!entry.checkValidity()) {
        event.preventDefault();
        event.stopImmediatePropagation();
        entry.reportValidity();
      }
    }, true);
    add(field.value.split(","), true);
  };
  for (const root of document.querySelectorAll("[data-tags]")) {
    setUpTags(root);
  }

  // --- The create page's statuses --------------------------------------------

  // The create page (JD-141 REQ-09) offers, as Status, the statuses a new
  // document of the chosen type may start in (`data-starts`, a JSON map
  // of type to statuses); changing the type changes them, keeping the
  // status chosen when the new type allows it, else the server's default
  // (`data-default`), else the first.
  const startStatus = document.getElementById("new-status");
  const startType = document.getElementById("new-type");
  if (startStatus instanceof HTMLSelectElement && startType instanceof HTMLSelectElement) {
    let starts = {};
    try {
      starts = JSON.parse(startStatus.dataset.starts || "{}");
    } catch {
      starts = {};
    }
    startType.addEventListener("change", () => {
      const choices = Array.isArray(starts[startType.value]) ? starts[startType.value] : [];
      const was = startStatus.value;
      const chosen = choices.includes(was)
        ? was
        : choices.includes(startStatus.dataset.default)
          ? startStatus.dataset.default
          : choices[0];
      startStatus.replaceChildren(...choices.map((value) => new Option(value, value, false, value === chosen)));
    });
  }
})();
