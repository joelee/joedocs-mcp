# Themes

The web interface's colours come from a theme (0.6.6). This guide explains how themes work, how to choose them, and how to add your own. The [reference](reference/admin-web-interface.md#themes) has the same rules in brief, and [configuration.md](configuration.md) lists the keys.

## 1. What a theme is

A theme is a palette for one mode, light or dark. Every page has two slots, one light theme and one dark theme, and shows one of them at a time: the light or dark button at the top switches between them, and until it is used the browser's system preference picks.

- **The server's default** fills the two slots for everyone who has not chosen: `admin.web_theme_light` and `admin.web_theme_dark`, both `joedocs` unless you set them. The installed app (0.7.5) takes its window colours from the default light theme, for everyone.
- **A signed-in user's own choice**, from the Account page's **Appearance** tab, fills them for that user alone, on every page they open.
- **`joedocs`** is JoeDocs' own colours, in both modes. With both keys at `joedocs` and no user choice, every page looks as it did before themes.
- **The print page** is always JoeDocs light.

A theme changes colours only: never the layout, the fonts or what a page shows.

## 2. The bundled themes

Ten palettes are built in, five light and five dark. Each is the palette [Omarchy](https://github.com/basecamp/omarchy) ships, with a licence notice beside it in the source (`src/web/themes/palettes/<name>.LICENSE`).

| Name | Shown as | Mode | Colours from |
| --- | --- | --- | --- |
| `catppuccin-latte` | Catppuccin Latte | light | [Catppuccin](https://github.com/catppuccin/catppuccin) Latte |
| `flexoki-light` | Flexoki Light | light | [Flexoki](https://github.com/kepano/flexoki) |
| `lupine` | Lupine | light | Omarchy's own. Its ok, warning and bad colours are purple, blue and magenta. |
| `rose-pine` | Rosé Pine Dawn | light | [Rosé Pine](https://github.com/rose-pine/rose-pine-theme) Dawn |
| `white` | White | light | Omarchy's own, greyscale |
| `catppuccin` | Catppuccin | dark | Catppuccin Mocha |
| `gruvbox-material` | Gruvbox Material | dark | [Gruvbox Material](https://github.com/sainnhe/gruvbox-material) (Omarchy's "gruvbox") |
| `jade-horse` | Jade Horse | dark | Omarchy's own |
| `nord` | Nord | dark | [Nord](https://github.com/nordtheme/nord) |
| `tokyo-night` | Tokyo Night | dark | [Tokyo Night](https://github.com/tokyo-night/tokyo-night-vscode-theme) |

## 3. Contrast

JoeDocs makes about 30 colours from a palette's eight: page and card backgrounds, the side menu's panel (a shade towards the text colour, darker on light themes and lighter on dark ones) and its hover, borders, text, muted text, the accent, the ok, warning and bad colours with their soft backgrounds, diff lines, highlights, pills, icons and callouts. Every text colour, in every theme, reaches **4.5:1** contrast against what it sits on, and a pill's edge reaches 3:1. Contrast is measured on the colours as the browser paints them, in whole sRGB steps: a callout's tinted background, a mix of two colours, is rounded to whole steps as Chrome and Firefox round it.

- A palette's own colours are used as they are wherever they pass.
- One that would not pass, such as Nord's red on its cards, is made lighter in a dark theme, or darker in a light one, 1% at a time in OKLCH lightness, until it does. Its hue stays the same.
- Muted text is the foreground mixed into the background, as close to the background as passes.
- A palette whose own foreground is under 4.5:1 on its background is refused.

**Highlighted code** (0.7.3) uses the same colours on the code's background (`--surface-2`), where each already reaches 4.5:1: keywords the bad colour, function and class names the accent, strings the ok colour, numbers, literals and built-ins the warning colour, and comments muted text, in italics. A theme needs nothing more for it, and one from the themes directory gets it too.

**Telling status apart.** The bundled themes also keep their ok, warning and bad colours at least ΔE 15 apart (CIEDE2000), so the three look different. Two are exceptions, chosen by the maintainer:

- `white`, which is greyscale by design;
- Flexoki Light's ok and warning colours, which are 14.7 apart once darkened for contrast.

Status is always written in words too, so no page relies on colour alone. Themes from the themes directory are held to the contrast rule but not to this distance.

**What lights a card** (0.7.10). A document that asks for an approval shows in orange: the edge and glow of its card, its mark and its notice. One with open questions shows in blue-green. Neither colour comes from the eight, so that they never look like a flag, which has the warning colour. A theme can set them with two lines of its own (section 5); without them they are:

| | Light themes | Dark themes |
| --- | --- | --- |
| A request for an approval | `#e65100` | `#ff7a00` |
| Open questions | `#007c91` | `#2fd4f0` |

- **In every theme** each reaches 3:1 on the page and on a card. One that does not is made darker in a light theme, or lighter in a dark one, as the other colours are. If no lightness reaches it, JoeDocs uses the text colour. So a colour that is hard to see never makes JoeDocs refuse the theme, but a line with a broken value such as `#e65` does (section 6).
- **In the bundled themes** both also stay at least ΔE 15 from the warning colour, the bad colour and each other, and keep the text and links of a notice at 4.5:1. JoeDocs does not check these two for a theme of your own, so look at the Board and at a notice after you set them.

## 4. Choosing themes

**For the whole server**, in `config.toml`:

```toml
[admin]
web_theme_light = "rose-pine"
web_theme_dark = "tokyo-night"
```

Or with environment variables: `JOEDOCS__ADMIN__WEB_THEME_LIGHT=rose-pine` and `JOEDOCS__ADMIN__WEB_THEME_DARK=tokyo-night`. Restart the server after a change.

Each key must name a theme of its own mode: `joedocs`, a bundled theme, or one from the themes directory. Anything else stops `serve` with an error that lists the themes there are (section 6).

**For yourself**, open your name's menu → Your account → **Appearance**. Each select lists "Server default (<name>)" first, then the themes of its mode. Choosing a theme saves it at once and shows it on the page, switching to its mode: a dark theme chosen while the page is light switches to dark, and the reverse (the light or dark button at the top remembers that). If the server refuses the choice or cannot be reached, the select and the page go back to your last saved choice, with the reason. "Server default" in a select goes back to the server's theme for that mode. An admin token's session cannot save a choice, and always shows the server's default.

## 5. Adding your own theme

### Where the files go

Themes are files in the **themes directory**:

- the absolute path in `admin.web_themes_dir`, when it is set;
- otherwise, the directory `themes` beside the config file in use, such as `/etc/joedocs/themes` beside `/etc/joedocs/config.toml`, or `~/.config/joedocs/themes`. With no config file there is no default directory.

A default directory that does not exist is fine. A set one that does not exist, or is not a directory, stops `serve`. The server reads the directory once, when it starts.

### The file

Each `<name>.css` file is one theme, named `<name>`:

- **The name** is 1 to 40 of `a-z`, `0-9` and `-`. It cannot be `joedocs` or a bundled theme's name. The select shows a directory theme by its name.
- **Ignored files:** files not ending in `.css`, hidden files (starting with `.`) and sub-directories. A symbolic link is followed.
- **At most 64 KiB.**
- **Read as data, never as CSS.** JoeDocs never serves or copies the file. It reads only two kinds of line, and ignores every other line:
  - `color-scheme: light;` or `color-scheme: dark;`, the theme's mode;
  - `--oc-<key>: #rrggbb;`, one colour each.
- **The eight required colours** are `background`, `foreground`, `accent`, `red`, `green`, `yellow`, `blue` and `purple`.
- **Two optional colours** (0.7.10) are `request` and `questions`. A theme may have either, both or none.
- **Other `--oc-` keys** are allowed and ignored. An `--oc-` value starting with `#` must be six hex digits, in either case.

What each colour becomes:

| Key | Used for |
| --- | --- |
| `background` | the page; cards and borders are mixes of it with the foreground |
| `foreground` | text; muted text is a mix of it into the background |
| `accent` | links, the current tab and menu item, buttons, focus |
| `green` | ok: approved and done badges, added lines in a diff |
| `yellow` | warning: review badges, stars, highlights, warning callouts |
| `red` | bad: rejected badges, danger actions, removed lines, failure callouts |
| `blue` | info, abstract and todo callouts |
| `purple` | example callouts |
| `request` (optional) | a request for an approval: its card on the Board, its mark and its notice |
| `questions` (optional) | open questions: their card on the Board, their mark and buttons |

A complete file, `harbour-light.css`:

```css
:root {
  color-scheme: light;
  --oc-background: #f7f5f0;
  --oc-foreground: #2b2f36;
  --oc-accent: #2f6f9f;
  --oc-red: #b3412f;
  --oc-green: #3f7f3a;
  --oc-yellow: #9a6a00;
  --oc-blue: #2f6f9f;
  --oc-purple: #7a4f9a;
}
```

To set the two optional colours as well, add one line for each, such as `--oc-request: #b04000;` and `--oc-questions: #5a45a8;`.

The `:root { ... }` lines are there so the file is also valid CSS for other tools. JoeDocs ignores them.

### From an Omarchy theme

An [Omarchy](https://github.com/basecamp/omarchy) theme keeps its palette in `colors.toml`: `mode = "dark"` and lines such as `background = "#1f1f28"`. Omarchy calls purple `magenta`. This script writes a JoeDocs theme file from it, with standard `awk` on Linux and macOS:

```sh
#!/bin/sh
# Writes a JoeDocs theme file from an Omarchy theme's colors.toml.
# Usage: sh omarchy-to-joedocs.sh path/to/colors.toml > name.css
set -eu
awk -F '=' '
  /^[[:space:]]*(#|$)/ { next }
  NF >= 2 {
    key = $1; value = $2
    gsub(/[[:space:]]/, "", key)
    gsub(/[[:space:]"]/, "", value)
    if (key == "mode") { sub(/#.*/, "", value); mode = value; next }
    value = tolower(substr(value, 1, 7))
    if (value ~ /^#[0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f]$/) {
      colour[key] = value; order[++n] = key
    }
  }
  END {
    if (mode != "light" && mode != "dark") {
      print "no mode = \"light\" or \"dark\" line" > "/dev/stderr"; exit 1
    }
    if (!("purple" in colour) && ("magenta" in colour)) { colour["purple"] = colour["magenta"]; order[++n] = "purple" }
    print ":root {"
    print "  color-scheme: " mode ";"
    for (i = 1; i <= n; i++) print "  --oc-" order[i] ": " colour[order[i]] ";"
    print "}"
  }
' "$1"
```

For example, on a machine with Omarchy:

```sh
sh omarchy-to-joedocs.sh /usr/share/omarchy/themes/kanagawa/colors.toml > kanagawa.css
```

Your own Omarchy themes are in `~/.config/omarchy/themes/<theme>/`. An older theme without a `colors.toml` cannot be converted this way: write its file by hand from its colours.

### Installing it

1. Copy the file into the themes directory on the server, readable by the account the service runs as.
2. Run `joedocs check`. It reads the directory as the server will, and reports any fault under "Theme problems (the server does not start)", exiting 1. Run it on the server, with the service's config file and environment, so it also reads any key or directory path you have changed. Run on another machine, `joedocs check` asks the running server, which reads its directory again but under the settings it started with, so it does not see a key changed since then.
3. Restart the server (`systemctl restart joedocs`, `brew services restart joedocs`, or `docker restart joedocs`).
4. The theme is in the Appearance tab's select for its mode, and its name can go in `admin.web_theme_light` or `admin.web_theme_dark`.

To remove a theme, delete its file and restart. A key naming it then stops the server, so change the key first. Users who chose it see the server's default instead.

### In Docker

The image has no config file unless you mount one, so it has no default themes directory. Mount a directory and name it:

```bash
docker run ... \
  -v ~/joedocs/themes:/etc/joedocs/themes:ro \
  -e JOEDOCS__ADMIN__WEB_THEMES_DIR=/etc/joedocs/themes \
  joeworks/joedocs:0.6.6
```

The files must be readable by uid 10001. After a change, run `docker exec joedocs joedocs check`, then `docker restart joedocs`. The [Docker guide](docker.md#6-configuration) has the rest of the configuration.

## 6. When a file or key is refused

Every fault stops `serve`, so the server never starts with half its themes. `joedocs check` reports each one on its own line, naming the file or key:

| Message | What to change |
| --- | --- |
| `…/themes/Harbour.css: the theme name "Harbour" is not 1 to 40 of a-z, 0-9 and -` | Rename the file: lower case, digits and `-`, at most 40. |
| `…/themes/nord.css: "nord" is a bundled theme's name; rename the file` | Use another name; the bundled `nord` is already there. |
| `…/themes/huge.css: larger than 65536 bytes` | Remove what is not a palette line. |
| ``…/themes/no-mode.css: no `color-scheme: light;` or `color-scheme: dark;` line`` | Add the mode line. |
| ``…/themes/no-purple.css: no `--oc-purple` colour`` | Add the missing colour (from an Omarchy theme, its `magenta`). |
| ``…/themes/short-hex.css: line 6: `--oc-red` is not a colour of the form #rrggbb`` | Write the colour with six hex digits (`#bb3344`, not `#b34`). |
| `…/themes/faint.css: refused: pair 1, --text on --bg, cannot reach 4.5:1 (it is 2.58:1)` | The foreground is too faint on the background: make one darker or the other lighter. Another pair number means a colour that no lightness step could bring to its figure: `PAIRS` in `src/web/themes/generate.rs` lists the pairs in order, with where each is used. |
| `admin.web_theme_dark: "harbour-light" is a light theme; the dark themes are joedocs, catppuccin, …` | Name a theme of the key's own mode. |
| `admin.web_theme_light: there is no light theme "harbor"; the light themes are joedocs, catppuccin-latte, …` | Check the spelling, or add the file. |
| `admin.web_themes_dir: "/srv/none" does not exist` | Create the directory, or correct the path. |

## 7. Contributing a bundled palette

A bundled palette ships in the binary, so it needs a licence that allows it and a change to the source. Open an issue to suggest it first. The change has these parts ([developer guide](developer-guide.md) for the workflow):

1. **The palette:** `src/web/themes/palettes/<name>.css`, in the format above (the bundled ones hold an Omarchy theme's `colors.toml` colours, unchanged).
2. **Its notice:** `<name>.LICENSE` beside it, saying where the palette comes from, what JoeDocs shows it as and the project its colours come from, followed by each licence in full (the upstream project's, then Omarchy's for a palette taken from Omarchy). It ships with the binary too: in the release archives' `licenses/themes/` and the images' `/usr/share/doc/joedocs/licenses/themes/`.
3. **The list:** an entry in `BUNDLED` (`src/web/themes/mod.rs`), with its name and title, in alphabetical order. Names are stable once shipped.
4. **The tests,** in `src/web/themes/generate.rs`:
   - a row in `EXPECTED` with its 31 generated colours;
   - the pair test, which checks every contrast pair;
   - the test of the colours that light a card, which holds both at least ΔE 15 from warning, bad and each other;
   - the status test, which holds ok, warning and bad at least ΔE 15 apart. An exception goes in its `CLOSER` list, with a lower bound and a reason, and only with the maintainer's agreement.

   The tests that list themes (the catalogue's, the Appearance tab's in `tests/web.rs`, and `joedocs check`'s in `tests/admin.rs`) fail until they name it.
5. **The docs:** the tables here and in the [reference](reference/admin-web-interface.md#themes), the two theme keys in [configuration.md](configuration.md) and `config.example.toml`, and `CHANGELOG.md`.

`just ci` must pass, and the change is checked in Chrome and Firefox as `DESIGN.md` asks.
