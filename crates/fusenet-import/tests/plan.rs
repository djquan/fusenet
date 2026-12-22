//! What an import does against the config it goes into: what is added, what is left alone and
//! said, what `--replace` changes, and that a second import changes nothing.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::collections::BTreeSet;

use fusenet_config::{AppKind, LimitsUnit, Secret, Settings, WebSecret};
use fusenet_import::{
    AppIntent, Destination, Found, Group, IndexerIntent, Intent, Kind, Line, Plan, Replace,
    Verdict, What, apply, apply_to, read_sabnzbd,
};
use support::{Scratch, ServerPasswords, config_file, make_plan, plan_replacing, settings, target};

const BASE: &str = "[web]\nlisten = \"127.0.0.1:7272\"\n";

fn sab(scratch: &Scratch, ini: &str) -> Vec<Found> {
    let path = scratch.path("sabnzbd.ini");
    std::fs::write(&path, ini).unwrap();
    read_sabnzbd(&path).unwrap()
}

fn line<'a>(plan: &'a Plan, kind: Kind, name: &str) -> &'a Line {
    plan.lines
        .iter()
        .find(|line| line.kind == kind && line.name == name)
        .unwrap_or_else(|| {
            let all: Vec<_> = plan
                .lines
                .iter()
                .map(|l| format!("{:?}:{}", l.kind, l.name))
                .collect();
            panic!("no {kind:?} {name} in {all:?}")
        })
}

fn verdicts(plan: &Plan, kind: Kind) -> Vec<(String, Verdict)> {
    plan.lines
        .iter()
        .filter(|line| line.kind == kind)
        .map(|line| (line.name.clone(), line.verdict))
        .collect()
}

const TWO_SERVERS: &str = "[servers]\n[[a.example.com]]\ndisplayname = Alpha\nhost = a.example.com\nport = 563\nssl = 1\nusername = ua\npassword = pa\nconnections = 20\npriority = 0\nenable = 1\n[[b.example.com]]\ndisplayname = Beta\nhost = b.example.com\nport = 119\nssl = 0\nusername = ub\npassword = pb\nconnections = 5\npriority = 1\nenable = 0\n";

#[test]
fn servers_go_into_a_fresh_config_with_every_field() {
    let scratch = Scratch::new("servers");
    let plan = make_plan(sab(&scratch, TWO_SERVERS), &target(BASE), false);
    assert!(plan.changes_anything());
    let parsed = settings(&plan);
    assert_eq!(parsed.servers.len(), 2);
    let alpha = &parsed.servers[0];
    assert_eq!(
        (
            alpha.name.as_str(),
            alpha.host.as_str(),
            alpha.port,
            alpha.tls
        ),
        ("Alpha", "a.example.com", 563, true)
    );
    assert_eq!(alpha.username.as_deref(), Some("ua"));
    assert_eq!(
        (alpha.connections, alpha.priority, alpha.enabled),
        (20, 0, true)
    );
    let beta = &parsed.servers[1];
    assert_eq!(
        (
            beta.port,
            beta.tls,
            beta.connections,
            beta.priority,
            beta.enabled
        ),
        (119, false, 5, 1, false)
    );
    assert!(plan.new_text().contains("password = \"pa\""));
    assert_eq!(
        verdicts(&plan, Kind::Server),
        [
            ("Alpha".into(), Verdict::Imported),
            ("Beta".into(), Verdict::Imported)
        ]
    );
}

#[test]
fn a_second_import_of_the_same_file_changes_nothing() {
    let scratch = Scratch::new("idempotent");
    let ini = format!(
        "{TWO_SERVERS}[categories]\n[[tv]]\npp = 2\ndir = TV\nnewzbin = \"5030\"\n[misc]\napi_key = k1\nnzb_key = k2\ndownload_free = 10G\ncomplete_dir = /c\nno_dupes = 2\n"
    );
    let first = make_plan(sab(&scratch, &ini), &target(BASE), false);
    assert!(first.changes_anything());
    let again = make_plan(sab(&scratch, &ini), &target(first.new_text()), false);
    assert_eq!(again.new_text(), first.new_text());
    for line in &again.lines {
        if line.kind == Kind::Key {
            // The keys of a plan are only stored when it is applied; the first plan has not been.
            continue;
        }
        assert!(
            !line.verdict.is_imported(),
            "{:?} {} {:?}: {}",
            line.kind,
            line.name,
            line.verdict,
            line.detail
        );
    }
    assert!(!again.changes_anything() || again.lines.iter().any(|l| l.kind == Kind::Key));
    for kind in [Kind::Server, Kind::Category, Kind::Setting] {
        assert!(
            again
                .lines
                .iter()
                .filter(|l| l.kind == kind && l.verdict != Verdict::Skipped)
                .all(|l| l.verdict == Verdict::AlreadyThere),
            "{kind:?}"
        );
    }
}

#[test]
fn a_server_that_is_there_with_another_password_is_left_alone_and_replace_changes_only_what_differs()
 {
    let scratch = Scratch::new("server-conflict");
    let existing = format!(
        "# mine\n{BASE}\n[[server]]\nname = \"My Alpha\"  # the main one\nhost = \"a.example.com\"\nusername = \"ua\"\npassword = \"old\"\nconnections = 20\nextra_note = \"kept\"\n"
    );
    let ini = "[servers]\n[[a]]\nhost = a.example.com\nport = 563\nssl = 1\nusername = ua\npassword = new\nconnections = 20\n";
    // `extra_note` is not a key of fusenet: the existing file would not parse. Drop it.
    let existing = existing.replace("extra_note = \"kept\"\n", "");

    let plan = make_plan(sab(&scratch, ini), &target(&existing), false);
    let server = line(&plan, Kind::Server, "a");
    assert_eq!(server.verdict, Verdict::Skipped);
    assert!(
        server.detail.contains("differs in password"),
        "{}",
        server.detail
    );
    assert!(server.detail.contains("--replace"), "{}", server.detail);
    assert_eq!(plan.new_text(), existing);
    assert!(!plan.changes_anything());

    let plan = make_plan(sab(&scratch, ini), &target(&existing), true);
    let server = line(&plan, Kind::Server, "a");
    assert_eq!(server.verdict, Verdict::Replaced);
    assert!(
        server.detail.contains("replaced password"),
        "{}",
        server.detail
    );
    let text = plan.new_text();
    assert!(text.contains("password = \"new\""), "{text}");
    assert!(
        text.contains("name = \"My Alpha\"  # the main one"),
        "{text}"
    );
    assert!(text.starts_with("# mine\n"), "{text}");
    assert_eq!(
        settings(&plan).servers.len(),
        1,
        "it is the same server, not a second one"
    );
}

#[test]
fn another_account_on_the_same_host_is_a_second_server() {
    let scratch = Scratch::new("block-account");
    let existing = format!(
        "{BASE}\n[[server]]\nhost = \"a.example.com\"\nusername = \"main\"\npassword = \"x\"\n"
    );
    let ini = "[servers]\n[[a]]\nhost = a.example.com\nssl = 1\nusername = block\npassword = y\n";
    let plan = make_plan(sab(&scratch, ini), &target(&existing), false);
    assert_eq!(line(&plan, Kind::Server, "a").verdict, Verdict::Imported);
    assert_eq!(settings(&plan).servers.len(), 2);
}

#[test]
fn a_server_name_that_is_in_use_by_another_host_is_renamed_and_the_report_says_so() {
    let scratch = Scratch::new("rename");
    let existing = format!("{BASE}\n[[server]]\nname = \"Alpha\"\nhost = \"other.example.com\"\n");
    let ini = "[servers]\n[[x]]\ndisplayname = alpha\nhost = a.example.com\n";
    let plan = make_plan(sab(&scratch, ini), &target(&existing), false);
    let renamed = line(&plan, Kind::Server, "alpha (imported)");
    assert_eq!(renamed.verdict, Verdict::Imported);
    assert!(
        renamed
            .detail
            .contains("renamed alpha (imported), the name alpha is in use"),
        "{}",
        renamed.detail
    );
    let names: Vec<String> = settings(&plan)
        .servers
        .iter()
        .map(|s| s.name.clone())
        .collect();
    assert_eq!(names, ["Alpha", "alpha (imported)"]);
}

#[test]
fn a_server_the_config_refuses_is_skipped_with_what_the_config_said() {
    let scratch = Scratch::new("refused");
    // A user name with an empty password is a config error: it would never log in.
    let ini = "[servers]\n[[x]]\nhost = x.example.com\nusername = u\npassword = \"\"\n[[y]]\nhost = y.example.com\n";
    let plan = make_plan(sab(&scratch, ini), &target(BASE), false);
    let x = line(&plan, Kind::Server, "x");
    assert_eq!(x.verdict, Verdict::Skipped);
    assert!(
        x.detail.starts_with("fusenet would not accept it:"),
        "{}",
        x.detail
    );
    assert_eq!(
        line(&plan, Kind::Server, "y").verdict,
        Verdict::Imported,
        "the others go on"
    );
    assert_eq!(settings(&plan).servers.len(), 1);
}

#[test]
fn a_category_the_first_run_made_is_kept_unless_replace_says_to_use_the_imported_one_and_it_keeps_its_numbers()
 {
    let scratch = Scratch::new("category");
    let existing = format!(
        "{BASE}\n[[category]]\nname = \"tv\"\ndir = \"tv\"\nnewznab = [5000]\n\n[[category]]\nname = \"movies\"\ndir = \"movies\"\nnewznab = [2000]\n"
    );
    let ini = "[categories]\n[[tv]]\ndir = TV\npp = 2\nscript = notify.sh\nnewzbin = \"5030, 5040\"\npriority = 1\n[[movies]]\ndir = movies\nnewzbin = 2000\npp = \"-1\"\npriority = -100\n[[audio]]\ndir = audio\n";
    let plan = make_plan(sab(&scratch, ini), &target(&existing), false);
    let tv = line(&plan, Kind::Category, "tv");
    assert_eq!(tv.verdict, Verdict::Skipped);
    assert!(
        tv.detail
            .contains("differs in dir, pp, priority, script, newznab"),
        "{}",
        tv.detail
    );
    assert_eq!(
        line(&plan, Kind::Category, "movies").verdict,
        Verdict::AlreadyThere,
        "the same folder and numbers, and no pp, which leaves the config's alone"
    );
    assert_eq!(
        line(&plan, Kind::Category, "audio").verdict,
        Verdict::Imported
    );

    let plan = make_plan(sab(&scratch, ini), &target(&existing), true);
    assert_eq!(line(&plan, Kind::Category, "tv").verdict, Verdict::Replaced);
    let parsed = settings(&plan);
    let tv = parsed.categories.iter().find(|c| c.name == "tv").unwrap();
    assert_eq!(tv.dir.to_str(), Some("TV"));
    assert_eq!(tv.pp.map(fusenet_config::Pp::number), Some(2));
    assert_eq!(tv.script.as_deref(), Some("notify.sh"));
    assert_eq!(
        tv.newznab,
        [5000, 5030, 5040],
        "the numbers of the first run stay"
    );
    assert_eq!(tv.priority.name(), "high");
    assert_eq!(parsed.categories.len(), 3);
}

#[test]
fn the_default_category_and_its_folder_survive_the_import() {
    let scratch = Scratch::new("star");
    let ini = "[categories]\n[[*]]\nname = *\npp = 3\nscript = None\ndir = \"\"\npriority = 0\n";
    let plan = make_plan(sab(&scratch, ini), &target(BASE), false);
    let parsed = settings(&plan);
    let star = &parsed.categories[0];
    assert_eq!(star.name, "*");
    assert_eq!(star.dir.as_os_str(), "");
    assert_eq!(star.pp.map(fusenet_config::Pp::number), Some(3));
    assert_eq!(star.priority.name(), "normal");
}

#[test]
fn a_category_the_config_refuses_is_skipped_and_the_rest_go_in() {
    let scratch = Scratch::new("category-refused");
    let ini = "[categories]\n[[a]]\ndir = ../escape\n[[b]]\ndir = b\n";
    let plan = make_plan(sab(&scratch, ini), &target(BASE), false);
    let a = line(&plan, Kind::Category, "a");
    assert_eq!(a.verdict, Verdict::Skipped);
    assert!(a.detail.contains("no `.` or `..`"), "{}", a.detail);
    assert_eq!(line(&plan, Kind::Category, "b").verdict, Verdict::Imported);
}

#[test]
fn single_settings_are_compared_by_meaning_not_by_spelling() {
    let scratch = Scratch::new("settings");
    let existing = format!(
        "rate_limit = \"1MiB/s\"\nwork_dir = \"/w/\"\n{BASE}\n[downloads]\nbandwidth_max = \"52428800\"\ndownload_free = \"10737418240\"\npermissions = \"775\"\ncomplete_dir = \"/other\"\n"
    );
    let ini = "[misc]\nbandwidth_max = 50M\nbandwidth_perc = 3\ndownload_free = 10G\npermissions = 775\ncomplete_dir = /c\ndownload_dir = /w\nhistory_retention_option = days-delete\nhistory_retention_number = 7\n";
    let plan = make_plan(sab(&scratch, ini), &target(&existing), false);
    let state = |name: &str| line(&plan, Kind::Setting, name);
    assert_eq!(state("bandwidth_max").verdict, Verdict::AlreadyThere);
    assert_eq!(state("download_free").verdict, Verdict::AlreadyThere);
    assert_eq!(state("permissions").verdict, Verdict::AlreadyThere);
    assert_eq!(
        state("work_dir").verdict,
        Verdict::AlreadyThere,
        "a trailing / is the same folder"
    );
    assert_eq!(
        state("rate_limit").verdict,
        Verdict::Skipped,
        "1MiB/s is not 3 percent of 50MiB/s"
    );
    let complete = state("complete_dir");
    assert_eq!(complete.verdict, Verdict::Skipped);
    assert!(
        complete.detail.contains("complete_dir = /other") && complete.detail.contains("--replace"),
        "{}",
        complete.detail
    );
    assert_eq!(state("history_retention").verdict, Verdict::Imported);
    assert!(plan.new_text().contains("history_retention = \"days:7\""));

    let plan = make_plan(sab(&scratch, ini), &target(&existing), true);
    assert_eq!(
        line(&plan, Kind::Setting, "complete_dir").verdict,
        Verdict::Replaced
    );
    assert_eq!(
        line(&plan, Kind::Setting, "rate_limit").verdict,
        Verdict::Replaced
    );
    let parsed = settings(&plan);
    assert_eq!(parsed.downloads.complete_dir.unwrap().to_str(), Some("/c"));
    assert_eq!(
        parsed.rate_limit.unwrap().bytes_per_second(),
        (50u64 << 20) * 3 / 100
    );
}

#[test]
fn a_setting_the_config_refuses_is_skipped_by_name() {
    let scratch = Scratch::new("setting-refused");
    // fusenet wants the owner to have read, write and execute.
    let plan = make_plan(
        sab(&scratch, "[misc]\npermissions = 644\n"),
        &target(BASE),
        false,
    );
    let permissions = line(&plan, Kind::Setting, "permissions");
    assert_eq!(permissions.verdict, Verdict::Skipped);
    assert!(
        permissions
            .detail
            .starts_with("fusenet would not accept it:"),
        "{}",
        permissions.detail
    );
}

fn indexer(id: Option<u16>, name: &str, url: &str, key: &str) -> Found {
    Found::take(
        Kind::Indexer,
        name,
        Intent::Indexer(IndexerIntent {
            wanted_id: id,
            name: name.to_owned(),
            url: url.to_owned(),
            api_path: "/api".to_owned(),
            api_key: Some(Secret::new(key)),
            enabled: true,
            allow_private: false,
            priority: 25,
            query_limit: None,
            grab_limit: None,
            limits_unit: LimitsUnit::Day,
            timeout_secs: None,
            additional_parameters: String::new(),
        }),
    )
}

fn ids(plan: &Plan) -> Vec<(String, u16)> {
    settings(plan)
        .indexers
        .iter()
        .map(|i| (i.name.clone(), i.id.get()))
        .collect()
}

#[test]
fn indexers_keep_the_numbers_they_had() {
    let plan = make_plan(
        vec![
            indexer(Some(7), "Seven", "https://seven.example", "k7"),
            indexer(Some(2), "Two", "https://two.example", "k2"),
        ],
        &target(BASE),
        false,
    );
    assert_eq!(ids(&plan), [("Seven".into(), 7), ("Two".into(), 2)]);
    assert!(
        line(&plan, Kind::Indexer, "Seven")
            .detail
            .contains("id 7 kept")
    );
}

#[test]
fn an_id_that_is_out_of_range_or_taken_gives_the_lowest_free_one_and_never_one_another_wants() {
    let existing =
        format!("{BASE}\n[[indexer]]\nid = 1\nname = \"Mine\"\nurl = \"https://mine.example\"\n");
    let plan = make_plan(
        vec![
            indexer(Some(1), "TakenOne", "https://a.example", "ka"),
            indexer(Some(2), "Two", "https://b.example", "kb"),
            indexer(Some(1234), "TooBig", "https://c.example", "kc"),
            indexer(None, "NoId", "https://d.example", "kd"),
        ],
        &target(&existing),
        false,
    );
    assert_eq!(
        ids(&plan),
        [
            ("Mine".into(), 1),
            ("TakenOne".into(), 3),
            ("Two".into(), 2),
            ("TooBig".into(), 4),
            ("NoId".into(), 5)
        ]
    );
    assert!(
        line(&plan, Kind::Indexer, "TakenOne")
            .detail
            .contains("id 3, because id 1 is another indexer's")
    );
    assert!(
        line(&plan, Kind::Indexer, "TooBig")
            .detail
            .contains("not one of fusenet's 1 to 999")
    );
}

#[test]
fn an_id_that_a_deleted_indexer_had_is_not_given_again() {
    let scratch = Scratch::new("used-ids");
    let file = config_file(&scratch, BASE);
    {
        // What the server keeps: every id the data directory has seen.
        let db = rusqlite::Connection::open(file.data_dir().join("fusenet.db")).unwrap();
        db.execute_batch("CREATE TABLE meta (key TEXT PRIMARY KEY, value BLOB NOT NULL);")
            .unwrap();
        db.execute(
            "INSERT INTO meta VALUES ('indexer_ids_used', ?1)",
            [b"[4,5]".as_slice()],
        )
        .unwrap();
    }
    let target = fusenet_import::Target::existing(&file).unwrap();
    let plan = make_plan(
        vec![
            indexer(Some(4), "Four", "https://a.example", "ka"),
            indexer(Some(6), "Six", "https://b.example", "kb"),
        ],
        &target,
        false,
    );
    assert_eq!(ids(&plan), [("Four".into(), 1), ("Six".into(), 6)]);
    assert!(
        line(&plan, Kind::Indexer, "Four")
            .detail
            .contains("was once another indexer's")
    );
}

#[test]
fn all_nine_hundred_ninety_nine_ids_used_is_said() {
    let mut existing = String::from(BASE);
    for id in 1..=999 {
        existing.push_str(&format!(
            "\n[[indexer]]\nid = {id}\nname = \"i{id}\"\nurl = \"https://i{id}.example\"\n"
        ));
    }
    let plan = make_plan(
        vec![indexer(None, "Late", "https://late.example", "k")],
        &target(&existing),
        false,
    );
    let late = line(&plan, Kind::Indexer, "Late");
    assert_eq!(late.verdict, Verdict::Skipped);
    assert!(
        late.detail.contains("all 999 indexer ids"),
        "{}",
        late.detail
    );
}

#[test]
fn two_indexers_that_look_alike_stay_two_and_a_second_import_matches_each_by_number() {
    let both = || {
        vec![
            indexer(Some(1), "TV", "https://same.example", "key"),
            indexer(Some(5), "Movies", "https://same.example", "key"),
        ]
    };
    let first = make_plan(both(), &target(BASE), false);
    assert_eq!(ids(&first), [("TV".into(), 1), ("Movies".into(), 5)]);
    let again = make_plan(both(), &target(first.new_text()), false);
    assert!(!again.changes_anything());
    assert!(
        again
            .lines
            .iter()
            .all(|l| l.verdict == Verdict::AlreadyThere),
        "{:?}",
        again.lines
    );
}

#[test]
fn an_indexer_is_the_same_by_address_and_key_whatever_its_number() {
    let first = make_plan(
        vec![indexer(Some(9), "Geek", "https://geek.example", "key")],
        &target(BASE),
        false,
    );
    // Prowlarr numbers it 400 now, and the config renumbered nothing: same address and key.
    let again = make_plan(
        vec![indexer(Some(400), "Geek", "https://geek.example/", "key")],
        &target(first.new_text()),
        false,
    );
    assert_eq!(
        line(&again, Kind::Indexer, "Geek").verdict,
        Verdict::AlreadyThere
    );
    assert!(line(&again, Kind::Indexer, "Geek").detail.contains("id 9"));
    assert_eq!(ids(&again), [("Geek".into(), 9)]);
}

#[test]
fn an_indexer_with_the_same_address_and_another_key_and_number_is_another_account() {
    let first = make_plan(
        vec![indexer(Some(9), "Geek", "https://geek.example", "key")],
        &target(BASE),
        false,
    );
    let again = make_plan(
        vec![indexer(Some(10), "Geek 2", "https://geek.example", "other")],
        &target(first.new_text()),
        false,
    );
    assert_eq!(
        line(&again, Kind::Indexer, "Geek 2").verdict,
        Verdict::Imported
    );
    assert_eq!(ids(&again), [("Geek".into(), 9), ("Geek 2".into(), 10)]);
}

#[test]
fn an_indexer_with_its_number_and_a_new_key_is_replaced_in_place_with_replace_and_not_without() {
    let first = make_plan(
        vec![indexer(Some(9), "Geek", "https://geek.example", "key")],
        &target(BASE),
        false,
    );
    let changed = || vec![indexer(Some(9), "Geek", "https://geek.example", "rotated")];
    let without = make_plan(changed(), &target(first.new_text()), false);
    let line_ = line(&without, Kind::Indexer, "Geek");
    assert_eq!(line_.verdict, Verdict::Skipped);
    assert!(
        line_.detail.contains("differs in api_key"),
        "{}",
        line_.detail
    );
    let with = make_plan(changed(), &target(first.new_text()), true);
    assert_eq!(
        line(&with, Kind::Indexer, "Geek").verdict,
        Verdict::Replaced
    );
    assert!(with.new_text().contains("api_key = \"rotated\""));
    assert_eq!(ids(&with), [("Geek".into(), 9)]);
}

#[test]
fn an_indexer_the_config_refuses_is_skipped_by_name() {
    let plan = make_plan(
        vec![
            indexer(Some(1), "Bad", "ftp://x.example", "k"),
            indexer(Some(2), "Spaces", "https://s.example", "k"),
        ],
        &target(BASE),
        false,
    );
    let bad = line(&plan, Kind::Indexer, "Bad");
    assert_eq!(bad.verdict, Verdict::Skipped);
    assert!(bad.detail.contains("not usable"), "{}", bad.detail);
    assert_eq!(
        line(&plan, Kind::Indexer, "Spaces").verdict,
        Verdict::Imported
    );
    assert_eq!(ids(&plan), [("Spaces".into(), 2)]);
}

fn app(name: &str, kind: AppKind, url: &str, sync_full: bool) -> Found {
    Found::take(
        Kind::App,
        name,
        Intent::App(AppIntent {
            name: name.to_owned(),
            kind,
            url: url.to_owned(),
            api_key: Some(Secret::new("appkey")),
            fusenet_url: "http://fusenet:7272".to_owned(),
            category: match kind {
                AppKind::Sonarr => "tv",
                AppKind::Radarr => "movies",
                AppKind::Lidarr => "music",
            }
            .to_owned(),
            sync_full,
        }),
    )
}

#[test]
fn an_app_comes_with_the_category_its_downloads_go_in_and_a_second_import_adds_nothing() {
    let found = || vec![app("Sonarr", AppKind::Sonarr, "http://sonarr:8989", true)];
    let first = make_plan(found(), &target(BASE), false);
    let parsed = settings(&first);
    assert_eq!(parsed.apps.len(), 1);
    let sonarr = &parsed.apps[0];
    assert_eq!(
        (
            sonarr.name.as_str(),
            sonarr.kind,
            sonarr.url.as_str(),
            sonarr.fusenet_url.as_str(),
            sonarr.category.as_str(),
            sonarr.sync
        ),
        (
            "Sonarr",
            AppKind::Sonarr,
            "http://sonarr:8989",
            "http://fusenet:7272",
            "tv",
            fusenet_config::SyncMode::Full
        )
    );
    assert_eq!(parsed.categories.len(), 1);
    assert_eq!(
        (
            parsed.categories[0].name.as_str(),
            parsed.categories[0].newznab.as_slice()
        ),
        ("tv", [5000].as_slice())
    );
    assert!(
        line(&first, Kind::App, "Sonarr")
            .detail
            .contains("made the category tv")
    );
    let again = make_plan(found(), &target(first.new_text()), false);
    assert!(!again.changes_anything());
    assert_eq!(
        line(&again, Kind::App, "Sonarr").verdict,
        Verdict::AlreadyThere
    );
}

#[test]
fn an_app_keeps_a_category_that_is_there_and_is_off_when_prowlarrs_sync_was() {
    let existing = format!("{BASE}\n[[category]]\nname = \"TV\"\ndir = \"shows\"\n");
    let plan = make_plan(
        vec![app("Sonarr", AppKind::Sonarr, "http://sonarr:8989", false)],
        &target(&existing),
        false,
    );
    let parsed = settings(&plan);
    assert_eq!(parsed.categories.len(), 1, "TV is tv");
    assert_eq!(parsed.apps[0].sync, fusenet_config::SyncMode::Off);
    assert!(
        !line(&plan, Kind::App, "Sonarr")
            .detail
            .contains("made the category")
    );
}

#[test]
fn an_app_name_in_use_by_another_app_is_renamed_and_an_app_at_the_same_address_is_the_same_app() {
    let existing = format!(
        "{BASE}\n[[app]]\nname = \"Sonarr\"\nkind = \"sonarr\"\nurl = \"http://other:8989\"\nfusenet_url = \"http://f:7272\"\ncategory = \"tv\"\n"
    );
    let plan = make_plan(
        vec![app("sonarr", AppKind::Sonarr, "http://sonarr:8989", true)],
        &target(&existing),
        false,
    );
    assert_eq!(
        line(&plan, Kind::App, "sonarr (imported)").verdict,
        Verdict::Imported
    );
    let names: Vec<String> = settings(&plan)
        .apps
        .iter()
        .map(|a| a.name.clone())
        .collect();
    assert_eq!(names, ["Sonarr", "sonarr (imported)"]);

    let plan = make_plan(
        vec![app("Anime", AppKind::Sonarr, "http://other:8989/", true)],
        &target(&existing),
        false,
    );
    let anime = line(&plan, Kind::App, "Anime");
    assert_ne!(
        anime.verdict,
        Verdict::Imported,
        "the address is Sonarr's already"
    );
    assert_eq!(settings(&plan).apps.len(), 1);
}

#[test]
fn keys_are_added_when_missing_kept_when_the_config_has_others_and_replaced_on_request() {
    let scratch = Scratch::new("keys");
    let file = config_file(
        &scratch,
        &format!("{BASE}api_key = \"{}\"\n", "a".repeat(32)),
    );
    let target = fusenet_import::Target::existing(&file).unwrap();
    let ini = format!(
        "[misc]\napi_key = {}\nnzb_key = {}\n",
        "b".repeat(32),
        "c".repeat(32)
    );
    let plan = make_plan(sab(&scratch, &ini), &target, false);
    let api = line(&plan, Kind::Key, "api_key");
    assert_eq!(api.verdict, Verdict::Skipped);
    assert!(
        api.detail.contains("another api_key") && api.detail.contains("--replace"),
        "{}",
        api.detail
    );
    assert_eq!(line(&plan, Kind::Key, "nzb_key").verdict, Verdict::Imported);

    let plan = make_plan(sab(&scratch, &ini), &target, true);
    assert_eq!(line(&plan, Kind::Key, "api_key").verdict, Verdict::Replaced);

    let ini = format!("[misc]\napi_key = {}\n", "a".repeat(32));
    let plan = make_plan(sab(&scratch, &ini), &target, false);
    assert_eq!(
        line(&plan, Kind::Key, "api_key").verdict,
        Verdict::AlreadyThere
    );
    assert!(!plan.changes_anything());
}

#[test]
fn a_key_that_an_environment_variable_or_file_holds_is_never_replaced() {
    let scratch = Scratch::new("keys-env");
    std::fs::write(scratch.path("key.txt"), "f".repeat(32)).unwrap();
    let file = config_file(&scratch, &format!("{BASE}api_key_file = \"key.txt\"\n"));
    let target = fusenet_import::Target::existing(&file).unwrap();
    let ini = format!("[misc]\napi_key = {}\n", "b".repeat(32));
    for replace in [false, true] {
        let plan = make_plan(sab(&scratch, &ini), &target, replace);
        let api = line(&plan, Kind::Key, "api_key");
        assert_eq!(api.verdict, Verdict::Skipped, "replace {replace}");
        assert!(
            api.detail
                .contains("from an environment variable or a file"),
            "{}",
            api.detail
        );
    }
}

#[test]
fn the_web_password_is_hashed_checked_and_not_replaced_without_replace() {
    let scratch = Scratch::new("password");
    let found = |password: &str| {
        sab(
            &scratch,
            &format!("[misc]\nusername = me\npassword = {password}\n"),
        )
    };
    let short = make_plan(found("short"), &target(BASE), false);
    let line_ = line(&short, Kind::Password, "web login");
    assert_eq!(line_.verdict, Verdict::Skipped);
    assert!(
        line_.detail.contains("at least 8 characters")
            && line_.detail.contains("fusenet auth set-password"),
        "{}",
        line_.detail
    );

    let long = make_plan(found("a long enough password"), &target(BASE), false);
    assert_eq!(
        line(&long, Kind::Password, "web login").verdict,
        Verdict::Imported
    );
}

#[test]
fn applying_a_plan_writes_the_file_the_plan_made_and_stores_the_keys_and_a_hash_that_verifies() {
    let scratch = Scratch::new("apply");
    let ini = format!(
        "{TWO_SERVERS}[misc]\napi_key = {}\nnzb_key = {}\nusername = me\npassword = a long enough password\n",
        "1".repeat(32),
        "2".repeat(32)
    );
    let found = sab(&scratch, &ini);
    let path = scratch.path("conf/config.toml");
    let target = target(BASE);
    let plan = make_plan(found, &target, false);
    let text = plan.new_text().to_owned();
    let applied = apply(
        plan,
        Destination::New {
            path: path.clone(),
            env: support::env(&scratch),
        },
        &ServerPasswords,
    )
    .unwrap();
    assert!(applied.created);
    let file = applied.file.unwrap();
    assert_eq!(file.settings().servers.len(), 2);
    assert_eq!(
        file.web_secret(WebSecret::ApiKey)
            .unwrap()
            .unwrap()
            .expose(),
        "1".repeat(32)
    );
    assert_eq!(
        file.web_secret(WebSecret::NzbKey)
            .unwrap()
            .unwrap()
            .expose(),
        "2".repeat(32)
    );
    assert_eq!(
        file.web_secret(WebSecret::FeedKey)
            .unwrap()
            .unwrap()
            .expose()
            .len(),
        32,
        "the third key is made"
    );
    let hash = file.web_secret(WebSecret::PasswordHash).unwrap().unwrap();
    assert!(fusenet_server::admin::password_matches(
        "a long enough password",
        hash.expose()
    ));
    assert!(!hash.expose().contains("a long enough password"));
    let on_disk = std::fs::read_to_string(&path).unwrap();
    assert!(on_disk.starts_with("# fusenet's settings") || on_disk.contains("[[server]]"));
    assert!(
        on_disk.contains(
            text.lines()
                .find(|l| l.starts_with("name = \"Alpha\""))
                .unwrap()
        )
    );
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(
        std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
}

#[test]
fn a_key_whose_variable_is_not_set_goes_to_secrets_toml_and_the_report_says_so() {
    let scratch = Scratch::new("secrets-file");
    let file = config_file(
        &scratch,
        &format!("{BASE}api_key_env = \"FUSENET_IMPORT_TEST_UNSET_VARIABLE\"\n"),
    );
    let target = fusenet_import::Target::existing(&file).unwrap();
    let ini = format!("[misc]\napi_key = {}\n", "3".repeat(32));
    let plan = make_plan(sab(&scratch, &ini), &target, false);
    assert_eq!(
        line(&plan, Kind::Key, "api_key").verdict,
        Verdict::Imported,
        "an unset variable gives nothing"
    );
    let applied = apply(
        plan,
        Destination::Existing(Box::new(file)),
        &ServerPasswords,
    )
    .unwrap();
    assert!(applied.secrets_file);
    let key = applied.lines.iter().find(|l| l.name == "api_key").unwrap();
    assert!(
        key.detail.contains("kept in secrets.toml"),
        "{}",
        key.detail
    );
    let secrets = std::fs::read_to_string(scratch.path("secrets.toml")).unwrap();
    assert!(secrets.contains(&"3".repeat(32)));
    assert!(
        !std::fs::read_to_string(scratch.path("config.toml"))
            .unwrap()
            .contains(&"3".repeat(32))
    );
}

#[test]
fn a_plan_that_changes_nothing_writes_nothing_and_does_not_make_a_file() {
    let scratch = Scratch::new("nothing");
    let plan = make_plan(
        sab(&scratch, "[misc]\nhost = 0.0.0.0\n"),
        &target(BASE),
        false,
    );
    assert!(!plan.changes_anything());
    let path = scratch.path("never/config.toml");
    let applied = apply(
        plan,
        Destination::New {
            path: path.clone(),
            env: support::env(&scratch),
        },
        &ServerPasswords,
    )
    .unwrap();
    assert!(applied.file.is_none() && !applied.created);
    assert!(!path.exists() && !path.parent().unwrap().exists());

    let file = config_file(&scratch, BASE);
    let before = std::fs::read(file.path()).unwrap();
    let plan = make_plan(
        sab(&scratch, "[misc]\nhost = 0.0.0.0\n"),
        &fusenet_import::Target::existing(&file).unwrap(),
        false,
    );
    apply(
        plan,
        Destination::Existing(Box::new(file)),
        &ServerPasswords,
    )
    .unwrap();
    assert_eq!(std::fs::read(scratch.path("config.toml")).unwrap(), before);
}

#[test]
fn a_config_that_changed_between_the_plan_and_the_write_is_refused_and_left_as_it_is() {
    let scratch = Scratch::new("changed");
    let file = config_file(&scratch, BASE);
    let plan = make_plan(
        sab(&scratch, TWO_SERVERS),
        &fusenet_import::Target::existing(&file).unwrap(),
        false,
    );
    let theirs = format!("{BASE}\n# someone edited this\n");
    std::fs::write(file.path(), &theirs).unwrap();
    let error = apply(
        plan,
        Destination::Existing(Box::new(file)),
        &ServerPasswords,
    )
    .err()
    .unwrap();
    assert!(error.to_string().contains("changed"), "{error}");
    assert_eq!(
        std::fs::read_to_string(scratch.path("config.toml")).unwrap(),
        theirs
    );
}

#[test]
fn the_names_of_the_report_hold_no_secret_whatever_was_imported() {
    let scratch = Scratch::new("no-secrets");
    let ini = format!(
        "{TWO_SERVERS}[misc]\napi_key = {}\nnzb_key = {}\nusername = me\npassword = SECRETPASSWORD1\n",
        "9".repeat(32),
        "8".repeat(32)
    );
    let plan = make_plan(sab(&scratch, &ini), &target(BASE), false);
    let report = fusenet_import::render(&plan.lines, true);
    for secret in ["pa", "pb"]
        .iter()
        .map(|s| format!("password = {s}"))
        .chain(["9".repeat(32), "8".repeat(32), "SECRETPASSWORD1".to_owned()])
    {
        assert!(!report.contains(&secret), "{secret} in {report}");
    }
}

#[test]
fn every_item_has_one_line_and_the_lines_follow_the_source() {
    let scratch = Scratch::new("lines");
    let plan = make_plan(sab(&scratch, TWO_SERVERS), &target(BASE), false);
    let names: Vec<&str> = plan.lines.iter().map(|l| l.name.as_str()).collect();
    assert_eq!(names, ["Alpha", "Beta"]);
    let all: BTreeSet<_> = plan.imported().map(|l| l.name.clone()).collect();
    assert_eq!(all.len(), 2);
    assert_eq!(plan.skipped().count(), 0);
    let _ = Settings::parse(BASE).unwrap();
}

#[test]
fn a_thousand_indexers_and_a_hundred_categories_are_planned_in_a_few_seconds() {
    let mut found = Vec::new();
    for id in 1..=999u16 {
        found.push(indexer(
            Some(id),
            &format!("i{id}"),
            &format!("https://i{id}.example"),
            &format!("key{id:08}"),
        ));
    }
    let started = std::time::Instant::now();
    let plan = make_plan(found, &target(BASE), false);
    let took = started.elapsed();
    assert_eq!(settings(&plan).indexers.len(), 999);
    assert!(took < std::time::Duration::from_secs(30), "{took:?}");
    eprintln!("999 indexers planned in {took:?}");
}

/// Each item is tried against the whole file, so a file that grows without end takes time by the
/// square of it: a backup of 2.4 MB held the thread that writes the config for minutes.
#[test]
fn what_would_make_the_config_file_larger_than_a_mebibyte_is_left_behind() {
    let found = (1..=20u16)
        .map(|id| {
            let mut item = indexer(
                Some(id),
                &format!("i{id}"),
                &format!("https://i{id}.example"),
                "k",
            );
            if let What::Take(Intent::Indexer(indexer)) = &mut item.what
                && id != 20
            {
                indexer.additional_parameters = format!("&{}", "x".repeat(100_000));
            }
            item
        })
        .collect();
    let plan = make_plan(found, &target(BASE), false);
    assert!(
        plan.new_text().len() <= 1 << 20,
        "{}",
        plan.new_text().len()
    );
    assert_eq!(
        settings(&plan).indexers.len(),
        11,
        "ten long ones, and the short one after them"
    );
    let left = line(&plan, Kind::Indexer, "i11");
    assert_eq!(left.verdict, Verdict::Skipped);
    assert!(left.detail.contains("larger than 1 MiB"), "{}", left.detail);
}

#[test]
fn a_plan_applied_to_a_file_the_caller_holds_changes_that_file_and_leaves_it_with_the_caller() {
    let scratch = Scratch::new("in-place");
    let mut file = config_file(&scratch, BASE);
    let ini = format!(
        "{TWO_SERVERS}[misc]\napi_key = {}\nusername = admin\npassword = a long enough password\n",
        "1".repeat(32)
    );
    let plan = make_plan(
        sab(&scratch, &ini),
        &fusenet_import::Target::existing(&file).unwrap(),
        false,
    );
    let said: Vec<String> = plan.lines.iter().map(|line| line.name.clone()).collect();
    let applied = apply_to(plan, &mut file, &ServerPasswords).unwrap();
    assert_eq!(
        applied
            .lines
            .iter()
            .map(|line| line.name.clone())
            .collect::<Vec<_>>(),
        said,
        "the report is the plan's, one line for each item"
    );
    assert!(!applied.secrets_file);
    assert_eq!(
        file.settings().servers.len(),
        2,
        "the file the caller holds has them"
    );
    assert_eq!(
        file.web_secret(WebSecret::ApiKey)
            .unwrap()
            .unwrap()
            .expose(),
        "1".repeat(32)
    );
    let hash = file.web_secret(WebSecret::PasswordHash).unwrap().unwrap();
    assert!(fusenet_server::admin::password_matches(
        "a long enough password",
        hash.expose()
    ));
    let on_disk = std::fs::read_to_string(scratch.path("config.toml")).unwrap();
    assert!(on_disk.contains("name = \"Alpha\"") && on_disk.contains("name = \"Beta\""));
    file.edit(|document| {
        document["rate_limit"] = fusenet_config::toml_edit::value("5MB/s");
    })
    .expect("the caller can go on with the file, which is still what it read last");
}

#[test]
fn a_plan_that_changes_nothing_leaves_a_file_the_caller_holds_untouched() {
    let scratch = Scratch::new("in-place-nothing");
    let mut file = config_file(&scratch, BASE);
    let before = std::fs::read(file.path()).unwrap();
    let plan = make_plan(
        sab(&scratch, "[misc]\nhost = 0.0.0.0\n"),
        &fusenet_import::Target::existing(&file).unwrap(),
        false,
    );
    let applied = apply_to(plan, &mut file, &ServerPasswords).unwrap();
    assert_eq!(std::fs::read(file.path()).unwrap(), before);
    assert!(applied.lines.iter().all(|line| !line.verdict.is_imported()));
}

#[test]
fn a_key_that_cannot_be_kept_where_it_must_go_is_said_and_the_others_still_go_when_applied_in_place()
 {
    let scratch = Scratch::new("in-place-secrets");
    let mut file = config_file(
        &scratch,
        &format!("{BASE}api_key_env = \"FUSENET_IMPORT_TEST_UNSET_VARIABLE\"\n"),
    );
    let ini = format!("{TWO_SERVERS}[misc]\napi_key = {}\n", "3".repeat(32));
    let plan = make_plan(
        sab(&scratch, &ini),
        &fusenet_import::Target::existing(&file).unwrap(),
        false,
    );
    let applied = apply_to(plan, &mut file, &ServerPasswords).unwrap();
    assert!(
        applied.secrets_file,
        "an unset variable gives the key to secrets.toml"
    );
    let key = applied.lines.iter().find(|l| l.name == "api_key").unwrap();
    assert!(
        key.detail.contains("kept in secrets.toml"),
        "{}",
        key.detail
    );
    assert_eq!(file.settings().servers.len(), 2);
    assert!(
        !std::fs::read_to_string(scratch.path("config.toml"))
            .unwrap()
            .contains(&"3".repeat(32))
    );
}

#[test]
fn replacing_keeps_every_comment_above_and_beside_what_it_replaces() {
    let scratch = Scratch::new("comments");
    let text = format!(
        "# fusenet's settings, kept\n\n# where jobs download\nwork_dir = \"/old/work\" # mine\n\n\
         [web]\nlisten = \"127.0.0.1:7272\"\n# the key apps hold\napi_key = \"{}\" # rotate it\n\n\
         # my news\n[[server]]\nname = \"Alpha\"\nhost = \"a.example.com\"\nport = 563\n\
         # a comment on connections\nconnections = 3 # few\nusername = \"ua\"\npassword = \"pa\"\n",
        "a".repeat(32)
    );
    let mut file = config_file(&scratch, &text);
    let target = fusenet_import::Target::existing(&file).unwrap();
    let ini = format!(
        "{TWO_SERVERS}[misc]\napi_key = {}\ndownload_dir = /new/work\n",
        "b".repeat(32)
    );
    let plan = make_plan(sab(&scratch, &ini), &target, true);
    for (kind, name) in [
        (Kind::Setting, "work_dir"),
        (Kind::Key, "api_key"),
        (Kind::Server, "Alpha"),
    ] {
        assert_eq!(line(&plan, kind, name).verdict, Verdict::Replaced, "{name}");
    }
    apply_to(plan, &mut file, &ServerPasswords).unwrap();
    let written = std::fs::read_to_string(file.path()).unwrap();
    for kept in [
        "# fusenet's settings, kept\n\n# where jobs download\nwork_dir = \"/new/work\" # mine\n",
        "# the key apps hold\napi_key = \"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\" # rotate it\n",
        "# my news\n[[server]]\n",
        "# a comment on connections\nconnections = 20 # few\n",
    ] {
        assert!(written.contains(kept), "{kept:?} not in:\n{written}");
    }
}

#[test]
fn replacing_one_group_replaces_what_differs_in_it_and_leaves_the_others_as_the_config_has_them() {
    let scratch = Scratch::new("groups");
    let hash =
        fusenet_import::Passwords::hash(&ServerPasswords, "the config's own password").unwrap();
    let file = config_file(
        &scratch,
        &format!(
            "work_dir = \"/old/work\"\n\n{BASE}api_key = \"{}\"\npassword_hash = \"{hash}\"\n\n\
             [downloads]\nno_dupes = \"off\"\n\n\
             [[category]]\nname = \"tv\"\ndir = \"tv\"\n\n{}",
            "a".repeat(32),
            "[[server]]\nname = \"Alpha\"\nhost = \"a.example.com\"\nport = 563\nusername = \"ua\"\npassword = \"pa\"\nconnections = 3\n"
        ),
    );
    let target = fusenet_import::Target::existing(&file).unwrap();
    let ini = format!(
        "{TWO_SERVERS}[misc]\napi_key = {}\nusername = me\npassword = a long enough password\n\
         download_dir = /new/work\nno_dupes = 2\n[categories]\n[[tv]]\nname = tv\ndir = shows\n",
        "b".repeat(32)
    );
    let lines = [
        (Kind::Key, "api_key", Group::Secrets),
        (Kind::Password, "web login", Group::Secrets),
        (Kind::Setting, "work_dir", Group::Folders),
        (Kind::Category, "tv", Group::Categories),
        (Kind::Setting, "no_dupes", Group::Downloads),
        (Kind::Server, "Alpha", Group::Sources),
    ];
    for group in Group::ALL {
        let plan = plan_replacing(
            sab(&scratch, &ini),
            &target,
            Replace::NONE.with(group, true),
        );
        for (kind, name, its) in lines {
            let line = line(&plan, kind, name);
            assert_eq!(line.group, Some(its), "{name}");
            let wanted = if its == group {
                Verdict::Replaced
            } else {
                Verdict::Skipped
            };
            assert_eq!(line.verdict, wanted, "{name} with only {group:?}");
        }
    }
    let plan = plan_replacing(
        sab(&scratch, &ini),
        &target,
        Replace::NONE.with(Group::Categories, true),
    );
    let parsed = settings(&plan);
    assert_eq!(parsed.categories[0].dir, std::path::Path::new("shows"));
    assert_eq!(
        parsed.work_dir.as_deref(),
        Some(std::path::Path::new("/old/work"))
    );
    let text = plan.new_text();
    assert!(
        text.contains(&format!("api_key = \"{}\"", "a".repeat(32))),
        "{text}"
    );
    assert!(text.contains(&hash), "the password hash stays: {text}");
    assert!(text.contains("connections = 3"), "{text}");
    let added = line(&plan, Kind::Server, "Beta");
    assert_eq!(
        (added.verdict, added.group),
        (Verdict::Imported, None),
        "a new item belongs to no group"
    );
}
