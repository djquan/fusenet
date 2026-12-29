//! The integration tests of this crate, as one binary: each file beside this one is a module, and
//! a test's name starts with its file (`cargo test --test <this target> <file>::`). A test binary
//! links the whole crate, so one binary per file made the test build too big for a CI runner.
//! A file not declared here does not build, and `every_file_beside_main_is_a_module` fails.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod conformance;
mod support;

/// The harness of `fusenet-server/tests/support`, which the server's own tests use.
#[path = "../../fusenet-server/tests/support/kit.rs"]
mod kit;

mod config_check;
mod direct;
mod dod;
mod download;
mod exit_codes;
mod failover;
mod import;
mod inspect;
mod memory;
mod passthrough;
mod resume;
mod sab_clients_dashboards;
mod sab_clients_exporters;
mod sab_clients_lunasea;
mod sab_clients_managers;
mod sab_conformance;
mod sab_conformance_m11;
mod scale;
mod serve;
mod serve_add;
mod serve_addlocalfile;
mod serve_aggregate;
mod serve_auth;
mod serve_backup;
mod serve_browse;
mod serve_bulk;
mod serve_calendar;
mod serve_categories;
mod serve_clients;
mod serve_config_default;
mod serve_config_edit;
mod serve_config_full;
mod serve_config_misc;
mod serve_control;
mod serve_dupes;
mod serve_files_warnings;
mod serve_grab;
mod serve_health;
mod serve_holds;
mod serve_indexer_feed;
mod serve_indexer_grab;
mod serve_indexer_limits;
mod serve_indexer_safety;
mod serve_indexer_secrets;
mod serve_inert;
mod serve_job_edit;
mod serve_jobs;
mod serve_keys;
mod serve_limits;
mod serve_metrics;
mod serve_nzf;
mod serve_orphans;
mod serve_passwords;
mod serve_post;
mod serve_post_modes;
mod serve_process;
mod serve_prowlarr_clients;
mod serve_prowlarr_events;
mod serve_prowlarr_indexers;
mod serve_prowlarr_shapes;
mod serve_prowlarr_system;
mod serve_prowlarr_testall;
mod serve_queue_edit;
mod serve_retention;
mod serve_retry;
mod serve_scripts;
mod serve_search;
mod serve_secrets;
mod serve_seerr;
mod serve_servers;
mod serve_showlog;
mod serve_speed;
mod serve_speedlimit;
mod serve_stats;
mod serve_suspend;
mod serve_test_server;
mod serve_tls;
mod serve_ui;
mod serve_ui_apps;
mod serve_ui_browser;
mod serve_ui_frame;
mod serve_ui_frame_browser;
mod serve_ui_history;
mod serve_ui_history_browser;
mod serve_ui_home;
mod serve_ui_home_browser;
mod serve_ui_import;
mod serve_ui_indexers;
mod serve_ui_inspect;
mod serve_ui_kit_browser;
mod serve_ui_library_health;
mod serve_ui_load;
mod serve_ui_movies;
mod serve_ui_notifications;
mod serve_ui_notifications_browser;
mod serve_ui_picked;
mod serve_ui_prose;
mod serve_ui_queue;
mod serve_ui_queue_browser;
mod serve_ui_restore;
mod serve_ui_search;
mod serve_ui_search_sort;
mod serve_ui_search_sort_browser;
mod serve_ui_series;
mod serve_ui_series_numbering;
mod serve_ui_series_titles;
mod serve_ui_series_upgrades;
mod serve_ui_session;
mod serve_ui_settings;
mod serve_ui_settings_browser;
mod serve_ui_sources;
mod serve_ui_sources_browser;
mod serve_ui_storage;
mod serve_ui_system;
mod serve_ui_upload;
mod serve_umask;
mod serve_unblock;
mod serve_watch;
mod serve_watchdog;
mod serve_watched_now;
mod serve_xml;
mod soak;
mod sonarr_slice;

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
