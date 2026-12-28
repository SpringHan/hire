//! The application state: the browser, the shell views and the previews.

mod color;
mod filesaver;
mod filter;
mod highlight;
mod image_preview;
mod macro_utils;
mod preview;

use std::{env, fs, io};
use std::time::Instant;

use std::borrow::Cow;
use std::collections::HashMap;
use std::path::{PathBuf, Path};

use ratatui::layout::Rect;
use ratatui::text::Text;
use image_preview::ImagePreview;
use highlight::HighlightPreview;
use ratatui::widgets::ListState;
use regex::Regex;
use ratatui::crossterm::{
    event::{
        KeyboardEnhancementFlags,
        PopKeyboardEnhancementFlags,
        PushKeyboardEnhancementFlags,
    },
    execute,
};

use crate::config::{AppConfig, Keymap};
use crate::error::{AppError, AppResult};
use crate::key_event::{
    AppCompletion, EditMode, FileSearcher, NaviIndex, ShellPrefix, ShellSessions,
    SwitchCase, TabId,
};
use crate::utils::{
    read_probe,
    file_type_label,
    MarkedFiles,
    FileContent,
    SearchFile,
    ItemIndex,
    ShellId,
    Block,
};

pub use macro_utils::*;
pub use color::TermColors;
pub use filesaver::{sort, FileSaver};
pub use image_preview::Preview;
pub use preview::PreviewState;

pub struct App<'a> {
    pub path: PathBuf,
    pub quit_now: bool,
    pub hide_files: bool,
    /// The primary file list is filtered; Esc clears the filter and refreshes.
    pub is_filter: bool,
    /// The regex re-applied whenever the primary list is refreshed.
    pub filter_regex: Option<Regex>,
    pub selected_item: ItemIndex,
    pub child_files: Vec<FileSaver>,
    pub parent_files: Vec<FileSaver>,
    pub current_files: Vec<FileSaver>,

    // NOTE: When file_content is not None, child_files must be empty.
    pub file_content: FileContent,

    /// The numbering shown next to files, for jumping to a file by number.
    pub navi_index: NaviIndex,

    pub selected_block: Block,

    pub switch_case: Option<SwitchCase>,
    pub marked_files: HashMap<PathBuf, MarkedFiles>,

    /// The command line is drawn in red: the last command failed.
    pub command_error: bool,
    pub command_expand: bool,
    // Expanded viewport. The wrapped editor keeps the cursor's row here; a
    // message, menu or error uses it as the scroll offset.
    pub command_scroll: Option<(u16, u16)>,

    pub command_idx: Option<usize>,
    pub command_history: Vec<String>,

    pub command_completion: AppCompletion<'a>,

    pub file_searcher: FileSearcher,

    pub macro_attri: Macro,

    pub term_colors: TermColors,

    pub target_dir: HashMap<char, String>,

    /// The paths jumped from, oldest first; at most 30 are kept.
    pub path_history: Vec<PathBuf>,

    /// The working directory stored in the cache file, if any.
    pub working_directory: Option<PathBuf>,

    pub tab_list: crate::key_event::TabList<'a>,

    pub shell_sessions: ShellSessions,

    /// The chord which gives hire a command while a shell is attached.
    pub shell_prefix: ShellPrefix,

    /// The prefix chord has been pressed; the next key is a shell command.
    pub shell_prefix_active: bool,

    /// The attached shell's scrollback owns the keys: the configured
    /// `shell_scroll_mode` bindings scroll instead of being forwarded.
    pub shell_scroll_mode: bool,

    /// A kill confirmation is waiting for `y`.
    pub shell_pending_kill: Option<ShellId>,

    /// A confirmation to kill every *other* shell of the attached shell's tab
    /// is waiting for `y`; the value is the shell which is kept.
    pub shell_pending_kill_others: Option<ShellId>,

    /// A confirmation to kill every shell of this tab is waiting for `y`.
    ///
    /// The tab id is remembered instead of a boolean so the shells of the tab
    /// the confirmation was opened for are killed even when the view changed
    /// in the meantime.
    pub shell_pending_kill_all: Option<TabId>,

    /// A question to go to the browser instead of the shell the view fell
    /// back to is waiting for `y`.
    ///
    /// Set when the attached shell went away after the user had already been
    /// back in the browser during its life: `y` detaches, any other key stays
    /// on the fallback shell (see `leave_closed_shell`).
    pub shell_pending_browser: bool,

    /// The shells attached most recently, newest first.
    ///
    /// `attach_active` (`B`) uses it to borrow the last used shell of another
    /// tab when the current tab has none.
    pub shell_recent: Vec<ShellId>,

    /// The shell pinned with `C-s *` (one at a time).
    ///
    /// `C-s b` in a shell view and the `attach_pinned` command in the browser
    /// attach it from anywhere, borrowing its tab when it belongs to another
    /// one. The pin is cleared when the session goes away.
    pub pinned_shell: Option<ShellId>,

    /// The shell the shell menu was opened from, if any (`C-s t`).
    ///
    /// The menu replaces the view, so closing it without attaching anything
    /// returns to this shell instead of dropping the user into the browser.
    pub shell_menu_origin: Option<ShellId>,

    /// The tab to go back to after detaching a shell borrowed from another tab.
    ///
    /// Attaching a shell of another tab switches the current tab for the
    /// duration of the view (the shell always belongs to the tab it is
    /// rendered in); this remembers the tab the user was in so `detach` can
    /// return there.
    pub shell_return_tab: Option<TabId>,

    /// Digits typed after the prefix, used to select a shell by number.
    pub shell_digits: String,

    /// Deadline after the last digit, so `1` can still become `12`.
    pub shell_digit_deadline: Option<Instant>,

    /// The whole terminal must be repainted on the next draw (after attaching
    /// or detaching a shell).
    pub clear_screen: bool,

    /// An error shown in the shell status line instead of replacing the shell
    /// view with the command line.
    pub shell_notice: Option<String>,

    /// The mouse protocol currently enabled on the *outer* terminal.
    pub outer_mouse_mode: vt100::MouseProtocolMode,

    /// Whether the outer terminal is in bracketed-paste mode.
    pub outer_bracketed_paste: bool,

    /// Buttons currently held down and forwarded to the shell.
    pub mouse_buttons: u8,

    /// The rectangle occupied by the shell screen in the last frame.
    pub shell_area: Rect,

    pub image_preview: ImagePreview,

    pub highlight: HighlightPreview,

    /// The scroll offset and the search of the text preview.
    pub preview: PreviewState,

    pub edit_mode: EditMode,

    /// Moving the cursor marks every entry it passes (the EXPAND mode).
    pub mark_expand: bool,

    pub keymap: Keymap,
    pub config_path: String,
    pub config: AppConfig<'a>,

    pub app_error: AppError,

    pub quit_after_output: bool,

    /// Whether the terminal's enhanced keyboard mode is on. It follows
    /// `quit_after_output`; see `set_keyboard_enhancement`.
    pub keyboard_enhanced: bool,

    /// The temporary file for communicating between hire and other programs.
    pub temp_file: String,

    pub user_name: Cow<'static, str>,
    pub computer_name: Cow<'static, str>,
}

impl<'a> Default for App<'a> {
    fn default() -> Self {
        let current_dir = env::current_dir()
            .expect("Cannot get current directory!");
        let selected_block = if current_dir.to_string_lossy() == "/" {
            Block::Browser(true)
        } else {
            Block::Browser(false)
        };
        let tab_list = crate::key_event::TabList::new(
            current_dir.to_owned()
        );
        let host_info = get_host_info();
        let term_colors = TermColors::init();

        App {
            path: current_dir,
            child_files: Vec::new(),
            parent_files: Vec::new(),
            current_files: Vec::new(),

            term_colors,
            selected_block,
            hide_files: true,
            is_filter: false,
            filter_regex: None,
            file_content: FileContent::None,
            selected_item: ItemIndex::default(),

            tab_list,
            shell_sessions: ShellSessions::default(),
            shell_prefix: ShellPrefix::default(),
            shell_prefix_active: false,
            shell_scroll_mode: false,
            shell_pending_kill: None,
            shell_pending_kill_others: None,
            shell_pending_kill_all: None,
            shell_pending_browser: false,
            shell_recent: Vec::new(),
            pinned_shell: None,
            shell_menu_origin: None,
            shell_return_tab: None,
            shell_digits: String::new(),
            shell_digit_deadline: None,
            clear_screen: false,
            shell_notice: None,
            outer_mouse_mode: vt100::MouseProtocolMode::None,
            outer_bracketed_paste: false,
            mouse_buttons: 0,
            shell_area: Rect::default(),
            switch_case: None,
            mark_expand: false,
            command_scroll: None,
            path_history: Vec::new(),
            working_directory: None,
            target_dir: HashMap::new(),
            marked_files: HashMap::new(),
            edit_mode: EditMode::default(),
            navi_index: NaviIndex::default(),
            image_preview: ImagePreview::default(),
            highlight: HighlightPreview::default(),
            preview: PreviewState::default(),
            file_searcher: FileSearcher::default(),

            command_idx: None,
            command_expand: false,
            command_history: Vec::new(),
            command_completion: AppCompletion::default(),

            command_error: false,
            app_error: AppError::new(),

            quit_after_output: false,
            keyboard_enhanced: false,
            temp_file: String::from("/tmp/hire.tmp"),

            quit_now: false,
            config: Vec::new(),
            macro_attri: Macro::new(),
            keymap: Keymap::default(),
            config_path: String::new(),
            user_name: Cow::from(host_info.1),
            computer_name: Cow::from(host_info.0),
        }
    }
}

impl<'a> App<'a> {
    pub fn root(&self) -> bool {
        self.path.to_string_lossy() == "/"
    }

    /// Push or pop the terminal's enhanced keyboard mode.
    ///
    /// `REPORT_ALL_KEYS_AS_ESCAPE_CODES` is needed to tell `Shift-Enter` from
    /// `Enter`; `REPORT_ALTERNATE_KEYS` turns a shifted key back into its
    /// shifted character (`!`, `R`) instead of the base character plus SHIFT.
    /// The mode changes the encoding of every key, so it follows
    /// `quit_after_output`, and a user on a terminal which ignores it can bind
    /// `output_path` instead. Support is not probed: the query blocks for up to
    /// two seconds on terminals that do not answer, while an unsupported
    /// terminal ignores the push.
    pub fn set_keyboard_enhancement(&mut self, enabled: bool) -> AppResult<()> {
        if self.keyboard_enhanced == enabled {
            return Ok(())
        }

        if enabled {
            execute!(
                io::stdout(),
                PushKeyboardEnhancementFlags(
                    KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES
                        | KeyboardEnhancementFlags::REPORT_ALTERNATE_KEYS
                        | KeyboardEnhancementFlags::REPORT_ALL_KEYS_AS_ESCAPE_CODES
                )
            )?;
        } else {
            execute!(io::stdout(), PopKeyboardEnhancementFlags)?;
        }

        self.keyboard_enhanced = enabled;

        Ok(())
    }

    /// The directory the current block lists. At the root it is the selected
    /// entry of the parent block, when that entry is a directory.
    pub fn current_path(&self) -> PathBuf {
        if self.root() {
            if let Some(name) = self.search_file(SearchFile::Parent)
                .filter(|file| file.is_dir)
                .map(|file| file.name.clone())
            {
                return self.path.join(name)
            }

            self.path.to_owned()
        } else {
            self.path.to_owned()
        }
    }

    pub fn init_all_files(&mut self) -> AppResult<()> {
        self.init_parent_files()?;

        if self.parent_files.is_empty() {
            panic!("Error at init_all_files in app.rs.");
        }

        self.refresh_parent_item();

        self.init_current_files()?;
        self.refresh_current_item();

        if self.current_files.is_empty() {
            if self.root() {
                let selected_file = self.get_file_saver().unwrap();
                if !selected_file.is_dir {
                    self.set_file_content()?;
                    self.refresh_child_item();
                }
            }
            return Ok(())
        }

        if !self.root() {
            self.init_child_files()?;
            self.refresh_child_item();
        }
        
        Ok(())
    }

    pub fn refresh_parent_item(&mut self) {
        if let None = self.selected_item.parent_selected() {
            if self.root() {
                self.selected_item.parent_select(
                    if self.parent_files.is_empty() {
                        None
                    } else {
                        Some(0)
                    }
                );
            } else {
                let parent_dir = self.path
                    .file_name()
                    .unwrap()
                    .to_string_lossy();
                let idx = self.parent_files
                    .iter()
                    .position(|e| e.name == parent_dir)
                    .expect("Error at refresh_parent_item in app.rs.");
                self.selected_item.parent_select(Some(idx));
            }
        }
    }

    pub fn refresh_current_item(&mut self) {
        if let None = self.selected_item.current_selected() {
            if !self.current_files.is_empty() {
                self.selected_item.current_select(Some(0));
            }
        }
    }

    pub fn refresh_child_item(&mut self) {
        if !self.child_files.is_empty() {
            self.selected_item.child_select(Some(0));
            self.reset_preview();
            return ()
        }

        if self.selected_item.child_selected().is_some() {
            self.selected_item.child_select(None);
        }
    }

    pub fn refresh_select_item(&mut self) {
        self.refresh_parent_item();
        self.refresh_current_item();
        self.refresh_child_item();
    }

    pub fn select_normal(&mut self, file: SearchFile) {
        match file {
            SearchFile::Parent => {
                self.selected_item.parent_select(
                    if self.parent_files.is_empty() {
                        None
                    } else {
                        Some(0)
                    }
                );
            },
            SearchFile::Current => {
                self.selected_item.current_select(
                    if self.current_files.is_empty() {
                        None
                    } else {
                        Some(0)
                    }
                );
            },
            SearchFile::Child => {
                self.selected_item.child_select(
                    if self.child_files.is_empty() {
                        None
                    } else {
                        Some(0)
                    }
                );
            },
        }
    }
    
    pub fn init_parent_files(&mut self) -> io::Result<()> {
        loop {
            let temp_path = if let Some(path) = self.path.parent() {
                path.to_path_buf()
            } else {
                // `Path::parent` is `None` at the root itself.
                PathBuf::from("/")
            };

            let mut parent_files = self.read_files(temp_path.as_path())?;

            if temp_path.to_string_lossy() == "/" {
                sort(&mut parent_files);
                self.parent_files = parent_files;
                break;
            }

            // The current directory may be missing from its parent's
            // listing.
            let current_parent_name = self.path
                .file_name()
                .unwrap()
                .to_string_lossy();
            if parent_files.iter()
                .position(|f| f.name == current_parent_name)
                .is_none()
            {
                match fs::metadata(self.path.to_owned()) {
                    Ok(metadata) if metadata.is_dir() => {
                        parent_files.push(
                            FileSaver::new(
                                current_parent_name,
                                self.path.parent()
                                    .expect("Error at init_parent_files in app.rs."),
                                Some(Ok(metadata))
                            )
                        );

                        sort(&mut parent_files);
                    },
                    _ => {
                        sort(&mut parent_files);

                        match parent_files.get(0) {
                            Some(file) if file.is_dir => {
                                self.path.set_file_name(file.name.to_owned());
                            },
                            _ => {
                                self.path.pop();
                                continue;
                            },
                        }
                    },
                }
            } else {
                sort(&mut parent_files);
            }


            self.parent_files = parent_files;
            break;
        }

        self.filter_parent_files();
        Ok(())
    }

    pub fn init_current_files(&mut self) -> io::Result<()> {
        if self.root() && self.search_file(SearchFile::Parent).is_none() {
            self.current_files.clear();
            self.selected_item.current_select(None);
            return Ok(())
        }

        let temp_path = self.current_path();

        let mut current_files: Vec<FileSaver> = self
            .read_files(temp_path.as_path())
            .expect("Error for read_files on a file!");

        if self.current_files.is_empty() && current_files.is_empty() {
            return Ok(())
        }

        sort(&mut current_files);

        self.current_files = current_files;
        self.filter_current_files();

        Ok(())
    }

    pub fn init_child_files(&mut self) -> AppResult<()>
    {
        let temp_path = self.path.clone();
        let current_select = {
            let file_saver = self.search_file(SearchFile::Current);
            if let Some(file_saver) = file_saver {
                file_saver
            } else {
                return Ok(())
            }
        };

        if current_select.is_dir {
            let mut child_files: Vec<FileSaver> = self.read_files(
                temp_path.join(&current_select.name).as_path()
            )?;
            sort(&mut child_files);

            self.child_files = child_files;
            if self.file_content.is_some() {
                self.reset_preview();
            }
        } else {
            // See the note on `App::file_content` above.
            if !self.file_content.is_some() {
                self.child_files.clear();
            }

            self.set_file_content()?;
        }

        Ok(())
    }

    pub fn get_directory_mut(&mut self) -> (&mut Vec<FileSaver>, &mut ListState) {
        if self.root() {
            (&mut self.parent_files, &mut self.selected_item.parent)
        } else {
            (&mut self.current_files, &mut self.selected_item.current)
        }
    }

    pub fn get_file_saver(&self) -> Option<&FileSaver> {
        if self.root() {
            self.search_file(SearchFile::Parent)
        } else {
            self.search_file(SearchFile::Current)
        }
    }

    pub fn get_file_saver_mut(&mut self) -> Option<&mut FileSaver> {
        if self.root() {
            let index = self.selected_item.parent_selected();
            index.and_then(|index| self.parent_files.get_mut(index))
        } else {
            if self.current_files.is_empty() {
                None
            } else {
                Some(&mut self.current_files[
                    self.selected_item.current_selected().unwrap()
                ])
            }
        }
    }

    /// Re-read the lists the browser shows, with the selection reset to the
    /// first entry.
    pub fn partly_update_block(&mut self) -> AppResult<()> {
        if self.root() {
            self.selected_item.parent_select(Some(0));
            self.selected_item.current_select(Some(0));
            self.init_parent_files()?;
            self.init_current_files()?;
        } else {
            self.selected_item.current_select(Some(0));
            self.selected_item.child_select(None);
            self.init_current_files()?;
            self.init_child_files()?;
        }
        self.refresh_select_item();

        Ok(())
    }

    pub fn search_file(&self, file: SearchFile) -> Option<&FileSaver> {
        match file {
            SearchFile::Parent => {
                self.selected_item.parent_selected()
                    .and_then(|index| self.parent_files.get(index))
            },
            SearchFile::Current => {
                let idx = self.selected_item.current_selected();
                if let Some(idx) = idx {
                    self.current_files.get(idx)
                } else {
                    None
                }
            },
            SearchFile::Child => {
                let idx = self.selected_item.child_selected();
                if let Some(idx) = idx {
                    self.child_files.get(idx)
                } else {
                    None
                }
            }
        }
    }

    /// Re-read every list and keep the entries that were selected.
    ///
    /// `target` is selected instead of the previous name (a rename, or the
    /// item a macro runs on).
    pub fn update_with_prev_selected(&mut self, target: Option<String>) -> AppResult<()> {
        let parent_file = self
            .search_file(SearchFile::Parent)
            .map(|file| file.name.to_owned());

        let current_file = if
            let Some(file) = self.search_file(SearchFile::Current)
        {
            Some(file.name.to_owned())
        } else {
            None
        };

        let child_file = if
            let Some(file) = self.search_file(SearchFile::Child)
        {
            Some(file.name.to_owned())
        } else {
            None
        };

        // `select_prev[0]` is the parent's; `select_prev[1]` the current's.
        let mut select_prev = [true, true];
        let root = self.root();

        self.selected_item = ItemIndex::default();
        self.reset_preview();


        self.init_parent_files()?;
        list_state_select(
            &mut self.selected_item.parent,
            &mut self.parent_files,
            &mut select_prev[0],
            if root && target.is_some() {
                target.clone()
            } else {
                parent_file
            }
        );


        if root {
            let parent_is_dir = match self.get_file_saver() {
                Some(file) => file.is_dir,
                None => {
                    self.selected_item.parent_select(None);
                    self.current_files.clear();
                    self.selected_item.current_select(None);
                    self.child_files.clear();
                    self.selected_item.child_select(None);
                    return Ok(())
                },
            };

            if !parent_is_dir {
                self.set_file_content()?;
                return Ok(())
            }

            self.init_current_files()?;
            if !select_prev[0] {
                self.select_normal(SearchFile::Current);
                return Ok(())
            }

            list_state_select(
                &mut self.selected_item.current,
                &mut self.current_files,
                &mut select_prev[1],
                current_file
            );

            return Ok(())
        }

        self.init_current_files()?;
        if select_prev[0] {
            list_state_select(
                &mut self.selected_item.current,
                &mut self.current_files,
                &mut select_prev[1],
                if target.is_some() {
                    target
                } else {
                    current_file
                }
            );
        } else {
            self.select_normal(SearchFile::Current);
        }


        self.child_files.clear();
        if self.current_files.is_empty() {
            return Ok(())
        }

        self.init_child_files()?; // This also sets the file content.
        if select_prev[1] {
            list_state_select(
                &mut self.selected_item.child,
                &mut self.child_files,
                &mut select_prev[1], // `select_prev[1]` is not read again.
                child_file
            );
        } else {
            self.select_normal(SearchFile::Child);
        }

        Ok(())
    }

    pub fn hide_or_show(&mut self, target: Option<String>) -> AppResult<()> {
        self.hide_files = if self.hide_files {
            false
        } else {
            true
        };

        self.update_with_prev_selected(target)?;
        Ok(())
    }
}

impl<'a> App<'a> {
    pub fn set_file_content(&mut self) -> anyhow::Result<()> {
        use io::ErrorKind;

        // A new file starts at its first line, with no search of the old one.
        self.preview.reset();

        let selected = self.get_file_saver();
        if let Some(selected_item) = selected {
            let selected_file = selected_item.to_owned();
            let file_path = self.current_path()
                .join(&selected_file.name);

            // To avoid the wrong display of file content caused by
            // image decoding delay.
            if !self.image_preview.useless {
                self.image_preview.useless = true;
            }

            // A socket, a FIFO or a device node is not a file which can be
            // read: `open(2)` fails with ENXIO on a socket and blocks on a
            // FIFO, so the entry's type is shown instead of opening it (a
            // directory never reaches this point; the third column shows its
            // contents).
            if !selected_file.is_file && !selected_file.is_dir {
                self.file_content = FileContent::Text(Text::raw(
                    file_type_label(&file_path)
                ));
                return Ok(())
            }

            match fs::File::open(file_path.to_owned()) {
                Err(e) => {
                    match e.kind() {
                        ErrorKind::NotFound => {
                            self.file_content =
                                FileContent::Text(Text::default());
                        },
                        ErrorKind::PermissionDenied => {
                            self.file_content = FileContent::Text(Text::raw(
                                "Permission Denied"
                            ));
                        },
                        _ => return Err(e.into())
                    }
                },
                Ok(ref mut file) => {
                    if selected_file.is_file {
                        // Only a probe is read to decide whether this is text;
                        // the first window of lines is what the preview draws.
                        if read_probe(file).is_ok() {
                            if self.start_preview(file_path.clone()).is_ok() {
                                return Ok(())
                            }

                            // The read failed after the probe (the file is
                            // gone, or it shrank): fall back to its type.
                            self.preview.reset();
                            self.file_content = FileContent::Text(Text::raw(
                                file_type_label(&file_path)
                            ));
                            return Ok(())
                        }

                        if self.image_preview.with_image_feat() {
                            // The preview thread runs asynchronously:
                            // blank the pane so the previous file's
                            // preview cannot be taken for this one
                            // meanwhile.
                            self.file_content =
                                FileContent::Text(Text::default());
                            self.image_preview.send_path(file_path)?;
                            self.image_preview.useless = false;

                            return Ok(())
                        }

                        self.file_content = FileContent::Text(Text::raw(
                            file_type_label(&file_path)
                        ));
                    } else {
                        self.file_content =
                            FileContent::Text(Text::raw("Non Normal File"));
                    }
                },
            };
        }

        Ok(())
    }

    /// Apply the answer of the highlighting thread.
    ///
    /// The thread runs asynchronously, so the selection may have moved on: an
    /// answer for another file or an older window must never replace the
    /// current preview (the same rule `apply_preview` follows for images).
    /// An answer with no text leaves the plain preview in place.
    pub fn apply_highlight(&mut self) {
        if let Some((path, generation, text)) = self.highlight.take() {
            self.apply_highlight_for(path, generation, text);
        }
    }

    fn apply_highlight_for(
        &mut self,
        path: PathBuf,
        generation: u64,
        text: Option<Text<'static>>
    ) {
        // An answer for another file, or for a window the preview has moved
        // on from (a scroll, a resize), must not repaint the current one.
        if !self.preview.is_current_window(&path, generation) {
            return
        }

        if let Some(text) = text {
            self.file_content = FileContent::Text(text);
        }
    }

    /// Apply the preview the preview thread produced for `path`.
    ///
    /// The thread is asynchronous, so the selection may have moved on while it
    /// was busy: a late result must never replace the current view. It used to
    /// paint a file's type over a directory's listing, or over the next file's
    /// preview.
    pub fn apply_preview(&mut self, path: PathBuf, preview: Preview) {
        if self.selected_file_path().as_deref() != Some(path.as_path()) {
            return
        }

        // An image or a type label replaces the text: its scroll offset and
        // search must not survive.
        self.preview.reset();

        match preview {
            Preview::Image(image) => {
                match self.image_preview.make_protocol(image) {
                    Err(err) => self.app_error.add_error(err),
                    Ok(_) => self.file_content = FileContent::Image,
                }
            },

            Preview::FileType(label) => {
                self.file_content = FileContent::Text(Text::raw(label));
            }
        }
    }

    /// The full path of the selected file.
    ///
    /// `None` for a directory (or an empty list): the third column shows the
    /// directory's contents then, never a file preview.
    fn selected_file_path(&self) -> Option<PathBuf> {
        let file = self.get_file_saver()?;

        if !file.is_file {
            return None
        }

        Some(self.current_path().join(&file.name))
    }

    fn read_files(&mut self, path: &Path) -> io::Result<Vec<FileSaver>> {
        let temp_dir = fs::read_dir(path);

        match temp_dir {
            Ok(dir) => {
                let result = dir.map(filesave_closure);
                if self.hide_files {
                    Ok(result
                       .filter(|file| !file.name.starts_with("."))
                       .collect())
                } else {
                    Ok(result.collect())
                }
            }
            Err(err) => {
                if err.kind() == io::ErrorKind::PermissionDenied {
                    let temp_file = self.get_file_saver_mut().unwrap();
                    temp_file.cannot_read = true;
                    Ok(Vec::new())
                } else {
                    Err(err)
                }
            },
        }
    }
}

impl<'a> App<'a> {
    pub fn goto_dir<P: AsRef<Path>>(&mut self,
                                    dir: P,
                                    hide_files: Option<bool>
    ) -> AppResult<()>
    {
        self.path = PathBuf::from(dir.as_ref());
        self.selected_item = ItemIndex::default();
        self.reset_preview();
        self.child_files.clear();

        self.hide_files = if let Some(hide) = hide_files {
            hide
        } else {
            !path_is_hidden(&self.path)
        };

        if dir.as_ref().to_string_lossy() == "/" {
            if !self.command_error {
                self.selected_block = Block::Browser(true);
            }

            self.init_parent_files()?;
            if self.parent_files.is_empty() {
                self.selected_item.parent_select(None);
                self.selected_item.current_select(None);
                self.current_files.clear();
            } else {
                self.selected_item.parent_select(Some(0));
                self.init_current_files()?;
                self.refresh_select_item();
            }
        } else {
            self.init_all_files()?;
            if !self.command_error {
                self.selected_block = Block::Browser(false);
            }
        }

        Ok(())
    }
    
    pub fn append_marked_file<S: Into<String>>(&mut self, file: S, is_dir: bool) {
        let path = self.path.to_owned();

        self.marked_files
            .entry(path)
            .or_insert(MarkedFiles::default())
            .files
            .insert(file.into(), is_dir);
    }

    pub fn append_marked_files<I>(&mut self, iter: I)
    where I: Iterator<Item = FileSaver>
    {
        // At `/` the current list belongs to the directory selected in the
        // parent column, so its marks must be keyed by that directory.
        let path = self.current_path();

        let temp_set = self.marked_files
            .entry(path)
            .or_insert(MarkedFiles::default());
        for file in iter {
            temp_set.files.insert(file.name, file.is_dir);
        }
    }

    pub fn marked_file_contains<S: Into<String>>(&self, file: S) -> bool {
        let path = self.path.to_owned();
        if let Some(marked_files) = self.marked_files.get(&path) {
            // Linux keeps at most one entry per name in a directory, so the
            // name alone identifies the file (directories included).
            return marked_files.files.contains_key(&file.into())
        }

        false
    }

    pub fn remove_marked_file<S: Into<String>>(&mut self, file: S) {
        let path = self.path.to_owned();
        if let Some(marked_files) = self.marked_files.get_mut(&path) {
            marked_files.files.remove(&file.into());

            if marked_files.files.is_empty() {
                self.marked_files.remove(&path);
            }
        }
    }

    pub fn marked_file_contains_path(&self) -> bool {
        let path = self.current_path();
        self.marked_files.contains_key(&path)
    }

    /// Every marked file as a full path, sorted so output and completion do
    /// not depend on `HashMap` iteration order.
    pub fn marked_file_paths(&self) -> Vec<PathBuf> {
        let mut paths: Vec<PathBuf> = self.marked_files
            .iter()
            .flat_map(|(path, files)| {
                files.files.keys().map(move |name| path.join(name))
            })
            .collect();

        paths.sort();
        paths
    }
    
    pub fn clear_path_marked_files(&mut self) {
        let path = self.current_path();
        self.marked_files.remove(&path);
    }
}

/// Whether `path` contains a hidden (dot) component.
pub fn path_is_hidden<P: AsRef<Path>>(path: P) -> bool {
    let path = path.as_ref().to_string_lossy();
    path.contains("/.")
}

#[inline]
fn filesave_closure(ele: Result<fs::DirEntry, io::Error>) -> FileSaver {
    match ele {
        Ok(x) => FileSaver::new(
            x.file_name().to_string_lossy(),
            x.path(),
            None
        ),
        Err(_) => panic!("Cannot get a file with error!")
    }
}

/// Select the entry named `file_name`, and clear `keep_prev` when no entry has
/// that name.
#[inline]
fn list_state_select(
    item: &mut ListState,
    file_list: &mut Vec<FileSaver>,
    keep_prev: &mut bool,
    file_name: Option<String>
)
{
    if let Some(name) = file_name {
        match file_list.iter().position(|f| f.name == name) {
            Some(idx) => {
                item.select(Some(idx));
            },
            None => {
                *keep_prev = false;
                item.select(if file_list.is_empty() {
                    None
                } else {
                    Some(0)
                });
            },
        }

        return ()
    }

    if !file_list.is_empty() {
        item.select(Some(0));
    }
}

fn get_host_info() -> (String, String) {
    use std::process::Command;
    let host_name = unsafe {
        String::from_utf8_unchecked(
            Command::new("hostname").output().unwrap().stdout
        )
    };

    let user_name = unsafe {
        String::from_utf8_unchecked(
            Command::new("whoami").output().unwrap().stdout
        )
    };

    (host_name, user_name)
}

#[cfg(test)]
mod test {
    use std::{
        fs,
        time::{SystemTime, UNIX_EPOCH},
    };

    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();

        let dir = std::env::temp_dir().join(format!(
            "hire-app-{}-{}-{}",
            std::process::id(),
            tag,
            nanos
        ));

        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Output and completion need every marked file in a stable order.
    #[test]
    fn test_marked_file_paths_are_sorted() {
        let mut app = App::default();
        let mut first = MarkedFiles::default();
        first.files.insert(String::from("b.txt"), false);
        first.files.insert(String::from("a.txt"), false);
        let mut second = MarkedFiles::default();
        second.files.insert(String::from("c.txt"), false);

        app.marked_files.insert(PathBuf::from("/tmp/b"), first);
        app.marked_files.insert(PathBuf::from("/tmp/a"), second);

        assert_eq!(
            app.marked_file_paths(),
            vec![
                PathBuf::from("/tmp/a/c.txt"),
                PathBuf::from("/tmp/b/a.txt"),
                PathBuf::from("/tmp/b/b.txt"),
            ]
        );
    }

    /// The preview thread may answer after the selection moved on: a result
    /// for another file must never replace the current preview.
    #[test]
    fn test_stale_preview_is_dropped() {
        let dir = temp_dir("stale");
        fs::write(dir.join("a.txt"), "text").unwrap();
        fs::write(dir.join("b.txt"), "text").unwrap();

        let mut app = App::default();
        app.goto_dir(&dir, Some(false)).unwrap();
        app.file_content = FileContent::Text(Text::raw("before"));

        // `a.txt` is selected; this result belongs to `b.txt`.
        app.apply_preview(
            app.current_path().join("b.txt"),
            Preview::FileType(String::from("text/x-b"))
        );
        assert!(app.file_content == FileContent::Text(Text::raw("before")));

        app.apply_preview(
            app.current_path().join("a.txt"),
            Preview::FileType(String::from("text/x-a"))
        );
        assert!(app.file_content == FileContent::Text(Text::raw("text/x-a")));

        fs::remove_dir_all(&dir).unwrap();
    }

    /// A socket cannot be opened for reading (`open(2)` fails with `ENXIO`),
    /// so selecting one shows its type instead of ending hire with
    /// "No such device or address".
    #[test]
    fn test_file_content_of_a_socket_is_its_type() {
        let dir = temp_dir("socket");
        let socket = dir.join("demo.sock");

        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        drop(listener);

        let mut app = App::default();
        app.goto_dir(&dir, Some(false)).unwrap();
        app.set_file_content().unwrap();

        let label = match &app.file_content {
            FileContent::Text(text) => {
                text.lines.iter()
                    .flat_map(|line| line.spans.iter())
                    .map(|span| span.content.as_ref())
                    .collect::<String>()
            },
            _ => panic!("the socket's type is shown as text"),
        };

        // The type comes from the metadata, so the label is exact and no
        // `xdg-mime` process is started while the cursor moves.
        assert_eq!(label, "inode/socket");

        fs::remove_dir_all(&dir).unwrap();
    }

    /// The spans the text preview consists of.
    fn preview_styles(app: &App) -> Vec<ratatui::style::Style> {
        match &app.file_content {
            FileContent::Text(text) => {
                text.lines.iter()
                    .flat_map(|line| line.spans.iter())
                    .map(|span| span.style)
                    .collect()
            },
            _ => panic!("the preview is text"),
        }
    }

    /// Wait for the highlighting thread and apply what it produced, like the
    /// main loop does.
    fn apply_highlights(app: &mut App) {
        let deadline = Instant::now()
            + std::time::Duration::from_secs(5);

        while app.highlight.pending() && Instant::now() < deadline {
            app.apply_highlight();
            std::thread::sleep(std::time::Duration::from_millis(1));
        }

        app.apply_highlight();
    }

    /// A source file is previewed with syntax colours, while a plain text file
    /// (and one syntect does not know) keeps the terminal's default style.
    #[test]
    fn test_file_content_is_syntax_highlighted() {
        let dir = temp_dir("highlight");
        fs::write(
            dir.join("main.rs"),
            "fn main() {\n    let answer = 42;\n}\n"
        ).unwrap();
        fs::write(dir.join("notes.txt"), "fn main() {\n}\n").unwrap();

        let mut app = App::default();
        app.highlight.start();
        app.goto_dir(&dir, Some(false)).unwrap();

        // `main.rs` sorts first and is selected: the plain text is drawn at
        // once, the colours follow from the thread.
        app.set_file_content().unwrap();
        let plain = preview_styles(&app);
        assert!(!plain.is_empty());
        assert!(
            plain.iter().all(|style| *style == plain[0]),
            "the preview is plain while the thread works"
        );

        apply_highlights(&mut app);
        let styles = preview_styles(&app);
        assert!(
            styles.iter().any(|style| *style != styles[0]),
            "the code is coloured"
        );

        // `notes.txt` is syntect's plain text: the thread answers with nothing,
        // so the plain preview stays.
        app.selected_item.current.select(Some(1));
        app.set_file_content().unwrap();
        apply_highlights(&mut app);
        let styles = preview_styles(&app);
        assert!(!styles.is_empty());
        assert!(
            styles.iter().all(|style| *style == styles[0]),
            "plain text keeps one style"
        );
        assert!(styles[0].fg.is_none(), "{:?}", styles[0]);

        fs::remove_dir_all(&dir).unwrap();
    }

    /// A highlight which arrives after the cursor moved on must not repaint the
    /// preview, just like a late image or MIME-type preview.
    #[test]
    fn test_stale_highlight_is_dropped() {
        let dir = temp_dir("stale-highlight");
        fs::write(dir.join("a.rs"), "fn main() {}\n").unwrap();
        fs::write(dir.join("b.txt"), "text\n").unwrap();

        let mut app = App::default();
        app.goto_dir(&dir, Some(false)).unwrap();
        app.file_content = FileContent::Text(Text::raw("before"));

        // `a.rs` is selected; this answer belongs to `b.txt`.
        app.apply_highlight_for(
            app.current_path().join("b.txt"),
            app.preview.window_generation(),
            Some(Text::raw("highlighted"))
        );
        assert!(app.file_content == FileContent::Text(Text::raw("before")));

        // An answer for an older window of the selected file is dropped too:
        // the user scrolled or resized meanwhile.
        app.apply_highlight_for(
            app.current_path().join("a.rs"),
            app.preview.window_generation().wrapping_sub(1),
            Some(Text::raw("older window"))
        );
        assert!(app.file_content == FileContent::Text(Text::raw("before")));

        app.apply_highlight_for(
            app.current_path().join("a.rs"),
            app.preview.window_generation(),
            Some(Text::raw("highlighted"))
        );
        assert!(app.file_content == FileContent::Text(Text::raw("highlighted")));

        fs::remove_dir_all(&dir).unwrap();
    }

    /// A directory's listing must never be covered by a late file preview.
    #[test]
    fn test_preview_does_not_cover_a_directory_listing() {
        let dir = temp_dir("dir");
        fs::create_dir(dir.join("folder")).unwrap();
        fs::write(dir.join("folder").join("inner.txt"), "text").unwrap();
        fs::write(dir.join("a.txt"), "text").unwrap();

        let mut app = App::default();
        app.goto_dir(&dir, Some(false)).unwrap();

        // Directories sort first, so the directory is selected and the third
        // column shows its contents: there is no file preview to replace.
        assert!(!app.file_content.is_some());

        app.apply_preview(
            dir.join("a.txt"),
            Preview::FileType(String::from("text/plain"))
        );
        assert!(!app.file_content.is_some());

        fs::remove_dir_all(&dir).unwrap();
    }
}
