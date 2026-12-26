//! File operations run by the command line (rename, create, symlink).

use std::fs;
use std::path::{PathBuf, Path};

use crate::App;
use crate::rt_error;
use crate::app::{sort, FileSaver};
use crate::error::{AppResult, AppError, ErrorType};

pub fn rename_file(
    path: PathBuf,
    app: &mut App,
    new_name: String
) -> AppResult<()>
{
    let hide_files = app.hide_files;
    let file = app.get_file_saver_mut();
    if let None = file {
        return Err(ErrorType::NoSelected.pack());
    }

    let file = file.unwrap();

    if file.cannot_read || file.read_only() {
        rt_error!("Permission denied")
    }

    if file_exists(path.join(new_name.to_owned()))? {
        rt_error!("{new_name} already exists")
    }

    let origin_file = path.join(&file.name);
    let new_file = path.join(&new_name);
    fs::rename(origin_file, &new_file)?;
    file.name = new_name.to_owned();

    if new_name.starts_with(".") && hide_files {
        app.hide_or_show(Some(new_name))?;
        return Ok(())
    }

    let metadata = fs::metadata(new_file)?;
    file.set_modified(metadata.modified().unwrap());

    let (directory, index) = app.get_directory_mut();
    let mut new_files = directory.to_owned();
    sort(&mut new_files);
    let new_index = new_files
        .iter()
        .position(|x| x.name == new_name)
        .unwrap();
    *directory = new_files;
    index.select(Some(new_index));

    Ok(())
}

pub fn create_file<'a, I>(
    app: &mut App,
    files: I,
    is_dir: bool
) -> AppResult<()>
where I: Iterator<Item = &'a str>
{
    let path = app.current_path();
    let mut errors = AppError::new();

    let mut new_files: Vec<FileSaver> = Vec::new();
    let mut to_show_hidden_files = false;

    for file in files {
        let mut file = file.trim_start().to_owned();
        if file_exists(path.join(&file))? {
            file.push_str(".new");
        }

        if is_dir {
            match fs::create_dir(path.join(&file)) {
                Err(err) => {
                    errors.add_error(err);
                },
                Ok(_) => new_files.push(FileSaver::new(
                    file.to_owned(),
                    path.join(&file),
                    None
                ))
            }
        } else {
            let file_create = fs::File::create(
                path.join(&file)
            );
            match file_create {
                Ok(file_create) => {
                    new_files.push(FileSaver::new(
                        file.to_owned(),
                        path.join(&file),
                        Some(file_create.metadata())
                    ));
                },
                Err(err) => {
                    errors.add_error(err);
                }
            }
        }

        if !to_show_hidden_files && file.starts_with(".") && app.hide_files {
            to_show_hidden_files = true;
        }
    }

    // With several comma-separated names, the last one is the newest item and
    // the cursor should land there.
    let selected_name = new_files.last().map(|file| file.name.to_owned());
    let in_root_subdir = app.root() && path != app.path;

    if in_root_subdir {
        // At the root, `get_directory_mut` returns the `/` listing, while the
        // entries created in the selected `/` entry live in the current column.
        if to_show_hidden_files {
            app.hide_or_show(None)?;
        } else {
            app.init_current_files()?;
        }

        if let Some(name) = selected_name {
            if let Some(index) = app.current_files
                .iter()
                .position(|file| file.name == name)
            {
                app.selected_item.current_select(Some(index));
            }
        }
    } else if to_show_hidden_files {
        // The target name makes the refreshed list select the new hidden file
        // instead of keeping the pre-creation selection.
        app.hide_or_show(selected_name)?;
    } else {
        app.update_with_prev_selected(selected_name)?;
    }

    if !errors.is_empty() {
        return Err(errors)
    }

    Ok(())
}

pub fn create_symlink<I, P>(app: &mut App, files: I) -> AppResult<()>
where
    I: Iterator<Item = (P, P)>,
    P: AsRef<Path>
{
    use std::os::unix::fs::symlink;

    let mut errors = AppError::new();
    let mut to_show_hidden_files = false;

    for (file, target) in files {
        match symlink(&file, &target) {
            Err(err) => {
                errors.add_error(err);
            },
            _ => {
                if !to_show_hidden_files
                    && target.as_ref().file_name().unwrap().to_string_lossy().starts_with(".")
                    && app.hide_files
                {
                    to_show_hidden_files = true;
                }
            }
        }
    }
    if to_show_hidden_files {
        app.hide_or_show(None)?;
    } else {
        app.partly_update_block()?;
    }

    if !errors.is_empty() {
        return Err(errors);
    }

    Ok(())
}

pub fn file_exists(file: PathBuf) -> std::io::Result<bool> {
    match fs::metadata(file) {
        Ok(_) => Ok(true),
        Err(err) => {
            if err.kind() == std::io::ErrorKind::NotFound {
                return Ok(false)
            }

            Err(err)
        }
    }
}

#[cfg(test)]
mod test {
    use std::{
        fs,
        path::PathBuf,
        time::{SystemTime, UNIX_EPOCH},
    };

    use crate::app::App;

    use super::create_file;

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();

        let dir = std::env::temp_dir().join(format!(
            "hire-cmds-{}-{}-{}",
            std::process::id(),
            tag,
            nanos
        ));

        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn test_created_file_and_directory_are_selected() {
        let dir = temp_dir("create");
        fs::write(dir.join("a.txt"), "a").unwrap();

        let mut app = App::default();
        app.goto_dir(&dir, Some(false)).unwrap();

        // The last name is selected when a command creates several entries.
        create_file(
            &mut app,
            ["c.txt", "b.txt"].into_iter(),
            false
        ).unwrap();
        assert_eq!(app.get_file_saver().unwrap().name, "b.txt");

        // An existing name is created with `.new`, and that is the item shown.
        create_file(&mut app, ["a.txt"].into_iter(), false).unwrap();
        assert_eq!(app.get_file_saver().unwrap().name, "a.txt.new");

        create_file(&mut app, ["newdir"].into_iter(), true).unwrap();
        assert_eq!(app.get_file_saver().unwrap().name, "newdir");

        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn test_created_hidden_file_is_selected_after_it_is_shown() {
        let dir = temp_dir("hidden");
        fs::write(dir.join("visible"), "v").unwrap();

        let mut app = App::default();
        app.goto_dir(&dir, Some(true)).unwrap();

        create_file(&mut app, [".hidden"].into_iter(), false).unwrap();

        assert!(!app.hide_files);
        assert_eq!(app.get_file_saver().unwrap().name, ".hidden");

        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn test_creation_in_root_subdirectory_selects_the_current_entry() {
        let name = format!(
            "hire-cmds-{}-root-file-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let file = PathBuf::from("/tmp").join(&name);

        let mut app = App::default();
        app.goto_dir("/", Some(false)).unwrap();

        let index = app.parent_files
            .iter()
            .position(|file| file.name == "tmp")
            .unwrap();
        app.selected_item.parent_select(Some(index));
        app.init_current_files().unwrap();

        create_file(&mut app, [name.as_str()].into_iter(), false).unwrap();

        let selected = app.selected_item.current_selected().unwrap();
        assert_eq!(app.current_files[selected].name, name);
        assert!(
            !app.parent_files.iter().any(|file| file.name == name),
            "the / listing must not receive the entry of its subdirectory"
        );

        fs::remove_file(file).unwrap();
    }

}
