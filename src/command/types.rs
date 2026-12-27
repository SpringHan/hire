//! The `AppCommand` enum and its `keymap.toml` spellings.

use anyhow::bail;

use crate::{option_get, utils::Direction};

#[derive(Clone)]
pub enum AppCommand {
    Tab,
    Goto,
    Shell,
    Paste,
    Delete,
    Search,
    /// Open the command line to filter the current file list with a regex.
    FilterFiles,
    Refresh,
    NextTab,
    PrevTab,
    FzfJump,
    VimDiff,
    GotoFile,
    CmdShell,
    ShellMenu,

    /// Attach the shell the current tab used last (`Tab::active_shell`).
    ShellAttach,

    RgSearch,
    EditMode,
    PrevPath,
    MacroPage,
    CreateDir,
    CreateFile,
    GotoBottom,
    HideOrShow,
    OutputFile,

    /// Open the selected file with `xdg-open`, even when it is text.
    XdgOpen,

    /// Write the current directory instead of the selected file. It has no
    /// default binding; a keymap entry can provide one for terminals which
    /// cannot report `Shift-Enter`.
    OutputPath,

    /// Write every marked path, one per line, to a temporary file under
    /// `/tmp` and pass that file through the output pipeline.
    ExportMarkedFiles,
    MarkExpand,
    PathHistory,
    ShowNaviIndex,
    SingleSymlink,
    PrintFullPath,
    QuitAfterOutput,

    /// Open the command line with a leading `:`, ready for a hire command.
    EnterCommandLine,

    /// Re-read the three config files and apply them to the running process.
    ReloadConfig,

    /// Run a root instance of hire with the tabs of the current session.
    SudoSession,

    /// `true` restricts the mark to the single selected file.
    Mark(bool),

    SwitchTab(char),

    /// `true` scrolls the list down.
    ListScroll(bool),

    /// Search the text preview: opens the command line with a leading `?`.
    PreviewSearch,

    /// Page the text preview down when `true`.
    PreviewScrollPage(bool),

    /// Scroll the text preview one line, down when `true`.
    PreviewScrollLine(bool),

    /// Scroll the text preview one column, right when `true`.
    PreviewScrollColumn(bool),

    /// Insert the navigation index whose digit is the payload.
    NaviIndexInput(u8),

    /// `true` moves the cursor to the end, `false` to the extension.
    AppendFsName(bool),
    
    /// Jump to the next match when `true`, to the previous one otherwise.
    MoveCandidate(bool),

    /// `true` sets the working directory; `false` jumps to it.
    WorkDirectory(bool),


    /// Move the selection, changing directory on `Left`/`Right`.
    ItemMove(Direction),

    /// The command with its arguments, and whether to refresh the file items.
    ShellCommand(Vec<String>, bool),

    /// Run a shell command and open every line of its output as a tab.
    ///
    /// The lines are directory paths; invalid output opens no tab at all.
    OpenPathsWith(Vec<String>),

    /// Attach the shell pinned with `C-s *`.
    AttachPinned,

    QuitEdit,
    EditDelete,
    EditGotoTop,
    EditGotoBottom,

    /// Create a directory when `true`, a file otherwise.
    EditNew(bool),

    /// `true` restricts the mark to the single selected file.
    EditMark(bool),

    /// Insert at the end when `true`, at the beginning otherwise.
    EditInsert(bool),

    /// Enter insert mode with the cursor right before the file extension,
    /// which is the edit-mode counterpart of [`Self::AppendFsName`].
    EditAppendFsName,

    /// Select the next item when `true`, the previous one otherwise.
    EditMoveItem(bool),

    /// Scroll down when `true`, up otherwise.
    EditListScroll(bool),
}

impl AppCommand {
    pub fn from_str(value: &str) -> anyhow::Result<Self> {
        let command_err = "Unknow command for binding";
        let command_slice = value.split(" ")
            .collect::<Vec<_>>();

        let cmd_arg = command_slice.get(1);
        let command = match *option_get!(command_slice.get(0), command_err) {
            "tab_operation"     => Self::Tab,
            "goto_operation"    => Self::Goto,
            "spawn_shell"       => Self::Shell,
            "paste_operation"   => Self::Paste,
            "delete_operation"  => Self::Delete,
            "search"            => Self::Search,
            "filter_files"      => Self::FilterFiles,
            "fzf_jump"          => Self::FzfJump,
            "vim_diff"          => Self::VimDiff,
            "refresh"           => Self::Refresh,
            "next_tab"          => Self::NextTab,
            "prev_tab"          => Self::PrevTab,
            "cmdline_shell"     => Self::CmdShell,
            "shell_menu"        => Self::ShellMenu,
            "attach_shell"      => Self::ShellAttach,
            "attach_pinned"     => Self::AttachPinned,
            "goto_file"         => Self::GotoFile,
            "prev_path"         => Self::PrevPath,
            "edit_mode"         => Self::EditMode,
            "rg_search"         => Self::RgSearch,
            "create_dir"        => Self::CreateDir,
            "macro_page"        => Self::MacroPage,
            "create_file"       => Self::CreateFile,
            "goto_bottom"       => Self::GotoBottom,
            "hide_or_show"      => Self::HideOrShow,
            "mark_expand"       => Self::MarkExpand,
            "output_file"       => Self::OutputFile,
            "output_path"       => Self::OutputPath,
            "export_marked_files" => Self::ExportMarkedFiles,
            "xdg_open"          => Self::XdgOpen,
            "path_history"      => Self::PathHistory,
            "sudo_session"      => Self::SudoSession,
            "full_path"         => Self::PrintFullPath,
            "single_symlink"    => Self::SingleSymlink,
            "show_navi_index"   => Self::ShowNaviIndex,
            "enter_command_line" => Self::EnterCommandLine,
            "quit_after_output" => Self::QuitAfterOutput,
            "reload_config"     => Self::ReloadConfig,

            "list_scroll" => Self::ListScroll(
                *option_get!(cmd_arg, command_err) == "next"
            ),

            "preview_search" => Self::PreviewSearch,

            "preview_scroll_page" => Self::PreviewScrollPage(
                *option_get!(cmd_arg, command_err) == "next"
            ),

            "preview_scroll_line" => Self::PreviewScrollLine(
                *option_get!(cmd_arg, command_err) == "next"
            ),

            "preview_scroll_column" => Self::PreviewScrollColumn(
                *option_get!(cmd_arg, command_err) == "next"
            ),

            "move" => Self::ItemMove(Direction::from_str(
                option_get!(cmd_arg, command_err)
            )?),

            "move_candidate" => Self::MoveCandidate(
                *option_get!(cmd_arg, command_err) == "next"
            ),

            "mark" => Self::Mark(
                *option_get!(cmd_arg, command_err) == "single"
            ),

            "work_directory" => Self::WorkDirectory(
                *option_get!(cmd_arg, command_err) == "set"
            ),

            "append_filename" => Self::AppendFsName(
                *option_get!(cmd_arg, command_err) == "extension"
            ),

            "navi_input" => Self::NaviIndexInput(
                option_get!(cmd_arg, command_err).parse::<u8>()?
            ),

            "shell_command" => {
                let refresh = *option_get!(cmd_arg, command_err) == "true";
                let command_vec = command_slice[2..].into_iter()
                    .map(|_str| (*_str).to_owned())
                    .collect::<Vec<_>>();

                Self::ShellCommand(command_vec, refresh)
            },

            "open_paths_with" => {
                let command_vec = command_slice[1..].into_iter()
                    .map(|_str| (*_str).to_owned())
                    .collect::<Vec<_>>();

                Self::OpenPathsWith(command_vec)
            },

            "switch_tab" => {
                let _str = *option_get!(cmd_arg, command_err);
                if _str.len() < 1 {
                    bail!("{}", command_err)
                } else {
                    Self::SwitchTab(_str.chars().next().unwrap())
                }
            },

            "quit_edit"   => Self::QuitEdit,
            "edit_delete" => Self::EditDelete,
            "edit_top"    => Self::EditGotoTop,
            "edit_bottom" => Self::EditGotoBottom,

            "edit_new" => Self::EditNew(
                *option_get!(cmd_arg, command_err) == "dir"
            ),

            "edit_mark" => Self::EditMark(
                *option_get!(cmd_arg, command_err) == "single"
            ),

            "edit_move" => Self::EditMoveItem(
                *option_get!(cmd_arg, command_err) == "next"
            ),

            "edit_insert" => Self::EditInsert(
                *option_get!(cmd_arg, command_err) == "end"
            ),

            "edit_append_filename" => Self::EditAppendFsName,

            "edit_list_scroll" => Self::EditListScroll(
                *option_get!(cmd_arg, command_err) == "next"
            ),

            _ => bail!("Unknow command for keybinding")
        };

        Ok(command)
    }
}

#[cfg(test)]
mod test {
    use super::*;

    /// The shipped keymaps bind `B` to this command, so the string has to stay
    /// parseable.
    #[test]
    fn test_attach_shell_command() {
        assert!(matches!(
            AppCommand::from_str("attach_shell").unwrap(),
            AppCommand::ShellAttach
        ));
    }

    /// `reload_config` re-reads the three config files.
    #[test]
    fn test_reload_config_command() {
        assert!(matches!(
            AppCommand::from_str("reload_config").unwrap(),
            AppCommand::ReloadConfig
        ));
    }

    /// `output_path` ships without a key; a user's keymap can add one for a
    /// terminal which cannot report `Shift-Enter`.
    #[test]
    fn test_output_path_command() {
        assert!(matches!(
            AppCommand::from_str("output_path").unwrap(),
            AppCommand::OutputPath
        ));
    }

    /// The shipped keymaps bind `O` to this command.
    #[test]
    fn test_export_marked_files_command() {
        assert!(matches!(
            AppCommand::from_str("export_marked_files").unwrap(),
            AppCommand::ExportMarkedFiles
        ));
    }

    /// The shipped keymaps bind `o` to this command.
    #[test]
    fn test_xdg_open_command() {
        assert!(matches!(
            AppCommand::from_str("xdg_open").unwrap(),
            AppCommand::XdgOpen
        ));
    }

    /// `open_paths_with` keeps the command words after it, like
    /// `shell_command`; it ships without a binding.
    #[test]
    fn test_open_paths_with_command() {
        match AppCommand::from_str(
            "open_paths_with fd -t d . /tmp"
        ).unwrap() {
            AppCommand::OpenPathsWith(words) => {
                assert_eq!(words, ["fd", "-t", "d", ".", "/tmp"]);
            },
            _ => panic!("open_paths_with parsed to another command"),
        }
    }

    /// The shipped keymaps bind `:` to this command.
    #[test]
    fn test_enter_command_line_command() {
        assert!(matches!(
            AppCommand::from_str("enter_command_line").unwrap(),
            AppCommand::EnterCommandLine
        ));
    }

    /// The shipped keymaps bind `#` to this command.
    #[test]
    fn test_filter_files_command() {
        assert!(matches!(
            AppCommand::from_str("filter_files").unwrap(),
            AppCommand::FilterFiles
        ));
    }

    /// The shipped keymaps bind `*` to this command.
    #[test]
    fn test_attach_pinned_command() {
        assert!(matches!(
            AppCommand::from_str("attach_pinned").unwrap(),
            AppCommand::AttachPinned
        ));
    }

    /// The edit-mode keymaps bind `a` to this command; it takes no argument
    /// because `edit_insert` already covers both ends of the name.
    #[test]
    fn test_edit_append_filename_command() {
        assert!(matches!(
            AppCommand::from_str("edit_append_filename").unwrap(),
            AppCommand::EditAppendFsName
        ));
    }

    /// The text preview commands ship without a key, but the strings a user
    /// writes into `keymap.toml` are fixed by `from_str`.
    #[test]
    fn test_preview_commands() {
        assert!(matches!(
            AppCommand::from_str("preview_search").unwrap(),
            AppCommand::PreviewSearch
        ));

        assert!(matches!(
            AppCommand::from_str("preview_scroll_page next").unwrap(),
            AppCommand::PreviewScrollPage(true)
        ));
        assert!(matches!(
            AppCommand::from_str("preview_scroll_page prev").unwrap(),
            AppCommand::PreviewScrollPage(false)
        ));

        assert!(matches!(
            AppCommand::from_str("preview_scroll_line next").unwrap(),
            AppCommand::PreviewScrollLine(true)
        ));
        assert!(matches!(
            AppCommand::from_str("preview_scroll_line prev").unwrap(),
            AppCommand::PreviewScrollLine(false)
        ));

        assert!(matches!(
            AppCommand::from_str("preview_scroll_column next").unwrap(),
            AppCommand::PreviewScrollColumn(true)
        ));
        assert!(matches!(
            AppCommand::from_str("preview_scroll_column prev").unwrap(),
            AppCommand::PreviewScrollColumn(false)
        ));

        // The direction argument is mandatory, like the other scroll commands.
        assert!(AppCommand::from_str("preview_scroll_page").is_err());
        assert!(AppCommand::from_str("preview_scroll_line").is_err());
        assert!(AppCommand::from_str("preview_scroll_column").is_err());
    }
}
