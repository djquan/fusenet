//! The Queue page and its pieces as markup: askama templates over a [`QueueState`]. Every
//! piece has a `base`, what a link of the page starts with, so a client that reached the server
//! through a proxy gets links that work for it.

use askama::Template;

use super::model::{Controls, QueueState, Row, Structure};
use crate::http::ui::Chrome;

#[derive(Template)]
#[template(path = "queue.html")]
pub struct Page<'a> {
    pub chrome: &'a Chrome,
    pub state: &'a QueueState,
    /// The digest of `state`, which the stream's request carries back.
    pub rev: String,
    /// The names of the categories a file may be added to, `*` left out: it is the choice that
    /// asks for none.
    pub categories: Vec<&'a str>,
    /// The most a file may be, which the script checks before it sends one.
    pub upload_cap: u64,
    /// Whether nothing has ever been in the queue or history, so that the page says what to do first.
    pub welcome: bool,
    pub has_indexers: bool,
    pub has_apps: bool,
}

#[derive(Template)]
#[template(path = "queue_list.html")]
struct List<'a> {
    base: &'a str,
    state: &'a QueueState,
}

#[derive(Template)]
#[template(path = "queue_row.html")]
struct RowPiece<'a> {
    base: &'a str,
    row: &'a Row,
    oob: bool,
}

#[derive(Template)]
#[template(path = "queue_controls.html")]
struct ControlsPiece<'a> {
    base: &'a str,
    controls: &'a Controls,
    oob: bool,
}

#[derive(Template)]
#[template(path = "queue_edit.html")]
struct Edit<'a> {
    base: &'a str,
    replace: Vec<&'a Row>,
    append: Vec<&'a Row>,
}

/// A piece of a page, with no whitespace around it, so that it can be swapped in or sent as the
/// data of an event as it is.
fn text(page: &impl Template) -> String {
    crate::http::pages::render(page).trim().to_owned()
}

/// The whole list, to replace the `<ol>`'s content.
pub fn list(base: &str, state: &QueueState) -> String {
    text(&List { base, state })
}

/// One row, to put in place of the old one (`oob`: the element with its id is replaced wherever
/// it is) or to answer the button that changed it.
pub fn row(base: &str, row: &Row, oob: bool) -> String {
    text(&RowPiece { base, row, oob })
}

/// The pause button and the notices.
pub fn controls(base: &str, controls: &Controls, oob: bool) -> String {
    text(&ControlsPiece {
        base,
        controls,
        oob,
    })
}

/// The markup an edit of the list is, or nothing when it is none. The jobs that left and the
/// rows that changed place are no markup: the stream names them in messages of their own, and
/// the script removes and moves the rows.
pub fn edit(base: &str, new: &QueueState, structure: &Structure) -> Option<String> {
    match structure {
        Structure::Same => None,
        Structure::Edit {
            replace, append, ..
        } if replace.is_empty() && append.is_empty() => None,
        Structure::Edit {
            replace, append, ..
        } => Some(text(&Edit {
            base,
            replace: replace.iter().filter_map(|at| new.rows.get(*at)).collect(),
            append: append.iter().filter_map(|at| new.rows.get(*at)).collect(),
        })),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::shapes;
    use crate::domain::{PauseState, Timestamp};
    use crate::http::ui::queue::model::Placement;
    use crate::http::ui::queue::model::{Inputs, build};
    use crate::live::View;
    use std::collections::HashMap;

    const HOSTILE: &str = "<img src=x onerror=alert(1)>\"'&";

    fn state_of(names: &[&str]) -> QueueState {
        let rows: Vec<_> = names
            .iter()
            .enumerate()
            .map(|(n, name)| {
                let mut row = shapes::waiting(u32::try_from(n).unwrap() + 1);
                row.name = (*name).to_owned();
                row.category = crate::domain::CategoryName::new("tv").unwrap();
                row
            })
            .collect();
        build(&Inputs {
            rows: &rows,
            pause: &PauseState::running(),
            now: Timestamp::from_secs(1),
            view: &View::default(),
            engine: true,
            free: 1 << 30,
            limit: None,
            line: None,
            grabs: &HashMap::new(),
            history: 0,
            servers_down: None,
            disk: None,
        })
    }

    fn assert_text(markup: &str) {
        assert!(!markup.contains("<img"), "{markup}");
        assert!(
            markup.contains("&#60;img src=x onerror=alert(1)&#62;&#34;&#39;&#38;"),
            "{markup}"
        );
    }

    #[test]
    fn a_hostile_name_is_text_in_every_piece_that_prints_it() {
        let state = state_of(&[HOSTILE, "Fine"]);
        assert_text(&list("", &state));
        assert_text(&row("", &state.rows[0], false));
        assert_text(&row("", &state.rows[0], true));
        for structure in [
            Structure::Edit {
                delete: vec![],
                replace: vec![0],
                append: vec![],
                place: vec![],
            },
            Structure::Edit {
                delete: vec![],
                replace: vec![],
                append: vec![0, 1],
                place: vec![],
            },
        ] {
            assert_text(&edit("", &state, &structure).unwrap());
        }
    }

    #[test]
    fn a_row_is_an_li_with_its_id_a_native_progress_and_buttons_that_post_under_the_base() {
        let state = state_of(&["Show.S01E01"]);
        let html = row("/fusenet", &state.rows[0], false);
        assert!(html.starts_with("<li class=\"job job--"), "{html}");
        assert!(
            html.ends_with("</li>"),
            "no whitespace around a row: {html:?}"
        );
        assert!(html.contains(&format!("id=\"job-{}\"", state.rows[0].id)));
        assert!(html.contains("<progress max=\"1000\" value=\"0\" data-f=\"bar\" aria-label="));
        assert!(html.contains(&format!(
            "data-post=\"/fusenet/queue/{}/pause\"",
            state.rows[0].id
        )));
        assert!(
            !html.contains("hx-post") && !html.contains("hx-target"),
            "a row has no htmx attribute to set up: {html}"
        );
        assert!(!html.contains(" style=\""), "{html}");
        assert!(
            html.contains("data-menu") && !html.contains("<details"),
            "the menu is the page's one, not the row's: {html}"
        );
        assert!(!html.contains("hx-swap-oob"));
        assert!(row("", &state.rows[0], true).contains("hx-swap-oob=\"true\""));
    }

    #[test]
    fn a_step_with_no_known_end_has_a_bar_with_no_value_and_one_with_an_end_has_it() {
        use crate::http::sab::slot::Status;
        let mut state = state_of(&["A"]);
        state.rows[0].fixed.status = Status::Repairing;
        state.rows[0].live.stage = None;
        let html = row("", &state.rows[0], false);
        assert!(
            html.contains("<progress max=\"1000\" data-f=\"bar\" aria-label=")
                && html.contains(">Repairing<"),
            "{html}"
        );
        state.rows[0].live.stage = Some(450);
        let html = row("", &state.rows[0], false);
        assert!(html.contains("value=\"450\""), "{html}");
        assert!(html.contains(">45.0%<"), "{html}");
        state.rows[0].fixed.status = Status::Running;
        assert!(row("", &state.rows[0], false).contains(">Running script<"));
    }

    #[test]
    fn a_list_has_no_whitespace_between_its_rows_so_an_empty_one_is_empty() {
        let state = state_of(&["A", "B"]);
        let html = list("", &state);
        assert!(
            html.starts_with("<ol id=\"queue\" hx-swap-oob=\"innerHTML\"><li"),
            "{html}"
        );
        assert!(html.contains("</li><li"), "{html}");
        assert_eq!(
            list("", &state_of(&[])),
            "<ol id=\"queue\" hx-swap-oob=\"innerHTML\"></ol>"
        );
    }

    #[test]
    fn an_edit_replaces_in_place_and_appends_inside_the_list_and_says_nothing_of_what_left() {
        let state = state_of(&["A", "B", "C"]);
        let gone = shapes::nzo(9);
        let markup = edit(
            "",
            &state,
            &Structure::Edit {
                delete: vec![gone.clone()],
                replace: vec![1],
                append: vec![2],
                place: vec![],
            },
        )
        .unwrap();
        assert!(markup.starts_with("<li class=\"job"), "{markup}");
        assert!(
            !markup.contains(gone.as_str()),
            "the ids that left are not markup: {markup}"
        );
        assert!(markup.contains("hx-swap-oob=\"true\""));
        assert!(markup.ends_with("</li></div>"));
        assert!(markup.contains("<div hx-swap-oob=\"beforeend:#queue\"><li class=\"job"));
        assert_eq!(edit("", &state, &Structure::Same), None);
        let only_deletes = Structure::Edit {
            delete: vec![gone],
            replace: vec![],
            append: vec![],
            place: vec![],
        };
        assert_eq!(edit("", &state, &only_deletes), None, "nothing to swap");
        let only_places = Structure::Edit {
            delete: vec![],
            replace: vec![],
            append: vec![],
            place: vec![Placement {
                id: state.rows[2].id.clone(),
                after: None,
            }],
        };
        assert_eq!(
            edit("", &state, &only_places),
            None,
            "a row that changed place is no markup"
        );
    }

    #[test]
    fn the_controls_offer_pause_or_resume_and_say_what_holds_the_queue() {
        let mut state = state_of(&["A"]);
        let running = controls("", &state.controls, false);
        assert!(
            running.contains(">Pause<") && !running.contains("Resume"),
            "{running}"
        );
        assert!(running.contains("id=\"queue-controls\"") && !running.contains("hx-swap-oob"));
        state.controls.paused = true;
        state.controls.minutes_left = Some(15);
        let paused = controls("", &state.controls, true);
        assert!(
            paused.contains(">Resume<") && paused.contains("Paused, 15 minutes left"),
            "{paused}"
        );
        assert!(paused.contains("hx-swap-oob=\"true\""));
        state.controls.engine = false;
        assert!(controls("", &state.controls, false).contains("no news server"));
        use crate::domain::HoldKind;
        use crate::http::ui::queue::model::Held;
        state.controls.engine = true;
        state.controls.holds = vec![
            Held {
                kind: HoldKind::Servers,
                jobs: 2,
            },
            Held {
                kind: HoldKind::Disk,
                jobs: 1,
            },
            Held {
                kind: HoldKind::Busy,
                jobs: 1,
            },
        ];
        let held = controls("/prefix", &state.controls, true);
        assert!(held.contains("/prefix/settings/servers"));
        assert!(held.contains("/prefix/settings/downloads#d-download_free"));
        assert!(held.contains("1 held: the work folder is in use.</p>"));
    }
}
