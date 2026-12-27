//! Show the full path, output the selection and jump to the temp file.

use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use ratatui::DefaultTerminal;

use crate::rt_error;
use crate::utils::CmdContent;
use crate::config::{Config, ConfigValue};
use crate::error::{AppResult, ErrorType};

use super::App;
use super::shell::execute_command;
use super::switch::{MenuPresentation, SwitchCase, SwitchCaseData};

pub fn print_full_path(app: &mut App) {
    let file_name = if let Some(file_saver) = app.get_file_saver() {
        file_saver.name.to_owned()
    } else {
        String::new()
    };

    let mut full_path: String = app.path.to_string_lossy().into();

    full_path = if full_path == "/" {
        format!("/{}", file_name)
    } else {
        format!("{}/{}", full_path, file_name)
    };

    SwitchCase::new(
        app,
        |_, _,_| Ok(true),
        MenuPresentation::Dialog,
        "Full Path",
        CmdContent::String(full_path),
        SwitchCaseData::None
    )
}

pub fn output_path(
    app: &mut App,
    terminal: &mut DefaultTerminal,
    file_out: bool
) -> AppResult<()> {
    let outputs = output_path_values(app, file_out)?;
    pass_output(app, terminal, &outputs)
}

fn output_path_values(app: &App, file_out: bool) -> AppResult<Vec<PathBuf>> {
    if !app.marked_files.is_empty() {
        return Ok(app.marked_file_paths())
    }

    if file_out {
        if let Some(file) = app.get_file_saver() {
            Ok(vec![app.current_path().join(&file.name)])
        } else {
            Err(ErrorType::NoSelected.pack())
        }
    } else {
        Ok(vec![app.current_path()])
    }
}

/// Hand `outputs` to the GUI command or to the output file.
///
/// The GUI command receives each target as its own argument; the output file
/// stores them joined by spaces.
///
/// This is separate from [`output_path`] so exporting the marked files can
/// pass its list file without the marked-file override replacing it.
fn pass_output(
    app: &mut App,
    terminal: &mut DefaultTerminal,
    outputs: &[PathBuf]
) -> AppResult<()> {

    if let ConfigValue::String(gui_cmd) = Config::get_value(
        &app.config,
        "gui_file_open_cmd"
    ) {
        if !gui_cmd.is_empty() {
            // The GUI command inherits hire's alternate screen; keep it out of
            // the enhanced keyboard mode.
            let gui_cmd = gui_cmd.to_string();
            let enhanced = app.keyboard_enhanced;
            app.set_keyboard_enhancement(false)?;

            let result = execute_command(terminal, &gui_cmd, outputs);

            app.set_keyboard_enhancement(enhanced)?;
            result?;

            if app.quit_after_output {
                app.quit_now = true;
            }

            return Ok(())
        }
    }

    let mut file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(&app.temp_file)?;

    let output = outputs.iter()
        .map(|path| path.to_string_lossy())
        .collect::<Vec<_>>()
        .join(" ");
    file.write(output.as_bytes())?;

    if app.quit_after_output {
        app.quit_now = true;
    }

    Ok(())
}

/// Write the marked paths, one per line, to a temporary file under `/tmp` and
/// pass that file through the output path.
pub fn export_marked_files(
    app: &mut App,
    terminal: &mut DefaultTerminal
) -> AppResult<()> {
    let Some(path) = export_marked_file(app)? else {
        return Ok(())
    };

    pass_output(app, terminal, &[path])
}

fn export_marked_file(app: &App) -> AppResult<Option<PathBuf>> {
    if app.marked_files.is_empty() {
        return Ok(None)
    }

    // The path is required to be under `/tmp`, even if `TMPDIR` points
    // elsewhere. The timestamp keeps repeated exports from overwriting a file
    // another process may still be reading.
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let path = PathBuf::from("/tmp").join(format!(
        "hire-marked-files-{}-{}.txt",
        std::process::id(),
        nanos
    ));

    // The list can contain private file names, so keep it readable only by
    // the user who created it.
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)?;

    for marked in app.marked_file_paths() {
        writeln!(file, "{}", marked.to_string_lossy())?;
    }

    Ok(Some(path))
}

pub fn jump_to_temp_file(app: &mut App) -> AppResult<()> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&app.temp_file);

    if let Err(err) = file {
        if let std::io::ErrorKind::NotFound = err.kind() {
            rt_error!("The temp file is not exists!")
        } else {
            return Err(err.into())
        }
    }

    let mut file = file.unwrap();
    let mut target_path = String::new();
    file.read_to_string(&mut target_path)?;
    file.set_len(0)?;

    if target_path.trim().is_empty() {
        return Ok(())
    }

    // Paths copied from a shell often keep a trailing separator (`/home/`).
    // The title and `print_full_path` render `<path>/<file>`, so store the
    // path without one; a lone "/" (or "///") is still the root.
    let target_path = normalize_target(&target_path);

    app.record_path_history();
    app.goto_dir(target_path, None)?;
    Ok(())
}

fn normalize_target(target: &str) -> &str {
    let target = target.trim().trim_end_matches('/');

    if target.is_empty() {
        "/"
    } else {
        target
    }
}

#[cfg(test)]
mod test {
    use std::{
        fs,
        path::PathBuf,
        time::{SystemTime, UNIX_EPOCH},
    };

    use super::*;
    use crate::app::FileSaver;
    use crate::utils::MarkedFiles;

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();

        let dir = std::env::temp_dir().join(format!(
            "hire-jump-{}-{}-{}",
            std::process::id(),
            tag,
            nanos
        ));

        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn test_normalize_target() {
        assert_eq!(normalize_target("/home/"), "/home");
        assert_eq!(normalize_target("/home///"), "/home");
        assert_eq!(normalize_target("/"), "/");
        assert_eq!(normalize_target("///"), "/");
        assert_eq!(normalize_target("relative/"), "relative");
        assert_eq!(normalize_target("  /home/ \n"), "/home");
    }

    #[test]
    fn test_jump_to_temp_file_strips_trailing_separators() {
        let dir = temp_dir("trailing");
        let temp = dir.join("hire.tmp");
        fs::write(&temp, format!("{}///\n", dir.to_string_lossy())).unwrap();

        let mut app = App {
            temp_file: temp.to_string_lossy().into_owned(),
            ..Default::default()
        };

        jump_to_temp_file(&mut app).unwrap();

        assert_eq!(app.path.to_string_lossy(), dir.to_string_lossy());
        // The target is consumed, so a second jump finds nothing.
        assert_eq!(fs::read_to_string(&temp).unwrap(), "");
    }

    fn app_with_marked_files() -> App<'static> {
        let mut app = App {
            path: PathBuf::from("/home/spring"),
            ..Default::default()
        };
        let mut home = MarkedFiles::default();
        home.files.insert(String::from("b.txt"), false);
        home.files.insert(String::from("a.txt"), false);
        let mut tmp = MarkedFiles::default();
        tmp.files.insert(String::from("c.txt"), false);

        app.marked_files.insert(PathBuf::from("/home/spring"), home);
        app.marked_files.insert(PathBuf::from("/tmp"), tmp);
        app
    }

    #[test]
    fn test_output_path_uses_all_marked_paths() {
        let app = app_with_marked_files();
        let expected = vec![
            PathBuf::from("/home/spring/a.txt"),
            PathBuf::from("/home/spring/b.txt"),
            PathBuf::from("/tmp/c.txt"),
        ];

        // `file_out` only selects the unmarked fallback, so both values give
        // the same separate targets while files are marked.
        assert_eq!(output_path_values(&app, true).unwrap(), expected);
        assert_eq!(output_path_values(&app, false).unwrap(), expected);
    }

    #[test]
    fn test_output_path_without_marks_uses_selection_or_directory() {
        let mut app = App {
            path: PathBuf::from("/home/spring"),
            ..Default::default()
        };
        let mut file = FileSaver::default();
        file.name = String::from("a.txt");
        app.current_files = vec![file];
        app.selected_item.current.select(Some(0));

        assert_eq!(
            output_path_values(&app, true).unwrap(),
            vec![PathBuf::from("/home/spring/a.txt")]
        );
        assert_eq!(
            output_path_values(&app, false).unwrap(),
            vec![PathBuf::from("/home/spring")]
        );
    }

    #[test]
    fn test_export_marked_files_writes_newline_list() {
        let app = app_with_marked_files();
        let path = export_marked_file(&app).unwrap().unwrap();

        assert!(path.starts_with("/tmp"));
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "/home/spring/a.txt\n/home/spring/b.txt\n/tmp/c.txt\n"
        );

        fs::remove_file(path).unwrap();
    }

    #[test]
    fn test_export_marked_files_does_nothing_when_empty() {
        let app = App::default();
        assert!(export_marked_file(&app).unwrap().is_none());
    }
}
