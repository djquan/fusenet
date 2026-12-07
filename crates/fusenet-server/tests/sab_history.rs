//! `mode=history` as pure mapping (plan HP3, HP4 and the Tier 1 filters): the status and the JSON
//! type of every field, the name that is the folder, the jobs in post-processing at the top, and
//! the counter that answers `false`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::sab_rows;
use crate::sab_support;

use fusenet_server::domain::{CategoryName, JobRow, LiveStage, Pp, Source};
use fusenet_server::http::body::Params;
use fusenet_server::http::sab::{
    HistoryRequest, HistoryView, LiveProgress, SabParams, Totals, history as history_answer,
};
use sab_rows::*;
use sab_support::World;
use serde_json::{Value, json};

fn request(text: &str) -> HistoryRequest {
    HistoryRequest::parse(&SabParams::new(&Params::from_query(Some(text))))
}

struct Case<'a> {
    text: &'a str,
    page: &'a [JobRow],
    total: u64,
    active: &'a [JobRow],
    live: LiveProgress,
    counter: u64,
    totals: Totals,
}

impl<'a> Case<'a> {
    fn of(page: &'a [JobRow]) -> Self {
        Self {
            text: "",
            page,
            total: page.len() as u64,
            active: &[],
            live: live(true, 0, &[]),
            counter: 7,
            totals: Totals::default(),
        }
    }

    fn ask(&self) -> Value {
        let answer = history_answer::answer(
            &World::default().facts(),
            &request(self.text),
            &HistoryView {
                page: self.page,
                total: self.total,
                active: self.active,
                live: &self.live,
                counter: self.counter,
                now: at(5000),
                totals: self.totals,
            },
        );
        assert_eq!(answer.status(), axum::http::StatusCode::OK);
        assert_eq!(answer.content_type(), "application/json;charset=UTF-8");
        serde_json::from_slice(answer.body()).unwrap()
    }
}

fn history(rows: &[JobRow]) -> Value {
    Case::of(rows).ask()["history"].clone()
}

fn slots(history: &Value) -> &Vec<Value> {
    history["slots"].as_array().unwrap()
}

fn names(history: &Value) -> Vec<&str> {
    slots(history)
        .iter()
        .map(|slot| slot["name"].as_str().unwrap())
        .collect()
}

mod shapes {
    use super::*;

    const SLOT_STRINGS: [&str; 13] = [
        "name",
        "nzb_name",
        "category",
        "pp",
        "script",
        "report",
        "status",
        "nzo_id",
        "path",
        "script_line",
        "fail_message",
        "url_info",
        "size",
    ];
    const SLOT_NUMBERS: [&str; 6] = [
        "completed",
        "download_time",
        "postproc_time",
        "downloaded",
        "bytes",
        "time_added",
    ];

    #[test]
    fn every_field_has_the_json_type_clients_validate() {
        let history = history(&[completed(1, "Done"), failed(2, "boom"), failed_fetch(3)]);
        for key in [
            "total_size",
            "month_size",
            "week_size",
            "day_size",
            "version",
        ] {
            assert!(history[key].is_string(), "{key}");
        }
        for key in ["ppslots", "noofslots", "last_history_update"] {
            assert!(history[key].is_u64(), "{key}");
        }
        assert_eq!(history.as_object().unwrap().len(), 9);
        for slot in slots(&history) {
            for key in SLOT_STRINGS {
                assert!(slot[key].is_string(), "{key}: {}", slot[key]);
            }
            for key in SLOT_NUMBERS {
                assert!(
                    slot[key].is_i64() || slot[key].is_u64(),
                    "{key}: {}",
                    slot[key]
                );
            }
            for key in ["archive", "loaded", "retry"] {
                assert!(slot[key].is_boolean(), "{key}");
            }
            for key in [
                "completeness",
                "meta",
                "series",
                "password",
                "duplicate_key",
            ] {
                assert!(slot[key].is_null(), "{key}");
            }
            assert!(slot["url"].is_null() || slot["url"].is_string());
            assert!(slot["storage"].is_null() || slot["storage"].is_string());
            for entry in slot["stage_log"].as_array().unwrap() {
                assert!(entry["name"].is_string());
                assert!(
                    entry["actions"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .all(Value::is_string)
                );
            }
            assert_eq!(slot.as_object().unwrap().len(), 32, "{slot}");
        }
    }

    #[test]
    fn the_header_sizes_are_sabnzbd_units_with_no_b_and_zero_when_nothing_was_fetched() {
        let none = Case::of(&[]).ask()["history"].clone();
        for key in ["total_size", "month_size", "week_size", "day_size"] {
            assert_eq!(none[key], "0", "{key}");
        }
        let mut case = Case::of(&[]);
        case.totals = Totals {
            total: 622_592,
            month: 622_592,
            week: 5 * 1024 * 1024 * 1024,
            day: 512,
        };
        let sized = case.ask()["history"].clone();
        assert_eq!(sized["total_size"], "608 K");
        assert_eq!(sized["week_size"], "5.0 G");
        assert_eq!(sized["day_size"], "512");
        assert_eq!(sized["version"], "4.5.0");
    }
}

mod slots_of_finished_jobs {
    use super::*;

    #[test]
    fn a_completed_slot_says_what_the_job_did_and_where_it_went() {
        let mut row = completed(1, "Show.1.1");
        row.name = "Show.1".into();
        row.category = CategoryName::new("tv").unwrap();
        let history = history(&[row]);
        let slot = &slots(&history)[0];
        assert_eq!(slot["status"], "Completed");
        assert_eq!(
            slot["name"], "Show.1.1",
            "the folder, numbered, so the arrs find it"
        );
        assert_eq!(slot["nzb_name"], "Show.1.nzb");
        assert_eq!(slot["category"], "tv");
        assert_eq!(slot["storage"], "/data/complete/tv/Show.1.1");
        assert_eq!(
            slot["path"],
            format!("/data/incomplete/{}", content(1)).as_str()
        );
        assert_eq!(slot["completed"], 1_800_001_001);
        assert_eq!(slot["time_added"], 1_800_000_001);
        assert_eq!(slot["download_time"], 61);
        assert_eq!(slot["postproc_time"], 7);
        assert_eq!(slot["downloaded"], 1_600_000);
        assert_eq!(slot["bytes"], 1_500_000);
        assert_eq!(slot["size"], "1.4 MB");
        assert_eq!(slot["fail_message"], "");
        assert_eq!(slot["retry"], false);
        assert_eq!(slot["archive"], false);
        assert_eq!(slot["url"], Value::Null);
        assert_eq!(
            slot["stage_log"],
            json!([{"name": "Download", "actions": ["3 files"]}])
        );
        assert_eq!(history["noofslots"], 1);
        assert_eq!(history["ppslots"], 0);
        assert_eq!(history["last_history_update"], 7);
    }

    #[test]
    fn the_letter_of_pp_is_nothing_r_u_or_d() {
        let rows: Vec<JobRow> = [Pp::Download, Pp::Repair, Pp::Unpack, Pp::UnpackDelete]
            .into_iter()
            .enumerate()
            .map(|(n, pp)| {
                let mut row = completed(n as u32 + 1, "x");
                row.pp = pp;
                row
            })
            .collect();
        let history = history(&rows);
        let letters: Vec<&str> = slots(&history)
            .iter()
            .map(|slot| slot["pp"].as_str().unwrap())
            .collect();
        assert_eq!(letters, ["", "R", "U", "D"]);
    }

    #[test]
    fn a_failed_job_keeps_its_files_in_the_work_folder_and_can_be_retried() {
        let history = history(&[failed(2, "Download failed - Not on your server(s)")]);
        let slot = &slots(&history)[0];
        assert_eq!(slot["status"], "Failed");
        assert_eq!(
            slot["fail_message"],
            "Download failed - Not on your server(s)"
        );
        assert_eq!(slot["retry"], true);
        assert_eq!(
            slot["storage"],
            format!("/data/incomplete/{}", content(2)).as_str()
        );
        assert_eq!(slot["name"], "Show.2");
    }

    #[test]
    fn a_failed_fetch_has_no_storage_no_folder_no_bytes_and_a_link_without_its_key() {
        let history = history(&[failed_fetch(3)]);
        let slot = &slots(&history)[0];
        assert_eq!(slot["status"], "Failed");
        assert_eq!(slot["storage"], Value::Null);
        assert_eq!(slot["path"], "");
        assert_eq!(slot["bytes"], 0);
        assert_eq!(slot["size"], "0 B");
        assert_eq!(slot["name"], "Fetching.3");
        assert_eq!(slot["nzb_name"], "Fetching.3.nzb");
        assert_eq!(slot["url"], "http://indexer.test/get/3?apikey=");
        assert_eq!(slot["retry"], true);
        assert_eq!(slot["download_time"], 0);
        assert!(!slot.to_string().contains("SECRET"));
    }

    #[test]
    fn the_nzb_name_is_the_uploaded_file_else_the_name_with_nzb_after_it() {
        let mut uploaded = completed(1, "F");
        uploaded.source = Source::Upload {
            file_name: "Original.File.nzb.gz".into(),
        };
        let mut linked = completed(2, "F");
        linked.source = Source::Url {
            url: "http://h/x?apikey=".into(),
        };
        let history = history(&[uploaded, linked]);
        assert_eq!(slots(&history)[0]["nzb_name"], "Original.File.nzb.gz");
        assert_eq!(slots(&history)[1]["nzb_name"], "Show.2.nzb");
        assert_eq!(slots(&history)[1]["url"], "http://h/x?apikey=");
    }

    #[test]
    fn an_archived_job_says_so_and_the_order_of_the_page_is_kept() {
        let mut archived = completed(1, "A");
        archived.archived = true;
        let history = history(&[completed(3, "C"), archived, completed(2, "B")]);
        assert_eq!(names(&history), ["C", "A", "B"]);
        assert_eq!(slots(&history)[1]["archive"], true);
        assert_eq!(slots(&history)[0]["archive"], false);
    }

    #[test]
    fn noofslots_counts_what_matched_and_not_what_the_page_holds() {
        let mut case = Case::of(&[]);
        let rows = [completed(1, "A")];
        case.page = &rows;
        case.total = 42;
        let history = case.ask()["history"].clone();
        assert_eq!(history["noofslots"], 42);
        assert_eq!(slots(&history).len(), 1);
    }
}

mod jobs_in_post_processing {
    use super::*;

    fn case<'a>(page: &'a [JobRow], active: &'a [JobRow], text: &'a str) -> Case<'a> {
        let mut case = Case::of(page);
        case.active = active;
        case.text = text;
        case.live = live(
            true,
            0,
            &[
                (10, LiveStage::Verifying, 0),
                (11, LiveStage::Repairing, 0),
                (12, LiveStage::Extracting, 0),
                (13, LiveStage::Downloading, 0),
            ],
        );
        case
    }

    fn actives() -> Vec<JobRow> {
        let mut a = active(10);
        a.name = "Alpha".into();
        let mut b = active(11);
        b.name = "Beta".into();
        b.category = CategoryName::new("movies").unwrap();
        vec![a, b, active(12), active(13), moving(14), waiting(15)]
    }

    #[test]
    fn they_come_first_with_their_stage_for_a_status_and_are_counted_as_ppslots() {
        let page = [completed(1, "Done")];
        let active = actives();
        let history = case(&page, &active, "").ask()["history"].clone();
        let statuses: Vec<&str> = slots(&history)
            .iter()
            .map(|slot| slot["status"].as_str().unwrap())
            .collect();
        assert_eq!(
            statuses,
            [
                "Verifying",
                "Repairing",
                "Extracting",
                "Moving",
                "Completed"
            ]
        );
        assert_eq!(history["ppslots"], 4);
        assert_eq!(history["noofslots"], 5);
        let first = &slots(&history)[0];
        assert_eq!(first["completed"], 1_800_005_000);
        assert_eq!(first["storage"], "/data/complete/tv/Show.10");
    }

    /// Phase 2 (M13): the engine downloads the next job while one post-processes, so history can
    /// count a job in post-processing while the queue says a job downloads.
    #[test]
    fn a_job_waiting_for_its_post_is_queued_in_history_and_counted_while_the_next_downloads() {
        let active = [active(20), active(21)];
        let mut case = Case::of(&[]);
        case.active = &active;
        case.live = live(
            true,
            5_000_000,
            &[(20, LiveStage::Waiting, 0), (21, LiveStage::Downloading, 0)],
        );
        let history = case.ask()["history"].clone();
        let listed: Vec<(&str, &str)> = slots(&history)
            .iter()
            .map(|slot| {
                (
                    slot["nzo_id"].as_str().unwrap(),
                    slot["status"].as_str().unwrap(),
                )
            })
            .collect();
        assert_eq!(listed, [(id(20).as_str(), "Queued")]);
        assert_eq!(history["ppslots"], 1);
    }

    #[test]
    fn a_job_still_downloading_or_waiting_is_not_in_history() {
        let active = actives();
        let history = case(&[], &active, "").ask()["history"].clone();
        let all: Vec<&str> = slots(&history)
            .iter()
            .map(|slot| slot["nzo_id"].as_str().unwrap())
            .collect();
        assert_eq!(all.len(), 4);
        assert!(!all.contains(&id(13).as_str()));
        assert!(!all.contains(&id(15).as_str()));
    }

    #[test]
    fn the_filters_apply_to_them_as_to_the_finished_jobs() {
        let active = actives();
        let by = |text: &str| {
            let history = case(&[], &active, text).ask()["history"].clone();
            slots(&history)
                .iter()
                .map(|slot| slot["nzo_id"].as_str().unwrap().to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(by("search=alp"), [id(10).to_string()]);
        assert_eq!(by("category=movies"), [id(11).to_string()]);
        assert_eq!(by(&format!("nzo_ids={}", id(12))), [id(12).to_string()]);
        assert!(by("search=nothing").is_empty());
        assert!(
            by("archive=1").is_empty(),
            "the archive holds finished jobs only"
        );
        assert!(by("failed_only=1").is_empty(), "none of them has failed");
    }
}

mod the_counter {
    use super::*;

    #[test]
    fn the_current_counter_answers_false_as_a_json_bool_and_any_other_the_history() {
        let rows = [completed(1, "A")];
        let mut case = Case::of(&rows);
        case.text = "last_history_update=7";
        assert_eq!(case.ask(), json!({"history": false}));
        for other in [
            "last_history_update=6",
            "last_history_update=999999",
            "last_history_update=x",
            "last_history_update=",
            "",
        ] {
            case.text = other;
            let answer = case.ask();
            assert!(answer["history"].is_object(), "{other}: {answer}");
        }
    }
}

mod requests {
    use super::*;

    #[test]
    fn what_a_request_asks_is_read_as_sabnzbd_reads_it() {
        assert_eq!(request(""), HistoryRequest::default());
        let asked = request(
            "start=2&limit=5&search=Some%20Show&category=tv,movies&nzo_ids=a,b&failed_only=1&archive=1&last_history_update=24",
        );
        assert_eq!(
            asked,
            HistoryRequest {
                start: 2,
                limit: 5,
                search: Some("Some Show".into()),
                categories: vec!["tv".into(), "movies".into()],
                nzo_ids: vec!["a".into(), "b".into()],
                failed_only: true,
                archive: true,
                last_history_update: Some(24),
            }
        );
        assert_eq!(request("cat=tv").categories, ["tv"]);
        assert_eq!(request("cat=tv&category=movies").categories, ["tv"]);
    }

    #[test]
    fn a_value_that_is_not_a_number_or_a_flag_is_the_default() {
        for text in [
            "start=x&limit=-3&failed_only=true&archive=yes&last_history_update=-1",
            "start=&limit=&failed_only=0&archive=0&last_history_update=",
        ] {
            assert_eq!(request(text), HistoryRequest::default(), "{text}");
        }
        assert!(request("failed_only=2").failed_only);
        assert!(!request("failed_only=00").failed_only);
    }
}
