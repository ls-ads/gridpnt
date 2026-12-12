# Colours

gridpnt starts in Catppuccin Mocha, drawn on your terminal's own
background. It paints a background only behind the cursor and its row and
the badges in the status line, so a transparent terminal stays
transparent.

## colors.ini

To choose another theme or change single colours, create `colors.ini` in
the same folder as `connections.ini`:

| System | File |
|---|---|
| Linux, macOS | `$XDG_CONFIG_HOME/gridpnt/colors.ini`, or `~/.config/gridpnt/colors.ini` when `XDG_CONFIG_HOME` is not set |
| Windows | `%APPDATA%\gridpnt\colors.ini` |

```ini
theme = nord        ; a built-in theme
accent = #88c0d0    ; then any colour you want to change
```

- `theme` picks a built-in theme. Without it, the default is used.
- Any colour slot set to `#RRGGBB` replaces that colour, on top of the
  theme.
- The lines may sit under a `[colors]` header or under none.
- A line that starts with `#` or `;` is a comment, and so is the end of a
  line from ` ;`. A ` #` does not start a comment here, since colours
  start with `#`.
- Names are not case-sensitive.

An unknown theme, slot or colour does not stop gridpnt: it uses the
default colours and says what is wrong at the bottom of the screen.
`Ctrl-l` reads the file again once you have fixed it. `gridpnt config
check` checks `colors.ini` as well as `connections.ini`.

## Themes

| Theme | Also called |
|---|---|
| `catppuccin-mocha` (the default) | `mocha` |
| `catppuccin-macchiato` | `macchiato` |
| `catppuccin-frappe` | `frappe` |
| `catppuccin-latte` | `latte` |
| `tokyo-night` | `tokyonight` |
| `gruvbox-dark` | `gruvbox` |
| `nord` | |
| `rose-pine` | `rosepine` |

## Colour slots

| Slot | What it colours |
|---|---|
| `text` | Cell text, columns in the catalog, and the text of dialogs |
| `subtext` | The connection's name, the result summary and messages in the status line, and labels in dialogs |
| `overlay` | `NULL`, the catalog's markers and column details, comments, the filter, and hints |
| `surface2` | The cursor in the pane you are in, and the border of the other pane |
| `surface0` | The cursor in the other pane, and the row under the cursor |
| `crust` | Text on badges |
| `mauve`, or `accent` | The border of the pane you are in, column headers, and catalogs |
| `red` | Errors, the `prod` and `production` labels, write mode on such a connection, and the write confirmation |
| `peach` | Numbers, schemas, `TRUNCATED`, and write mode elsewhere |
| `green` | `READ-ONLY`, and proposals that have run |
| `teal` | Views |
| `blue` | Tables, and other environment labels |

For example, to keep a theme but change two colours:

```ini
[colors]
theme = gruvbox-dark
red = #fb4934
accent = #d3869b
```

## Fewer colours

gridpnt matches the colours to what your terminal can show:

- **24-bit colour** when `COLORTERM` says `truecolor` or `24bit`, in
  Windows Terminal, or when `TERM` ends in `-direct`.
- **256 colours** when `TERM` contains `256color`. Each colour becomes the
  nearest of the 256.
- Otherwise, 24-bit colour on Windows and 256 colours elsewhere.
- **No colour** when `NO_COLOR` is set and not empty, or when `TERM` is
  `dumb`. The cursor and badges then use reverse video and underlining, so
  they stay easy to see.
