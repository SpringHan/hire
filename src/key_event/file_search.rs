//! The incremental file-name search and the cursor moves over its matches.

use std::thread;

use anyhow::bail;

use crate::{
    error::AppResult,
    key_event::Goto,
    app::FileSaver,
    utils::{search_indexes, Block, LatestSlot},
};

use super::App;

#[derive(Default)]
pub struct FileSearcher {
    searched_idx: Vec<usize>,
    requests: Option<LatestSlot<(String, bool, Vec<FileSaver>)>>
}

impl FileSearcher {
    pub fn update_idx(&mut self, idx_set: Vec<usize>) {
        self.searched_idx = idx_set;
    }
}

impl<'a> App<'a> {
    pub fn init_search_channel(&mut self) -> LatestSlot<Vec<usize>> {
        let requests: LatestSlot<(String, bool, Vec<FileSaver>)> =
            LatestSlot::new();
        let results: LatestSlot<Vec<usize>> = LatestSlot::new();
        let worker_requests = requests.clone();
        let worker_results = results.clone();

        thread::spawn(move || {
            while let Some((name, exactly, files)) = worker_requests.take() {
                let indexes = search_indexes(
                    &name,
                    files.iter().map(|file| file.name.as_str()),
                    exactly
                );

                if !worker_results.set(indexes) {
                    break
                }
            }
        });

        self.file_searcher.requests = Some(requests);

        results
    }

    pub fn file_search_sync(
        &mut self,
        name: String,
        exactly: bool
    ) -> AppResult<()>
    {
        if !exactly {
            self.command_history.push(format!("/{}", name.clone()));
        }

        let current_files = self.get_directory_mut().0;
        let indexes = search_indexes(
            &name,
            current_files.iter().map(|file| file.name.as_str()),
            exactly
        );

        if !indexes.is_empty() {
            self.file_searcher.update_idx(indexes);
            self.next_candidate()?;
        }

        Ok(())
    }

    pub fn file_search(&mut self, name: String, exactly: bool) -> anyhow::Result<()> {
        // Only an internal jump passes `exactly`; the command line cannot.
        if !exactly {
            self.command_history.push(format!("/{}", name.clone()));
        }

        let current_files = self.get_directory_mut().0.to_owned();
        if let Some(ref requests) = self.file_searcher.requests {
            if !requests.set((name, exactly, current_files)) {
                bail!("The file search worker is gone")
            }

            return Ok(())
        }

        bail!("The file search worker is not running")
    }

    pub fn prev_candidate(&mut self) -> AppResult<()> {
        self.move_candidate(false)?;

        Ok(())
    }

    pub fn next_candidate(&mut self) -> AppResult<()> {
        self.move_candidate(true)?;

        Ok(())
    }

    /// Move the cursor to the next or previous match; the search does not wrap.
    fn move_candidate(&mut self,
                      next: bool
    ) -> AppResult<()>
    {
        use crate::key_event::move_cursor;

        let candidates = &self.file_searcher.searched_idx;

        let in_root = if let Block::Browser(true) = self.selected_block {
            true
        } else {
            false
        };

        let current_idx = if in_root {
            self.selected_item.parent.selected().unwrap()
        } else {
            self.selected_item.current.selected().unwrap()
        };

        let target = if next {
            get_search_index(candidates.iter(), current_idx, true)
        } else {
            get_search_index(candidates.iter().rev(), current_idx, false)
        };

        if let Some(idx) = target {
            move_cursor(self, Goto::Index(idx), in_root)?;
        }

        Ok(())
    }
    
    pub fn clean_search_idx(&mut self) {
        self.file_searcher.searched_idx.clear();
    }
}

impl Drop for FileSearcher {
    fn drop(&mut self) {
        if let Some(requests) = &self.requests {
            requests.close();
        }
    }
}

#[inline]
fn get_search_index<'a, T>(iter: T,
                           current: usize,
                           next: bool
) -> Option<usize>
where T: Iterator<Item = &'a usize>
{
    let mut get_current_idx = false;

    for i in iter {
        if get_current_idx {
            return Some(*i)
        }

        if !next && *i < current {
            return Some(*i)
        }

        if next && *i > current {
            return Some(*i)
        }

        if *i == current {
            get_current_idx = true;
            continue;
        }
    }

    None
}
