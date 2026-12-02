//! Open every directory a shell command prints in a new tab.

use std::path::{Path, PathBuf};

use ratatui::DefaultTerminal;

use crate::{
    app::App,
    error::AppResult,
    key_event::{
        shell::{fetch_shell_output, CommandStr, ShellCommand},
        tab::switch_to_tab,
    },
};

/// Run `command` through the shell and open each line of its output as a tab.
///
/// The output is all-or-nothing: no output, a blank line, a non-directory or
/// bytes which are not UTF-8 means no tab is created and no error is shown.
/// That keeps a command which prints a diagnostic or misses one path from
/// leaving a broken half-set of tabs.
pub fn open_paths_with(
    app: &mut App,
    terminal: &mut DefaultTerminal,
    command: Vec<String>
) -> AppResult<()>
{
    if command.is_empty() {
        return Ok(())
    }

    let words = CommandStr::from_slices(
        command.iter().map(String::as_str).collect()
    );
    let output = fetch_shell_output(
        app,
        terminal,
        ShellCommand::Command(None, words)
    )?;

    let Ok(output) = String::from_utf8(output) else {
        return Ok(())
    };

    let Some(paths) = parse_paths(&output, &app.path) else {
        return Ok(())
    };

    let hide_files = app.hide_files;
    let mut first = None;

    for path in paths {
        let id = app.tab_list.push(path, hide_files);
        if first.is_none() {
            first = Some(id);
        }
    }

    // Show the first produced tab; the rest are reachable with `]` or the tab
    // menu. All tabs are created before the switch, so a failed load cannot
    // leave the command half applied.
    if let Some(id) = first {
        switch_to_tab(app, id)?;
    }

    Ok(())
}

/// The directories printed by `output`, or `None` when it is not a clean
/// newline-separated list of existing directories.
///
/// A relative line is resolved against `base`, which is the directory the
/// command ran in, so the tab keeps pointing there after the browser moves.
fn parse_paths(output: &str, base: &Path) -> Option<Vec<PathBuf>> {
    let mut paths = Vec::new();

    for line in output.lines() {
        if line.is_empty() || line.contains('\0') {
            return None
        }

        let path = base.join(line);

        // A tab lists a directory. A diagnostic line would otherwise become a
        // tab which cannot be opened.
        if !path.is_dir() {
            return None
        }

        paths.push(path);
    }

    if paths.is_empty() {
        None
    } else {
        Some(paths)
    }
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
            "hire-open-paths-{}-{}-{}",
            std::process::id(),
            tag,
            nanos
        ));

        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn test_parse_paths_of_a_clean_list() {
        let dir = temp_dir("clean");
        let first = dir.join("first");
        let second = dir.join("second");
        fs::create_dir(&first).unwrap();
        fs::create_dir(&second).unwrap();

        let output = format!("{}\n{}\n", first.display(), second.display());
        assert_eq!(
            parse_paths(&output, &dir),
            Some(vec![first, second])
        );

        // A single path does not need a trailing newline, and a CRLF line
        // separator is accepted because it still names one path per line.
        let first = dir.join("first");
        assert_eq!(
            parse_paths(&first.to_string_lossy(), &dir),
            Some(vec![first.clone()])
        );
        assert_eq!(
            parse_paths(&format!("{}\r\n", first.display()), &dir),
            Some(vec![first])
        );

        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn test_parse_paths_rejects_bad_output() {
        let dir = temp_dir("bad");
        let file = dir.join("file");
        fs::write(&file, "").unwrap();

        // Nothing printed, a lone newline, and a blank line inside the list.
        assert_eq!(parse_paths("", &dir), None);
        assert_eq!(parse_paths("\n", &dir), None);
        assert_eq!(parse_paths(&format!(".\n\n.\n"), &dir), None);

        // A file, a missing directory and a NUL are not tab paths.
        assert_eq!(parse_paths(&file.to_string_lossy(), &dir), None);
        assert_eq!(parse_paths(&dir.join("missing").to_string_lossy(), &dir), None);
        assert_eq!(parse_paths(".\0\n", &dir), None);

        fs::remove_dir_all(&dir).unwrap();
    }

    /// Relative output is relative to the directory the command ran in, not to
    /// hire's process cwd.
    #[test]
    fn test_parse_paths_resolves_relative_to_the_command_cwd() {
        let dir = temp_dir("relative");
        fs::create_dir(dir.join("child")).unwrap();

        assert_eq!(
            parse_paths("child\n", &dir),
            Some(vec![dir.join("child")])
        );

        fs::remove_dir_all(&dir).unwrap();
    }
}
