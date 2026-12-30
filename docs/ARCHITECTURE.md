# Hire — Architecture

`hire` (ligHtweight fIle bRowsEr) is a terminal file manager written in Rust, in the
spirit of `ranger`. It is a single-binary, keyboard-driven TUI application.

- **Language / edition:** Rust 2024 (`Cargo.toml`, package `hire`).
- **TUI stack:** [`ratatui`](https://crates.io/crates/ratatui) 0.30 with
  `crossterm` as the backend, plus `ratatui-image` 10 for inline image preview
  (built without the default `chafa` feature, so no system library is needed;
  halfblocks fall back to the primitive renderer).
- **Shell sessions:** `portable-pty` 0.9 (PTY, spawning, resize) and `vt100`
  0.16 (parsing the shell's output into a screen buffer, including a scrollback
  that can be paged through). `vt100` 0.16 requires `unicode-width 0.2.1+`,
  which is why ratatui is 0.30 (`ratatui` 0.29 pinned `unicode-width = "=0.2.0"`
  and `vt100` 0.15's scrollback could only show one screen of history).
- **Supporting crates:** `clap` (CLI args), `toml_edit` (config files),
  `thiserror` + `anyhow` (errors), `chrono` (timestamps), `file-size`,
  `copy_dir`, `is_executable`, `image`, `ansi-to-tui`, `lazy_static`, `libc`
  (euid check, `tcgetpgrp` for the foreground program of a shell).
- **Syntax highlighting:** `syntect` 5 for the text preview, built with
  `regex-fancy` (a pure-Rust regex engine, so no C library is compiled),
  `yaml-load` (to read the two extra syntax definitions in `utils/syntaxes/`),
  and the bundled syntax definitions and themes; see `utils/syntax.rs`.

---

## 1. High-level design

Hire is an event-driven application built around one mutable state object, `App`.

### Prcoess
1. CLI args → App::default() → load_config()
2. loop:
   a. execute pending macro
   b. reap exited shell sessions; commit a timed-out shell number; mirror the
      child's mouse/bracketed-paste modes on the outer terminal; answer the
      shells' terminal queries and forward their kitty images to the terminal
   c. clear the terminal if a shell was attached/detached (or an image was
      forwarded: the placeholder cells must be painted after it)
   d. apply a finished syntax highlight, then ui::ui(frame, &mut app)
   e. poll/read events (16 ms while a shell is attached or a syntax highlight
      is pending, 200 ms otherwise)
   f. handle_event / handle_view_mouse / handle_view_paste
   g. drain the file search, preview search and image result handoffs

### Modules

- `main.rs` — Entrance, start the main loop
- `key_event::handle_event` — Handle key input
  - Input：key event
  - Outupt：AppCommand
  - Function call：AppCommand::execute
  - Exception: while a shell is attached, the key goes to
    `key_event::shell::handle_view_key` (prefix chord or PTY bytes)
- `app::App` — Global state Container
  - Block::Browser | Block::CommandLine | Block::Shell
- `ui::ui` — Only read state of App and render ui
  - Render areas：parent / current / child / file / cmdline
  - Menus: a centered box (`ui/menu_block`) over the dimmed page they were
    opened from — a dialog of text, or a picker with a selectable list
  - Shell view: title / shell screen (`ui/shell_block`) / shell status line

### Data stream

key event → key_event::handle_event → AppCommand → AppCommand::execute → App
                                                                          ↑
ui::ui Read state of App ←──────────────────────────────────────────────┘
                                                          
shell session: PTY bytes → reader thread → vt100 screen → ui::ui (shell view)
               keys → encode_key → PTY master


Key architectural traits:

1. **One central state struct.** `App<'a>` (in `app/mod.rs`) owns everything:
   the current path, the three file lists, selection indices, the active block,
   configuration, tabs, macro state, etc. There is no global state except the
   rendered pane size atoms (`utils::WINDOW_HEIGHT` and `utils::WINDOW_WIDTH`).

2. **Behaviour is attached to `App` from many modules.** The project uses
   "`impl App` block per module" throughout: navigation lives in
   `key_event/cursor_movement`, command-line editing in
   `key_event/command_line.rs`, search in `key_event/file_search.rs`, the text
   preview's scroll/search in `app/preview.rs`, shell helpers in
   `key_event/shell`, command parsing in `command/cmd_utils.rs`, and the core
   file model in `app/mod.rs`. `app/mod.rs` is the hub that other modules
   extend.

3. **Three block modes.** `utils::Block` is `Browser(bool)` (the file
   browser; the bool means "current directory is `/`"),
   `CommandLine(CmdContent, CursorPos)`, or `Shell(ShellId)` (an attached shell
   session owns every key except its prefix chord). Almost all input handling
   branches on `app.selected_block`.

4. **Event pipeline.** A raw `KeyEvent` is first checked for the attached
   shell view; while a shell is attached, `key_event/shell/view.rs` handles the
   prefix chord and forwards every other key to the PTY as terminal bytes.
   `Event::Mouse` and `Event::Paste` are routed to the same view when a shell is
   attached and the child has enabled the corresponding mode. In the
   browser/command line, `handle_event` first handles special keys (`Esc`,
   `Enter`, arrows, `Tab`, `Backspace`, control chords), then routes ordinary
   characters to the active `SwitchCase` menu, to the command line, or through
   the keymap into an `AppCommand`, which is executed by `AppCommand::execute`.

5. **Menus via `SwitchCase`.** Every operation menu (paste, delete, tab,
   goto, macro, shell, …) is a temporary modal implemented with `SwitchCase`: it
   replaces the command line with a help message and routes the next character
   to a handler function pointer. A menu is drawn as a dialog box, a picker
   list, or a single bottom line (`MenuPresentation`); see §3. Extra state is
   passed through `SwitchCaseData` (`None` / `Char` / `Bool` / `Struct`).

6. **Asynchronous work uses latest-value handoffs.** Incremental file search,
   the text preview's search, image decoding/resizing and syntax highlighting
   run on worker threads and communicate through `utils::LatestSlot`: an unread
   request or answer is replaced rather than queued, so a slow worker cannot
   accumulate the payloads of every old preview. The preview search answers
   carry a generation number, so an answer for a search (or a file) which was
   replaced meanwhile is dropped.

7. **Shell sessions are PTY-backed.** Each mounted shell owns a PTY, a reader
   thread and a `vt100` screen. The reader thread parses the PTY output into the
   shared screen (behind a `Mutex`) as it arrives, so a background shell keeps
   running and keeps its screen up to date even while hire is blocked in a
   foreground process. Only shell *exits* travel through a channel. The
   `vt100::Parser`/`Screen` is rendered into the ratatui buffer by
   `ui/shell_block.rs`; keyboard events are translated back into terminal bytes
   by `key_event/shell/input.rs`. The attached child's protocol state also
   drives the *outer* terminal: `key_event/shell/mouse.rs` re-encodes mouse
   events for the child's tracking mode/encoding, and `sync_terminal_modes`
   enables/disables outer mouse capture and bracketed paste to match the child
   (so the browser never captures the mouse).

---

## 2. Directory layout

```
hire/
├── Cargo.toml            # package manifest, dependencies, release profile
├── Cargo.lock
├── README.md             # user-facing documentation
├── LICENSE
├── install.sh            # build + install binary/keymap/scripts
├── keymap_config/        # shipped keymap presets (default.toml, colemak.toml)
├── scripts/              # helper scripts (hire-rg.sh for the rg/fzf jump)
├── docs/                 # project documentation (this file, SHELL_SESSIONS.md)
└── src/
    ├── main.rs           # binary entry point & event loop
    ├── app/              # application state and domain model
    ├── command/          # command abstraction and filesystem commands
    ├── config/           # user/auto config and keymap loading
    ├── error/            # error types and macros
    ├── key_event/        # input handling and every interactive operation
    ├── ui/               # ratatui widgets, layout and rendering
    └── utils/            # shared low-level types and helpers
        └── syntaxes/     # extra .sublime-syntax definitions (TOML, INI)
```

---

## 3. `src/` file-by-file reference

### `src/main.rs` — entry point

Declares all top-level modules, parses CLI arguments (`utils::Args`), builds the
default `App`, initializes config, starts the image and search background
workers (file search and text-preview search), enters the ratatui alternate
screen, and runs the main loop. `-v` / `--version` stops right after parsing:
`main` prints `hire <version>` and returns, so the flag works without a terminal
and without touching the config.

Responsibilities:

- `main()` — the event loop: run pending macro, reap shells, answer/forward the
  shells' graphics (`App::handle_shell_graphics`), draw UI, poll/read key
  events, handle the `q` quit shortcut, dispatch keys, drain the file search,
  preview search and image result handoffs. Before each frame it applies a finished
  syntax highlight (`App::apply_highlight`) and shortens the poll timeout while
  one is pending.
  The first frame sets the window height (`ui::update_file_linenr`) before
  `init_all_files()`, because the window height is the page size of the file
  list and the size of the text preview's window (see `utils/preview.rs`).
- `shell_at_startup` — the startup shell: `--working-directory` (`-w`) jumps to
  the stored working directory first, `--shell` (`-S`) stays in the directory
  hire starts in (`--start-from` is applied before this), and either flag then
  attaches a shell. The two flags conflict.
- `check_output` / `check_start_path` — apply `--output-file` /
  `--quit-after-output` / `--start-from`.
- `App::set_keyboard_enhancement` — after the startup options are applied and
  before the loop, push the terminal's enhanced keyboard flags when the startup
  options set `quit_after_output` (`--quit-after-output`; the mode
  `Shift-Enter` needs); `\` (`AppCommand::QuitAfterOutput`) calls the same
  method on every toggle, and `main` pops the flags before `ratatui::restore`.
- `macro_check_before_key` / `macro_check_with_key` — replay a recorded macro
  (`execute_macro`) before reading input, and record keys while a macro is being
  recorded.
- `check_quit_condition` / `really_quit` — confirmation page when other tabs are
  open.

### `src/app/` — application state and domain model

| File | Purpose |
| --- | --- |
| `app/mod.rs` | Defines the central `App<'a>` struct and its core implementation. Re-exports `Macro`/`MacroStatus`/`MacroTarget`, `TermColors`, `FileSaver`, `Preview`, `sort`. |
| `app/filter.rs` | The persistent regex filter: `filter_files` stores the pattern and reloads, `clear_filter` ends it, and the filter helpers re-apply it to refreshed primary lists while keeping the selection valid. |
| `app/filesaver.rs` | The `FileSaver` per-entry metadata struct and its rendering helpers; `sort()`. |
| `app/color.rs` | `TermColors`: maps `LS_COLORS` entries to ratatui styles; `from_ls_colors` falls back to `app/default_ls_colors.txt` when the variable is missing or blank. |
| `app/image_preview.rs` | `ImagePreview`, `Preview`: terminal image support detection, preview (decode / `xdg-mime` type) and resize worker threads, one-slot handoffs, `get_image_info`; `protocol_type` / `font_size` expose the detected protocol and cell size (the shell graphics support is derived from them). |
| `app/highlight.rs` | `HighlightPreview`: the worker thread which syntax highlights the window of the text preview, and the one-slot handoffs to it; `start` / `request` / `pending` / `take`. |
| `app/macro_utils.rs` | Macro state: `MacroStatus`, `MacroTarget`, `Macro`. |
| `app/preview.rs` | `PreviewState`: the text preview's loaded window (start line/byte, line byte offsets, EOF), row/column scroll offsets and search (query, matches with line and byte, current match, worker request slot and cancel ticket), `PreviewMatch` / `PreviewMatches`; the `App` methods which load a window, scroll, resize, search, apply an answer and move between matches. |

**`app/mod.rs`** is the heart of the data model:

- `App<'a>` — path, `hide_files`, `quit_now`; `is_filter` and the stored
  `filter_regex`; the three file lists
  (`parent_files`, `current_files`, `child_files`) and their `ItemIndex`
  selection states; `file_content`; the active `selected_block`; marked files;
  command-line/command-history state; completion state; the file searcher;
  macro attributes; `TermColors`; bookmarks (`target_dir`); path history
  (`path_history`); working directory (`working_directory`); tabs; image
  preview (`image_preview`); syntax highlighting (`highlight`); the text
  preview's scroll/search state (`preview`); edit mode; keymap; loaded config;
  error queue; output settings; host/user names.
- Shell-session state: `shell_sessions` (`ShellSessions`), `shell_prefix`
  (`ShellPrefix`), `shell_prefix_active`, `shell_scroll_mode` (the viewport is
  scrolled back, so the scroll bindings own the keys and the mouse),
  `shell_pending_kill` (one shell),
  `shell_pending_kill_others` (the shell which stays, every other one of its tab
  is killed) and `shell_pending_kill_all` (a tab id; every shell of that tab),
  `shell_pending_browser` (the `Return to the browser? (y/N)` question a closed
  shell leaves behind when the user had already been in the browser),
  `shell_recent` (the most recently attached shells, newest first — `B`'s
  fallback when the current tab has none), `pinned_shell` (the shell `C-s b`
  and the browser's `attach_pinned` attach from anywhere),
  `shell_menu_origin` (the shell the menu was opened from with `C-s t`, so
  closing the menu returns there) and `shell_return_tab` (the tab to go
  back to after detaching a borrowed shell),
  `shell_digits` and `shell_digit_deadline` (numbered selection), `clear_screen`
  (full repaint after attaching/detaching) and `shell_notice` (an error shown in
  the shell status line instead of replacing the view).
- Outer-terminal state for the shell view: `outer_mouse_mode` and
  `outer_bracketed_paste` (what hire has enabled on the real terminal),
  `mouse_buttons` (buttons currently held, used to end a drag cleanly) and
  `shell_area` (the rectangle of the shell screen, used to translate/clamp
  mouse coordinates).
- Terminal keyboard mode: `keyboard_enhanced` records whether
  `set_keyboard_enhancement` pushed the flags; the method pushes
  `DISAMBIGUATE_ESCAPE_CODES | REPORT_ALTERNATE_KEYS |
  REPORT_ALL_KEYS_AS_ESCAPE_CODES` when enabled and pops one level otherwise.
  `REPORT_ALL_KEYS_AS_ESCAPE_CODES` is needed to tell `Shift-Enter` from
  `Enter`; `REPORT_ALTERNATE_KEYS` makes a shifted key arrive as its shifted
  character (`!`, `R`) instead of the base key plus SHIFT. It follows
  `quit_after_output`, so ordinary typing keeps the legacy encoding. Support is
  not probed: the query can block for two seconds on terminals which do not
  answer, and an unsupported terminal ignores the push. Before a foreground
  program owns the screen (`fetch_output`, `shell_process`, `run_in_terminal`,
  the GUI `execute_command`), the flags are popped and pushed again afterwards:
  programs such as fzf and the sudo child hire reuse the alternate screen and
  would otherwise receive every key as `CSI u`.
- File-list lifecycle: `init_all_files`, `init_parent_files`,
  `init_current_files`, `init_child_files`, `read_files`, `refresh_parent_item`,
  `refresh_current_item`, `refresh_child_item`, `refresh_select_item`,
  `select_normal`, `update_with_prev_selected`, `partly_update_block`.
- Filtering: `is_filter` marks an active regex filter;
  `app/filter.rs::filter_files` stores `filter_regex` and reloads. Every refresh
  of the primary list re-applies the stored regex (`current_files`, plus
  `parent_files` at `/`); `Esc` clears the filter and refreshes the list.
- Navigation & lookup: `goto_dir`, `root`, `current_path`, `search_file`,
  `get_file_saver`, `get_file_saver_mut`, `get_directory_mut`, `hide_or_show`.
- Preview: `set_file_content` (text, or the path handed to the preview thread;
  a socket, a FIFO or a device node is never opened — `open(2)` fails with
  `ENXIO` on a socket and blocks on a FIFO — its type label is shown instead).
  The label of such a file is read from its metadata (`inode/socket`,
  `inode/fifo`, `inode/chardevice`, `inode/blockdevice`) instead of asking
  `xdg-mime`: that process spawn on every cursor movement was measurable lag
  while moving over a socket. `apply_preview` is the thread's result, applied
  only while its path is still the selected file; `selected_file_path` is the
  check. The
  thread decides between an image and the file's `xdg-mime` type, so a
  directory's listing can never be covered by a late result and the previous
  file's preview can never be taken for the next one's.
  The text branch is split in two stages: `set_file_content` reads only a probe
  (`utils::read_probe`, at most `PREVIEW_PROBE_BYTES` = 64 KiB) to decide whether
  the file is text, then `start_preview` loads the first window of lines
  (`app::preview`, four pages), shows it as plain text at once (`utils::plain_text`)
  and hands it to `HighlightPreview::request`, which highlights that window on a
  worker thread (see `app/highlight.rs`); `apply_highlight` swaps the coloured
  window in when it arrives, and drops it if its path or window generation is no
  longer the one on screen. Later windows (a scroll, a jump, a resize) are
  highlighted synchronously before they are installed, so they never flash
  plain. Windows are reloaded as the view scrolls or the terminal is resized, so
  the whole file is never held. A file which is not
  UTF-8 in the probe is the error that sends `set_file_content` to the image or
  MIME-type preview, so the highlighter never sees non-text content, and a file
  syntect has no language for is answered with "nothing to highlight" and keeps
  its plain preview.
  `set_file_content` and `apply_preview` reset `preview` (`reset_preview` drops
  both the content and its scroll/search state), so a new file or a directory
  never inherits the previous preview's offset or search.
- Marked files: `append_marked_file(s)`, `marked_file_contains`,
  `marked_file_contains_path` (both `append_marked_files` and this lookup use
  `current_path`, so marks made from `/`'s current column belong to the
  directory selected in the parent column), `marked_file_paths` (all marked
  files as full paths, sorted so output and completion are deterministic),
  `remove_marked_file`, `clear_path_marked_files`.
- Free helpers: `path_is_hidden`, `filesave_closure`, `list_state_select`,
  `get_host_info`.

**`app/filter.rs`** — the filter is persistent: `filter_files` validates the
regex, stores it in `App.filter_regex`, sets `is_filter`, and reloads through
`update_with_prev_selected`. `init_current_files` applies it to every newly
loaded `current_files` list, and at `/` `init_parent_files` applies it to
`parent_files` as well; the current list is re-filtered after directory swaps
which build it without a disk read. Matching keeps the selected name when it
survives, otherwise the first match is selected (or the selection is cleared
when nothing matches). Replacing the pattern reloads the full list before
applying the new regex, so a second `:filter` does not filter the previous
subset. Invalid regexes leave the active filter and the list unchanged.
`clear_filter` drops both the flag and the stored regex; the Esc handler then
reloads the full list. A filtered empty `/` list is supported: `search_file`
and `App::current_path` tolerate a missing parent selection, and the title
shows `0/0` while the filter is active.

**`app/filesaver.rs`** — `FileSaver` stores `name`, `owner`, `is_file`, `is_dir`,
`executable`, `cannot_read`, `dangling_symlink`, `symlink_file` plus private
`size`, `permissions` and `modified_time`. It exposes `mode_spans` (the
`ls -l` style mode, e.g. `-rw-r--r--`, as one styled span per character:
`mode_string` builds the plain text from the type character of the metadata and
the setuid/setgid/sticky bits, and `mode_char_style` colours each character from
the palette `color.rs` uses — `-` quiet dark gray, the type light green, `r`
light yellow, `w` light red, `x` cyan, and the special bits cyan; the
spans are empty when the metadata is missing), `owner_span`, `modified_span`,
`size_span`, `symlink_span`, `read_only` (which still decides whether
delete/edit operations are refused), `set_modified`.
`sort()` orders directories before files, each group alphabetically.

**`app/color.rs`** — parses the `LS_COLORS` environment variable into
`dir_style`, `file_style`, `marked_style`, `orphan_style`, `symlink_style` and
`executable_style`. `TermColors::init` is infallible: when `LS_COLORS` is
missing (CI, a bare `sh`, a minimal container) or blank, `from_ls_colors` uses
the palette bundled in `src/app/default_ls_colors.txt` (the author's interactive
zsh `LS_COLORS`, a standard `dircolors` value). An empty value is treated like
an unset one, so the styles are still readable instead of all-default.

**`app/image_preview.rs`** — wraps `ratatui-image`'s `Picker` and
`ThreadProtocol`; spawns a preview thread, a resize/encode thread and a
dispatcher, and returns one-slot handoffs to the main loop. The picker is queried
once at startup (`CSI 16t` gives the cell size used both for the preview and for
the shells' kitty pixel size); `Picker` is not `Copy`, so the accessors borrow
it.

The preview thread receives paths through a one-slot handoff and blocks while
there is nothing to do (no polling loop, so an idle hire does not burn a core).
Requests are coalesced to the newest one, so holding a movement key through a
directory does not queue a decode per file. For each path it either decodes an
image or runs `xdg-mime query filetype` (`utils::file_mime`) and answers with
`Preview::Image` / `Preview::FileType`; the query runs on this thread so the UI
never waits on it. `App::apply_preview` drops the answer unless the path is
still the selected file, which is what keeps a late type or image off another
file's preview and off a directory's listing.

`ImagePreview` keeps one `ThreadProtocol` for the lifetime of the program. A new
image is installed with `replace_protocol`, and switching away from an image
empties it with `empty_protocol`; both advance the protocol's id, so a resize
answer for an older image cannot be applied to the current one, and the last
image is not kept in memory after a text file is selected. `ThreadProtocol` has
its own unbounded sender, so a small dispatcher drains it into a one-slot
request queue; an older resize request is dropped when a newer one arrives. The
main loop drains the image result and resize response slots every iteration (no
longer skipping them for a text preview), and the response slot holds only the
newest response.

The preview itself is drawn by `ui/child_block.rs`: `StatefulImage` (the
replacement of the old `ThreadImage`) renders into `block.inner(layout)`, and
`pin_image_cells` then marks every cell whose symbol contains an escape
sequence with `CellDiffOption::ForcedWidth(1)`. This is required on ratatui
0.30: `Buffer::diff` derives a cell's width from its symbol, and a kitty/iTerm2/
sixel row symbol embeds the whole image row, so without the forced width the
diff skips the rest of the screen (only part of the image is drawn and the
following cells/layout are not updated).

**`app/highlight.rs`** — `HighlightPreview` owns the worker which syntax
highlights the first window of a selected file. `highlight_window` is the shared
entry point: it reads up to `CONTEXT_LINES` = 32 lines before the window, parses
them together with the window (a block comment or a string can start above it)
and drops the context from the answer, so only the window is painted. The worker
uses it for the first window; a scroll or a jump calls it directly on the UI
thread (see `app/preview.rs`), so a reload is installed already coloured and no
plain frame is painted. The first window is drawn plain at once, `request`ed,
and `apply_highlight` replaces it when the answer arrives — but only while the
answer's path and window generation are still the ones on screen, the same guard
`apply_preview` uses for images. The worker blocks on its request slot between
windows (an idle hire spends nothing on it). Both the request and the
answer use `utils::LatestSlot`: an unread request or answer is replaced instead
of queued, and the worker blocks while the slot is empty, so a cursor moving
through a directory highlights the file it lands on, not every file it passed.
Closing the slot on `HighlightPreview::drop` wakes and stops the worker.
`pending` tells the main loop a request is in flight, which is when it polls at
16 ms instead of 200 ms so the
colours appear as soon as they are ready; an answer of `None` (there is no
language to highlight) ends that wait too.

**`app/preview.rs`** — `PreviewState` keeps the text preview's loaded window,
its row/column scroll offsets, the search (`query`, the matches, the current
one), the path the preview belongs to, the one-slot handoff to the search worker
and a `ticket` which cancels a running scan.

The preview holds a window of the file, not the file: `window_start` and
`window_start_byte` locate its first line, `window_starts` holds the byte offset
of every loaded line, `window_end_byte` is where the line after the window
starts, and `window_eof` says whether the window reached the end. A window is
four pages (`utils::read_window_skipping`); after a scroll the view sits one
page into it, so a page down and a page of line scrolling stay inside the
window and do not reload. `offset` is still the absolute index of the first
visible line, so the rest of the app and the tests keep the same line numbers.
`show_preview_line` moves `offset`; while the page stays inside the window it
only changes the offset (no I/O), otherwise it reloads around the target: a line
inside the window is free, a line above it needs a backward read
(`utils::read_prev_window`), and a line below it is reached by skipping the lines
between (`read_window_skipping`). `ensure_preview_window` runs from the renderer
with the pane height: a terminal which grew needs a taller window, a narrower
one needs the column clamped again, and a window which does not cover the page
is reloaded around `offset` before it is drawn. On the last page it pulls the
offset to `total - page`, so a taller pane does not leave blank rows below the
end; a page which runs past EOF is accepted once the window reaches EOF.
`preview_jump_to` first checks `preview_window_covers`: when the centred page is
already loaded, it only moves `offset` (and returns to the first column), so
`n`/`N` and search jumps inside the window do not reload and cannot flash.
A reload which does happen is highlighted before it is installed
(`highlight_window`), so scrolling and jumping show the coloured window in the
first frame; only the first window of a file goes through the worker. A window
whose content reaches `MAX_SYNC_HIGHLIGHT_BYTES` (128 KiB, a screenful of
minified lines) falls back to the worker, because syntect would block the UI
thread.
`preview_scroll_line` / `preview_scroll_page` move the row offset (a page is
`get_window_height()`); `preview_scroll_column` moves the column in steps of
five and stops when the end of the widest *visible* line (`Line::width`) reaches
the right edge of the pane (`get_window_width()`), so a line which fits cannot
be scrolled and the text is never shifted off an empty screen. The widest line
is measured on the page only, because the rest of the file is not loaded. Every
jump to a match (`preview_jump_to`, used by the search and by `n`/`N`) also
returns to the first column.
`preview_search` sends the query and the path to the worker: the worker scans
the file itself in batches of `SEARCH_BATCH_LINES` = 256 lines, records the line
index and byte offset of up to `MAX_SEARCH_MATCHES` = 100000 matches, and checks
the `ticket` between batches so a new search stops the old scan. The UI never
sends the text, so a huge file is searched without loading it.
`apply_preview_search` jumps to the first match at or after the offset — or back
to the first one — by the match's byte offset, which keeps the jump independent
of the lines before it, and ignores an answer whose generation is not the
current one. `clear_search` drops the query, matches and current match, bumps
the generation and ticket, and releases the matches' capacity, so a one-time
large search does not keep its buffer for the rest of the session.
`preview_move_candidate` walks the matches and wraps around at both
ends; `preview_search_active` is true while a query is set and the preview is
text, which is what makes `n`/`N` navigate the preview instead of the file list
(a preview search which found nothing still owns the keys). The matching rule is
the shared `utils::search_indexes`.
`match_ranges` computes the character ranges of every match in one line (case
insensitive, mapped back from the lowercased text so a character which expands
when lowercased still matches as a whole), which `ui/child_block.rs` reverses.
`current_line` names the line of the match the search or `n`/`N` moved to; the
renderer underlines the matches of that line, so the selected occurrence stands
out from the other matches of the same query.

**`app/macro_utils.rs`** — `Macro` keeps the recorded `KeyEvent` sequence, an
optional list of `MacroTarget { dir, name }` (used to apply a macro to every
marked file) and the current `MacroStatus` (`Recording`, `Executing`, `None`).

### `src/command/` — command abstraction

| File | Purpose |
| --- | --- |
| `command/mod.rs` | Wires the submodules and re-exports `cmds::*` and `AppCommand`. |
| `command/types.rs` | `AppCommand` enum (including `AttachPinned` for the browser's `*` binding, `OutputFile`/`OutputPath` for the selected file / current directory, `ExportMarkedFiles` for `O`, `XdgOpen` for `o`, `OpenPathsWith` for the keymap's `open_paths_with`, `FilterFiles` for `#`, `EnterCommandLine` for `:` and `ReloadConfig` for the keymap's `reload_config`, `EditAppendFsName` for the edit mode's `a`, and the text preview's `PreviewSearch` / `PreviewScrollPage` / `PreviewScrollLine` / `PreviewScrollColumn`) and `AppCommand::from_str` (keymap string → command). |
| `command/cmds.rs` | Filesystem commands: `rename_file`, `create_file`, `create_symlink`, `file_exists`. |
| `command/cmd_utils.rs` | Command-line mode plumbing on `App`/`Block` (enter/set/append/quit/parse, history, expand). |

**`command/types.rs`** — `AppCommand` enumerates every user-triggerable action
(tab/goto/paste/delete/search/refresh, path history (`PrevPath` / `PathHistory`),
the text preview (`PreviewSearch`, `PreviewScrollPage(bool)`,
`PreviewScrollLine(bool)`, `PreviewScrollColumn(bool)`), edit mode, navi index,
shell commands, `shell_command` from the keymap, `XdgOpen` (`xdg_open`, the
browser's `o`), `OpenPathsWith` (`open_paths_with <command…>`, a tab per output
line), `FilterFiles` (`filter_files`, `#`, opens `:filter `), etc.).
`from_str` parses the `run = "…"` value of a keymap entry; the preview commands
are `preview_search`, `preview_scroll_page next|prev`,
`preview_scroll_line next|prev` and `preview_scroll_column next|prev` (the
boolean of every scroll command is `next` = true = right/down).

**`command/cmd_utils.rs`** — extends `App` and `Block`:

- `Block::set_command_line` — replace the command-line content/cursor.
- `App::enter_command_line` — switch to the command line with a leading `:` so
  the user can type a hire command right away (`AppCommand::EnterCommandLine`,
  bound to `:` in the shipped keymaps).
- `App::command_line_append`, `command_select` (history navigation),
  `quit_command_mode`.
- `App::command_parse` — parse an entered `:command` line. Handles `/` search,
  `?` search of the text preview (the rest of the line is the query, handled by
  `App::preview_search` on the search worker), `:rename`, `:create_file`,
  `:create_dir`, `:create_symlink`,
  `:reload_config` (the same re-read as `AppCommand::ReloadConfig`), and
  `:!<shell>` commands, dispatching to `command/cmds.rs`, `config::load_config`
  and `key_event/shell`. `:filter <regex>` calls `App::filter_files` with the
  rest of the line. The words after `:!<shell>` go through
  `CommandStr::from_slices`, so `$.` is the selected item there as well, and it
  is quoted when the words are joined for the shell: the shell then receives it
  as one argument even when the name has a space in it. A file name the user
  quotes stays exactly as typed.
  `:create_symlink` does not clear the marked files, so a following paste still
  has the same selection (the paste menu's `s` behaves the same).
- `expand_init` / `expand_quit` / `expand_scroll` — the expanded command-line
  view (used to display menus and long messages). `expand_scroll` scrolls a
  message or menu; while a command is being edited the viewport instead
  follows the cursor, which the renderer stores in `command_scroll`.

**`command/cmds.rs`** — the actual filesystem side effects for `:rename`,
`:create_file` / `:create_dir` (`create_file` with `is_dir`), and
`:create_symlink`, including refreshing the affected file lists. After a
creation, the last successfully created entry is selected (a comma-separated
command selects its last name), including after a hidden file is revealed; if
nothing was created, the previous selection is kept. When a subdirectory is
selected at `/`, the created entry is selected in the current column and the
`/` listing is not modified, because the root's `get_directory_mut` refers to
that `/` listing instead.

### `src/config/` — configuration

| File | Purpose |
| --- | --- |
| `config/mod.rs` | Locate/read/write `auto_config.toml` and `user_config.toml`, `load_config` (startup and `reload_config`), and the `option_get!` macro. |
| `config/types.rs` | `Config` / `ConfigValue` / `AppConfig`: typed user settings and defaults. |
| `config/keymap.rs` | `Keymap` (normal/edit/navi maps plus the shell scroll bindings) and `keymap.toml` loading. |

**`config/mod.rs`** — config lives in `~/.config/springhan/hire/` (override it
with the `HIRE_CONFIG_DIR` environment variable, which keeps tests and
automated runs away from the user's real configuration; see §6 for the test
recipe). The hidden `--config-dir` argument sets an override even higher, which
is how a sudo session runs with its throw-away config copy. Three files are used:
`auto_config.toml` (written by the app: bookmarks, stored tabs),
`user_config.toml` (hand-written: `default_shell`, `gui_commands`,
`file_read_program`, `gui_file_open_cmd`, `shell_prefix`) and `keymap.toml`.
`get_document`/`write_document` wrap `toml_edit`. The `option_get!` macro
unwraps an `Option` into an early error return.

`load_config` reads all three files and is used both at startup and by the
`reload_config` command (`AppCommand::ReloadConfig`). It always rebuilds the
configuration from the files: before reading, `reset_config` clears the parts
taken from them (`App::config`, `App::target_dir`, the stored tab groups,
`App::keymap` and the parsed `App::shell_prefix`), so an entry removed from a
file disappears on reload while open tabs, mounted shells, the working
directory, marks and the rest of the `App` state are untouched. Reading is not
fatal: a file or an entry which cannot be read is skipped and the rest of the
file and the other files are still applied; every error is collected and
returned only after the whole configuration has been read, so the caller shows
them once the new configuration is in place (`main` appends them to
`App::app_error` at startup, and `AppCommand::execute` returns them for the
command line). `init_user_config` always pushes the built-in default for every
setting before applying the file's value, so `Config::get_value` never misses a
name even when the file cannot be parsed.

**Dev config filenames.** `get_conf_file` contains a deliberate developer
toggle: the block selecting `auto_config_dev.toml` / `user_config_dev.toml` /
`keymap_dev.toml` can be enabled in the working tree to test a new feature
without polluting the real configuration. When those names are active, hire
reads and writes only the `*_dev.toml` files (in the normal config directory or
under `HIRE_CONFIG_DIR`); the production files are untouched. This is an
expected local working-tree state, **not** a startup error and not something to
revert automatically: the committed/default block uses the production names,
while a developer may temporarily flip it. Scripts, unit tests and pty
harnesses which prepare a config directory must check which block is active and
create the matching file names; see §6, "Dev config filenames".

**`config/types.rs`** — `Config` holds a name plus a `ConfigValue`
(`String`/`Vec`) and can be built from defaults and populated from a TOML
`Item`. `AppConfig` is the collection stored on `App`.

**`config/keymap.rs`** — `Keymap` keeps three `HashMap<char, AppCommand>`
(normal, edit, navi index) and two ordered `Vec<(KeySpec, ScrollCommand)>` for the
attached shell view. `init_keymap` reads `keymap.toml`; a missing or wrongly
typed `keymap` array is reported as an error (the optional scroll sections are
still read, and hire keeps running without browser bindings instead of
panicking), and a broken entry is skipped while the other entries are applied.
`insert_keybinding` routes each command into the correct map(s) (e.g. navi-input
keys, edit-mode-only keys, commands available everywhere). The optional
`shell_scroll` and `shell_scroll_mode` arrays put a small DSL of scroll
commands (`scroll up`, `scroll page down`, `scroll top`, `scroll quit`, …) on
full key specs (`M-u`, `C-b`, `PageUp`, …); they start from built-in defaults
(`M-u`/`M-e`, `k`/`j`/`PgUp`/`PgDn`/`g`/`G`/`q`/…), and a file entry replaces
the binding of the same key so a single key can be remapped.
`shell_scroll_label` exposes the first binding of each command for the
status-line hint.

### `src/error/` — errors

| File | Purpose |
| --- | --- |
| `error/mod.rs` | Re-exports the error types and defines the `rt_error!` macro. |
| `error/types.rs` | `AppResult`, `AppError`, `ErrorType`, `NotFoundType` and conversions. |

`AppError` collects multiple `ErrorType`s so a batch operation can report every
failure at once. `ErrorType` covers permission denied, invalid command, no
selection, not-found, I/O, environment and `anyhow` errors. `rt_error!`
early-returns an `anyhow`-backed error.

### `src/key_event/` — input handling and operations

| File | Purpose |
| --- | --- |
| `key_event/mod.rs` | Module root, `handle_event`, `AppCommand::execute`, public re-exports. |
| `key_event/command_line.rs` | Command-line editing, completion popup and cursor movement. |
| `key_event/cursor_movement/mod.rs` | File-list navigation, scrolling, marking while moving, navi-index jump. |
| `key_event/cursor_movement/types.rs` | `Goto` and `NaviIndex`. |
| `key_event/edit/mod.rs` | Edit-mode behaviour (batch create/rename/delete) and applying changes. |
| `key_event/edit/types.rs` | `EditItem` and `EditMode`. |
| `key_event/file_operations.rs` | Rename prefill, delete menu/confirmation, marking, physical delete. |
| `key_event/file_search.rs` | Incremental search worker, match navigation. |
| `key_event/goto_operation.rs` | Bookmark ("goto") menu; persists bookmarks to `auto_config.toml`. |
| `key_event/interaction.rs` | External tools: `fzf_jump`, `rg_jump`, `vim_diff`. |
| `key_event/open_paths.rs` | `open_paths_with`: run the configured shell command through `fetch_shell_output`, validate its newline-separated directory output all-or-nothing, create one tab per line and show the first. Empty or malformed output (including non-UTF-8) opens nothing and reports no error. |
| `key_event/macro_page.rs` | Macro menu: record/execute, and execute-per-marked-file. |
| `key_event/path_history.rs` | Path history menu: `goto_prev_path`, `path_history_operation` / `path_history_switch`. |
| `key_event/paste_operation.rs` | Paste menu (move/copy/symlink), paste engine, origin removal; a copy or a symlink keeps the marked files for the next paste while a move clears them. |
| `key_event/shell/mod.rs` | Module wiring; `cmdline_shell` (prefill `:!<shell>`) and re-exports for the session API. |
| `key_event/shell/types.rs` | `CommandStr` (`Str` as written, `Quoted` shell-quoted, `SelectedItem`), `ShellCommand` (one-shot foreground commands), `$.` substitution and `shell_quote`. |
| `key_event/shell/utils.rs` | `default_shell`, run one-shot commands (with or without output; `execute_command` clears the screen afterwards, because the command shares hire's terminal), `InterruptGuard` (a `Ctrl-C` stops the running program, not hire), open files (text with `file_read_program`, everything else — or text when `xdg_open` is forced — with `xdg-open` in a background shell), working-dir cache. `fetch_output` runs a program directly and `fetch_shell_output` runs a command line through the default shell; both share `fetch_command_output`, which pops the enhanced keyboard flags and restores raw mode and the alternate screen even when the spawn or the wait fails. `shell_process` pops the flags too. |
| `key_event/shell/graphics.rs` | `GraphicsSupport`, `GraphicsFilter`: splits kitty graphics APC sequences out of the shell output, answers the child's terminal queries (device attributes, cell/text-area size, status, and always the `CSI 6n` cursor report) and forwards placeholder image transmissions to the real terminal. `TextScreen` is the contract with the parser; the text is fed query by query so a report reflects the cursor position at the query. |
| `key_event/shell/emulation.rs` | `Hvp`: the escape sequences `vt100` does not implement, translated before they reach the parser. Today `CSI f` (HVP) becomes `CSI H` (CUP); programs which cannot read the terminal size otherwise move the cursor to the bottom right with HVP and ask for its position (`gh`'s prompts do). The state survives across reads, so a sequence split between two reads is still translated. |
| `key_event/shell/pty.rs` | `PtyProcess`: spawn in a PTY (with the pixel size derived from the cell size), a reader thread polling its duplicated descriptor and parsing into the shared `vt100` screen through the graphics filter (which also applies the emulation fixes), write, resize, kill + reap (stopping the reader and killing the shell's session), and `foreground_pid` (the terminal's current foreground process group). |
| `key_event/shell/session.rs` | `ShellMeta`, `ShellOrigin`, `ClosedShell`, `ShellSession`, `ShellSessions`: the per-tab shell registry. `display_title` names the program running in the session (its foreground process), falling back to the shell program; `closed_state` captures the origin and whether the shell was alive while the user was in the browser (read before `close` drops the session), and `mark_returned_to_browser` sets that flag on every running session when the view detaches; `drain_graphics` hands the reader threads' graphics events to the main loop. |
| `key_event/shell/input.rs` | `KeySpec` (key + modifiers parsed from `C-s`/`M-u`/`PageUp`/…), `ShellPrefix` (built on `KeySpec`), `encode_key` (`KeyEvent` → terminal bytes) and `encode_paste`; `KeySpec::matches` treats an uppercase event with and without SHIFT as the same key, because `REPORT_ALTERNATE_KEYS` drops the SHIFT bit. |
| `key_event/shell/mouse.rs` | `encode_mouse`: `MouseEvent` → the child's mouse protocol mode/encoding (SGR, X10/Default, UTF-8), wheel included (only `Shift`+wheel and the scroll mode keep it for hire). |
| `key_event/shell/view.rs` | Attach/detach/open/switch one shell (`attach` switches to the shell's tab when it belongs to another one and remembers `shell_return_tab`; `attach_active` handles `attach_shell`, including the most-recent-shell fallback; `attach_pinned` handles the pin; `open_shell` records the caller's `ShellOrigin`; `run_in_background_shell` mounts a short-lived `-c` command session without attaching it), the attached-view key state machine (`C-s x` kill, `C-s D` kill every shell of the tab, `C-s o` kill every other shell and keep the attached one, `C-s t` shell menu, `C-s *` pin, `C-s b` attach the pin, `C-s [` scroll mode, the `y/N` answer to `shell_pending_browser`), exit cleanup, numbered selection, `leave_closed_shell` (where the view goes once a shell is gone), `App::forget_shell` (drop the pin/menu origin of a removed shell), `App::leave_shell_menu` (restore the shell the menu was opened from), `App::close_tab_shells` (the one place which clears a tab's shells) and `App::close_other_shells` (keep one shell of a tab), `graphics_support` and `App::handle_shell_graphics`; `detach` marks `returned_to_browser` on every running shell, re-reads the current directory (`refresh_after_shell`) and, for a borrowed shell, refreshes the shell's tab and returns to `shell_return_tab`. Mouse handling forwards the wheel to the child by default (only `Shift`+wheel or the scroll mode scrolls hire's history), and `outer_mouse_mode` keeps the terminal's native selection when no one needs the mouse. |
| `key_event/shell/scroll.rs` | The shell scrollback: `ScrollCommand` (parsed from `keymap.toml`), `enter`/`leave`/`apply`, `handle_wheel`; it only moves `vt100`'s scrollback offset and keeps `shell_scroll_mode` in sync with it (any history above the viewport keeps the mode, the bottom leaves it). |
| `key_event/shell/menu.rs` | The shell menu (`shell_menu` from the browser, `C-s t` from the view), a picker: `generate_menu` lists the current tab's shells first and then the shells of the other tabs (`menu_entries`) under non-selectable section headings, and the shell number being typed reverses its entry's key; digits attach any of them (a shell of another tab is borrowed), `n` creates on the current tab (`menu_origin`: a shell of the view when the menu was opened with `C-s t`, of the browser otherwise), `x` + digits and `D` only touch the current tab; `D` asks before clearing every shell of the tab; the shell the menu was opened from is remembered in `App.shell_menu_origin` and shown as `[pinned]` for the pinned shell. |
| `key_event/simple_operations.rs` | Print full path, write output file / run GUI open command (popping the enhanced keyboard flags around `execute_command`), jump to stored path. |
| `key_event/sudo_session.rs` | Root session: tab hand-over, isolated config, `sudo -E` launch and tab restore; the enhanced keyboard flags are popped around the child hire, which would otherwise re-enter the alternate screen with hire's `CSI u` mode. |
| `key_event/switch/mod.rs` | The `SwitchCase` menu framework. |
| `key_event/switch/traits.rs` | `SwitchStruct` / `SwitchClone` traits, `Clone` for `SwitchCaseData`. |
| `key_event/tab/mod.rs` | Tab module wiring and restoring stored tab groups. |
| `key_event/tab/types.rs` | `TabId`, `Tab` (path, hidden flag, selection, mounted shells) and `TabList`; `TabState` (tab menu state) and `TabAction` (the destructive operation waiting for confirmation). |
| `key_event/tab/utils.rs` | Tab operations: open/close/switch/save/restore; every removal (`c`, `d` + number, `o`, restoring a stored group) asks first when mounted shells would be killed. `switch_to_tab` saves the current tab's view state and restores the target's; `next`/`prev`/`switch_tab` and the shell borrow use it. |

**`key_event/mod.rs`** — the input dispatcher.

- `handle_event` dispatches everything to `key_event/shell/view.rs` while
  `selected_block` is `Block::Shell`. Otherwise it handles modifier chords
  (`Ctrl-b/f/a/e/n/p`, `Ctrl-g`, `Ctrl-Backspace`, `Alt-f` / `Alt-b`),
  `Backspace`, `Esc`, `Enter`, arrows, and `Tab` (completion / `Alt-Ctrl-Tab`
  expand). `Enter` in the browser writes the selected file's path to the output
  file while `Shift-Enter` writes the current directory; when files are marked,
  both output every marked path instead: the output file receives one
  space-separated line while a GUI command receives one argument per path
  (`output_path_values`). `Shift-Enter` is
  distinguishable only while `quit_after_output` is on (hire then pushes the
  terminal's `REPORT_ALL_KEYS_AS_ESCAPE_CODES` and `REPORT_ALTERNATE_KEYS`
  modes; see `App::set_keyboard_enhancement`); `AppCommand::OutputPath` writes
  the directory without a default binding, for terminals which ignore the mode.
  While the command line is being edited (`CursorPos` is not `None`),
  `Ctrl-b`/`Ctrl-f` still move the cursor and `Ctrl-p`/`Ctrl-n` move it between
  the lines of the wrapped expanded editor; only a message view
  (`CursorPos::None`) scrolls sideways and pages on those keys. The unexpanded
  editor keeps the command one line and scrolls horizontally to keep the
  cursor visible.
  At the end of the `Esc` handling, after menus, edit mode and marks have taken
  their chance, `clear_filter` drops the active filter and `goto_dir` refreshes
  the unfiltered list.
  Non-control characters go to the active `SwitchCase`, the command line, or
  the keymap. `Alt-Ctrl-Tab` toggles only a typed command line: a menu owns its
  own presentation and ignores it. The chord is matched as **Alt+Tab**: a
  legacy terminal has no `Ctrl-Tab` encoding (Tab is already the `Ctrl-I`
  byte), so `Alt-Ctrl-Tab` reaches hire as `ESC Tab` and crossterm reports it
  with the Control bit lost; plain `Alt-Tab` never arrives because the window
  manager consumes it.
- `impl AppCommand::execute` is the single match that turns every `AppCommand`
  into a concrete call into the operation modules. `AppCommand::PreviewSearch`
  opens the command line with `?` (like `Search` does with `/`),
  `PreviewScrollPage` / `PreviewScrollLine` / `PreviewScrollColumn` call the
  preview scrollers, and
  `MoveCandidate` (`n`/`N`) goes to `App::preview_move_candidate` while
  `preview_search_active()` is true — a preview search takes precedence over the
  file list's matches. `AppCommand::ReloadConfig`
  calls `config::load_config`, which re-reads the three config files (the
  returned errors are shown in the command line). `AppCommand::Shell` calls
  `shell::open_shell` (a mounted, attachable session); `AppCommand::XdgOpen`
  calls `shell::open_file_in_shell` with `xdg_open = true` for the selected
  file, so `o` opens an HTML page in the browser instead of the editor and
  ignores a directory (which `l` still enters).
  `AppCommand::FilterFiles` opens the command line prefilled with `:filter `.
  `AppCommand::Refresh` remembers the selected file's name before reloading
  the directory with `goto_dir`, then selects the same exact name again
  through `file_search_sync(name, true)` when it still exists; a file which
  disappeared leaves the reload's default selection.
  `AppCommand::OpenPathsWith`
  calls `open_paths::open_paths_with`, which runs the keymap command through
  the shell and turns its directory lines into tabs (see that module);
  `AppCommand::ExportMarkedFiles` calls
  `simple_operations::export_marked_files`, which writes the newline-separated
  marked paths to a temp file under `/tmp` and passes that file through the
  output pipeline;
  `AppCommand::ShellMenu`
  opens the shell menu; `AppCommand::ShellAttach` calls
  `shell::attach_active`, which attaches the shell remembered by the current
  tab (`Tab.active_shell`) or, when the tab has none, the most recently
  attached shell of another tab (`App.shell_recent`).
- Re-exports the public types used by `app`, `ui` and `main`
  (`TabList`, `FileSearcher`, `EditMode`, `SwitchCase`, `ShellCommand`, …).

**`key_event/command_line.rs`** — `AppCompletion` (candidate list, popup
position, selected candidate); `completion` (TAB completion: builtin commands
for `:xxx`, files for arguments, and completing the selected browser item, or
all marked names when any file is marked, when the cursor follows a space);
`switch_to` (move through candidates);
`update_cmdline` (write a candidate back); `get_content` (read the text up to
the cursor); `App::cursor_left` / `App::cursor_right`, the word-wise
`cursor_word_forward` (`Alt-f`) / `cursor_word_backward` (`Alt-b`),
`App::cursor_move_vertical` (`Ctrl-p` / `Ctrl-n` in the expanded editor),
`delete_word_before_cursor` (`Ctrl-Backspace`) / `delete_word_after_cursor`
(`Alt-d`), `delete_char_after_cursor` (`Ctrl-d`) and `delete_to_end` (`Ctrl-k`,
which removes everything after the cursor). Except for `delete_to_end`, which
only exists on the command line, these are shared with edit mode through the
helpers in `utils`. A word is a run of alphanumeric characters, so `_`,
whitespace and punctuation are word boundaries: `Alt-f` walks `foo_bar` in two
steps, and `Ctrl-Backspace` after it leaves `foo_`.
The cursor is a UTF-8 byte offset on a character boundary, so movement and
deletion always jump over whole characters; the completion popup is positioned
and sized by the display width (`utils::display_width`) instead of the byte
length.

Inside a `:!` line the inserted name is a shell argument, so `completion`
(`complete_selected_item`) and `update_cmdline` write it through
`shell_quote`: `Tab` after `:!cat ` inserts `'a b.txt'` and the shell receives
one argument, while `:rename ` and the other commands keep the name literal.
With marked files, `complete_selected_item` inserts every marked name joined
by spaces, quoting each name separately in a `:!` line. Marked names take
precedence over the selected item, and no selected item is needed.

**`key_event/cursor_movement/`** — `directory_movement` (left/right into
parent/child, right opens files), `move_cursor` (up/down/scroll/index, also
expands the mark range while `mark_expand` is on), `move_cursor_core`, and
`jump_to_index` for the navigation index.

**`key_event/edit/`** — an inline batch editor over the current directory.
`EditMode` holds one `EditItem` per file plus newly created items, supports
insert mode, cursor movement (including word-wise `Alt-f` / `Alt-b`, the
`Ctrl-Backspace` / `Alt-d` whole-word deletions and `Ctrl-d` character
deletion, applied to every item whose cursor is active), marking and delete
flags. Cursors are byte offsets on character boundaries, so multi-byte names
are edited whole; `save_edit` applies all renames/creations/deletions at once
behind a confirmation page. Insert mode is entered by `enter_insert` (the
`edit_insert beg` / `end` commands, one fixed position for every active item)
or by `enter_insert_before_extension` (`edit_append_filename`, the edit-mode
counterpart of `AppendFsName`): the latter computes the position per item, so
each cursor lands right before that item's own extension and the command line
is never opened. Both share `enter_insert_with`, which also handles the marked
items.

**`key_event/file_operations.rs`** — `append_file_name` (prefill `:rename` for
the selected file, cursor before the extension through
`utils::extension_start`), `delete_operation` / `delete_switch` (delete menu and
confirmation), `delete_file` (physical removal plus selection fix-up),
`mark_operation` (mark/unmark one or all files) and the menu message builders.

**`key_event/file_search.rs`** — `FileSearcher` keeps the matched indices and a
one-slot request handoff to a matching worker thread. `init_search_channel`
starts that thread and returns the result slot, `file_search` (async) /
`file_search_sync` request matches, and `next_candidate` / `prev_candidate` move
to the next/previous match. The thread matches with `utils::search_indexes`, the
same rule the text preview's search uses; only the names of the `FileSaver`s are
handed to it. A new search replaces an older unread request instead of queueing
another full directory listing, and dropping the `FileSearcher` closes the slot
so the worker exits.

**`key_event/goto_operation.rs`** — the bookmark menu. `goto_switch` handles
jumping to a stored directory and entering `+`/`-` sub-modes to add/remove a
bookmark by key; changes are persisted through `config` and read back by
`read_config`. `generate_menu` builds the picker: a hint line, the mode notice
(`Adding Directory!` / `Deleting Directory!`) and one entry per bookmark keyed
by its shortcut.

**`key_event/interaction.rs`** — launches external tools: `fzf_jump` (fuzzy
find, then jump to the chosen file), `rg_jump` (run the bundled `hire-rg.sh`)
and `vim_diff` (diff the selected and marked files).

**`key_event/macro_page.rs`** — `macro_operation` opens the macro menu,
`macro_switch` starts recording on `q` and requests execution on `e`
(collecting marked files as targets when any exist), `execute_macro` replays the
recorded keys once — or once per target after selecting it —
`collect_marked_targets` / `select_target` implement that per-file loop, and
`generate_msg` builds the dialog text.

**`key_event/path_history.rs`** — keeps the paths the user jumped from in
`App::path_history` (at most 30, newest last, duplicates moved to the end).
`goto_prev_path` jumps back to the last stored path and pushes the path it left;
`path_history_operation` / `path_history_switch` show those paths numbered `01`
to `30` and jump to the one whose number the user types. The menu is a picker:
`generate_menu` puts one entry per path in the list, and the number being typed
reverses its key while it still names one.

**`key_event/paste_operation.rs`** — `paste_operation` / `paste_switch` present
the paste menu (move, copy, force copy/move, symlink, clear marks);
`paste_files` performs the copy (including recursive directory copy and
overwrite handling); `make_single_symlink` builds a `:create_symlink` command;
`remove_origin_files` deletes sources after a move. `restore_status` refreshes
the current directory and clears the marked files unless the menu entry was a
copy or a symlink: `c`, `o` and `s` keep them, so the same selection is ready
for the next paste, while a move (`p`/`O`, which consumes its sources) and the
clear entry (`x`) drop them.

**`key_event/shell/`** — two kinds of shell work.

*One-shot foreground programs.* `ShellCommand` now only has the
`Command(shell, args)` variant; `shell_process` temporarily leaves the alternate
screen, runs the program on the real terminal and restores the TUI (optionally
refreshing the file list). The arguments are joined by
`CommandStr::join_command` into the single string `shell -c` runs:
`Str` words are shell source written by the user and are kept as they are, while
`Quoted` words (the paths `open_file_in_shell` and `vim_diff` pass) and the
selected item of `$.` are first run through `shell_quote`. That is what keeps a
file name with a space, `$` or `'` in it a single argument; without it the shell
splits the name and the program opens the wrong, partial files. After the
optional "press any key" pause it clears the real screen and homes the cursor:
the program's output stays readable while it runs, but the next one-shot
command starts on a clean screen instead of below the previous one's output. It
is used by `:!`, `shell_command`, `open_file_in_shell` and `vim_diff`.

The program stays in hire's process group, so the terminal delivers a `Ctrl-C`
(`SIGINT`) or `Ctrl-\` (`SIGQUIT`) to hire as well, and hire would exit although
the user only wanted to stop the program. `InterruptGuard` makes hire ignore
both from just after the spawn (so the child does not inherit the ignored
disposition) until the terminal is back in raw mode, where `Ctrl-C` is a key
event; the dispositions which were in place before are restored when the guard
is dropped. `fetch_output` uses the same guard, so `Ctrl-C` cancels `fzf` or the
search script instead of ending hire.

`open_file_in_shell` picks the program with the same `is_text_file` probe the
preview uses: text files go to `file_read_program` through `shell_process`,
everything else to `xdg-open`. Its `xdg_open` argument forces `xdg-open` for a
text file too, which is what the browser's `o` (`XdgOpen`) uses: an HTML page
must reach the browser, not the editor.

`xdg-open` is not run through `shell_process`: that waits for the program, and
a desktop launcher can take long enough to freeze the browser. It is started by
`run_in_background_shell` (in `view.rs`) as `default_shell -c "xdg-open …"` in
a session mounted on the current tab but not attached. The session exits with
the command and the normal `handle_shell_events` reaping closes and removes it,
so nothing is left behind; the tab's active shell is not overwritten, so `B`
still returns to the interactive shell.

`fetch_command_output` is the shared capture path: it pops the keyboard flags,
leaves the alternate screen, waits for stdout and restores everything (also
when the spawn or the wait fails). `fetch_output` runs its first word directly
(fzf, the rg script); `fetch_shell_output` joins the words with
`CommandStr::join_command` and runs `default_shell -c`, which is what
`OpenPathsWith` needs for pipes and redirections. It returns bytes so invalid
UTF-8 can be treated as malformed path output instead of an error.
`execute_command` appends every target path as its own argument and clears the
screen once the command exits, since the command runs on hire's own terminal
(in raw mode and inside the alternate screen) and whatever it printed would
stay on the browser otherwise. The clear also resets the render buffer, so the
next frame repaints the whole UI. The working-directory cache
(`fetch_working_directory`, `set_working_directory`, `load_working_directory`)
serves `--working-directory` and the state-line indicator.

*Mounted sessions.* `view.rs`'s `open_shell` spawns `default_shell` into the
`ShellSessions` registry (`session.rs`), pushes the id onto
`Tab.shells` and attaches it. `run_in_background_shell` mounts a command shell
(`default_shell -c <command>`) without attaching it; it fills `active_shell`
only when the tab has none, and the session removes itself on exit. That path
is used by `xdg-open`, so the browser never waits for a GUI launcher.
`attach`/`detach` flip `Block::Shell` and `Tab.active_shell`; the session keeps
running while detached. An attached shell
always belongs to the current tab: attaching one which belongs to another tab
(a digit in the shell menu, or `B`'s fallback) switches to that tab through
`tab::switch_to_tab` and stores the tab the user came from in
`App.shell_return_tab`; `detach` refreshes the shell's tab and then switches
back, so borrowing a background shell does not leave the user on a different
tab. From the browser, `attach_shell` (`B`) calls `attach_active`, which
attaches the shell the tab used last (or the most recent shell of another tab
when this tab has none); it is the quick counterpart of the shell menu and
needs no numbering. `C-s *` pins the attached shell (`App.pinned_shell`), and
`C-s b` / the browser's `attach_pinned` (`*`) attach it from anywhere, with the
same borrow-and-return behaviour; the pin is cleared by `App::forget_shell`
when the session goes away. `C-s t` opens the shell menu from the view: the
origin is stored in `App.shell_menu_origin`, and `quit_command_mode` calls
`leave_shell_menu` so closing the menu attaches that shell again instead of
returning to the browser. `handle_view_key`
implements the attached-view state machine: the prefix chord (`C-s`, from
`shell_prefix`), detach/switch/create/kill, and the numbered selection
(0-based; with more than ten shells the digits are accumulated and committed on
`Enter`, when no longer ambiguous, or after a 450 ms timeout). `handle_shell_events`
reaps exited sessions and fixes the view through `leave_closed_shell`,
`tick_shell_digits` performs the timeout commit, and `remove_shell_from_tab`
keeps the tab's shell list consistent. `leave_closed_shell` decides where the
view goes from two facts the session carries: `ShellOrigin` (the browser for
`S`/`:shell`/`-S`/`-w` and the browser's menu, a shell for `C-s c` and the menu
opened with `C-s t`) and `returned_to_browser` (set by `detach` on every
running session — the browser is one place, so a detach from any shell counts
for all of them). An un-detached shell opened from the browser returns to the
browser instead of the tab's previous shell; a shell opened from a shell
attaches that previous shell; and a shell which was running while the user was
in the browser attaches the previous shell and asks `Return to the browser?
(y/N)` (`App.shell_pending_browser`). A tab with a single shell returns to the
browser, as before.

`pty.rs`'s `PtyProcess` owns the PTY master and the reader thread; the thread
parses every chunk into the shared `vt100::Parser` behind a `Mutex`, so a
background shell keeps consuming output even while hire runs a foreground
program. The reader polls its duplicated PTY descriptor with a short timeout
and checks a stop flag, so killing a shell stops the thread (and frees the
parser) even when a child still holds the slave open. `kill` also kills the
shell's session: a foreground or background job which outlived the shell would
otherwise keep the PTY open. Only exits travel through a channel. `foreground_pid` calls
`tcgetpgrp` on the master (it reports the slave's foreground process group), and
`process_name` reads `/proc/<pid>/comm`, so the menu and the status line show
`vim` while vim owns the shell and the shell's own name at the prompt.
`input.rs` translates crossterm
`KeyEvent`s back into terminal bytes, following the child's DECCKM state for
the arrow keys and Home/End (`ESC O A` versus `ESC [ A`), and encodes pasted
text as a bracketed paste when the child asked for one. `mouse.rs` translates
`event::MouseEvent` into the child's mouse protocol mode (`Press` /
`PressRelease` / `ButtonMotion` / `AnyMotion`) and encoding (`Sgr` / `Default` /
`Utf8`), dropping events the child's mode does not want and translating the
coordinates from the outer terminal into the shell area. `sync_terminal_modes`
is called every loop: it captures the mouse (SGR-encoded) only while the child
wants it and only while the view is attached, and enables bracketed paste on
the outer terminal when the child does; `disable_terminal_modes` restores both
before hire exits. `menu.rs` is the picker (`T`, or `C-s t` from the shell)
listing the tab's shells under their tab headings, each labelled with the
program running in it. The screen is rendered by `ui/shell_block.rs`.

**`key_event/simple_operations.rs`** — `print_full_path` (show the selected
file's full path in a read-only dialog box), `output_path` (run the configured
`gui_file_open_cmd` with the selected path or the current directory appended
when it's set, otherwise write that path to the temp/output file; while files
are marked, `output_path_values` returns all marked full paths as separate
targets regardless of `file_out`; the GUI command receives one argument per
target, while the temp/output file receives one space-separated line; both
honor `quit_after_output`; it hands the terminal to `execute_command` so the UI
is cleared after an external command, popping the enhanced keyboard flags
around it), `export_marked_files` (write the
marked paths one per line to a new mode-0600 file under `/tmp`, then pass that
file through `pass_output`; doing nothing without marks), and
`jump_to_temp_file` (jump to the path stored in that file; `normalize_target`
strips trailing separators so a `/home/` entry becomes `/home` before
`goto_dir`). `pass_output` is the shared final step of both commands: it runs
`gui_file_open_cmd` with every target as its own argument when configured,
otherwise writes the targets to the temp/output file joined by spaces.

**`key_event/sudo_session.rs`** — `SessionTabs` (the focused tab index plus every
tab's path, `hide_files` flag and selected file index) is serialized to a
temporary TOML file; `sudo_session` copies the config files into a temporary
directory, leaves the TUI and runs
`sudo -E <current_exe> --sudo-session <state> --config-dir <dir>` in the same
terminal. The new process reads `--sudo-session` at startup
(`App::apply_session_tabs`) and runs with the temporary config
(`--config-dir`). `run_in_terminal` pops the enhanced keyboard flags before
leaving the alternate screen, because the child hire re-enters it; they are
pushed again after it returns. Quitting the root instance returns to the
original, unprivileged one — there is no euid juggling in either process.
Mounted shell sessions are **not** transferred (they live in the parent
process); they keep running while the root instance is open and are still
mounted when it returns.

**`key_event/switch/`** — the generic menu framework. `SwitchCase::new(app,
handler, presentation, title, body, data)` installs a function pointer plus
`SwitchCaseData`, puts the menu text into the command-line block and remembers
the title. `presentation` is a `MenuPresentation`: `Dialog` (free-form text in
a box), `Picker` (a `MenuList` of rows in a box, which `MenuBody::List` selects
automatically) or `Inline` (the bottom command line only). A `MenuList` is
built from builder calls — `header` lines, `line` rows which cannot be selected
(section titles, continuation paths), `entry` rows with a key (`1`, `01`, `g`)
and a `Line`, and `select(Some(entry))` for the highlighted entry, whose key the
picker reverses; `entry_line` prefixes an entry with its aligned `[key]` token
in the given style (the palette's executable colour), and `to_text` flattens the
list into the command-line block in the same style. `switch_match` invokes the
handler with
the pressed character and closes the menu when the handler returns `true`;
`SwitchCase::title` is what the overlay draws on its border, and
`append_notice` puts an error in a picker's footer. `traits.rs` lets arbitrary
structs (`TabState`) travel through `SwitchCaseData::Struct` as `Box<dyn
SwitchStruct>`.

**`key_event/tab/`** — multi-tab support. `TabList` stores one `Tab` per open
tab: stable `TabId`, path, hidden-file flag, remembered selection, the mounted
`shells: Vec<ShellId>` and `active_shell`. `tab_operation` opens the tab menu as
a picker: `generate_menu` builds the hint lines, the mode notices and one entry
per tab (or per stored group in storage mode, whose other paths follow as
non-selectable lines); the current tab's key is reversed (only the bracketed
key, so the shell count after the path stays readable), and a tab number being
typed takes the highlight over. `switch` handles create/next/prev/close/
close-others and numeric selection (1-based; multi-digit when there are more
than nine tabs). Every removal (`c`, `d` + number, `o`, and applying a stored
group) checks the affected tabs first: a mounted shell turns
the action into a `SwitchCase` inline confirmation (`TabAction` in `TabState`,
drawn in the bottom command line), and only `y` runs it — any other key
returns to the tab menu. Confirmed removals call `App::close_tab_shells`, which
detaches first when the attached shell belongs to a cleared tab.
`save_tabs` / `apply_storage_tabs` / `remove_storage_tabs` manage named tab
groups persisted in `auto_config.toml`; applying a group asks first because
sessions cannot be persisted and the shells of the replaced tabs are killed.
`read_config` restores the groups. `SessionTabs` (sudo) snapshots only path,
hidden flag and selection, never shells.

### `src/ui/` — rendering

| File | Purpose |
| --- | --- |
| `ui/mod.rs` | Top-level layout and draw entry point `ui`, error banner, title bar. |
| `ui/parent_block.rs` | Renders the parent-directory column, the left end of the browser's rounded frame. |
| `ui/current_block.rs` | Renders the current-directory column (or the edit-mode list); it closes the rounded frame on the right in the root directory. |
| `ui/child_block.rs` | Renders the child column and the file/text/image preview (the frame's right end); the text preview is drawn from the loaded window at its row/column offsets, reloads the window when the pane no longer fits it, draws the search matches in reverse video with the current match underlined, and image cells get `CellDiffOption::ForcedWidth(1)` so ratatui's diff does not treat their escape-laden symbols as hundreds of columns wide. |
| `ui/command_line.rs` | Renders the state line / inline command line and status labels. |
| `ui/cmdline_popup.rs` | Renders the completion candidate popup as a rounded floating box. |
| `ui/menu_block.rs` | Renders an open menu as a centered rounded box over the dimmed page it was opened from: a dialog draws its text, a picker draws the `MenuList`'s hint lines, a `ratatui` `List` of entries with an aligned key column in the executable colour whose selected key is reversed, and the notice lines; the border and the title use the directory colour. |
| `ui/list.rs` | Custom list widget with sidebars, navigation index and selection. |
| `ui/shell_block.rs` | Renders the attached shell's `vt100` screen (`screen.cell` follows the scrollback offset) and its status line (`[pinned]` marks the pinned shell); the right-hand key hint is only shown while the prefix is active, the scroll mode is open (built from the configured bindings) or a prompt/notice needs it. The child's cursor is only drawn on the live screen. |
| `ui/utils.rs` | Builds list items and their styles from files / edit items, and splits a key-hint string into styled spans. |

**`ui/mod.rs`** — computes the vertical layout (title, browser, command line;
or title + full-page editor), renders the title bar
(`user@host`, shortened path, selected file name) and the item statistics,
calls `check_app_error` (turns `app.app_error` into a red command-line message,
a notice line in a picker's box, or the red text of a dialog),
then lays out and draws the parent/current/child blocks, the command line and
the completion popup. `get_title_right_info` uses the tab badge plus the
selected/total count of the list; while files are marked, an `M` span in
`term_colors.marked_style` followed by a plain space is drawn before the tab
badge (both cells are included in the returned width), separating the hint from
the tab info. While `app.is_filter` is set, that count span is drawn with
`term_colors.marked_style` as the filter hint. `title_bar_path`
canonicalises the browser path to exactly
one trailing separator, so a path which still ends with `/` does not render as
`/home//name`. The bottom command-line band is only dropped for the full-page
editor (`Alt-Ctrl-Tab`: `command_expand` without a `SwitchCase`, `full_page`); a
menu keeps the three bands, draws the browser normally and puts its box over the
middle band. `menu_open` (`command_expand` with a `SwitchCase`) tells the two
apart. When `selected_block` is `Block::Shell`, it short-circuits to
`ui/shell_block.rs`: the title bar keeps `SH n/total`, the middle band is the
shell screen and the bottom band is the shell status line. A menu opened from an
attached shell (`C-s t`) has no `Block::Shell` any more, so the shell it was
opened from is taken from `app.shell_menu_origin` and its screen stays behind
the box. The title's tab badge shows the mounted shell count (`|1:2|`).
The full-page editor syncs its viewport row with the cursor before drawing and
passes the band width to the command-line renderer for wrapping.

The browser behind a menu (or behind a typed command line) is laid out by the
directory rather than by the block which owns the input: `ui/mod.rs` checks
`app.root()` instead of `Block::Browser(true)`, because a menu replaces
`selected_block` with `CommandLine` and the layout (the root directory's two
columns, the preview in the second one) must not change when a menu opens or a
command is typed.

**`ui/menu_block.rs`** — draws an open menu as an overlay instead of a page of
its own. `ui/mod.rs` calls `render_menu` after the browser (or the shell screen
behind a `C-s t` menu) has been drawn, so a menu keeps the file list visible
underneath: every cell of the band gets `Modifier::DIM`, then the box is
cleared and drawn, so the browser recedes while the menu stays at full
contrast. The box is centered in the band with one row/column of the page left
visible on each side, sized to the content plus its title (`Line::width()` /
`display_width`, so CJK text measures correctly) and clamped to the band; a
band too small for even a minimal box is left untouched instead of dimmed
without a menu. The `title` argument of `SwitchCase::new` is drawn on the top
border (`╭ Delete ────╮`), and the border and the title both use the palette's
`dir_style`, so the box stands out from the dimmed page.

A `Dialog` draws its message with a `Paragraph` scrolled by `command_scroll`. A
`Picker` splits the box into the hint lines, the entries and the notices (an
error appended by `SwitchCase::append_notice`): the entries are a real
`ratatui` `List`, which keeps the selected entry in view while it scrolls; the
key of every entry is right-aligned in one column (`[ 1]`, `[12]`, `[g]`) and
drawn in `executable_style`, and only the selected key is reversed, so the rest
of the row (e.g. the shell count after a tab's path) stays readable. The
non-selectable rows (section headings, continuation paths) are drawn between
them. `Ctrl-p`/`Ctrl-n` page the box and
`Ctrl-b`/`Ctrl-f` scroll it sideways: the stored column offset is applied to
every line (including the hints) by trimming its first display columns, so a
long path can be read without leaving the menu. The box size is only known at
render time, so `render_menu` clamps the stored offsets to the content too: a
shorter menu (or a re-opened one) never stays scrolled past its end. `Inline`
menus do not use this path; they answer in the bottom command line and keep the
browser and the command line untouched.

**Rounded browser frame.** The browser's three columns are drawn as one rounded
frame, not as three separate boxes: the columns are adjacent, so they must
describe the borders they share. `ui/parent_block.rs` is the frame's left end
(`Borders::TOP | LEFT | BOTTOM`) and uses `symbols::border::ROUNDED` — only its
left corners are drawn, and those are the rounded ones. Every column to its
right uses the same `Set { top_left: ┬, bottom_left: ┴, ..ROUNDED }`: its left
border is the separator from the previous column, so it meets the continuous
top and bottom border in `┬`/`┴` junctions (a rounded corner there would cut the
line in two), while its right corners are rounded because the column closes the
frame on that side. The child column and the file preview always do;
`ui/current_block.rs` draws `Borders::ALL`, and with it the rounded right
corners, only in the root directory, where there is no child column and the
current column is the frame's right end. In a normal directory the current
column has no right border at all: the child column's left border is the
separator between them. Border presence never changes, so the inner areas and
the list window sizes are the same as before.

**`ui/child_block.rs`** — `render_file` draws the image preview or the text:
before the text is drawn, `ensure_preview_window(inner.height)` reloads the
window when the pane grew or the view left it; `preview_lines` then takes the
lines which fit in the pane from `offset - window_start` (`offset` is absolute,
the loaded window may start above it) and `highlight_matches` splits each line's
spans at the search ranges, so
only the matched characters get `Modifier::REVERSED` and the syntax colours of
the rest are kept; on the line `preview.current_line()` names — the match the
search or `n`/`N` moved to — they get `Modifier::UNDERLINED` as well, which is
what tells the selected occurrence apart from the other ones. The lines are
drawn with a `Paragraph` whose `scroll((0,
column))` is the preview's horizontal offset (`Wrap` is off, so it truncates
and shifts instead of wrapping). `update_file_linenr` stores the pane height and
width: the height is the page size of the list and the preview, the width bounds
the horizontal scroll.

**`ui/list.rs`** — the reusable `List` / `Item` widgets. `Item` renders a left
line plus an optional right sidebar; `List` handles the visible window, selection
highlight, offset adjustment, the "Empty" state and the navigation-index
digits. `prefix_split` highlights the typed prefix of the index number.

**`ui/utils.rs`** — `render_list` converts `FileSaver`s into styled items
(directory/file/executable/symlink/orphan colours plus the marked sidebar);
`render_editing_list` does the same for `EditItem`s, including the edit cursor
(highlighted with the same byte-offset logic as the command line) and
delete/marked sidebars; `shorten_path` abbreviates a path so it fits in the
state line; `key_hints` turns a hint string (`"[n] new tab  [Esc] close"`) into
a `Line`, drawing every `[key]` token in the given style — the menus pass
`marked_style` — and keeping an unclosed `[` plain text.

**`ui/shell_block.rs`** — `render_shell(id, area, show_cursor)` resizes the
parser and the PTY to the drawn area and copies every `vt100::Cell` into the
ratatui buffer (fg/bg colours, bold/italic/underline/inverse; wide-cell
continuations are skipped).
A blank cell is written as a real space: `vt100::Cell::contents()` is empty for
cleared cells and an empty symbol would not erase the old character on the
outer terminal. `screen.cell()` follows the scrollback offset set by
`key_event/shell/scroll.rs`, so the same loop renders the history; the child's
cursor is only placed with `Frame::set_cursor_position` while the offset is 0,
and only when `show_cursor` is true (`ui/mod.rs` passes `false` for the screen
which is only the background of the shell menu).
`shell_status_lines` builds the shell's left/right status text (the program
running in the shell — `vim` while vim is open, the shell's own name at its
prompt — its start directory, position, prefix hint, the scroll-mode hint
`SCROLL n` with the configured key labels, the pending
single-shell/kill-all/kill-others prompt, typed shell number, or
`shell_notice`).

**`ui/command_line.rs`** — `render_command_line` draws either the browser state
line (the coloured `ls -l` mode string, owner, modified time, size and link info
on the left — `DENIED` / `DANGLING_SYMLINK` replace it when the metadata could
not be read — and, on the right, the working directory path when set plus the
status labels `WD EXPAND -- RECORDING -- QUIT`), or the editable command line;
the `Block::Shell` arm reuses `StateLine` for `shell_status_lines`;
`state_labels` builds the status label row; `get_command_line_span_list`
produces the character spans with the block cursor highlighted, comparing the
cursor byte offset with `char_indices()` so multi-byte characters are
highlighted correctly; `StateLine` is the small two-part widget used for the
state line. The unexpanded editable line is scrolled horizontally by
`command_line_offset` so the cursor cell stays visible. The expanded editor
splits the styled spans into display-width visual lines (`visual_line_ranges`
shares its break rule with the key handler); the stored command stays one
string. `sync_expanded_command_line` keeps `command_scroll` on the cursor while
editing, and `get_command_line_style` draws the wrapped lines with that row
offset. A `CursorPos::None` message still uses the old scrolled paragraph.

**`ui/cmdline_popup.rs`** — `CompletionPopup` and `render_completion` position
and draw the completion candidate list above the command line. The position and
width come from `utils::display_width`, so CJK candidates line up with the
command line; the layout arithmetic saturates instead of overflowing. The popup
is a floating window which shares an edge with nothing, so unlike the browser
columns it uses `symbols::border::ROUNDED` on all four sides; the box width
already includes the two border cells, so the rounded corners take no extra
room. `Clear` erases the covered cells first, so the corners do not mix with
the browser frame underneath.

### `src/utils/` — shared helpers

| File | Purpose |
| --- | --- |
| `utils/mod.rs` | CLI `Args`, `Direction`, text helpers, `is_text_file`, window-size globals. |
| `utils/preview.rs` | Reading the text preview a window at a time: `read_probe`, `read_window` / `read_window_skipping`, `read_prev_window`, `PreviewWindow` and the preview byte limits. |
| `utils/syntax.rs` | Syntax highlighting of the text preview (`syntect`). |
| `utils/syntaxes/` | `.sublime-syntax` definitions the bundled syntect set lacks (TOML, INI), compiled into the binary. |
| `utils/types.rs` | Core shared enums/structs used across modules. |

**`utils/mod.rs`**

- `Args` — clap-derived CLI options (`--working-directory`, `--start-from`,
  `--shell`, `--output-file`, `--quit-after-output`, `--version`), plus the
  hidden `--sudo-session` / `--config-dir` arguments used by the sudo session.
  `--shell` is `-S` (capital) because `-s` belongs to `--start-from`, and it
  conflicts with `--working-directory`. `--version` is `-v`; `main` prints
  `hire <CARGO_PKG_VERSION>` for it and returns before the config and the
  terminal are set up.
- `Direction` — Up/Down/Left/Right parsed from keymap strings.
- `str_split`, `plain_text` (ANSI parsing plus tab expansion) and `delete_word`
  (character-based, so multi-byte content is never split; its separators are the
  ASCII punctuation characters, `_` included).
- `is_text_file` — whether `read_probe` accepts `path`; `open_file_in_shell`
  uses it to send text to the editor and everything else to the desktop handler.
- `file_type_label` — the MIME label shown for a file which is not text. A
  socket, FIFO or device node is named from its metadata by
  `special_file_label` (`inode/socket` and the other `file --mime-type`
  labels), without starting `xdg-mime`; every other path falls back to
  `file_mime` and then to `Non Text File`.
- `search_indexes` — the indices of the names which contain a query
  (case-insensitively), or of the first name which equals it. It is shared by
  the file search (`FileSaver` names) and the text preview's search (`Text`
  lines), which is why it takes any iterator of strings.
- `extension_start` — the byte index where a file name's extension starts (its
  last `.`), shared by the command-line `append_file_name` and the edit-mode
  `enter_insert_before_extension` so both put the cursor in the same place.
  `None` when there is no extension (no dot, or only a leading one).
- Word-wise text editing shared by the command line and edit mode:
  `is_word_char`, `next_word_end` / `prev_word_start`,
  `cursor_next_word_end` / `cursor_prev_word_start`,
  `delete_word_before_cursor` / `delete_word_after_cursor`,
  `delete_char_after_cursor` and `delete_to_end` (everything after the cursor).
  A word is a run of alphanumeric characters (`char::is_alphanumeric`, so CJK
  letters are word characters), which makes every other character —
  whitespace, punctuation and `_` alike — a separator: `foo_bar.txt` is the
  words `foo`, `bar` and `txt`.
- `CursorPos` handling: `cursor_insertion_point` / `cursor_from_insertion_point`
  (byte offset on a character boundary) and `prev_char_boundary` /
  `next_char_boundary` for character-wise movement and deletion.
- Wrapped command-line layout: `visual_line_ranges` (the byte ranges of each
  display-width line), `visual_cursor_position` (the row and column of an
  insertion point, including the extra line needed by a cursor at the end of a
  full line), and `cursor_vertical` (`Ctrl-p` / `Ctrl-n` movement which keeps
  the display column when the target line reaches that far). The renderer and
  the key handler share these so the cursor lands on the line that is drawn.
- `display_width` — the terminal column width of a text (wide characters take
  two columns), used by the command line cursor and the completion popup.
- `LatestSlot` (`utils/latest.rs`) — a blocking one-slot handoff between the UI
  and a worker: `set` replaces an unread value, `take` waits for one or for
  `close`, and `try_take` polls without blocking. The preview, image and search
  workers use it so old payloads are dropped instead of queued.
- The global rendered pane size: `WINDOW_HEIGHT` (`update_window_height`,
  `get_window_height`) sizes list scrolling and the text preview's pages, while
  `WINDOW_WIDTH` (`update_window_width`, `get_window_width`) bounds the text
  preview's horizontal scroll.

**`utils/preview.rs`** — reading the text preview a window at a time:

- `read_probe` reads at most `PREVIEW_PROBE_BYTES` = 64 KiB and rejects bytes
  which are not UTF-8 after the read (a character the limit cuts in half is
  dropped). The preview and `is_text_file` use it to decide whether a file is
  text, so a preview never reads the whole file just to classify it.
- `read_window` / `read_window_skipping` seek to a byte offset and read up to
  `count` lines, each at most `MAX_PREVIEW_LINE_BYTES` = 16 KiB. A longer line
  is cut and the rest of it is skipped, so the lines after a minified line stay
  reachable; the skip variant reads and drops the lines between the byte offset
  and the window. `PreviewWindow` carries the lines, their byte offsets, the
  absolute line index, the end byte and whether EOF was reached.
- `read_prev_window` reads the lines above a byte offset: it reads at most
  `MAX_BACK_BYTES` = 4 MiB backwards in 64 KiB blocks, drops the partial line
  where a block starts, and returns the last `count` complete lines. That is
  what scrolling upwards and the search's centring need.
- `read_line` (private) is the shared reader: it consumes a line with
  `fill_buf`/`consume`, decodes invalid bytes lossily (the probe already decided
  the file is text) and strips `\r\n`.

**`utils/syntax.rs`**

`highlight_text(content, path)` is the whole highlighting step: it takes the
text the UI thread read, and returns `None` when there is nothing to highlight.
The first window runs it on the highlighting worker (`app/highlight.rs`); a
reload which must be painted already coloured runs it on the UI thread (see
`app/preview.rs`). The steps:

- `syntax_for` asks syntect for a syntax: extension first, then file name, then
  the first line of the file. When there is none (or syntect's "Plain Text",
  which is what a `.txt` file maps to), `highlight_text` returns `None` and the
  plain preview the UI thread already drew stays as it is.
- Otherwise `highlighted_text` runs syntect's `HighlightLines` over the lines
  (keeping their `\n`, which the parser needs) and turns every highlighted
  range into a styled `Span`: the theme's foreground colour plus bold, italic
  and underline. The theme background is not used — the preview is drawn on the
  terminal's own background, not in an editor window. Tabs are expanded inside
  each span and the line break is left to the `Line`, as in the plain preview.
  The content is the loaded window plus the worker's context lines, so syntect
  parses what the pane shows, not the file; there is no byte limit any more (the
  window bounds the work).

The theme `THEME` is a `lazy_static`; the syntax sets live in another bounded
cache, `SYNTAX_CACHE`. syntect compiles a syntax's regular expressions on first
use and keeps them in its `SyntaxSet`, so touching every bundled language
retains hundreds of MiB. `SYNTAX_CACHE` admits at most `MAX_CACHED_SYNTAXES` = 2
languages; the next new language replaces both sets and empties the budget.
Loading the default set again takes about 20 ms, so the replacement is cheap and
rare. A highlight clones the `Arc` inside the `RwLock` and parses without
holding the lock, so a rebuild never blocks another highlight; the old sets are
dropped only after its last in-flight user finishes. `release_freed_memory` then
calls `malloc_trim(0)` on GNU/Linux, because the allocator otherwise keeps the
pages of the dropped regexes in its arena and RSS would not fall. The theme is
`base16-ocean.dark`, or `base16-ocean.light` when `$COLORFGBG` (`"fg;bg"`,
written by many terminals) reports a light background (index >= 7); both themes
are bundled with syntect.

`syntect`'s bundled set is Sublime's default package and has **no TOML and no
INI syntax**, so `Cargo.toml`, `Cargo.lock`, `.conf`, `.ini` and `.cfg` files
used to be previewed as plain text. `EXTRA_SYNTAXES` holds the two definitions in
`utils/syntaxes/` (embedded with `include_str!`, parsed by the `yaml-load`
feature). They live in the cache's separate, tiny `extra` set built by
`SyntaxSetBuilder`: merging them into the bundled set would take `into_builder()`
+ `build()`, which re-links all 75 bundled syntaxes and costs hundreds of
milliseconds, while a second lookup only happens for a file the bundled set does
not know. `syntax_for` therefore returns the set *and* the syntax, and
`highlighted_text` hands that set back to `HighlightLines`. The TOML definition
claims `toml` and
`lock`; the INI one claims `ini`, `conf`, `cfg`, `properties`, `desktop`,
`.editorconfig`, `.env` and `gitconfig`. They are deliberately small: comments,
`[tables]`, `key =`/`key:`, quoted strings (with escapes) and
numbers/booleans/dates, which is what these files contain.

**`utils/types.rs`**

- `CursorPos` (`Index` / `End` / `None`) — text cursor representation.
  `Index` is a UTF-8 byte offset which must lie on a character boundary,
  `End` means after the last character and `None` means no editable cursor.
- `CmdContent` (`String` / `Text`) — editable command-line content vs.
  styled, read-only messages.
- `ShellId(u64)` — the opaque identity of a shell session, also carried by
  `Block::Shell`.
- `Block` (`Browser(bool)` / `CommandLine(CmdContent, CursorPos)` /
  `Shell(ShellId)`) — which block currently owns input. `Block::shell_id()` and
  `Block::is_shell()` are the small helpers used by the view and the UI.
- `MarkedFiles` — marked names per directory.
- `ItemIndex` — the three `ListState`s (parent/current/child) plus accessors.
- `SearchFile` — which list a lookup refers to.
- `FileContent` — `None` / `Text` / `Image`, the preview payload.

---

## 4. Main flows

### Key dispatch

```
crossterm Event
  ├─ Key(KeyEvent)
  │    └─ main.rs: quit shortcut (skipped in the shell view) / macro recording
  │         └─ key_event::handle_event
  │              ├─ Block::Shell?       → shell::handle_view_key
  │              │                         ├─ prefix chord? → detach/switch/create/kill/number
  │              │                         └─ otherwise → encode_key → write to the PTY
  │              ├─ modifier chords (Ctrl-…)
  │              ├─ special keys: Backspace, Esc, Enter, ↑/↓/←/→, Tab
  │              ├─ active SwitchCase?  → switch_match → handler
  │              ├─ Block::Browser?     → keymap lookup → AppCommand → execute
  │              └─ Block::CommandLine? → append character to the command line
  ├─ Mouse(MouseEvent) (capture is only enabled for a mouse-aware shell)
  │    └─ shell::handle_view_mouse → encode_mouse → write to the PTY
  └─ Paste(String) (bracketed paste is only enabled for a shell)
       └─ shell::handle_view_paste → encode_paste → write to the PTY
```

### File browser model

Three columns (`parent_files`, `current_files`, `child_files`) with matching
`ListState`s in `ItemIndex`. Selection is always tracked per column; `self.path`
is the current directory, except in the root directory where the "current"
column is derived from the selected parent entry. `FileSaver`s carry the
metadata shown in the state line and preview.

### Command line and completion

`:` (`AppCommand::EnterCommandLine`), `/` (search), `?` (the text preview's
search, `AppCommand::PreviewSearch`) and `!` (`cmdline_shell`)
switch `selected_block` to `CommandLine`. `command_parse`
(`command/cmd_utils.rs`) interprets the line: `/` searches the file list, `?`
the selected file's preview (asynchronously, see `app/preview.rs`), and
`:filter <regex>` narrows the displayed list. `Tab`
triggers `key_event::command_line::completion`, which completes builtin
commands, file names, or the selected browser item (when the cursor is right
after a space), or every marked name in that situation, and shows a candidate
popup (`ui/cmdline_popup.rs`).

### Shell sessions

```
spawn_shell (`S`) / --working-directory
  └─ shell::open_shell
       ├─ ShellSessions::open → PtyProcess::spawn
       │    ├─ openpty + spawn `default_shell` (cwd = app.path)
       │    ├─ reader thread: PTY bytes → Arc<Mutex<vt100::Parser>>
       │    └─ exit channel
       ├─ Tab.shells.push(id); Tab.active_shell = Some(id)
       └─ attach → Block::Shell(id), clear_screen
            └─ main loop: 16 ms poll, handle_view_key forwards keys
                 ├─ `C-s d` → detach: Block::Browser + refresh the current
                 │    directory (and, for a borrowed shell, go back to the
                 │    tab the shell was borrowed from), session still mounted
                 ├─ `C-s n/p`, `C-s <number>` → attach another shell
                 ├─ `C-s c` → open another shell on the same tab
                 ├─ `C-s x` → prompt; `y` kills it and leaves the view where
                 │    leave_closed_shell says
                 ├─ `C-s D` → prompt; `y` kills every shell of the tab
                 │    (App::close_tab_shells) and returns to the browser
                 ├─ `C-s o` → prompt; `y` kills the tab's other shells and
                 │    keeps the attached one (App::close_other_shells)
                 ├─ `C-s [` → scroll mode: the `shell_scroll_mode` bindings
                 │    (k/j, PgUp/PgDn, g/G, q/Esc…) move vt100's scrollback
                 │    offset; scrolling back to the bottom leaves the mode
                 ├─ `M-u` / `M-e` (shell_scroll) → scroll without the mode;
                 │    scrolling up enters it
                 ├─ wheel events → forwarded to the child (vim/less keep
                 │    their own mouse scrolling) unless `Shift` is held or
                 │    the scroll mode is open: then they scroll hire's history
                 ├─ mouse events → encode_mouse (child's mode/encoding) → PTY;
                 │    ignored while the scroll mode is open
                 ├─ paste events → encode_paste (bracketed if the child asked) → PTY
                 ├─ sync_terminal_modes: outer mouse capture + bracketed paste
                 │    are enabled only while this shell asks for them; the
                 │    scroll mode asks for press reporting so its wheel works
                 └─ shell exits → handle_shell_events reaps it, removes the id
                      from the tab and calls leave_closed_shell: the browser
                      for a shell opened there and never detached, the tab's
                      previous live shell for one opened from a shell, and a
                      `Return to the browser? (y/N)` question when the user had
                      been back in the browser during its life. No other shell
                      on the tab detaches, which also refreshes the browser
                      (and returns to the tab a borrowed shell came from)

shell_menu (`T`)
  ├─ list the current tab's shells first (0-based), then the other tabs'
  │    shells under `Tab N`; digits attach either kind, `n` new, `x` + digits
  │    kill (current tab only)
  ├─ attaching a shell of another tab → attach switches that tab, stores
  │    `shell_return_tab`; `C-s d` refreshes that tab and switches back
  └─ `D` → prompt; `y` kills every shell of the current tab and keeps the tab
       open (App::close_tab_shells); the menu is shown again

attach_shell (`B`)
  └─ shell::attach_active
       ├─ attach(Tab.active_shell) — the shell this tab attached last,
       │    however it was chosen (`S`, the menu, `C-s n/p`, `C-s <number>`)
       └─ no shell on this tab → attach the most recently attached shell of
            another tab (`App.shell_recent`), with the same borrow-and-return
            behaviour; an error only when no tab has a shell
```

`ui/shell_block.rs` renders the attached screen into the middle band, and
`render_command_line`'s `Block::Shell` arm renders its status line. Quitting
hire confirms when mounted shells are alive; `PtyProcess::drop` kills and reaps
them.

### Images inside a shell

```
child writes to its PTY → GraphicsFilter (reader thread)
  ├─ text                        → vt100 screen (as before)
  ├─ terminal queries            → GraphicsEvent::Reply → the child's PTY
  │    ├─ kitty `a=q`            → `OK` (direct) / `ENOTSUP` (shared memory, files)
  │    ├─ `CSI c` (DA1)          → `?62;22c` (no sixel, so the child picks kitty)
  │    ├─ `CSI 14t` / `CSI 16t`  → text area / cell size in pixels
  │    └─ `CSI 6n`               → `CSI <row>;<col>R`, from the child's screen
  │                                 (answered even without kitty support)
  └─ kitty image data            → GraphicsEvent::Forward → the real terminal
       (`a=T`, `U=1`, chunked)      (one buffered sequence per image, `q=2`)
                                      ↓
            the child's unicode placeholder cells, which `ui/shell_block.rs`
            renders like any other cell, make kitty draw the image there
```

`GraphicsSupport` is `kitty` only when hire's own picker detected the kitty
protocol for the real terminal; otherwise the child receives no graphics answers
and behaves exactly as before. Inside tmux the support is off as well, because
the sequences would need tmux passthrough wrapping. `a=d` deletes are translated
to deletes of the image ids this shell forwarded, so a TUI inside a shell can
never remove hire's own preview image.

Both the incomplete-APC buffer and the buffer of one forwarded image are capped
at 32 MiB. A chunked image stream whose terminator never arrives drops its
middle bytes and keeps the opening marker and newest tail, so the buffer stays
bounded while the terminator can still be found; the oversized sequence is then
ignored rather than painted as text.

The cursor report is not a graphics answer: a real terminal always sends it, and
a program which asked for it waits for the report before it reads anything else
(`gh`'s text prompts block exactly there, and swallow the typed keys while they
look for the `R`). It is therefore answered with `GraphicsSupport::disabled()`
too, with the position of the child's own `vt100` screen and one-based like
every terminal reports it. The bytes are parsed up to the query before the
answer is computed, so a `CSI 6n` followed by more cursor movement still reports
the position at the query.

Because `vt100` ignores `CSI f` (HVP), a program which probes the screen size
that way would get the wrong position, and its whole screen would be painted in
the wrong place. `emulation::Hvp` rewrites the final `f` to `H` before the
parser sees it; the rewrite is one byte for one byte, so the filter's offsets
and its split-query detection are unaffected.

### Tab removal

```
tab menu (`t`)
  ├─ `c`            → remove the current tab
  ├─ `d` + number   → remove that tab
  ├─ `o`            → remove every other tab
  ├─ `s` + number   → replace every open tab with a stored group
  └─ mounted shells on the affected tabs?
       ├─ no  → run it at once
       └─ yes → confirmation page ("... will kill N shells ...")
            ├─ `y` → run it (`close_tab_shells`, then remove/replace)
            └─ any other key → back to the tab menu, nothing changed
```

Every removal goes through `App::close_tab_shells`, so it detaches first when
the attached shell belongs to a removed tab, kills its sessions and clears
`Tab.shells` / `Tab.active_shell` before the tab (or the whole list) is
dropped. Restoring a stored group asks too, because it replaces every open tab.
Clearing a tab's shells without removing the tab lives in the **shell** menu
(`T`, then `D`), not in the tab menu.

### Sudo session

```
sudo_session (keybinding, e.g. `Z`)
  └─ sync the current tab → SessionTabs → /tmp/hire-sudo-*/session.toml
     copy auto_config/user_config/keymap → the same temporary directory
       └─ sudo -E <hire> --sudo-session <file> --config-dir <dir>
            └─ new hire: config override + apply_session_tabs + TUI
                 └─ quit (`q`, confirm with `y` when tabs are open)
                      └─ the root process exits, the original TUI is redrawn
```

### Menus (`SwitchCase`)

A menu is created with `SwitchCase::new(app, handler, presentation, title,
body, data)`. It sets the command-line block to the body's text and stores the
handler, the title and the presentation. `MenuPresentation` picks how the menu
is shown: `Dialog` draws its text in a rounded box over the dimmed browser,
`Picker` draws a `MenuList` in that box (hint lines whose `[key]` tokens use
`marked_style`, a `List` of keyed entries whose aligned keys use
`executable_style` and whose selected key is reversed, and the notices), and
`Inline` stays in the
bottom command line and leaves the browser fully visible. A `MenuBody::List`
always makes a picker. Subsequent characters are delivered to the handler until
it returns `true`, at which point `quit_command_mode` restores the browser; an
error stays open, goes to the picker's footer (or the dialog's text) and is
dismissed by the next key. Complex menu state (e.g. tab operations) is boxed in
`SwitchCaseData::Struct`.

### Background work

- **Search:** `FileSearcher` sends `(query, exact, files)` to a worker thread
  started by `init_search_channel` through a one-slot handoff; the main loop
  polls the result slot and updates the match list. A new search replaces an
  old request instead of queueing it.
- **Preview search:** `init_preview_search_channel` starts the thread which
  searches the text preview's lines; its answers are `PreviewMatches`
  (generation + matched line indices). The request and answer are one-slot
  handoffs. The main loop polls the result slot and calls `apply_preview_search`,
  which drops an answer of a replaced search. The thread uses the same
  `utils::search_indexes` rule as the file search and blocks on its request slot
  between queries.
- **Images:** two threads decode and resize/encode images (with a dispatcher
  draining `ThreadProtocol`'s own channel); the main loop polls the result and
  response slots every iteration and updates `file_content` / the image
  protocol. Only the newest image result and resize response are kept.
- **Syntax highlighting:** one thread (`HighlightPreview`, started once in
  `main`) parses the selected file's text for the preview. Its request and
  answer are one-slot handoffs: a new request replaces an unread one and the
  main loop keeps only the newest answer (`App::apply_highlight`). It blocks on
  its request slot when idle; dropping the preview closes the slot. The syntax
  sets behind it are a bounded cache: after two languages the sets and their
  compiled regexes are rebuilt, so the process does not grow with every
  language visited (`utils::syntax`).

### Macros

`main.rs` records keys while `MacroStatus::Recording`, and before each iteration
replays a recorded macro when `MacroStatus::Executing` by calling
`key_event::execute_macro`. The macro page
(`key_event/macro_page.rs`) starts recording (`q`) or requests execution (`e`);
when files are marked, execution is repeated for every marked target.

---

## 5. Files outside `src/`

| Path | Purpose |
| --- | --- |
| `Cargo.toml` | Package metadata, dependencies and the size-optimized release profile (`opt-level = 's'`, LTO, stripped). |
| `keymap_config/default.toml`, `keymap_config/colemak.toml` | Shipped keymap presets; `install.sh` copies the selected one to `~/.config/springhan/hire/keymap.toml`. Every text preview command is bound in both (page `>`/`<`; line `J`/`K` and column `)`/`(` in `default`, line `E`/`U` and column `I`/`N` in `colemak`), both bind `#` to `filter_files`, and both bind `O` to `export_marked_files`. |
| `scripts/hire-rg.sh` | `rg` + `fzf` helper invoked by the `rg_search` command. |
| `install.sh` | Builds the release binary and installs the binary, keymap and scripts. |
| `README.md` | User documentation (configuration, features, keybindings). |
| `docs/ARCHITECTURE.md` | This document. |
| `docs/SHELL_SESSIONS.md` | Design record for the implemented mountable (tmux-like) shell sessions: PTY/session model, key handling, numbered selection and edge cases. |
| `rust-toolchain.toml` | Pins the stable channel and the `rustfmt`/`clippy` components for local development and CI. |
| `.github/workflows/ci.yml` | CI: build and test on `ubuntu-latest` with `--locked`. |
| `.github/dependabot.yml` | Weekly Cargo and GitHub Actions update PRs. |

---

## 6. Running tests

`cargo test` only runs the unit tests. They never launch the application and
never execute the user configuration: the only config-related test
(`goto_test::test_read_config`) builds its TOML document in memory. The tests
which spawn processes run `/bin/sh` in a private PTY (no config file, no hire
binary) and return early when `/bin/sh` does not exist; they need no network and
no installed binary. The suite is also independent of `LS_COLORS`:
`TermColors::init` falls back to the bundled palette when the variable is unset
or blank, and `app::color::test::*` covers the fallback and the parsing of an
explicit value, so `cargo test` works in a bare CI shell. They are
`app::filesaver::test::test_mode_string` / `test_mode_spans_colour_each_character`
(the `ls -l` mode characters and their per-character colours, the special bits
included — no `/bin/sh` or terminal needed),
`app::test::test_file_content_of_a_socket_is_its_type` (a socket is previewed as
`inode/socket`, read from its metadata instead of failing with `ENXIO` or
starting `xdg-mime`), `app::test::test_marked_file_paths_are_sorted` (all marked
paths come out in a stable order),
`app::test::test_file_content_is_syntax_highlighted` (a `.rs` preview is plain
at first, coloured once the worker answered; a `.txt` one keeps a single default
style), `app::test::test_stale_highlight_is_dropped` (an answer for another file
never repaints the preview; an answer for an older window is dropped too),
`app::preview::test::test_preview_reload_is_highlighted_synchronously` (a
scroll past the loaded window is coloured even when the worker was never
started, so no plain frame is painted),
`app::preview::test::*` (a 500-line file is held as one 40-line window, three
page downs stay inside it without a reload, a page can be scrolled far past it,
a taller terminal reloads it around the same offset, one line, one page, one column and the end of the text are reachable and
clamped, a directory is not scrollable and has nothing to search; the search is
case-insensitive, jumps to the first match at or below the view and to a match
outside the loaded window by its byte, `n`/`N` walk the matches with wrap-around,
an empty query clears it, `n`/`N` between matches of the loaded window keep the
window, an answer of a replaced search never moves the view, and a jump near the
end survives a resize; the character ranges of the matches
across spans, multi-byte text and a lowercasing expansion),
`ui::child_block::test::test_highlight_matches_splits_the_spans` (only the
matched characters are reversed, the match of the current line is underlined
too, the rest of the line keeps its style),
`utils::test::test_search_indexes` (the shared case-insensitive substring and
exact-name matching), `utils::preview::test::*` (a forward window, a skipped
window, a backward window with mixed line lengths, CRLF and an empty file, a
line cut at `MAX_PREVIEW_LINE_BYTES` while the line after it is still reached,
and the probe rejecting binary data while keeping a character cut by its limit),
`utils::test::test_version_flag` (`-v` and `--version` set the flag, it is off
by default and `-V` is not bound),
`app::image_preview::test::*` (clearing the protocol drops the loaded image),
`app::highlight::test::*` (the worker answers with the path and the window
generation, answers `None` when there is nothing to highlight — so the UI stops
waiting — and ignores requests when it was not started),
`utils::latest::test::*` (a one-slot handoff replaces an unread value and
`close` drops it) and
`utils::syntax::test::*` (a source file highlighted, tabs expanded, plain text
and unknown files left as before — the latter still parsing ANSI colours, a
binary file rejected so the preview shows its MIME type, the `$COLORFGBG`
background guess, the two
bundled themes, the configuration formats: a `.toml`/`.lock`/`.conf`/`.ini`
preview is coloured and every extension the extra definitions claim resolves to
a syntax, the two-language cache budget, and highlighting still working after
the cache is rebuilt),
`key_event::paste_operation::test::*` (a copy through `c`/`o` or a symlink
through `s` keeps the marked files, while a move through `p`/`O` and the clear
entry drop them),
`key_event::shell::session::test_display_title_follows_the_foreground_program`
(the foreground/title lookup),
`key_event::shell::session::test_cursor_position_query_is_answered` (a
`printf '\033[5;9H\033[6n'` run in a real `/bin/sh` session gets `CSI 5;9R`
back through the reader thread),
`key_event::shell::session::test_kill_releases_a_shell_with_a_running_child`
(a child which ignores SIGHUP does not keep the reader thread alive after the
session is closed),
`key_event::shell::session::test_command_shell_reports_its_exit` (a
`/bin/sh -c 'exit 0'` session reports its id through the exit channel, so a
background `xdg-open` is cleaned up without being closed),
`key_event::open_paths::test_parse_paths_of_a_clean_list`,
`test_parse_paths_rejects_bad_output` and
`test_parse_paths_resolves_relative_to_the_command_cwd` (newline-separated
directories are accepted, a line without a trailing newline and CRLF too;
empty output, blank lines, files, missing paths and NUL are rejected as a
whole; relative output is resolved against the command's cwd),
`key_event::shell::graphics::test::*` (the
kitty queries and the cursor report, including a report split between two reads
and one which must ignore the bytes after the query),
`key_event::shell::emulation::test::*` (`CSI f` → `CSI H`, split sequences and
plain text/OSC/DCS payloads left alone), `key_event::shell::view::test_*` (`C-s D`
kill-all, `C-s o` kill-others, detach refresh, `attach_active` and its
cross-tab fallback, the four close rules — browser shell, shell shell, the
`y/N` question and the single-shell tab — and a real `exit` going through
`handle_shell_events`), `key_event::shell::scroll::test::*`
(scrolling, paging, top/bottom, wheel, leaving at the bottom),
`key_event::shell::input::test::*` (`KeySpec` parsing/labels, matching an
uppercase key with or without SHIFT, `shell_prefix`),
`config::keymap::test::*` (the default scroll bindings, the `keymap.toml`
sections, the shipped presets loading cleanly, and a broken entry or a missing
`keymap` array being reported without stopping the other entries),
`config::test::*` (a reload applies the readable entries of all three files,
drops entries removed from them, and keeps the defaults of a user config which
cannot be parsed), `command::types::test::test_reload_config_command`
(`reload_config` parses to `AppCommand::ReloadConfig`) and
`test_enter_command_line_command` (`enter_command_line` parses to
`AppCommand::EnterCommandLine`), `test_output_path_command` (`output_path`
parses to `AppCommand::OutputPath`), `test_export_marked_files_command`
(`export_marked_files` parses to `AppCommand::ExportMarkedFiles`),
`test_xdg_open_command` (`xdg_open`
parses to `AppCommand::XdgOpen`), `test_open_paths_with_command`
(`open_paths_with` keeps every following word), `test_edit_append_filename_command`
(`edit_append_filename` parses to `AppCommand::EditAppendFsName`),
`test_preview_commands` (`preview_search` and the `next`/`prev` forms of the
three preview scroll commands parse, and the argument is required),
`config::keymap::test::test_edit_bindings_are_routed_to_the_edit_map` (an
edit-only command never becomes a browser binding),
`command::cmd_utils::test::*`
(`enter_command_line` switches to the command line with a leading `:`),
`utils::test::test_extension_start` (the byte index of the last dot, the
leading-dot and multi-byte cases), `key_event::file_operations::test::*`
(`append_file_name` places the `:rename` cursor before the extension, and
marking all in `/` keys the marks by the selected parent directory),
`key_event::edit::test::test_enter_insert_before_extension` and
`test_enter_insert_before_extension_of_marked_items` (the edit-mode
`append_filename`: insert mode, one cursor per active item, the extension
untouched),
`key_event::goto_operation::goto_test::test_read_config_skips_broken_bookmarks`
and `test_menu_lists_the_bookmarks` (the bookmark picker's keyed entries),
`key_event::tab::test::*` (a broken stored tab group is skipped, a missing
section is accepted, `clear_storage`),
`key_event::command_line::test_completion_suggests_builtin_commands` (`:reload`
completes to `reload_config`), `test_completion_inserts_all_marked_names`
(marked names replace the selected item and need no selection),
`test_completion_quotes_each_marked_name_in_shell_command`,
`key_event::command_line::test_delete_to_end`
(`Ctrl-k` keeps what is before the cursor and resets the completion popup),
`key_event::path_history::test::*` (the path picker's `01`-numbered entries and
the typed-number highlight, and an empty history being a hint),
`key_event::shell::menu::test::*` (the shell menu's `D` confirmation, the
cross-tab list/borrow, the `x` scope and the typed-shell highlight among
non-selectable headings),
`ui::shell_block::test::*` (the idle status line and the prefix hint),
`ui::menu_block::test::*` (the centered rounded dialog with its title and the
dimmed page around it, the border/title colour, a picker's aligned key column
in the executable colour, the reversed selected key with the rest of its row
left alone, the scrolling/clamping of a list taller than the box and the
selection being
scrolled back into view, an error notice below the entries, and a page too
small for a box being left alone), `ui::utils::test::*` (the cursor rendering
of edit names, `shorten_path`, and `key_hints` styling only the bracketed keys)
and
`key_event::tab::utils::test::*` (tab-removal confirmations, the tab picker's
keys and current-tab highlight, and the stored-group rows).
`key_event::simple_operations::test::*` covers the temp-file target
normalisation (`/home/` → `/home`), marked paths replacing the selected item
or directory as separate targets for both `file_out` values, the
newline-separated export file, and the no-op export without marks,
`ui::test::*` covers the title's single
trailing separator plus the error routing (a picker error goes to its footer,
a dialog error stays in its own text).

**Any test that drives the real binary — a pty harness, an expect-like script or
a manual smoke test — must isolate the config with `HIRE_CONFIG_DIR`.** Otherwise
the app reads the developer's `~/.config/springhan/hire/`, and pressing `Enter`
in the browser calls `output_path`, which runs the configured
`gui_file_open_cmd` (e.g. `emacsclient -n`) and opens windows on the developer's
desktop.

The isolated directory needs the keymap file which the active config block
selects (the app expects one) and an empty user-config file (so
`gui_file_open_cmd` keeps its empty default; the app creates the
`auto_config*` file itself). A minimal setup:

```bash
tmp=$(mktemp -d)
cp keymap_config/default.toml "$tmp/keymap.toml"
: > "$tmp/user_config.toml"

HIRE_CONFIG_DIR="$tmp" cargo test
HIRE_CONFIG_DIR="$tmp" ./target/debug/hire --start-from "$workdir" --output-file "$tmp/out"
rm -rf "$tmp"
```

With the isolated config, `Enter` in the browser writes the path into the output
file (`--output-file`, or `/tmp/hire.tmp` when it isn't given) instead of
starting a GUI program, so an e2e harness can check the result safely.

**CI.** `.github/workflows/ci.yml` runs on `ubuntu-latest` with the stable
toolchain pinned by `rust-toolchain.toml`: `cargo build --locked --all-targets`
and `cargo test --locked`. The suite is Linux-oriented (a real PTY and
`/bin/sh`; the foreground-process tests read `/proc`), so there is no Windows
job, and a macOS job would need those tests gated first. `clippy` and `rustfmt`
are installed for the future lint jobs but are not enforced yet: the repository
still has pre-existing lint/format debt, and those checks are enabled after
their cleanup PR. Dependabot keeps `Cargo.lock` and the workflow actions
current.

### Dev config filenames

`get_conf_file` has a deliberate developer toggle (see §3). Before preparing a
config directory, check which `format!` block is active in
`src/config/mod.rs::get_conf_file`:

| Block | Files |
| --- | --- |
| production (committed/default) | `keymap.toml`, `user_config.toml`, `auto_config.toml` |
| dev (local working-tree toggle) | `keymap_dev.toml`, `user_config_dev.toml`, `auto_config_dev.toml` |

The app creates a missing `auto_config*` file itself. A missing or broken
`keymap*` file is no longer fatal — `init_keymap` reports it in the command
line and hire starts without browser bindings — but such an app cannot be
driven by keys, so a harness must create the name matching the active block.

When the dev block is active:

```bash
tmp=$(mktemp -d)
cp keymap_config/default.toml "$tmp/keymap_dev.toml"
: > "$tmp/user_config_dev.toml"
HIRE_CONFIG_DIR="$tmp" ./target/debug/hire ...
```

Do not rename the files or flip the block just to satisfy a harness; use the
names the current source reads. A working tree with the dev block active is a
normal development state for testing a feature without polluting the real
configuration — it is not a bug and must not be reverted automatically (the
committed state uses the production names).

A pty harness has one more trap: at startup `ratatui-image`'s
`Picker::from_query_stdio` writes a capability query and waits one second for
`ESC[6;<h>;<w>t` (cell size) and `ESC[0n` (status). A bare pty never answers, and
the query's reader thread keeps reading stdin afterwards, eating whatever keys
the harness sends. Reply with e.g. `\x1b[6;20;10t\x1b[0n` before typing. A real
terminal answers immediately, so interactive use is unaffected.

`ratatui`'s `Terminal::clear` (which every attach schedules through
`app.clear_screen`) asks the real terminal for its cursor position with
`ESC[6n` and blocks for up to two seconds when nothing answers; reply with e.g.
`\x1b[10;20R`. Without that reply the app exits with "The cursor position could
not be read within a normal duration" — the same message a shell session's
child no longer sees, because hire answers the child's own `ESC[6n` now.

Mouse and paste can be exercised the same way: once the child program enables a
mouse mode (e.g. `printf '\033[?1000h\033[?1006h'`), write an SGR mouse report
such as `\x1b[<0;10;10M` to the harness; once it enables bracketed paste
(`\033[?2004h`), write `\x1b[200~text\x1b[201~`. If the child reads raw bytes,
it sees the sequence hire forwarded.

For shell sessions, a pty harness also needs a real window size: set
`TIOCSWINSZ` on the pty (e.g. 40x120). A 0x0 pty makes `WINDOW_HEIGHT` zero and
the list renderer underflows.

The shipped keymaps bind `:` to `enter_command_line`, so a harness can press
`:` and type the command name directly. An older `keymap.toml` without that
binding still reaches the command line through the configured `create_file`,
`create_dir` or `search` key (e.g. `=` in `keymap_config/default.toml`).

---

## 7. Comment conventions

Comments in `src/` are a record of reasons, not a second description of the
code. A reader can see *what* the code does; only the comment can explain why
it is done that way.

- Every module starts with a `//!` comment of one sentence: what the module
  owns, not a table of contents.
- `///` documents an item in one short sentence. Add a blank `///` line and a
  few why/pitfall lines only when the item carries an invariant, an ordering
  rule or a trap. A doc comment that repeats the name (`/// The path.`) is
  deleted.
- Inline `//` comments exist for the reasons the code cannot state: crossterm's
  key-byte collisions (`Tab`/`Ctrl-i`, `Alt-Ctrl-Tab` arriving as Alt+Tab),
  terminal protocols and their quirks (DSR answers, kitty graphics, mouse
  encodings), thread/channel staleness (generations, tickets), borrow-checker
  workarounds, layout arithmetic that must match another module, and
  performance choices measured against a real file. Narration (`// Set the
  value`), section labels (`// Core`, `// Tab`) and commented-out code are not
  kept.
- A pitfall is stated with its consequence: "X happens because Y, so Z would
  break" — not only "be careful here". The `pty`/DSR and the `Tab` byte notes in
  this document are examples of that level of detail.
- `TODO`/`FIXME` state the reason and, when known, the intended fix; an
  untracked "not done yet" is either turned into a `TODO` or dropped.
- `SAFETY:` comments stay next to the `unsafe` block they justify, including
  what is put back on drop.
- `src/app/highlight.rs` and `src/key_event/shell/view.rs` show the intended
  density: long enough to record the trap, short enough to read in passing.
