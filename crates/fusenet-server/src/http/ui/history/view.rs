//! The History page as markup: an askama template over a [`Listing`]. Every value is printed by
//! askama and so escaped: a job's name, its source and its failure message come from outside.

use askama::Template;
use fusenet_config::Category;

use super::model::{Filter, Listing};
use crate::domain::{CategoryName, NzoId};
use crate::http::ui::{Chrome, fmt};
use crate::store::Counted;

/// One entry of the category menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CategoryOption {
    pub name: String,
    pub label: String,
    pub selected: bool,
}

#[derive(Template)]
#[template(path = "history.html")]
pub struct Page<'a> {
    pub chrome: &'a Chrome,
    pub filter: &'a Filter,
    pub listing: &'a Listing,
    pub open: Option<&'a str>,
    /// The number of times history had changed when the list was read: the stream's start.
    pub counter: u64,
    /// The address of this page of the list, which a `history` event fetches again.
    pub refresh: String,
    pub previous: Option<String>,
    pub next: Option<String>,
    pub categories: Vec<CategoryOption>,
    /// What can be done to every job of the list at once.
    pub acts: Vec<Act>,
    /// How many jobs the archive holds.
    pub archived_total: u64,
    /// What the servers sent today, this week and this month, as sizes.
    pub sizes: Option<[String; 3]>,
}

/// What each bulk act would take of a list.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    pub retryable: Counted,
    pub failed: Counted,
    pub completed: Counted,
}

/// A button that does one thing to every job it counts, on every page of the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Act {
    pub kind: &'static str,
    pub label: String,
    pub question: String,
    /// The word of the question's yes.
    pub verb: &'static str,
    /// What the button says while it is at work.
    pub busy: &'static str,
    /// Where it posts: the filters of the list, and the jobs that were counted.
    pub href: String,
    /// Whether it takes something away, which the question's yes shows.
    pub destroys: bool,
}

/// `1 job`, `12 jobs`.
pub fn jobs(count: u64) -> String {
    format!("{count} job{}", if count == 1 { "" } else { "s" })
}

/// `1 failed job`, `12 failed jobs`.
pub fn counted(count: u64, which: &str) -> String {
    format!("{count} {which} job{}", if count == 1 { "" } else { "s" })
}

/// The bulk acts of the list `filter` asks for, each with the number of jobs it takes. One that
/// takes none is not there.
pub fn acts(filter: &Filter, base: &str, counts: &Counts) -> Vec<Act> {
    let all = |count: Counted, which: &str| match count.jobs {
        1 => format!("the {which} job"),
        n if filter.narrows() => format!("the {n} {which} jobs found"),
        n => format!("all {n} {which} jobs"),
    };
    let locked = counts.failed.jobs.saturating_sub(counts.retryable.jobs);
    let retry = Act {
        kind: "retry",
        label: format!("Retry all failed ({})…", counts.retryable.jobs),
        question: match locked {
            0 => format!("Retry {}?", all(counts.retryable, "failed")),
            1 => format!(
                "Retry {}? 1 more needs a password.",
                counted(counts.retryable.jobs, "failed")
            ),
            more => format!(
                "Retry {}? {more} more need a password.",
                counted(counts.retryable.jobs, "failed")
            ),
        },
        verb: "Retry",
        busy: "Retrying…",
        href: filter.bulk_href(base, "retry", counts.retryable),
        destroys: false,
    };
    let left = if counts.failed.jobs == 1 {
        "it"
    } else {
        "they"
    };
    let failed = Act {
        kind: "failed",
        label: format!("Delete all failed ({})…", counts.failed.jobs),
        question: format!(
            "Delete {} and what {left} left in the work folder?",
            all(counts.failed, "failed")
        ),
        verb: "Delete",
        busy: "Deleting…",
        href: filter.bulk_href(base, "failed", counts.failed),
        destroys: true,
    };
    let stay = if counts.completed.jobs == 1 {
        "Its"
    } else {
        "Their"
    };
    let completed = Act {
        kind: "completed",
        label: format!("Remove completed ({})…", counts.completed.jobs),
        question: format!(
            "Remove {} from history? {stay} files stay.",
            all(counts.completed, "completed")
        ),
        verb: "Remove",
        busy: "Removing…",
        href: filter.bulk_href(base, "completed", counts.completed),
        destroys: true,
    };
    [
        (counts.retryable, retry),
        (counts.failed, failed),
        (counts.completed, completed),
    ]
    .into_iter()
    .filter(|(count, _)| count.jobs > 0)
    .map(|(_, act)| act)
    .collect()
}

/// One choice of how many rows a page holds.
pub struct SizeChoice {
    pub size: u32,
    pub href: String,
    pub current: bool,
}

/// What a Retry answers with, besides taking the row away: a line in the list's own place that
/// says where the job went, until the new job ends.
#[derive(Template)]
#[template(path = "history_retrying.html")]
pub struct Retrying<'a> {
    pub id: &'a NzoId,
    /// The id of the job the retry made.
    pub new: &'a NzoId,
    pub base: &'a str,
    pub name: &'a str,
}

impl Retrying<'_> {
    /// The name as markup that may break after each `.`, `_` and `-`.
    fn name_breaks(&self) -> fmt::NameBreaks<'_> {
        fmt::name_breaks(self.name)
    }
}

impl Page<'_> {
    pub fn expanded(&self, id: &NzoId) -> bool {
        self.open == Some(id.as_str())
    }

    /// Where the History tab goes, and where the Archive tab does.
    pub fn history_href(&self) -> String {
        Filter {
            archived: false,
            page: 1,
            ..self.filter.clone()
        }
        .href(&self.chrome.base, 1)
    }

    pub fn archive_href(&self) -> String {
        Filter {
            archived: true,
            page: 1,
            ..self.filter.clone()
        }
        .href(&self.chrome.base, 1)
    }

    /// What the servers sent, when there is a list to say it of.
    fn shown_sizes(&self) -> Option<&[String; 3]> {
        self.sizes.as_ref().filter(|_| self.listing.total > 0)
    }

    /// The address that drops every filter and keeps the tab.
    pub fn clear_href(&self) -> String {
        Filter {
            archived: self.filter.archived,
            size: self.filter.size,
            page: 1,
            ..Filter::default()
        }
        .href(&self.chrome.base, 1)
    }

    /// The page sizes on offer, each with its address.
    pub fn size_choices(&self) -> Vec<SizeChoice> {
        super::model::SIZES
            .iter()
            .map(|size| SizeChoice {
                size: *size,
                href: self.filter.sized(*size).href(&self.chrome.base, 1),
                current: *size == self.filter.size,
            })
            .collect()
    }

    /// The word of the menu's removal: the archive is not history's list, so a job leaves it by a
    /// Delete.
    pub fn remove_word(&self) -> &'static str {
        if self.filter.archived {
            "Delete"
        } else {
            "Remove from history"
        }
    }

    /// The question before a removal, with `then`, what becomes of the job's files.
    pub fn remove_question(&self, then: &str) -> String {
        let asked = if self.filter.archived {
            "Delete {name}?"
        } else {
            "Remove {name} from history?"
        };
        if then.is_empty() {
            asked.to_owned()
        } else {
            format!("{asked} {then}")
        }
    }

    /// The tab's title.
    pub fn title(&self) -> &'static str {
        if self.filter.archived {
            "Archive - History - fusenet"
        } else {
            "History - fusenet"
        }
    }

    /// How many jobs the list has in all.
    pub fn count_text(&self) -> String {
        self.listing.count_text(self.filter.archived)
    }
}

/// The categories the menu offers: Default first, whether or not the settings have a `*`
/// category, then the ones the settings have, and the one the address asks for when it is not
/// among them (a category that was removed, or any text the address holds).
pub fn category_options(configured: &[Category], chosen: &str) -> Vec<CategoryOption> {
    let option = |name: &str| CategoryOption {
        name: name.to_owned(),
        label: crate::http::ui::fmt::category_label(name).to_owned(),
        selected: name == chosen,
    };
    let default = CategoryName::none();
    let mut options: Vec<CategoryOption> = std::iter::once(default.as_str())
        .chain(
            configured
                .iter()
                .map(|category| category.name.as_str())
                .filter(|name| *name != default.as_str()),
        )
        .map(option)
        .collect();
    if !chosen.is_empty() && !options.iter().any(|known| known.name == chosen) {
        options.push(option(chosen));
    }
    options
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{FailKind, ScriptOutput, shapes};
    use crate::http::ui::history::model::Entry;

    const HOSTILE: &str = "<img src=x onerror=alert(1)>\"'&";
    const HOSTILE_ESCAPED: &str = "&#60;img src=x onerror=alert(1)&#62;&#34;&#39;&#38;";

    fn chrome(base: &str) -> Chrome {
        Chrome {
            base: base.to_owned(),
            css: "/static/app.css".into(),
            icon: "/static/icon.svg".into(),
            htmx: "/static/htmx.js".into(),
            htmx_sse: "/static/sse.js".into(),
            script: "/static/app.js".into(),
            csrf: "t".repeat(64),
            session: true,
            nav: Vec::new(),
        }
    }

    fn listing() -> Listing {
        let mut done = shapes::completed(1);
        done.name = HOSTILE.to_owned();
        let mut failed = shapes::failed(2, FailKind::Incomplete);
        failed.name = HOSTILE.to_owned();
        if let crate::domain::Phase::Finished(crate::domain::Outcome::Failed { message, .. }) =
            &mut failed.phase
        {
            *message = HOSTILE.to_owned();
        }
        done.source = crate::domain::Source::Upload {
            file_name: HOSTILE.to_owned(),
        };
        Listing::new(&[done, failed, shapes::completed(3)], 3, 1)
    }

    fn render_with(filter: &Filter, base: &str) -> String {
        let chrome = chrome(base);
        let listing = listing();
        let page = Page {
            open: None,
            chrome: &chrome,
            refresh: filter.href(base, 1),
            previous: None,
            next: None,
            filter,
            listing: &listing,
            counter: 7,
            categories: category_options(&[], &filter.category),
            acts: Vec::new(),
            archived_total: 0,
            sizes: None,
        };
        crate::http::pages::render(&page)
    }

    #[test]
    fn a_name_a_source_a_message_and_a_filter_are_text_wherever_the_page_prints_them() {
        let filter = Filter {
            search: HOSTILE.to_owned(),
            category: HOSTILE.to_owned(),
            page: 1,
            ..Filter::default()
        };
        let html = render_with(&filter, "");
        assert!(!html.contains("<img"), "{html}");
        for place in [
            "data-f=\"name\">",
            "data-f=\"source\">",
            "data-f=\"message\">",
            "name=\"search\" value=\"",
            "selected>",
        ] {
            let after = html
                .split(place)
                .nth(1)
                .unwrap_or_else(|| panic!("{place}"));
            let after = after.strip_prefix("Uploaded: ").unwrap_or(after);
            assert!(after.starts_with(HOSTILE_ESCAPED), "{place}: {after:.80}");
        }
    }

    #[test]
    fn a_row_is_an_li_with_its_id_its_facts_as_text_and_buttons_that_post_under_the_base() {
        let html = render_with(&Filter::default(), "/fusenet");
        let rows: Vec<&str> = html.split("<li class=\"entry").skip(1).collect();
        assert_eq!(rows.len(), 3);
        let failed = rows[1];
        assert!(failed.starts_with(" entry--failed\""), "{failed:.60}");
        let id = shapes::nzo(2);
        assert!(failed.contains(&format!("id=\"job-{id}\"")));
        assert!(failed.contains(&format!("data-post=\"/fusenet/history/{id}/retry\"")));
        assert!(
            !rows[0].contains("/retry"),
            "a completed job has nothing to retry"
        );
        assert!(failed.contains("data-menu") && !failed.contains("hx-post"));
        assert!(!failed.contains(" style=\"") && !html.contains("<script>"));
        assert!(html.contains("data-area=\"history\""));
        assert!(html.contains("sse-connect=\"/fusenet/native/v1/events?page=history&amp;seen=7\""));
        assert!(html.contains("hx-get=\"/fusenet/history\""));
        let entry = Entry::of(&shapes::completed(1)).unwrap();
        assert!(
            rows[0].contains(&format!("datetime=\"{}\"", entry.iso())),
            "{:.400}",
            rows[0]
        );
    }

    fn with_script(n: u32, script: Option<ScriptOutput>) -> crate::domain::JobRow {
        let mut row = shapes::completed(n);
        if let crate::domain::Phase::Finished(crate::domain::Outcome::Completed {
            report, ..
        }) = &mut row.phase
        {
            report.script = script;
        }
        row
    }

    fn rows_of(rows: &[crate::domain::JobRow]) -> Vec<String> {
        let chrome = chrome("");
        let listing = Listing::new(rows, rows.len() as u64, 1);
        let filter = Filter::default();
        let page = Page {
            open: None,
            chrome: &chrome,
            refresh: filter.href("", 1),
            previous: None,
            next: None,
            filter: &filter,
            listing: &listing,
            counter: 1,
            categories: Vec::new(),
            acts: Vec::new(),
            archived_total: 0,
            sizes: None,
        };
        let html = crate::http::pages::render(&page);
        html.split("<li class=\"entry")
            .skip(1)
            .map(str::to_owned)
            .collect()
    }

    #[test]
    fn a_scripts_line_and_output_are_text_in_a_details_element_and_a_job_with_no_script_has_none() {
        let output = ScriptOutput {
            line: HOSTILE.to_owned(),
            log: format!("first\n{HOSTILE}\n</pre><script>alert(1)</script>\nlast"),
        };
        let rows = rows_of(&[
            with_script(1, Some(output)),
            with_script(2, None),
            with_script(
                3,
                Some(ScriptOutput {
                    line: "stopped by a restart".to_owned(),
                    log: String::new(),
                }),
            ),
        ]);
        assert_eq!(rows.len(), 3);

        let shown = rows[0].split("<details").nth(2).expect("details");
        assert!(shown.contains("data-f=\"script\""), "{shown:.200}");
        assert!(
            shown.contains(&format!("<summary>Script: {HOSTILE_ESCAPED}</summary>")),
            "{shown:.300}"
        );
        let log = shown
            .split("data-f=\"script-log\">")
            .nth(1)
            .expect("the output");
        let log = log.split("</pre>").next().unwrap();
        assert_eq!(
            log,
            format!(
                "first\n{HOSTILE_ESCAPED}\n&#60;/pre&#62;&#60;script&#62;alert(1)&#60;/script&#62;\nlast"
            )
        );
        assert!(!rows[0].contains("<script>") && !rows[0].contains("<img"));
        assert!(
            !shown.contains(" open"),
            "closed until its summary is clicked"
        );

        assert!(
            rows[1].matches("<details").count() == 1 && !rows[1].contains("data-f=\"script"),
            "only the row's own panel"
        );

        assert!(
            rows[2].matches("<details").count() == 1 && !rows[2].contains("<pre"),
            "a script that wrote nothing has nothing to open: {:.300}",
            rows[2]
        );
        assert!(rows[2].contains("data-f=\"script\">Script: stopped by a restart</p>"));
    }

    #[test]
    fn the_menu_has_the_configured_categories_and_the_one_the_address_names() {
        let category = |name: &str| Category {
            name: name.to_owned(),
            dir: std::path::PathBuf::new(),
            pp: None,
            priority: fusenet_config::Priority::Default,
            script: None,
            newznab: Vec::new(),
        };
        let configured = [category("*"), category("tv")];
        let plain = category_options(&configured, "");
        assert_eq!(
            plain.iter().map(|o| o.label.as_str()).collect::<Vec<_>>(),
            ["Default", "tv"]
        );
        assert!(plain.iter().all(|option| !option.selected));
        let chosen = category_options(&configured, "tv");
        assert_eq!(chosen.len(), 2);
        assert!(chosen[1].selected && !chosen[0].selected);
        let removed = category_options(&configured, "old");
        assert_eq!(removed.len(), 3);
        assert!(removed[2].selected && removed[2].name == "old");
    }

    #[test]
    fn the_menu_always_holds_default_first_even_with_no_star_category() {
        let category = |name: &str| Category {
            name: name.to_owned(),
            dir: std::path::PathBuf::new(),
            pp: None,
            priority: fusenet_config::Priority::Default,
            script: None,
            newznab: Vec::new(),
        };
        for configured in [
            vec![category("tv"), category("movies")],
            vec![category("tv"), category("*")],
            vec![],
        ] {
            let options = category_options(&configured, "");
            assert_eq!(
                (options[0].name.as_str(), options[0].label.as_str()),
                ("*", "Default")
            );
            assert_eq!(
                options.iter().filter(|option| option.name == "*").count(),
                1,
                "{configured:?}"
            );
        }
        assert!(category_options(&[category("tv")], "*")[0].selected);
    }
}
