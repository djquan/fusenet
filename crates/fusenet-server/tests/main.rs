//! The integration tests of this crate, as one binary: each file beside this one is a module, and
//! a test's name starts with its file (`cargo test --test <this target> <file>::`). A test binary
//! links the whole crate, so one binary per file made the test build too big for a CI runner.
//! A file not declared here does not build, and `every_file_beside_main_is_a_module` fails.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![recursion_limit = "256"]

mod common;
mod dispatch_kit;
mod jobs_kit;
mod notify_kit;
mod outbound_support;
mod sab_rows;
mod sab_support;
mod series_kit;
mod series_watch_kit;
mod support;

mod accept;
mod accept_drain;
mod add_choice;
mod add_intake;
mod add_local;
mod add_names;
mod add_stored;
mod adder;
mod aggregate_groups;
mod aggregate_rules;
mod app_errors;
mod app_inputs;
mod app_remote;
mod app_sync;
mod arrivals;
mod backup;
mod body;
mod browse;
mod calendar;
mod config_edit;
mod config_writer;
mod crash_points;
mod dispatch;
mod dispatch_bulk;
mod dispatch_cancel_pp;
mod dispatch_cleanup;
mod dispatch_crash;
mod dispatch_disk;
mod dispatch_holds;
mod dispatch_orphans;
mod dispatch_overlap;
mod dispatch_partials;
mod dispatch_post;
mod dispatch_probe;
mod dispatch_restart;
mod dispatch_retention;
mod dispatch_rule;
mod dispatch_script;
mod dispatch_small_disk;
mod dispatch_stats;
mod dispatch_suspend;
mod dupes;
mod folders;
mod grab_category;
mod grab_once;
mod harness;
mod history;
mod history_retention;
mod indexer_rules;
mod indexers_clock;
mod job_edit;
mod jobs;
mod key_rotation;
mod lifecycle;
mod lifecycle_crash;
mod lock;
mod logs;
mod mark_completed;
mod memory;
mod metrics;
mod metrics_store;
mod movies_crash_points;
mod movies_kit;
mod movies_picked;
mod movies_service;
mod movies_upgrades;
mod movies_watch;
mod notify;
mod notify_health;
mod notify_seam;
mod notify_send;
mod outbound;
mod outbound_address;
mod outbound_bodies;
mod outbound_logs;
mod partials_store;
mod pause;
mod post_permissions;
mod prowlarr_shape;
mod queue_control;
mod queue_order;
mod retry;
mod routes;
mod sab_access;
mod sab_act;
mod sab_add;
mod sab_add_local;
mod sab_answers;
mod sab_browse;
mod sab_config_full;
mod sab_conformance;
mod sab_conformance_m3;
mod sab_files;
mod sab_format;
mod sab_history;
mod sab_inert;
mod sab_info;
mod sab_job_edit;
mod sab_keys;
mod sab_mark_completed;
mod sab_nzf;
mod sab_orphans;
mod sab_probe;
mod sab_queue;
mod sab_retry;
mod sab_set_config;
mod sab_showlog;
mod sab_stop;
mod sab_test_server;
mod sab_xml;
mod scripts;
mod seams;
mod seerr_break;
mod series_add;
mod series_category;
mod series_crash_points;
mod series_import;
mod series_numbering;
mod series_picked;
mod series_refresh;
mod series_request;
mod series_state;
mod series_store;
mod series_titles;
mod series_upgrades;
mod series_watch;
mod server_day;
mod sessions;
mod shape;
mod stop_request;
mod store;
mod store_crash;
mod tls;
mod ui_events;
mod watch;

#[test]
fn every_file_beside_main_is_a_module() {
    let main = include_str!("main.rs");
    let tests = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    for entry in std::fs::read_dir(tests).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "rs") {
            let stem = path.file_stem().unwrap().to_str().unwrap();
            assert!(
                stem == "main" || main.contains(&format!("\nmod {stem};\n")),
                "tests/{stem}.rs is not a module of tests/main.rs, so it never runs: add `mod {stem};`"
            );
        }
    }
}
