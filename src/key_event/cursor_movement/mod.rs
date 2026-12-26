//! Cursor movement between the panes of the browser and between its items.

mod types;

use std::mem::swap;
use std::ops::Range;

use ratatui::DefaultTerminal;
use ratatui::widgets::ListState;

use crate::{
    utils::{get_window_height, Direction, MarkedFiles, Block},
    error::AppResult,
    option_get,
    rt_error,
    app::App,
};

pub use types::*;

pub fn directory_movement(
    direction: Direction,
    app: &mut App,
    terminal: &mut DefaultTerminal,
    in_root: bool
) -> AppResult<()>
{
    match direction {
        Direction::Left => {
            if in_root {
                return Ok(())
            }

            let parent_dir = app.path.parent().unwrap().to_path_buf();
            app.path = parent_dir;

            if app.path.to_str() == Some("/") {
                app.selected_block = Block::Browser(true);
                if app.is_filter {
                    app.goto_dir("/", Some(app.hide_files))?;
                }
                return Ok(())
            }

            // TODO(low priority): rotating the three lists by swapping them
            // is hard to follow; a rotation helper would say it plainly.
            swap(&mut app.child_files, &mut app.current_files);
            swap(&mut app.current_files, &mut app.parent_files);

            let selected_item = &mut app.selected_item;

            swap(&mut selected_item.child, &mut selected_item.current);
            swap(&mut selected_item.current, &mut selected_item.parent);

            selected_item.parent_select(None);
            app.init_parent_files()?;
            app.refresh_parent_item();
            app.filter_current_files();

            if app.file_content.is_some() {
                app.reset_preview();
                app.clean_search_idx();
            }
        },

        Direction::Right => {
            let mut current_empty = false;

            if in_root {
                let Some(selected_file) = app.get_file_saver() else {
                    return Ok(())
                };
                if !selected_file.is_dir {
                    super::shell::open_file_in_shell(
                        app,
                        terminal,
                        app.current_path().join(&selected_file.name),
                        false
                    )?;

                    return Ok(())
                }

                if selected_file.cannot_read {
                    return Ok(())
                }

                app.path = app.path.join(&selected_file.name);
                app.selected_block = Block::Browser(false);
            } else {
                let selected_file = app.get_file_saver();
                if let None = selected_file {
                    return Ok(())
                }

                let selected_file = selected_file.unwrap();

                if !selected_file.is_dir {
                    super::shell::open_file_in_shell(
                        app,
                        terminal,
                        app.current_path().join(&selected_file.name),
                        false
                    )?;
                    return Ok(())
                }
                
                if selected_file.cannot_read {
                    return Ok(())
                }

                app.path = app.path.join(selected_file.name.to_owned());
                app.parent_files = Vec::new();
                swap(&mut app.parent_files, &mut app.current_files);
                swap(&mut app.current_files, &mut app.child_files);

                let selected_item = &mut app.selected_item;
                swap(&mut selected_item.parent, &mut selected_item.current);
                selected_item.current_select(selected_item.child_selected());
                app.filter_current_files();
                if app.current_files.is_empty() {
                    current_empty = true;
                }
            }
            if !current_empty {
                app.init_child_files()?;
            }
            app.refresh_select_item();
            app.clean_search_idx();
        },

        Direction::Up => {
            move_cursor(app, Goto::Up, in_root)?;
        },

        Direction::Down => {
            move_cursor(app, Goto::Down, in_root)?;
        },
    }

    Ok(())
}

pub fn move_cursor(
    app: &mut App,
    mut goto: Goto,
    in_root: bool
) -> AppResult<()>
{
    let selected_item = if in_root {
        &mut app.selected_item.parent
    } else {
        if app.current_files.is_empty() {
            return Ok(())
        }

        &mut app.selected_item.current
    };

    if selected_item.selected().is_none() {
        return Ok(())
    }

    if let Goto::Index(ref mut idx) = goto {
        let file_length = if in_root {
            app.parent_files.len()
        } else {
            app.current_files.len()
        };

        if *idx >= file_length {
            *idx = file_length - 1;
        }
    }

    let expand_range = move_cursor_core(
        goto,
        selected_item,
        if in_root {
            app.parent_files.len()
        } else {
            app.current_files.len()
        },
        app.mark_expand
    );

    if let Some(range) = expand_range {
        let entry = app.marked_files.entry(app.path.to_owned())
            .or_insert(MarkedFiles::default());
        let current_files = if in_root {
            &app.parent_files
        } else {
            &app.current_files
        };

        for i in range {
            let file = &current_files[i];
            entry.files.insert(file.name.to_owned(), file.is_dir);
        }
    }

    if in_root {
        let current_file = app.get_file_saver().unwrap();

        if current_file.is_dir {
            app.init_current_files()?;
            app.selected_item.current_select(Some(0));
            if app.file_content.is_some() {
                app.reset_preview();
            }
        } else {
            app.set_file_content()?;
        }
        return Ok(())
    }
    
    app.init_child_files()?;
    app.refresh_select_item();

    Ok(())
}

/// Move the cursor and return the range of items to mark when `mark_expand`
/// is on.
pub fn move_cursor_core(
    direction: Goto,
    selected_item: &mut ListState,
    item_length: usize,
    mark_expand: bool,
) -> Option<Range<usize>> {
    let origin_index = selected_item.selected().unwrap();
    let mut expand_range: Option<Range<usize>> = None;

    match direction {
        Goto::Up => {
            if origin_index > 0 {
                selected_item.select(Some(origin_index - 1));

                if mark_expand {
                    expand_range = Some(Range {
                        start: origin_index - 1,
                        end: origin_index + 1
                    });
                }
            }
        },

        Goto::Down => {
            if origin_index < item_length - 1 {
                selected_item.select(Some(origin_index + 1));

                if mark_expand {
                    expand_range = Some(Range {
                        start: origin_index,
                        end: origin_index + 2
                    });
                }
            }
        },

        Goto::ScrollUp => {
            let wind_height = get_window_height() as usize;
            let after_scroll: usize;

            if origin_index < wind_height {
                after_scroll = 0;
                selected_item.select_first();

            } else {
                after_scroll = origin_index - wind_height;
                selected_item.select(Some(after_scroll));
                *selected_item.offset_mut() = after_scroll.saturating_sub(wind_height);
            }

            if mark_expand && after_scroll != origin_index {
                expand_range = Some(Range {
                    start: 0,
                    end: origin_index + 1
                });
            }
        },

        Goto::ScrollDown => {
            let wind_height = get_window_height() as usize;
            let after_scroll = origin_index.saturating_add(wind_height);

            if after_scroll >= item_length ||
                after_scroll + wind_height > item_length
            {
                selected_item.select(Some(item_length - 1));
                *selected_item.offset_mut() = item_length.saturating_sub(wind_height);
            } else {
                selected_item.select(Some(after_scroll));
                *selected_item.offset_mut() = after_scroll;
            }

            if mark_expand && after_scroll != origin_index {
                expand_range = Some(Range {
                    start: origin_index,
                    end: after_scroll + 1
                });
            }
        },

        Goto::Index(idx) => {
            selected_item.select(Some(idx));

            if mark_expand && idx != origin_index {
                let (start, end): (usize, usize);
                if idx > origin_index {
                    start = origin_index;
                    end = idx + 1;
                } else {
                    start = idx;
                    end = origin_index + 1;
                }

                expand_range = Some(Range { start, end });
            }
        }
    }

    expand_range
}

/// Jump to the item at the index the user typed.
pub fn jump_to_index(app: &mut App) -> AppResult<bool> {
    let current_state = if app.root() {
        &app.selected_item.parent
    } else {
        &app.selected_item.current
    };

    let current_len = if app.edit_mode.enabled {
        app.edit_mode.len()
    } else {
        if app.root() {
            app.parent_files.len()
        } else {
            app.current_files.len()
        }   
    };

    if current_state.selected().is_none() {
        app.navi_index.reset();
        rt_error!("Cannot get current selected index")
    }

    if current_len == 0 {
        app.navi_index.reset();
        rt_error!("There's no item can be selected")
    }

    let index = option_get!(
        app.navi_index.index(),
        "You have not input the index"
    );
    let mut after_move = current_state.offset() + index;

    if after_move >= current_len {
        after_move = current_len - 1;
    }

    if app.edit_mode.enabled {
        super::edit::item_navigation(app, Goto::Index(after_move))?;
    } else {
        move_cursor(app, Goto::Index(after_move), app.root())?;
    }

    app.navi_index.reset();

    Ok(true)
}
