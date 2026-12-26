//! Persistent regex filtering of the browser's primary file list.

use ratatui::widgets::ListState;
use regex::Regex;

use crate::error::AppResult;

use super::{App, FileSaver};

impl<'a> App<'a> {
    /// Set or replace the filter and reload the lists with it applied.
    pub fn filter_files(&mut self, pattern: &str) -> AppResult<()> {
        let regex = Regex::new(pattern)
            .map_err(|err| anyhow::anyhow!("Invalid filter regex: {err}"))?;

        self.filter_regex = Some(regex);
        self.is_filter = true;
        self.update_with_prev_selected(None)?;

        Ok(())
    }

    pub fn clear_filter(&mut self) {
        self.is_filter = false;
        self.filter_regex = None;
    }

    /// Re-apply the filter to a `current_files` list built by a swap instead
    /// of a disk read (moving between directories).
    pub(crate) fn filter_current_files(&mut self) {
        let Some(regex) = self.active_filter() else {
            return
        };

        filter_list(
            &mut self.current_files,
            &mut self.selected_item.current,
            &regex
        );
    }

    pub(super) fn filter_parent_files(&mut self) {
        if !self.root() {
            return
        }

        let Some(regex) = self.active_filter() else {
            return
        };

        filter_list(
            &mut self.parent_files,
            &mut self.selected_item.parent,
            &regex
        );
    }

    fn active_filter(&self) -> Option<Regex> {
        if !self.is_filter {
            return None
        }

        self.filter_regex.clone()
    }
}

fn filter_list(
    files: &mut Vec<FileSaver>,
    selected: &mut ListState,
    regex: &Regex
) {
    let selected_name = selected.selected()
        .and_then(|index| files.get(index))
        .map(|file| file.name.clone());

    files.retain(|file| regex.is_match(&file.name));

    let index = selected_name
        .and_then(|name| files.iter().position(|file| file.name == name))
        .or_else(|| if files.is_empty() { None } else { Some(0) });
    selected.select(index);
}

#[cfg(test)]
mod test {
    use std::{
        fs,
        path::PathBuf,
        time::{SystemTime, UNIX_EPOCH},
    };

    use crate::app::App;

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();

        let dir = std::env::temp_dir().join(format!(
            "hire-filter-{}-{}-{}",
            std::process::id(),
            tag,
            nanos
        ));

        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn test_filter_survives_refreshes_and_replaces_the_pattern() {
        let dir = temp_dir("refresh");
        fs::write(dir.join("alpha.rs"), "a").unwrap();
        fs::write(dir.join("beta.txt"), "b").unwrap();
        fs::write(dir.join("gamma.rs"), "g").unwrap();

        let mut app = App::default();
        app.goto_dir(&dir, Some(false)).unwrap();
        app.selected_item.current.select(Some(1));

        app.filter_files(r"\.rs$").unwrap();

        let names = app.current_files
            .iter()
            .map(|file| file.name.as_str())
            .collect::<Vec<_>>();
        assert_eq!(names, ["alpha.rs", "gamma.rs"]);
        assert_eq!(app.get_file_saver().unwrap().name, "alpha.rs");
        assert!(app.is_filter);
        assert!(app.filter_regex.is_some());

        // A full directory refresh keeps the filter active.
        app.goto_dir(&dir, Some(false)).unwrap();
        let names = app.current_files
            .iter()
            .map(|file| file.name.as_str())
            .collect::<Vec<_>>();
        assert_eq!(names, ["alpha.rs", "gamma.rs"]);
        assert!(app.is_filter);

        app.update_with_prev_selected(None).unwrap();
        assert_eq!(app.current_files.len(), 2);

        // Replacing the pattern reads the full list again instead of filtering
        // the subset which was left by the previous pattern.
        app.filter_files("gamma").unwrap();
        assert_eq!(app.current_files.len(), 1);
        assert_eq!(app.get_file_saver().unwrap().name, "gamma.rs");

        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn test_invalid_filter_regex_keeps_the_active_filter() {
        let dir = temp_dir("invalid");
        fs::write(dir.join("alpha.rs"), "a").unwrap();
        fs::write(dir.join("beta.txt"), "b").unwrap();

        let mut app = App::default();
        app.goto_dir(&dir, Some(false)).unwrap();

        let err = app.filter_files("[").unwrap_err();
        assert!(err.to_string().contains("Invalid filter regex"), "{err}");
        assert!(!app.is_filter);
        assert_eq!(app.current_files.len(), 2);

        app.filter_files(r"\.rs$").unwrap();
        let err = app.filter_files("[").unwrap_err();
        assert!(err.to_string().contains("Invalid filter regex"), "{err}");
        assert!(app.is_filter);
        assert_eq!(app.current_files.len(), 1);

        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn test_root_filter_can_be_empty_and_is_removed_by_clear_filter() {
        let mut app = App::default();
        app.goto_dir("/", Some(false)).unwrap();

        app.filter_files("^hire-no-such-root-entry$").unwrap();
        assert!(app.is_filter);
        assert!(app.parent_files.is_empty());
        assert!(app.current_files.is_empty());
        assert_eq!(app.current_path(), PathBuf::from("/"));

        app.clear_filter();
        assert!(!app.is_filter);
        app.goto_dir("/", Some(false)).unwrap();
        assert!(!app.parent_files.is_empty());
        assert!(!app.is_filter);
    }

    #[test]
    fn test_root_filter_is_reapplied_after_a_refresh() {
        let mut app = App::default();
        app.goto_dir("/", Some(false)).unwrap();

        app.filter_files("^tmp$").unwrap();
        assert_eq!(app.parent_files.len(), 1);
        assert_eq!(app.parent_files[0].name, "tmp");

        app.update_with_prev_selected(None).unwrap();
        assert_eq!(app.parent_files.len(), 1);
        assert_eq!(app.parent_files[0].name, "tmp");
        assert_eq!(app.current_path(), PathBuf::from("/tmp"));
    }
}
