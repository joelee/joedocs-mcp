# DESIGN.md - the admin web interface

Design rules for the admin web interface (`src/web/`, `templates/`). Plans and changes to it follow them. How to build a page (templates, routes, live filters, the scripts) is in [docs/developer-guide.md](docs/developer-guide.md#web-interface); this file says what a page should be.

## Browsers and JavaScript

- **JavaScript is required.** The web interface needs a browser with JavaScript turned on. Pages may depend on `app.js`, htmx and the bundled scripts (`filters.js`, `board.js`, `document.js`) with no fallback. Do not plan or build a no-JavaScript fallback unless the user asks for one. The few fallbacks that exist (a filter form's button, dialogs opened by invoker commands) may stay; nothing needs to keep working without scripts, and tests need not check it.
- **Supported browsers: current Chrome and Firefox.** Every change to a page is checked in both before it is done: by mouse and keyboard, in the light and dark themes, and at desktop width and 390 px. A difference between the two is a bug to fix or a decision for the user, never left unrecorded.
- **Tested.** `tests/web.rs` checks every page's markup, addresses and accessibility basics; the browser checks above cover what the scripts do.

## Filtering and sorting

- **The filter parts are how a page filters.** `src/web/assets/filters.js` and the "Filter parts" section of `app.css` provide:
  - the pill, for a short group of values (several at once);
  - the searchable picker, for a long group (several values, or one with `data-picker-single`);
  - the active-filter chips, with the count of filters in force and Clear all;
  - the switch, for an on-or-off filter;
  - the View menu, for the sort, the order and other view choices.

  The Board (JD-70, JD-71), Documents, Search and Archive use them; a typed filter (Search's front matter) is a chip too, while it holds text. A page that filters reuses them, and the shared server-side parts that build their choices and refuse unknown values, rather than building its own controls.
- **The address holds the view.** Several values are one comma-separated key (`?project=a,b`), each value URL-encoded, and values at their defaults are left out. Repeated keys are also read. An address naming an unknown value is refused with `400` and a way back. Filters apply as they change, and the address follows, so a view can be shared and reloaded.

## Look and structure

- **No build step, no framework:** hand-written HTML templates, `app.css` and plain JavaScript files, served as cached assets.
- **No inline script or style** (the Content-Security-Policy). Behaviour is event listeners in the bundled scripts; positions that move are set through the CSSOM.
- **Menus are popovers** (`popover`, opened by a `popovertarget` button): they close on a click outside them, on Escape and once an item is chosen, and give focus back to their button. A `<details>` that stays open until clicked again is not a menu (JD-84). The Actions menus and the username menu (0.6.3, JD-98) are popovers; the arrow keys move between a menu's items, choices (`menuitemradio`, with `aria-checked`, in a labelled `role="group"`) included. The side navigation's Menu, a `<details>` on narrow screens, is a disclosure that shows the navigation, not a popup menu, so it stays one.
- **Native, labelled controls underneath every part** (checkboxes, radio buttons, selects, buttons), each with an `id` and a `<label for>`, so names and states come from the browser.
- **Both themes** through the `light-dark()` design tokens at the top of `app.css`, with at least 4.5:1 contrast in each.
- **Phone width:** every page is usable at 390 px wide with no sideways scroll; popovers become bottom sheets on narrow screens.
- **Announcements:** changes a script makes (results updated, a filter cleared) are announced through the page's live region.
- **Project sets are a personal part** (0.6.3): a signed-in user's own, switched in the username menu, whose button shows the active set's name beside the username ("All Projects" for a user with sets and none active), cut with an ellipsis and never causing a sideways scroll; its accessible name is "<user>, project set <name>". A user with no sets, and an admin token's session, see the username only. After a switch the next page announces "Showing <name>".
- **Settings pages are cards in tabs** (0.6.3, the Account page): a summary of facts under the heading, then tabs that are links, one address each (`/admin/account`, `/admin/account?tab=security`), the current one `aria-current="page"`, as on a document's page. Each tab is a grid of cards, each a `<section class="card">` labelled by its `<h2>`, two columns on wide screens and one on narrow ones. A form that changes something sensitive, such as the password, opens in a dialog from its card's button rather than sitting open on the page.
- **An open page keeps its project set** (0.6.3): a signed-in user's page carries its set token (`data-project-set` on `<main>`; the set's ID and a fingerprint of its projects, never its name), and every later request it makes (a results fragment, the Board's grid and card preview) sends it as `set`. When the set has changed since, the reply is the reload notice in place of the content: "Your project set changed: reload to continue", a warning with a Reload button, announced, and nothing from either set. Full page loads ignore `set`.
- **A link to a project outside the set gets the neutral page** (0.6.3): a page whose address names, in `project`, a project outside the active set shows a page that says so without naming the project anywhere, title included, and offers one button, "Switch to All Projects and open it", which returns to the same address. A name that is no project keeps the page's own refusal.
- **Personal parts are a signed-in user's only:** stars (☆ and ★), the Only starred switches and the Overview's Starred and Recently viewed panels show only in a signed-in user's session, never in an admin token's (JD-83 Q-04), and an address naming them is refused there. Each user's marks are their own: no other user, and no agent, sees them.
- **Status icons are emoji with a name:** 🏗️ (being built) and 🗃️ (a multi-file document) are each `role="img"` with an `aria-label` and a `title` saying what they mean, so nothing is carried by the emoji alone.
- **Dialogs: Enter accepts, Escape cancels** (JD-89). A dialog's form has one submit button, its action, styled as the primary (or danger) button; Cancel is `type="button"` and closes its dialog with `commandfor` and `command="close"`, so Enter in a field never cancels. A dialog with no field opens with focus on its action (`autofocus`), so Enter accepts it. Every dialog is modal, including one the server sends open after refusing its form, so Escape cancels it.
- **Notices that need a person are banners at the top of the page** (JD-89): the `AGENTS.md` notice is a `.notice.warn` block (the warning colours, both themes) before the page's own content, on the Board, the Overview and the Project page. It says what changed, who changed it and when, in words, links to the change, and carries its one action (Mark reviewed) as a real form button, reachable by keyboard; it wraps at 390 px. A notice that only a signed-in user may clear shows that action to signed-in users only, and says so to an admin token's session.
- **Each project has a page** (`/admin/projects/{name}`): its details, its document counts (each linking its filtered list) and keys, and its own files (`ABOUT.md` first) rendered as document bodies are, each with an empty state that says how the file is written; its actions are in an Actions menu, as on a document's page. Wherever a project's name is shown in a table or a document's breadcrumb, it links there.
