//! One-shot external programs and the working-directory cache.

use std::io::{self, stdout};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use libc::{sighandler_t, SIG_IGN, SIGINT, SIGQUIT};
use ratatui::DefaultTerminal;
use ratatui::crossterm::{
    execute,
    cursor::{Show, Hide, MoveTo},
    event::{self, poll, Event, KeyEventKind},
    terminal::{
        Clear, ClearType, EnterAlternateScreen, LeaveAlternateScreen,
        enable_raw_mode, disable_raw_mode
    }
};

use crate::rt_error;
use crate::{app::App, error::AppResult};
use crate::config::{Config, ConfigValue};
use crate::utils::is_text_file;

use super::{shell_quote, CommandStr, ShellCommand};

/// The shell program used for new shell sessions and one-shot shells.
pub fn default_shell(app: &App) -> AppResult<String> {
    if let ConfigValue::String(shell) =
        Config::get_value(&app.config, "default_shell")
    {
        Ok(shell.as_ref().to_owned())
    } else {
        Ok(std::env::var("SHELL")?)
    }
}

/// The signals a terminal sends to the foreground process group when the user
/// presses `Ctrl-C` or `Ctrl-\`.
const INTERRUPT_SIGNALS: [libc::c_int; 2] = [SIGINT, SIGQUIT];

/// Ignore the interrupt signals until the guard is dropped.
///
/// A one-shot program runs in hire's own process group, so `Ctrl-C` sends the
/// signal to hire as well, and hire would exit although the user only wanted to
/// stop the program it runs. The dispositions which were in place before are
/// put back on drop, so nothing stays ignored after the program exits.
///
/// The guard has to be created *after* the program was spawned: a signal which
/// is already ignored when a child is forked is inherited by it, and then the
/// program would ignore `Ctrl-C` too.
struct InterruptGuard {
    previous: [(libc::c_int, sighandler_t); 2],
}

impl InterruptGuard {
    fn ignore() -> Self {
        let mut previous: [(libc::c_int, sighandler_t); 2] = [(0, 0); 2];

        for (idx, signal) in INTERRUPT_SIGNALS.iter().enumerate() {
            // SAFETY: only the disposition of this process is changed, and the
            // old handler is put back in `drop`.
            previous[idx] = (*signal, unsafe { libc::signal(*signal, SIG_IGN) });
        }

        Self { previous }
    }
}

impl Drop for InterruptGuard {
    fn drop(&mut self) {
        for (signal, handler) in self.previous {
            // SAFETY: `handler` is what `libc::signal` returned for `signal`
            // when the guard was created, so it is the disposition which was
            // in place before (a handler, `SIG_DFL` or `SIG_IGN`).
            unsafe { libc::signal(signal, handler); }
        }
    }
}

/// Run `command` in a shell on the real screen, then restore the UI.
pub fn shell_process(
    app: &mut App,
    terminal: &mut DefaultTerminal,
    command: ShellCommand,
    refresh: bool
) -> AppResult<()>
{
    let shell_program = default_shell(app)?;

    let current_file = if let Some(file) = app.get_file_saver() {
        Some(file.name.to_owned())
    } else {
        None
    };

    let mut wait_for_press = true;
    let mut process = Command::new(&shell_program);

    let ShellCommand::Command(shell_type, args) = command;
    let program: &str = args[0].into();

    if let Some(_type) = shell_type {
        if _type != &shell_program {
            process = Command::new(_type)
        }
    }

    process.arg("-c").arg(
        CommandStr::join_command(args, app)?
    );

    if let ConfigValue::Vec(
        cmds
    ) = Config::get_value(&app.config, "gui_commands")
    {
        for cmd in cmds.iter() {
            if *cmd == program {
                wait_for_press = false;
                break;
            }
        }
    }


    process.current_dir(&app.path);

    // The program sees hire's alternate screen; pop the keyboard flags first
    // or it receives `CSI u` for every key (the same as fzf in `fetch_output`).
    let enhanced = app.keyboard_enhanced;
    app.set_keyboard_enhancement(false)?;

    disable_raw_mode()?;
    execute!(stdout(), LeaveAlternateScreen, Show)?;

    let mut result = (|| -> AppResult<()> {
        // The program is in hire's process group, so the terminal sends its
        // `Ctrl-C` to hire too. Ignore it here (after the spawn, so the program
        // itself keeps the signal) until the terminal is back in raw mode, where
        // `Ctrl-C` is a key event instead of a signal.
        let mut child = process.spawn()?;
        let interrupts = InterruptGuard::ignore();
        child.wait()?;
        drop(interrupts);
        Ok(())
    })();

    enable_raw_mode()?;

    if result.is_ok() && wait_for_press {
        println!("Press any key to continue");
        result = (|| -> AppResult<()> {
            loop {
                if poll(std::time::Duration::from_millis(200))? {
                    if let Event::Key(key) = event::read()? {
                        if key.kind == KeyEventKind::Press {
                            break
                        }
                    }
                }
            }
            Ok(())
        })();
    }

    // The command ran on the real screen and its output is still there. Clear
    // it only now, after the optional pause, so the output stayed readable. The
    // next one-shot command then starts on a clean screen.
    execute!(stdout(), Clear(ClearType::All), MoveTo(0, 0))?;

    execute!(stdout(), EnterAlternateScreen, Hide)?;
    terminal.clear()?;

    app.set_keyboard_enhancement(enhanced)?;

    result?;

    if refresh {
        app.goto_dir(app.current_path(), Some(app.hide_files))?;

        if let Some(name) = current_file {
            app.file_search_sync(name, true)?;
        }
    }

    Ok(())
}

/// Run `command` and return its stdout.
fn fetch_command_output(
    app: &mut App,
    terminal: &mut DefaultTerminal,
    mut command: Command
) -> AppResult<Vec<u8>>
{
    command.current_dir(&app.path).stdout(Stdio::piped());

    // The program runs on the alternate screen (fzf does), whose keyboard
    // flags hire pushed; pop them or every key reaches the program as `CSI u`.
    let enhanced = app.keyboard_enhanced;
    app.set_keyboard_enhancement(false)?;

    disable_raw_mode()?;
    execute!(stdout(), LeaveAlternateScreen, Show)?;

    let output = (|| -> AppResult<Vec<u8>> {
        // Same as in `shell_process`: `Ctrl-C` stops the program (fzf, the
        // search script, …) instead of hire. The guard is set after the spawn
        // so the program still receives the signal.
        let child = command.spawn()?;
        let interrupts = InterruptGuard::ignore();
        let output = child.wait_with_output()?;
        drop(interrupts);
        Ok(output.stdout)
    })();

    enable_raw_mode()?;
    execute!(stdout(), EnterAlternateScreen, Hide)?;
    terminal.clear()?;

    app.set_keyboard_enhancement(enhanced)?;

    output
}

/// Run `command` and return its stdout.
pub fn fetch_output(
    app: &mut App,
    terminal: &mut DefaultTerminal,
    command: ShellCommand
) -> AppResult<String>
{
    let ShellCommand::Command(_, mut args) = command;
    let program: &str = args.remove(0).into();
    let mut command = Command::new(program);
    command.args(CommandStr::str_vec(args));

    let output = fetch_command_output(app, terminal, command)?;
    Ok(String::from_utf8(output).map_err(|err| anyhow::anyhow!(err))?)
}

/// Run `command` through the default shell and return its stdout as bytes.
///
/// The bytes are kept for `open_paths_with`: a non-UTF-8 path list is
/// malformed, and turning that into a visible UTF-8 error would break its
/// "invalid output opens nothing" rule.
pub fn fetch_shell_output(
    app: &mut App,
    terminal: &mut DefaultTerminal,
    command: ShellCommand
) -> AppResult<Vec<u8>>
{
    let shell = default_shell(app)?;
    let ShellCommand::Command(_, args) = command;
    let source = CommandStr::join_command(args, app)?;

    let mut command = Command::new(shell);
    command.arg("-c").arg(source);

    fetch_command_output(app, terminal, command)
}

/// Run a shell command without taking its output.
///
/// The command is split on whitespace and every target is appended as its own
/// argument. It inherits hire's terminal, so it may paint over the UI; the
/// screen is cleared afterwards so the next draw repaints the whole UI.
pub fn execute_command<P: AsRef<Path>>(
    terminal: &mut DefaultTerminal,
    command: &str,
    targets: &[P]
) -> AppResult<()>
{
    let mut command_slice = command.split_whitespace();

    let program = match command_slice.next() {
        Some(program) => program,
        None => rt_error!("Cannot execute an empty command"),
    };

    let mut process = Command::new(program);
    process.args(command_slice);

    for target in targets {
        process.arg(target.as_ref());
    }

    process.spawn()?.wait()?;
    terminal.clear()?;

    Ok(())
}

pub fn open_file_in_shell<P>(
    app: &mut App,
    terminal: &mut DefaultTerminal,
    file: P,
    xdg_open: bool
) -> AppResult<()>
where P: AsRef<Path>
{
    let file_path = file.as_ref();

    // A text file goes to the configured editor. Anything else (pictures,
    // PDFs, archives, …) is handed to the desktop's default handler, which is
    // what the preview shows for it. `xdg_open` forces that handler for a text
    // file too: `o` on an HTML page must open the browser, not the editor.
    //
    // The handler runs in a background shell instead of `shell_process`:
    // `xdg-open` returns only after the desktop launcher did its work, and
    // waiting for it would freeze the browser. The session exits with the
    // command and is reaped by `handle_shell_events`.
    if xdg_open || !is_text_file(file_path) {
        let Some(path) = file_path.to_str() else {
            rt_error!("The selected file path is not valid UTF-8")
        };

        let command = format!("xdg-open {}", shell_quote(path));

        return super::run_in_background_shell(app, &command)
    }

    let program = if let ConfigValue::String(_str) = Config::get_value(
        &app.config,
        "file_read_program"
    ) {
        _str.as_ref().to_owned()
    } else {
        panic!("Unknown error occurred at open_file_in_shell fn in utils.rs!")
    };

    shell_process(
        app,
        terminal,
        ShellCommand::Command(
            None,
            vec![
                CommandStr::Str(&program),
                // The path is one argument even when it contains a space.
                CommandStr::Quoted(file_path.to_str().unwrap())
            ]
        ),
        true
    )?;

    Ok(())
}

pub fn fetch_working_directory() -> AppResult<PathBuf> {
    use io::Read;

    let mut working_dir_file = std::fs::File::open(
        working_dir_cache_path()?
    )?;
    let mut working_dir = String::new();
    working_dir_file.read_to_string(&mut working_dir)?;

    Ok(normalize_working_dir(&working_dir).unwrap_or_default())
}

/// Normalize the raw content read from the working-directory cache file.
///
/// `None` is returned when the content is empty. The root directory `/` is
/// kept as it is, and other trailing slashes are removed.
fn normalize_working_dir(content: &str) -> Option<PathBuf> {
    let mut working_dir = content.trim().to_owned();

    if working_dir.is_empty() {
        return None
    }

    while working_dir.len() > 1 && working_dir.ends_with('/') {
        working_dir.pop();
    }

    Some(PathBuf::from(working_dir))
}

pub fn set_working_directory<P>(
    app: &mut App,
    path: P
) -> AppResult<()>
where P: AsRef<Path>
{
    use std::io::Write;

    let working_dir_file = working_dir_cache_path()?;

    let mut working_dir_file = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(working_dir_file)?;

    working_dir_file.write(path.as_ref().to_string_lossy().as_bytes())?;
    app.working_directory = Some(path.as_ref().to_owned());

    Ok(())
}

impl App<'_> {
    /// Load the working directory that has been set into `App`.
    ///
    /// Errors, such as a missing cache file, just leave it unset.
    pub fn load_working_directory(&mut self) {
        self.working_directory = match fetch_working_directory() {
            Ok(path) if !path.as_os_str().is_empty() => Some(path),
            _ => None,
        };
    }
}

fn working_dir_cache_path() -> AppResult<String> {
    match std::env::var("USER") {
        Ok(user_name) => {
            if &user_name == "root" {
                Ok(String::from("/root/.cache/st-working-directory"))
            } else {
                Ok(format!("/home/{}/.cache/st-working-directory", user_name))
            }
        },
        Err(err) => {
            rt_error!("Cannot get current user as: {err}")
        }
    }
}

#[cfg(test)]
mod test {
    use super::*;

    #[test]
    fn test_normalize_working_dir() {
        assert_eq!(
            normalize_working_dir("  /home/user/project/ \n"),
            Some(PathBuf::from("/home/user/project"))
        );
        assert_eq!(
            normalize_working_dir("/"),
            Some(PathBuf::from("/"))
        );
        assert_eq!(normalize_working_dir(""), None);
        assert_eq!(normalize_working_dir("   \n"), None);
    }

    /// The interrupt signals are ignored while a one-shot program runs, and
    /// the dispositions which were in place before are restored afterwards, so
    /// nothing stays ignored for the rest of the process.
    #[test]
    fn test_interrupt_guard_restores_the_dispositions() {
        // Start from a known state: the test binary may have inherited
        // `SIG_IGN` (it is started in the background by some harnesses).
        let inherited = INTERRUPT_SIGNALS.map(|signal| (
            signal,
            // SAFETY: the old disposition is put back at the end.
            unsafe { libc::signal(signal, libc::SIG_DFL) }
        ));

        {
            let _guard = InterruptGuard::ignore();

            for signal in INTERRUPT_SIGNALS {
                // SAFETY: `SIG_IGN` only changes the disposition of this
                // process; the guard puts the old one back.
                let current = unsafe { libc::signal(signal, SIG_IGN) };
                assert_eq!(current, SIG_IGN);
            }
        }

        for signal in INTERRUPT_SIGNALS {
            // SAFETY: `SIG_DFL` is the state the test set up above.
            let restored = unsafe { libc::signal(signal, libc::SIG_DFL) };
            assert_eq!(restored, libc::SIG_DFL);
        }

        for (signal, handler) in inherited {
            // SAFETY: `handler` is what the process had before the test.
            unsafe { libc::signal(signal, handler); }
        }
    }
}
