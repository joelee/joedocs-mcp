// Answering a document's questions on its page (JD-179 STEP-10). The server
// writes every part: the control behind each question, the line at the top,
// the bar, the panel with a form for each question, and the check before
// sending (`src/web/pages/answering.rs`). This script opens and closes them,
// saves each answer as it is given, tries again when it cannot, and puts the
// parts of each reply in their places. An answer the server does not have yet
// is kept in this browser (localStorage) until it does.
(() => {
  "use strict";

  const parts = document.querySelector("[data-ua-parts]");
  if (!parts) {
    return;
  }

  const SAVE_MS = 500;
  const RETRY_MS = 4000;
  const TIMEOUT_MS = 15000;
  const FILLED = "Saved as you answer";
  const root = document.documentElement;
  const narrow = matchMedia("(max-width: 1000px)");
  const touch = matchMedia("(pointer: coarse)");

  // --- What is on the page ------------------------------------------------
  const page = () => document.querySelector("[data-doc-page]");
  const named = (el, attribute, id) => el?.querySelector(`[${attribute}="${CSS.escape(id)}"]`) || null;
  const panel = () => parts.querySelector("[data-ua-panel]");
  const bar = () => parts.querySelector("[data-ua-bar]");
  const checking = () => parts.querySelector("[data-ua-check]");
  const formOf = (id) => named(parts, "data-ua-form", id);
  const buttonOf = (id) => named(page(), "data-ua", id);
  const locked = () => "locked" in parts.dataset;
  // Whether an agent accepted the answer in `form`, which then stays as it
  // is while other questions are open.
  const isAccepted = (form) => "accepted" in form.dataset;
  // The questions in the order of the text.
  let order = [...parts.querySelectorAll("[data-ua-form]")].map((form) => form.dataset.uaForm);
  const forms = () => order.map(formOf).filter(Boolean);

  // The question the panel shows.
  let open = null;

  const announce = (text) => {
    const region = document.getElementById("live-region");
    if (region) {
      region.textContent = text;
    }
  };
  // What a reader must know that no part of the page says.
  const tell = (text) => {
    const line = document.createElement("p");
    line.className = "notice warn";
    line.setAttribute("role", "status");
    line.textContent = text;
    page()?.querySelector("[data-ua-head]")?.before(line);
  };
  const short = (text, chars) => {
    const line = [...text.replace(/\s+/g, " ").trim()];
    return line.length <= chars ? line.join("") : `${line.slice(0, chars - 1).join("").trimEnd()}…`;
  };

  // --- A question's form --------------------------------------------------
  const typedOf = (form) => form.querySelector("[name=text], [name=own]");
  const chosenOf = (form) => form.querySelector("input[name=answer]:checked");
  const commentOf = (form) => form.querySelector("[name=comment]")?.value || "";
  const valueOf = (form) => {
    const chosen = chosenOf(form);
    if (chosen && !("uaOther" in chosen.dataset)) {
      return chosen.value;
    }
    return chosen || !form.querySelector("input[name=answer]") ? typedOf(form)?.value || "" : "";
  };
  const labelOf = (form) => {
    const chosen = chosenOf(form);
    return chosen && !("uaOther" in chosen.dataset)
      ? chosen.closest("label").querySelector("[data-ua-label]").textContent
      : valueOf(form);
  };
  // Writes an answer kept in this browser into its form.
  const fill = (form, { answer, comment }) => {
    if (answer !== undefined) {
      const choices = [...form.querySelectorAll("input[name=answer]")];
      const other = choices.find((choice) => "uaOther" in choice.dataset);
      const choice = choices.find((one) => one !== other && one.value === answer);
      for (const one of choices) {
        one.checked = one === (choice || (answer && other));
      }
      const typed = typedOf(form);
      if (typed) {
        typed.value = choice ? "" : answer;
      }
    }
    const note = form.querySelector("[name=comment]");
    if (note) {
      note.value = comment;
      note.closest("details").open ||= Boolean(comment);
    }
  };

  // --- Answers the server does not have yet -------------------------------
  // By question: `{ answer, comment, at, file, revision, links, refused }`.
  // `answer` is left out while only the comment changed; `at` is when it was
  // given, by the server's clock; `revision` is the one whose question was
  // answered, `file` what the file was called then, and `links` what the
  // question's links led to, as the server says it; `refused` is why the
  // server will not have it. A Map, as a question's ID may be `__proto__`.
  const unsaved = new Map();
  // Where they are kept: under what the server calls the file whatever its
  // path is, as another file can take that (AMD02-D-02).
  const keyOf = () => `joedocs-answers:${parts.dataset.user}:${parts.dataset.document}:${parts.dataset.fileId}`;
  const read = (key) => {
    try {
      const { base, answers } = JSON.parse(localStorage.getItem(key));
      return { base, answers: new Map(answers) };
    } catch {
      return null;
    }
  };
  // Another tab of this page may keep answers of its own there. `key` is that
  // of another file when the page has come to show this one since.
  const keep = (saved = [], key = keyOf()) => {
    const isHere = key === keyOf();
    const before = read(key);
    const base = isHere ? parts.dataset.base : before?.base;
    const answers = before && before.base === base ? before.answers : new Map();
    for (const [id, one] of saved) {
      if (answers.get(id)?.at <= one.at) {
        answers.delete(id);
      }
    }
    for (const [id, one] of isHere ? unsaved : []) {
      answers.set(id, one);
    }
    try {
      if (answers.size) {
        localStorage.setItem(key, JSON.stringify({ base, answers: [...answers] }));
      } else {
        localStorage.removeItem(key);
      }
    } catch {
      // Without storage they are kept while the page is open.
    }
  };
  const waiting = () => [...unsaved.keys()];
  // Takes `batch`, answers the server has or that are left out, out of what
  // is kept; not one that the person changed since.
  const settle = (batch, key = keyOf()) => {
    for (const [id, one] of batch) {
      if (unsaved.get(id) === one) {
        unsaved.delete(id);
      }
    }
    keep(batch, key);
  };

  // --- Painting what the server has not said yet --------------------------
  let word = FILLED;
  let trouble = false;
  const say = (text, bad = false) => {
    word = text;
    if (bad && !trouble) {
      announce(text);
    }
    trouble = bad;
    paintWord();
  };
  const paintWord = () => {
    const form = open && formOf(open);
    const saved = form?.querySelector("[data-ua-saved]");
    if (saved && !locked() && !isAccepted(form)) {
      const refused = unsaved.get(open)?.refused;
      saved.textContent = refused ? `Not saved: ${refused}` : word;
      saved.classList.toggle("ua-trouble", Boolean(refused) || trouble);
    }
    const mark = bar()?.querySelector("[data-ua-unsaved]");
    if (mark) {
      mark.hidden = !trouble && !waiting().some((id) => unsaved.get(id).refused);
    }
  };
  const paintButton = (form) => {
    const button = buttonOf(form.dataset.uaForm);
    if (!button) {
      return;
    }
    const given = "given" in form.dataset;
    const text = given ? `✓ ${short(labelOf(form), 28)}` : "Answer";
    button.className = given ? "ua ua-done" : "ua";
    button.textContent = text;
    button.setAttribute("aria-label", `${text}, ${form.dataset.uaForm}: ${button.dataset.question}`);
  };
  const isOpenQuestion = (form) => "needed" in form.dataset || "changed" in form.dataset;
  const paintBar = () => {
    const el = bar();
    const all = forms();
    const done = all.filter((form) => "given" in form.dataset).length;
    if (el) {
      el.hidden = locked() || (el.hidden && !waiting().length);
      el.querySelector("[data-ua-tally]").textContent = `${done} of ${all.length}`;
      const next = el.querySelector("[data-ua-act=unanswered]");
      if (done === all.length) {
        next.setAttribute("aria-disabled", "true");
      } else {
        next.removeAttribute("aria-disabled");
      }
      const left = all.filter(isOpenQuestion).map((form) => form.dataset.uaForm);
      const send = el.querySelector("[data-ua-act=check]");
      send.classList.toggle("ua-dim", left.length > 0);
      if (left.length) {
        send.title = `${left.length} question${left.length === 1 ? "" : "s"} still to answer: ${left.join(", ")}`;
      } else {
        send.removeAttribute("title");
      }
    }
    root.classList.toggle("ua-has-bar", Boolean(el && !el.hidden));
  };
  // Shows the answer in `form` as the person's, before the server has it.
  const paint = (form) => {
    const given = Boolean(valueOf(form).trim());
    form.toggleAttribute("data-given", given);
    form.removeAttribute("data-changed");
    form.toggleAttribute("data-needed", !given && "required" in form.dataset);
    paintButton(form);
  };

  // The person changed the form: its answer, or only its comment.
  const gave = (form, answered) => {
    const id = form.dataset.uaForm;
    const typed = typedOf(form);
    if (answered && typed?.validity.badInput) {
      say("Not saved: this question takes a number", true);
      return;
    }
    const before = unsaved.get(id);
    const page = { file: parts.dataset.file, revision: form.dataset.revision, links: form.dataset.links };
    const { file, revision, links } = before && !answered ? before : page;
    unsaved.set(id, {
      ...(answered || before?.answer !== undefined ? { answer: valueOf(form) } : {}),
      comment: commentOf(form),
      // Later than the one it replaces, which another tab may have kept.
      at: Math.max(Math.round(Date.now() + ahead), (before?.at ?? 0) + 1),
      file,
      revision,
      links,
    });
    keep();
    if (answered) {
      paint(form);
    }
    if (!trouble) {
      word = "Saving…";
    }
    paintBar();
    paintWord();
    clearTimeout(timer);
    timer = setTimeout(flush, SAVE_MS);
  };

  // --- The server's clock -------------------------------------------------
  // How far it is ahead of this device's, in milliseconds. Each reply, and
  // each new revision, says what it showed. It was on its way after that, so
  // the largest difference is the closest one; the first is that of the page
  // itself.
  // An answer is so dated too early by as long as that reply took, but not
  // earlier than what the page showed, which it therefore replaces (unless
  // the clock was set back in between). Only one given at almost the same
  // moment in another window, and shown in neither, can win although older.
  const [visit] = performance.getEntriesByType("navigation");
  let ahead = Number(parts.dataset.now) - performance.timeOrigin - visit.responseStart;
  const learn = (shown, asked = 0) => {
    // It showed this no sooner than it was asked, when that is known. When
    // that cannot be, this device's clock was set since.
    const isSet = shown - asked < ahead;
    const least = shown - Date.now();
    ahead = isSet ? least : Math.max(ahead, least);
  };

  // --- Talking to the server ----------------------------------------------
  class Refused extends Error {
    constructor(message, status) {
      super(message);
      this.status = status;
    }
  }
  const SIGNED_OUT = "you are signed out: sign in again in another tab, and this page goes on";
  const address = (path) => `/admin/documents/${parts.dataset.document}/answers${path}`;
  // Without `fields` it reads the form. Each request names the file with the
  // revision at which it was called so: the server finds it wherever it is.
  const request = async (path, fields, options = {}) => {
    const { file, revision } = parts.dataset;
    const asked = Date.now();
    let response;
    try {
      response = await fetch(fields ? address(path) : `${address(path)}?${new URLSearchParams({ file, revision })}`, {
        method: fields ? "POST" : "GET",
        credentials: "same-origin",
        signal: AbortSignal.timeout(TIMEOUT_MS),
        body: fields && new URLSearchParams({ csrf: parts.dataset.csrf, ...fields }),
        ...options,
      });
    } catch {
      throw new Refused("the server does not answer", 0);
    }
    if (response.redirected) {
      throw new Refused(SIGNED_OUT, 401);
    }
    const reply = await response.json().catch(() => null);
    if (!response.ok || !reply) {
      throw new Refused(reply?.error?.message || `the server answered ${response.status}`, response.status);
    }
    learn((reply.form || reply).now, asked);
    return reply;
  };
  // One request at a time, so that no older reply comes after a newer one.
  let queue = Promise.resolve();
  const inTurn = (job) => {
    const done = queue.then(job);
    queue = done.catch(() => {});
    return done;
  };
  const parsed = (reply) => new DOMParser().parseFromString(reply.parts, "text/html");
  // A request of the page's own does not count as the person's, which would
  // keep the session from its idle limit.
  const AUTOMATIC = { headers: { "X-JoeDocs-Refresh": "auto" } };
  // Goes on after a refusal of the server's, never after a fault in here.
  const refusal = (error) => {
    if (!(error instanceof Refused)) {
      throw error;
    }
    return error;
  };
  const load = () =>
    inTurn(async () => {
      place(parsed(await request("", null, AUTOMATIC)));
    });

  const bodyOf = (batch) => ({
    file: batch[0][1].file,
    revision: batch[0][1].revision,
    base: parts.dataset.base,
    // What is undefined is left out.
    answers: JSON.stringify(batch.map(([question, { answer, comment, at, links }]) => ({ question, answer, comment, at, links }))),
  });
  // The answers to send next: those given at one revision, the lowest.
  const nextBatch = () => {
    const left = [...unsaved].filter(([, one]) => !one.refused);
    const first = Math.min(...left.map(([, one]) => Number(one.revision)));
    return left.filter(([, one]) => Number(one.revision) === first);
  };

  let timer = null;
  // The person may have signed in again: the page's token must be read anew.
  let renew = false;
  let renewed = false;
  // Sends what the server does not have; tells whether it has everything.
  const save = async () => {
    let alone = false;
    let batch = nextBatch();
    if (!batch.length) {
      return !waiting().length;
    }
    while (batch.length) {
      const key = keyOf();
      if (alone) {
        batch = batch.slice(0, 1);
      }
      try {
        if (renew) {
          place(parsed(await request("", null, AUTOMATIC)));
          renew = false;
        } else {
          const reply = await request("", bodyOf(batch));
          settle(batch, key);
          renewed = false;
          place(parsed(reply));
        }
      } catch (error) {
        refusal(error);
        if (key !== keyOf()) {
          // The page shows another file by now, and saves what is for that.
          return false;
        }
        if (error.status === 400 && batch.length > 1) {
          alone = true;
        } else if (error.status === 400) {
          const [[id, one]] = batch;
          if (unsaved.get(id) === one) {
            one.refused = error.message;
          }
          announce(`${id} is not saved: ${error.message}`);
        } else {
          failed(error);
          if (error.status === 409) {
            // Another window sent its answers, or an agent accepted one of
            // these: show what is there now, and save what can still be.
            const before = waiting().length;
            load()
              .then(() => {
                if (waiting().length && waiting().length < before) {
                  return flush();
                }
              })
              .catch(refusal);
          }
          return false;
        }
      }
      batch = nextBatch();
    }
    say(waiting().length ? "" : "Saved");
    return !waiting().length;
  };
  const failed = (error) => {
    const away = error.status === 0 || error.status >= 500 || error.status === 429;
    const out = error.status === 401 || (error.status === 403 && !renewed);
    if (out) {
      renew = true;
      renewed = error.status === 403;
    }
    if (away || out) {
      clearTimeout(timer);
      timer = setTimeout(flush, RETRY_MS);
    }
    say(away ? "Not saved yet, trying again" : `Not saved: ${error.message}`, true);
  };
  const flush = () => {
    clearTimeout(timer);
    return inTurn(save);
  };
  // The page may never come back: a last try that outlives it.
  const leave = () => {
    const batch = nextBatch();
    const key = keyOf();
    if (batch.length) {
      request("", bodyOf(batch), { keepalive: true }).then(() => settle(batch, key)).catch(refusal);
    }
  };

  // --- Putting the parts of a reply, or of a new revision, in place -------
  const nameOf = (el) =>
    [el.tagName, el.dataset.uaAct, el.dataset.uaId, el.getAttribute("href"), el.getAttribute("commandfor")].join(" ");
  const CONTROLS = "a[href], button, summary";
  // Puts `fresh` where `now` is, when it differs; the focus stays on the same
  // control, or on the first one there.
  const swapIn = (now, fresh) => {
    if (!now || !fresh || now.isEqualNode(fresh)) {
      return;
    }
    const active = document.activeElement;
    const held = now.contains(active) ? nameOf(active) : null;
    const next = document.importNode(fresh, true);
    now.replaceWith(next);
    next.dispatchEvent(new CustomEvent("joedocs:placed", { bubbles: true }));
    if (held) {
      const controls = [...next.querySelectorAll(CONTROLS)];
      (controls.find((el) => nameOf(el) === held) || controls[0])?.focus({ preventScroll: true });
    }
  };
  // Brings the form of an unchanged question up to date where it stands, so
  // that what is being typed in it, and the cursor, stay.
  const sync = (now, fresh) => {
    const id = now.dataset.uaForm;
    const mine = unsaved.has(id);
    for (const name of ["given", "needed", "changed"]) {
      if (!mine) {
        now.toggleAttribute(`data-${name}`, name in fresh.dataset);
      }
    }
    now.dataset.revision = fresh.dataset.revision;
    const foot = now.querySelector(".ua-foot");
    if (now.dataset.place !== fresh.dataset.place) {
      now.dataset.place = fresh.dataset.place;
      now.querySelector(".ua-count").replaceChildren(...document.importNode(fresh.querySelector(".ua-count"), true).childNodes);
      swapIn(foot, fresh.querySelector(".ua-foot"));
    }
    if (mine) {
      return;
    }
    const [was, is] = [now, fresh].map((form) => form.querySelector(".ua-stale"));
    if (was && !is) {
      if (was.contains(document.activeElement)) {
        now.querySelector(".ua-count").focus({ preventScroll: true });
      }
      was.remove();
    } else if (is && !was) {
      now.querySelector(".ua-answer").before(document.importNode(is, true));
    } else {
      swapIn(was, is);
    }
    const controls = "input, textarea";
    const given = [...fresh.querySelectorAll(controls)];
    [...now.querySelectorAll(controls)].forEach((control, i) => {
      if (control.type === "radio") {
        if (control.checked !== given[i].checked) {
          control.checked = given[i].checked;
        }
      } else if (control.value !== given[i].value) {
        control.value = given[i].value;
      }
    });
    if (open !== id) {
      now.querySelector(".ua-note").open = fresh.querySelector(".ua-note").open;
    }
  };
  const placeButtons = (next) => {
    for (const fresh of next.querySelectorAll("[data-ua]")) {
      const button = buttonOf(fresh.dataset.ua);
      if (button) {
        button.className = fresh.className;
        button.textContent = fresh.textContent;
        button.dataset.question = fresh.dataset.question;
        button.setAttribute("aria-label", fresh.getAttribute("aria-label"));
      }
    }
  };
  // Puts the forms of `next` in place. Gives what a reader must hear of it.
  const placeForms = (next, wasLocked) => {
    const news = [];
    const changed = [];
    const fresh = [...next.querySelectorAll("[data-ua-form]")];
    const known = new Set(fresh.map((form) => form.dataset.uaForm));
    for (const form of forms()) {
      if (!known.has(form.dataset.uaForm)) {
        if (open === form.dataset.uaForm) {
          close();
          news.push(`${form.dataset.uaForm} is no longer asked`);
        }
        const left = unsaved.get(form.dataset.uaForm);
        if (left?.refused) {
          // Nobody can correct it any more.
          settle([[form.dataset.uaForm, left]]);
        }
        form.remove();
      }
    }
    for (const form of fresh) {
      const id = form.dataset.uaForm;
      const now = formOf(id);
      const isSealed = locked() || wasLocked || isAccepted(form) || (now && isAccepted(now));
      if (now && now.dataset.asked === form.dataset.asked && !isSealed) {
        sync(now, form);
        continue;
      }
      if (now && "changed" in form.dataset && !("changed" in now.dataset)) {
        changed.push(id);
      }
      const put = document.importNode(form, true);
      const shown = open === id && now;
      const held = shown && now.contains(document.activeElement);
      put.hidden = !shown;
      if (now) {
        now.replaceWith(put);
      } else {
        panel().append(put);
      }
      if (unsaved.has(id) && !locked()) {
        fill(put, unsaved.get(id));
      }
      put.dispatchEvent(new CustomEvent("joedocs:placed", { bubbles: true }));
      if (held) {
        focusIn(put);
      }
    }
    order = fresh.map((form) => form.dataset.uaForm);
    if (changed.length) {
      news.push(`${changed.length} question${changed.length === 1 ? "" : "s"} you answered changed: ${changed.join(", ")}`);
    }
    return news;
  };
  // Has `parts` say what `fresh` says of the file.
  const describe = (fresh) => {
    for (const { name } of [...parts.attributes]) {
      if (name !== "class" && !fresh.hasAttribute(name)) {
        parts.removeAttribute(name);
      }
    }
    for (const { name, value } of fresh.attributes) {
      parts.setAttribute(name, value);
    }
  };
  const replaceAll = (fresh) => {
    parts.replaceChildren(...document.importNode(fresh, true).childNodes);
    order = [...parts.querySelectorAll("[data-ua-form]")].map((form) => form.dataset.uaForm);
  };
  // The page has come to show another file, which took the path of the one it
  // showed (AMD02-REQ-01). What was not saved for that one stays kept for it.
  const turnTo = (fresh) => {
    const left = waiting().join(", ");
    leave();
    clearTimeout(timer);
    close({ focus: false });
    unsaved.clear();
    describe(fresh);
    replaceAll(fresh);
    word = FILLED;
    trouble = false;
    start();
    if (left) {
      tell(`This page shows another file now. What you answered to ${left} is kept for the file that was here: open that one to go on.`);
    }
  };
  // Puts `next`, the parsed parts of a reply or a whole page, in place.
  // `inCheck` is set by the check itself, which then shows what is new.
  const place = (next, { swapped = false, inCheck = false } = {}) => {
    const fresh = next.querySelector("[data-ua-parts]");
    if (!fresh) {
      // The person may no longer answer.
      close({ focus: false });
      parts.replaceChildren();
      order = [];
      paintBar();
      return;
    }
    if (fresh.dataset.user !== parts.dataset.user) {
      // Somebody else signed in meanwhile: nothing here is theirs.
      location.reload();
      return;
    }
    if (fresh.dataset.fileId !== parts.dataset.fileId) {
      // A reply about the file that was here before is not for this page.
      if (swapped) {
        turnTo(fresh);
      }
      return;
    }
    if (!swapped && Number(fresh.dataset.revision) < Number(parts.dataset.revision)) {
      // It was on its way when the new revision came, after which the
      // answers are read again.
      return;
    }
    const wasLocked = locked();
    if (fresh.dataset.base !== parts.dataset.base && waiting().length) {
      // The server has a whole set that is newer than these.
      lost(fresh.dataset.sent);
    }
    leaveAccepted([...fresh.querySelectorAll("[data-ua-form]")]);
    describe(fresh);
    let news = [];
    if (!panel() || !fresh.querySelector("[data-ua-panel]")) {
      close({ focus: false });
      replaceAll(fresh);
    } else {
      news = placeForms(next, wasLocked);
      bar().hidden = fresh.querySelector("[data-ua-bar]").hidden;
      placeDialog("ua-revoke", fresh);
      if (!inCheck) {
        placeDialog("ua-check", fresh);
      }
    }
    if (!swapped) {
      placeButtons(next);
      swapIn(page()?.querySelector("[data-ua-head]"), next.querySelector("[data-ua-head]"));
      swapIn(page()?.querySelector("[data-ua-side]"), next.querySelector("[data-ua-side]"));
      const tab = [...(page()?.querySelectorAll("nav.tabs a") || [])].find((a) => a.pathname.endsWith("/comments"));
      if (tab) {
        tab.textContent = `Comments (${parts.dataset.comments})`;
      }
    }
    for (const id of locked() ? [] : waiting()) {
      const form = formOf(id);
      if (form && unsaved.get(id).answer !== undefined) {
        paint(form);
      }
    }
    paintBar();
    paintWord();
    mark();
    if (news.length) {
      // After document.js has said that there is a new revision.
      setTimeout(() => {
        const before = document.getElementById("live-region")?.textContent;
        announce([...(before && swapped ? [before] : []), ...news].join(". "));
      });
    }
  };
  // A dialog that is open is left as the person sees it.
  const placeDialog = (id, fresh) => {
    const now = parts.querySelector(`#${id}`);
    const next = fresh.querySelector(`#${id}`);
    if (now?.open) {
      return;
    }
    now?.remove();
    if (next) {
      parts.append(document.importNode(next, true));
    }
  };
  const lost = (sent) => {
    const gone = waiting().join(", ");
    settle([...unsaved]);
    tell(`${sent || "Another set of answers"} was sent from another window before this one could save its answers to ${gone}. They are left out.`);
  };

  // An agent accepted some answers of `all`, the forms, before what the
  // person changed in them was saved: the accepted ones stay.
  const leaveAccepted = (all) => {
    const late = all.filter(isAccepted).map((form) => form.dataset.uaForm).filter((id) => unsaved.has(id));
    if (late.length) {
      settle(late.map((id) => [id, unsaved.get(id)]));
      tell(`An agent accepted your ${late.length === 1 ? "answer" : "answers"} to ${late.join(", ")} before a change to ${late.length === 1 ? "it" : "them"} was saved. The accepted ${late.length === 1 ? "answer stays" : "answers stay"}.`);
    }
  };

  // --- Opening and closing ------------------------------------------------
  const BLOCK = "li, p, h1, h2, h3, h4, h5, h6, td, th, dd, dt, blockquote";
  // What of the text asks question `id`: one block, or all from its address
  // to its control.
  const blocksOf = (id) => {
    const end = buttonOf(id);
    const start = page()?.querySelector(`#${CSS.escape(`q-${id}`)}`);
    if (!end || !start || start === end) {
      return end ? [end.closest(BLOCK) || end.parentElement] : [];
    }
    const range = document.createRange();
    range.setStartBefore(start);
    range.setEndAfter(end);
    const around = range.commonAncestorContainer;
    if (start.parentElement === around && end.parentElement === around) {
      return [end.closest(BLOCK) || around];
    }
    const child = (el) => (el.parentElement === around ? el : child(el.parentElement));
    const blocks = [];
    for (let el = child(start); el; el = el.nextElementSibling) {
      if (el !== start) {
        blocks.push(el);
      }
      if (el === child(end)) {
        break;
      }
    }
    return blocks;
  };
  // Marks the open question in the text.
  const mark = () => {
    for (const el of document.querySelectorAll(".ua-now")) {
      el.classList.remove("ua-now", "ua-now-part");
    }
    for (const button of page()?.querySelectorAll("[data-ua]") || []) {
      button.setAttribute("aria-expanded", String(button.dataset.ua === open));
    }
    const blocks = open ? blocksOf(open) : [];
    for (const el of blocks) {
      el.classList.add("ua-now");
      el.classList.toggle("ua-now-part", blocks.length > 1);
    }
    const revoke = parts.querySelector("[data-ua-revoke]");
    if (revoke) {
      // The page shown after revoking opens this question again. No element
      // has the address: the browser would move the focus to it.
      const action = revoke.getAttribute("action").replace(/#.*/, "");
      revoke.setAttribute("action", open ? `${action}#amend-${open}` : action);
    }
    return blocks;
  };
  const focusIn = (form) => {
    // On a touch screen a field's focus would raise the keyboard at once.
    const target = touch.matches
      ? null
      : form.querySelector(".ua-answer input:checked") || form.querySelector(".ua-answer input, .ua-answer textarea");
    (target || form.querySelector(".ua-count")).focus({ preventScroll: true });
  };
  const show = (id) => {
    const form = formOf(id);
    if (!form) {
      return;
    }
    open = id;
    for (const one of forms()) {
      one.hidden = one !== form;
    }
    panel().hidden = false;
    panel().scrollTop = 0;
    // Under the top bar on a small screen, so the most room is left below.
    const top = document.querySelector(".topbar")?.getBoundingClientRect().height || 56;
    root.style.setProperty("--ua-top", `${Math.round(top)}px`);
    mark()[0]?.scrollIntoView({ block: narrow.matches ? "start" : "center", behavior: "auto" });
    paintWord();
    focusIn(form);
  };
  const close = ({ focus = true } = {}) => {
    if (!open) {
      return;
    }
    const button = buttonOf(open);
    open = null;
    panel().hidden = true;
    mark();
    if (focus) {
      button?.focus({ preventScroll: true });
    }
  };
  // The questions Previous and Next lead to: not the accepted ones, while
  // others can still be answered.
  const free = () => forms().filter((form) => !isAccepted(form)).map((form) => form.dataset.uaForm);
  // The one after the open question, or before it when `n` is negative.
  const beside = (n) => {
    const from = open ? order.indexOf(open) : n > 0 ? -1 : order.length;
    const that = free().filter((id) => (n > 0 ? order.indexOf(id) > from : order.indexOf(id) < from));
    return n > 0 ? that[0] : that.at(-1);
  };
  const step = (n) => show(beside(n) || open);
  const nextUnanswered = () => {
    const left = forms().filter((form) => !("given" in form.dataset)).map((form) => form.dataset.uaForm);
    const next = left.find((id) => order.indexOf(id) > order.indexOf(open)) || left[0];
    if (next) {
      show(next);
    }
  };
  // Next: what is filled in is the person's answer now, a suggestion too.
  const goOn = (form) => {
    const last = !beside(1);
    if (!locked()) {
      if (!("given" in form.dataset) && valueOf(form).trim()) {
        gave(form, true);
      }
      if (waiting().length) {
        flush();
      }
    }
    const left = forms().filter(isOpenQuestion);
    // The bar shows while there is something to send.
    const started = !bar().hidden || forms().some((one) => "given" in one.dataset);
    if (!last) {
      step(1);
    } else if (locked() || isAccepted(form) || !started) {
      close();
    } else if (left.length) {
      show(left[0].dataset.uaForm);
    } else {
      check();
    }
  };

  // --- Checking and sending -----------------------------------------------
  const warn = (text) => {
    const alert = checking()?.querySelector("[data-ua-alert]");
    if (alert) {
      alert.textContent = text;
      alert.hidden = !text;
    }
  };
  // Brings the check up to date, and opens it when it is not; `text` says
  // why nothing was sent.
  const check = async (text = "") => {
    close({ focus: false });
    const key = keyOf();
    let problem = text;
    let next = null;
    const saved = await flush();
    try {
      next = parsed(await inTurn(() => request("", null)));
      place(next, { inCheck: true });
    } catch (error) {
      refusal(error);
      problem = `Not sent: ${error.message}.`;
    }
    if (key !== keyOf()) {
      return;
    }
    const refused = waiting().find((id) => unsaved.get(id).refused);
    if (!problem && refused) {
      problem = `Not sent: the answer to ${refused} is not saved: ${unsaved.get(refused).refused}.`;
    } else if (!problem && !saved) {
      problem = "Not sent: the server does not have all of your answers yet. Try again in a moment.";
    }
    const dialog = checking();
    const fresh = next?.querySelector("[data-ua-check]");
    if (!dialog || (next && !fresh)) {
      // They were sent from another window meanwhile.
      dialog?.close();
      dialog?.remove();
      focusHead();
      return;
    }
    if (fresh) {
      dialog.replaceChildren(...document.importNode(fresh, true).childNodes);
      Object.assign(dialog.dataset, fresh.dataset);
    }
    warn(problem);
    if (dialog.open) {
      dialog.querySelector("[autofocus]")?.focus();
    } else {
      // Where the focus goes back to when it is closed.
      if (document.activeElement === document.body) {
        bar().querySelector("[data-ua-act=check]").focus();
      }
      dialog.showModal();
    }
  };
  const focusHead = () => page()?.querySelector("[data-ua-top] a")?.focus();
  let sending = false;
  const send = async (kind) => {
    const dialog = checking();
    if (sending) {
      return;
    }
    if (waiting().length) {
      await check();
      return;
    }
    const button = dialog.querySelector(kind === "feedback" ? "[data-ua-act=feedback]" : "[type=submit]");
    sending = true;
    button.setAttribute("aria-busy", "true");
    warn("");
    try {
      const { file, revision, state } = dialog.dataset;
      const reply = await inTurn(() => request(`/${kind}`, { file, revision, state }));
      dialog.close();
      place(parsed(reply.form));
      focusHead();
      announce(`Sent as ${reply.comment_id}`);
    } catch (error) {
      refusal(error);
      if (error.status === 0 || error.status === 401) {
        warn(`Not sent: ${error.message}.`);
      } else {
        // What was checked is not what is there now: show that.
        await check(`Not sent: ${error.message.replace(/\.$/, "")}.`);
      }
    } finally {
      sending = false;
      button.removeAttribute("aria-busy");
    }
  };

  // --- What the person does -----------------------------------------------
  const ACTS = {
    open: (el) => show(el.dataset.uaId),
    close: () => close(),
    back: () => step(-1),
    on: () => step(1),
    previous: () => step(-1),
    unanswered: nextUnanswered,
    check: () => check(),
    feedback: () => send("feedback"),
    change: (el) => {
      checking().close();
      show(el.dataset.uaId);
    },
    keep: (el) => {
      gave(formOf(el.dataset.uaId), true);
      check();
    },
    move: (el) => {
      const form = el.closest("form");
      const note = form.querySelector("[name=comment]");
      note.value = [note.value, el.dataset.uaText].filter(Boolean).join("\n");
      note.closest("details").open = true;
      note.focus();
      gave(form, false);
    },
    leave: (el) => {
      const form = el.closest("form");
      fill(form, { answer: "", comment: commentOf(form) });
      gave(form, true);
      goOn(form);
    },
  };
  document.addEventListener("click", (event) => {
    const target = event.target instanceof Element ? event.target : null;
    const button = target?.closest("[data-ua]");
    if (button) {
      if (button.dataset.ua === open) {
        close();
      } else {
        show(button.dataset.ua);
      }
      return;
    }
    const act = target?.closest("[data-ua-act]");
    if (act && !(act instanceof HTMLAnchorElement && (event.ctrlKey || event.metaKey || event.shiftKey))) {
      event.preventDefault();
      if (act.getAttribute("aria-disabled") !== "true") {
        ACTS[act.dataset.uaAct]?.(act);
      }
    }
  });
  parts.addEventListener("click", (event) => {
    // A tap on the suggestion, selected already, changes nothing, but is the
    // person's choice all the same.
    const form = event.target.closest("[data-ua-form]");
    if (event.target.matches("input[type=radio]") && !("given" in form.dataset)) {
      gave(form, true);
    }
  });
  parts.addEventListener("input", (event) => {
    const form = event.target.closest("[data-ua-form]");
    if (!form) {
      return;
    }
    if (event.target.name === "own") {
      form.querySelector("[data-ua-other]").checked = true;
    } else if ("uaOther" in event.target.dataset) {
      typedOf(form).focus();
    }
    gave(form, event.target.name !== "comment");
  });
  parts.addEventListener("submit", (event) => {
    const form = event.target;
    if (form.matches("[data-ua-form]")) {
      event.preventDefault();
      goOn(form);
    } else if (form.closest("[data-ua-check]")) {
      event.preventDefault();
      send("submit");
    }
  });
  document.addEventListener("keydown", (event) => {
    if (event.key === "Escape" && open && !event.defaultPrevented && !document.querySelector("dialog[open], :popover-open")) {
      event.preventDefault();
      close();
    } else if (event.key === "Enter" && (event.ctrlKey || event.metaKey) && event.target.matches("[data-ua-form] textarea")) {
      event.preventDefault();
      event.target.form.requestSubmit();
    }
  });

  // --- The page, its revisions and its windows ----------------------------
  // The control in the page's own text that has the focus: a new revision
  // takes the element away, and with it the focus.
  let held = null;
  document.addEventListener("focusin", (event) => {
    held = event.target.closest("[data-doc-page] :is([data-ua], [data-ua-head] *, [data-ua-side] *)") ? event.target : null;
  });
  document.addEventListener("joedocs:swapped", (event) => {
    const next = event.detail?.page;
    if (!next) {
      return;
    }
    const now = next.querySelector("[data-ua-parts]")?.dataset.now;
    if (now) {
      // Before it is shown: an answer given from then on is later.
      learn(Number(now));
    }
    const lostFocus = held && !held.isConnected && document.activeElement === document.body ? held : null;
    place(next, { swapped: true });
    if (lostFocus) {
      const controls = [...page().querySelectorAll("[data-ua], [data-ua-head] :is(a, button), [data-ua-side] :is(a, summary)")];
      const again = lostFocus.dataset.ua ? buttonOf(lostFocus.dataset.ua) : controls.find((el) => nameOf(el) === nameOf(lostFocus));
      again?.focus({ preventScroll: true });
    }
    // An answer may have been saved while the revision was on its way.
    refresh();
  });
  // What another window or browser of the same person did, or the agent.
  const refresh = () => {
    if (waiting().length) {
      flush();
    }
    load().catch(refusal);
  };
  document.addEventListener("visibilitychange", () => {
    if (document.hidden) {
      leave();
    } else {
      refresh();
    }
  });
  addEventListener("pagehide", leave);
  addEventListener("online", refresh);
  addEventListener("focus", refresh);

  // How much of the window a phone's keyboard covers.
  const keyboard = () => {
    const view = window.visualViewport;
    const covered = view ? Math.max(0, innerHeight - view.height - view.offsetTop) : 0;
    root.style.setProperty("--ua-keyboard", `${Math.round(covered)}px`);
  };
  window.visualViewport?.addEventListener("resize", keyboard);
  window.visualViewport?.addEventListener("scroll", keyboard);

  // --- At the start -------------------------------------------------------
  // Fills in what this browser kept for the file, and saves it.
  const start = () => {
    const kept = read(keyOf());
    for (const [id, one] of kept?.answers || []) {
      unsaved.set(id, one);
    }
    if (kept?.base === parts.dataset.base) {
      leaveAccepted(forms());
      for (const [id, one] of unsaved) {
        const form = formOf(id);
        if (form && !locked()) {
          fill(form, one);
          if (one.answer !== undefined) {
            paint(form);
          }
        }
      }
      flush();
    } else if (kept) {
      lost(parts.dataset.sent);
    }
    paintBar();
  };
  start();
  const here = new URL(location.href);
  if (here.searchParams.get("done") === "revoked") {
    const id = here.hash.replace(/^#amend-/, "");
    here.searchParams.delete("done");
    here.hash = "";
    history.replaceState(history.state, "", here);
    if (!locked()) {
      show(free().includes(id) ? id : free()[0]);
    }
  }
})();
