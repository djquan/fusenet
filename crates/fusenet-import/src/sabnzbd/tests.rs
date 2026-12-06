use std::path::Path;

use fusenet_config::{NoDupes, Priority, WebSecret};

use super::*;
use crate::model::{Found, Intent, Kind, What, format_bytes};

fn read_ini(text: &str) -> Vec<Found> {
    read(text.as_bytes(), Path::new("/etc/sab")).unwrap()
}

fn intent<'a>(found: &'a [Found], kind: Kind, name: &str) -> &'a Intent {
    let item = found
        .iter()
        .find(|item| item.kind == kind && item.name == name)
        .unwrap_or_else(|| panic!("no {kind:?} {name}: {:?}", names(found)));
    match &item.what {
        What::Take(intent) => intent,
        What::Skip(reason) => panic!("{name} was skipped: {reason}"),
    }
}

fn reason<'a>(found: &'a [Found], kind: Kind, name: &str) -> &'a str {
    let item = found
        .iter()
        .find(|item| item.kind == kind && item.name == name)
        .unwrap_or_else(|| panic!("no {kind:?} {name}: {:?}", names(found)));
    match &item.what {
        What::Skip(reason) => reason,
        What::Take(_) => panic!("{name} was taken"),
    }
}

fn notes<'a>(found: &'a [Found], kind: Kind, name: &str) -> &'a [String] {
    &found
        .iter()
        .find(|item| item.kind == kind && item.name == name)
        .unwrap()
        .notes
}

fn names(found: &[Found]) -> Vec<String> {
    found
        .iter()
        .map(|item| format!("{}:{}", item.kind.label(), item.name))
        .collect()
}

fn server(found: &[Found], name: &str) -> ServerIntent {
    match intent(found, Kind::Server, name) {
        Intent::Server(server) => server.clone(),
        other => panic!("{other:?}"),
    }
}

fn category(found: &[Found], name: &str) -> CategoryIntent {
    match intent(found, Kind::Category, name) {
        Intent::Category(category) => category.clone(),
        other => panic!("{other:?}"),
    }
}

fn setting(found: &[Found], name: &str) -> Setting {
    match intent(found, Kind::Setting, name) {
        Intent::Setting(setting) => setting.clone(),
        other => panic!("{other:?}"),
    }
}

// What SABnzbd 4.5.4's own `encode_password` made of these, and its `decode_password` read back.
// `€ uro` is the one it cannot read back: a character over 255 takes four digits, and the reader
// takes two at a time, so SABnzbd itself got ` ¬ uro` and so does this.
const ENCODED_BY_SABNZBD: &[(&str, &str)] = &[
    ("hunter2", "hunter2"),
    ("pass word", "!!!encoded!!!7061737320776f7264"),
    ("caf\u{e9}", "!!!encoded!!!636166e9"),
    ("a#b", "!!!encoded!!!612362"),
    ("tab\there", "!!!encoded!!!746162 968657265"),
    ("xxxxx#", "!!!encoded!!!787878787823"),
    ("!!!", "!!!"),
];

#[test]
fn a_password_that_sabnzbd_encoded_reads_back_as_it_was() {
    for (plain, stored) in ENCODED_BY_SABNZBD {
        assert_eq!(decode_password(stored).as_deref(), Some(*plain), "{stored}");
    }
    assert_eq!(
        decode_password("!!!encoded!!!20ac2075726f").as_deref(),
        Some(" \u{ac} uro")
    );
}

#[test]
fn an_encoded_password_that_sabnzbd_could_not_read_is_not_read_either() {
    for stored in [
        "!!!encoded!!!6",
        "!!!encoded!!!zz",
        "!!!encoded!!!61g2",
        "!!!encoded!!!-5",
        "!!!encoded!!!  ",
        "!!!encoded!!!\u{e9}\u{e9}",
    ] {
        assert_eq!(decode_password(stored), None, "{stored:?}");
    }
}

#[test]
fn an_encoded_password_may_be_upper_case_empty_or_have_a_plus_sign() {
    assert_eq!(decode_password("!!!encoded!!!4A4b").as_deref(), Some("JK"));
    assert_eq!(decode_password("!!!encoded!!!").as_deref(), Some(""));
    assert_eq!(decode_password("!!!encoded!!!+5").as_deref(), Some("\u{5}"));
    assert_eq!(
        decode_password("not !!!encoded!!!61").as_deref(),
        Some("not !!!encoded!!!61")
    );
}

#[test]
fn sizes_are_read_as_sabnzbd_reads_them() {
    for (text, bytes) in [
        ("50M", Some(50 * 1024 * 1024)),
        ("50m", Some(50 * 1024 * 1024)),
        ("50 M", Some(50 * 1024 * 1024)),
        ("10G", Some(10 << 30)),
        ("1.5G", Some(3 << 29)),
        ("512K", Some(512 * 1024)),
        ("100", Some(100)),
        ("1T", Some(1 << 40)),
        ("50MB", Some(50 * 1024 * 1024)),
        ("0", None),
        ("0.5", None),
        ("", None),
        ("fast", None),
        ("-1", Some(1)),
    ] {
        assert_eq!(from_units(text), bytes, "{text:?}");
    }
}

#[test]
fn bytes_are_written_in_the_largest_unit_that_is_exact() {
    assert_eq!(format_bytes(50 * 1024 * 1024), "50MiB");
    assert_eq!(format_bytes(3 << 29), "1536MiB");
    assert_eq!(format_bytes(10 << 30), "10GiB");
    assert_eq!(format_bytes(1500), "1500");
    assert_eq!(format_bytes(2048), "2KiB");
}

#[test]
fn a_server_keeps_its_host_login_connections_priority_and_name() {
    let found = read_ini(
        "[servers]\n[[a.example.com]]\nname = a.example.com\ndisplayname = Alpha\nhost = a.example.com\nport = 563\nssl = 1\nssl_verify = 3\nusername = u\npassword = !!!encoded!!!7061737320776f7264\nconnections = 20\npriority = 2\nenable = 1\n",
    );
    let s = server(&found, "Alpha");
    assert_eq!(s.host, "a.example.com");
    assert_eq!(s.port, Some(563));
    assert!(s.tls);
    assert_eq!(s.username.as_deref(), Some("u"));
    assert_eq!(s.password.as_ref().unwrap().expose(), "pass word");
    assert_eq!((s.connections, s.priority, s.enabled), (20, 2, true));
}

#[test]
fn a_server_without_a_display_name_is_named_by_its_section() {
    let found = read_ini("[servers]\n[[b.example.com]]\nhost = b.example.com\nssl = 0\n");
    let s = server(&found, "b.example.com");
    assert!(!s.tls);
    assert_eq!(s.port, None);
    assert_eq!(s.connections, 8, "SABnzbd's default");
    assert!(s.enabled);
}

#[test]
fn a_disabled_server_is_taken_and_stays_disabled() {
    let found = read_ini("[servers]\n[[c]]\nhost = c.example.com\nenable = 0\n");
    assert!(!server(&found, "c").enabled);
}

#[test]
fn servers_that_cannot_be_used_are_listed_with_the_reason() {
    let found = read_ini(
        "[servers]\n[[nohost]]\nhost = \"\"\n[[badport]]\nhost = h\nport = 70000\n[[noconn]]\nhost = h\nconnections = 0\n[[prio]]\nhost = h\npriority = 300\n[[badpw]]\nhost = h\npassword = !!!encoded!!!6\n",
    );
    assert_eq!(reason(&found, Kind::Server, "nohost"), "it has no host");
    assert!(reason(&found, Kind::Server, "badport").contains("`70000` is not a port"));
    assert!(reason(&found, Kind::Server, "noconn").contains("`0` are not a number of 1 or more"));
    assert!(reason(&found, Kind::Server, "prio").contains("300 is more than fusenet's 255"));
    assert!(reason(&found, Kind::Server, "badpw").contains("damaged"));
}

#[test]
fn what_of_a_server_is_left_behind_is_said_and_no_secret_is_in_it() {
    let found = read_ini(
        "[servers]\n[[x]]\nhost = h\nssl = 1\nssl_verify = 0\noptional = 1\nretention = 3000\nquota = 50G\nusername = u\npassword = s3cr3t\n",
    );
    let said = notes(&found, Kind::Server, "x").join(" | ");
    assert!(said.contains("ssl_verify 0"), "{said}");
    assert!(said.contains("`optional` is not copied"), "{said}");
    assert!(said.contains("`retention` is not copied"), "{said}");
    assert!(said.contains("`quota` is not copied"), "{said}");
    assert!(!said.contains("s3cr3t"), "{said}");
}

#[test]
fn a_category_keeps_its_folder_level_priority_script_and_newznab_numbers() {
    let found = read_ini(
        "[categories]\n[[tv]]\nname = tv\npp = 2\nscript = notify.sh\ndir = TV/Shows\nnewzbin = \"5030, 5040\"\npriority = 1\n",
    );
    let c = category(&found, "tv");
    assert_eq!(c.dir.as_deref(), Some("TV/Shows"));
    assert_eq!(c.pp, Some(2));
    assert_eq!(c.script.as_deref(), Some("notify.sh"));
    assert_eq!(c.newznab, [5030, 5040]);
    assert_eq!(c.priority, Priority::High);
}

#[test]
fn the_priorities_of_sabnzbd_become_the_ones_fusenet_has() {
    for (sab, fusenet) in [
        ("-100", Priority::Default),
        ("-1", Priority::Low),
        ("0", Priority::Normal),
        ("1", Priority::High),
        ("2", Priority::Force),
    ] {
        let found = read_ini(&format!("[categories]\n[[c]]\npriority = {sab}\n"));
        assert_eq!(category(&found, "c").priority, fusenet, "{sab}");
        assert!(notes(&found, Kind::Category, "c").is_empty(), "{sab}");
    }
    let found = read_ini("[categories]\n[[c]]\npriority = -2\n");
    assert_eq!(category(&found, "c").priority, Priority::Default);
    assert!(
        notes(&found, Kind::Category, "c")[0].contains("priority -2 has no fusenet equivalent")
    );
}

#[test]
fn a_script_of_default_is_no_key_and_none_is_kept_for_a_category_but_not_for_the_default_one() {
    let found = read_ini(
        "[categories]\n[[*]]\nscript = None\n[[a]]\nscript = Default\n[[b]]\nscript = None\n",
    );
    assert_eq!(category(&found, "*").script, None);
    assert_eq!(category(&found, "a").script, None);
    assert_eq!(category(&found, "b").script.as_deref(), Some("None"));
}

#[test]
fn a_category_with_no_folder_gets_the_one_named_like_it_and_the_report_says_so() {
    let found = read_ini("[categories]\n[[*]]\ndir = \"\"\n[[anime hd]]\ndir = \"\"\n");
    assert_eq!(category(&found, "*").dir, None);
    assert!(notes(&found, Kind::Category, "*").is_empty());
    assert_eq!(category(&found, "anime hd").dir, None);
    assert!(notes(&found, Kind::Category, "anime hd")[0].contains("complete folder itself"));
}

#[test]
fn newznab_categories_that_are_names_are_said_and_those_out_of_range_are_not_kept() {
    let found = read_ini("[categories]\n[[c]]\nnewzbin = 5030, Movies > HD, 999, 5030, 7000000\n");
    let c = category(&found, "c");
    assert_eq!(c.newznab, [5030]);
    let said = &notes(&found, Kind::Category, "c")[0];
    assert!(
        said.contains("Movies > HD") && said.contains("999") && said.contains("7000000"),
        "{said}"
    );
}

#[test]
fn a_pp_that_is_not_a_level_is_left_to_the_default() {
    for (sab, pp) in [
        ("0", Some(0)),
        ("3", Some(3)),
        ("-1", None),
        ("", None),
        ("7", None),
    ] {
        let found = read_ini(&format!("[categories]\n[[c]]\npp = \"{sab}\"\n"));
        assert_eq!(category(&found, "c").pp, pp, "{sab:?}");
    }
}

#[test]
fn the_two_keys_are_taken_and_the_web_login_is_decoded() {
    let found = read_ini(
        "[misc]\napi_key = aaaaaaaa\nnzb_key = bbbbbbbb\nusername = me\npassword = !!!encoded!!!756920706173732331\n",
    );
    match intent(&found, Kind::Key, "api_key") {
        Intent::Key(WebSecret::ApiKey, key) => assert_eq!(key.expose(), "aaaaaaaa"),
        other => panic!("{other:?}"),
    }
    match intent(&found, Kind::Key, "nzb_key") {
        Intent::Key(WebSecret::NzbKey, key) => assert_eq!(key.expose(), "bbbbbbbb"),
        other => panic!("{other:?}"),
    }
    match intent(&found, Kind::Password, "web login") {
        Intent::Password(password) => assert_eq!(password.expose(), "ui pass#1"),
        other => panic!("{other:?}"),
    }
    assert!(notes(&found, Kind::Password, "web login")[0].contains("user name `me` is not used"));
}

#[test]
fn a_login_needs_both_a_user_name_and_a_password_as_in_sabnzbd() {
    let found = read_ini("[misc]\nusername = me\npassword = \"\"\n");
    assert!(reason(&found, Kind::Password, "web login").contains("a user name and no password"));
    let found = read_ini("[misc]\nusername = \"\"\npassword = secret-words\n");
    let said = reason(&found, Kind::Password, "web login");
    assert!(
        said.contains("a password and no user name, so it asked for no login"),
        "{said}"
    );
    assert!(!said.contains("secret-words"));
    let found = read_ini("[misc]\nusername = \"\"\npassword = \"\"\n");
    assert!(found.iter().all(|item| item.kind != Kind::Password));
}

#[test]
fn folders_are_kept_and_a_relative_one_is_made_absolute_against_the_ini() {
    let found = read_ini(
        "[misc]\ndownload_dir = Downloads/incomplete\ncomplete_dir = /srv/complete\ndirscan_dir = \"\"\nscript_dir = scripts\n",
    );
    assert_eq!(
        setting(&found, "work_dir"),
        Setting::WorkDir("/etc/sab/Downloads/incomplete".into())
    );
    assert_eq!(
        setting(&found, "complete_dir"),
        Setting::CompleteDir("/srv/complete".into())
    );
    assert_eq!(
        setting(&found, "scripts_dir"),
        Setting::ScriptsDir("/etc/sab/scripts".into())
    );
    assert!(found.iter().all(|item| item.name != "watch_dir"));
    assert!(
        notes(&found, Kind::Setting, "work_dir")
            .iter()
            .any(|note| note.contains("relative to the folder of sabnzbd.ini"))
    );
    assert!(
        !notes(&found, Kind::Setting, "complete_dir")
            .iter()
            .any(|note| note.contains("relative"))
    );
}

#[test]
fn limits_permissions_and_duplicates_are_taken() {
    let found = read_ini(
        "[misc]\nbandwidth_max = 50M\nbandwidth_perc = 40\ndownload_free = 10G\npermissions = 775\nno_dupes = 3\n",
    );
    assert_eq!(
        setting(&found, "bandwidth_max"),
        Setting::BandwidthMax(50 << 20)
    );
    assert_eq!(setting(&found, "rate_limit"), Setting::RateLimit(20 << 20));
    assert_eq!(
        setting(&found, "download_free"),
        Setting::DownloadFree(10 << 30)
    );
    assert_eq!(
        setting(&found, "permissions"),
        Setting::Permissions("0775".into())
    );
    assert_eq!(setting(&found, "no_dupes"), Setting::NoDupes(NoDupes::Fail));
}

#[test]
fn a_speed_at_one_hundred_percent_or_with_no_maximum_is_no_limit() {
    for ini in [
        "[misc]\nbandwidth_max = 50M\nbandwidth_perc = 100\n",
        "[misc]\nbandwidth_max = 50M\nbandwidth_perc = 0\n",
        "[misc]\nbandwidth_max = \"\"\nbandwidth_perc = 40\n",
    ] {
        let found = read_ini(ini);
        assert!(found.iter().all(|item| item.name != "rate_limit"), "{ini}");
    }
}

#[test]
fn every_duplicate_mode_of_sabnzbd_has_its_policy() {
    for (mode, policy) in [
        ("1", NoDupes::Discard),
        ("2", NoDupes::Pause),
        ("3", NoDupes::Fail),
        ("4", NoDupes::Tag),
    ] {
        let found = read_ini(&format!("[misc]\nno_dupes = {mode}\n"));
        assert_eq!(setting(&found, "no_dupes"), Setting::NoDupes(policy));
    }
    let found = read_ini("[misc]\nno_dupes = 0\n");
    assert!(found.iter().all(|item| item.name != "no_dupes"));
    let found = read_ini("[misc]\nno_dupes = 9\n");
    assert!(reason(&found, Kind::Setting, "no_dupes").contains("9 is not a mode"));
}

#[test]
fn history_retention_is_taken_where_it_deletes_and_refused_where_it_archives() {
    let kept = |ini: &str| setting(&read_ini(ini), "history_retention");
    assert_eq!(
        kept("[misc]\nhistory_retention_option = number-delete\nhistory_retention_number = 500\n"),
        Setting::HistoryRetention("number:500".into())
    );
    assert_eq!(
        kept("[misc]\nhistory_retention_option = days-delete\nhistory_retention_number = 30\n"),
        Setting::HistoryRetention("days:30".into())
    );
    assert_eq!(
        kept("[misc]\nhistory_retention = 30d\n"),
        Setting::HistoryRetention("days:30".into())
    );
    assert_eq!(
        kept("[misc]\nhistory_retention = 200\n"),
        Setting::HistoryRetention("number:200".into())
    );
    for option in [
        "number-archive",
        "days-archive",
        "all-archive",
        "all-delete",
    ] {
        let found = read_ini(&format!(
            "[misc]\nhistory_retention_option = {option}\nhistory_retention_number = 5\n"
        ));
        assert!(
            reason(&found, Kind::Setting, "history_retention").contains(option),
            "{option}"
        );
    }
    let found = read_ini("[misc]\nhistory_retention_option = all\n");
    assert!(found.iter().all(|item| item.name != "history_retention"));
}

#[test]
fn what_sabnzbd_keeps_that_fusenet_cannot_is_listed_by_reason_and_unused_settings_are_not() {
    let found = read_ini(
        "[misc]\nenable_tv_sorting = 1\ntv_sort_string = %sn\nschedlines = \"1 0 6 1234567 resume \"\nquota_size = 500G\nemail_server = smtp\nsfv_check = 1\nunwanted_extensions = exe\nsomething_new = 4\nunused = 0\nempty = \"\"\nlist =,\n[rss]\n[[feed]]\nenable = 1\n[[off]]\nenable = 0\n[pushover]\npushover_enable = 1\n[prowl]\nprowl_enable = 0\n",
    );
    let others: Vec<&Found> = found
        .iter()
        .filter(|item| item.kind == Kind::Other)
        .collect();
    let line = |needle: &str| {
        others
            .iter()
            .find(|item| item.name.contains(needle))
            .unwrap_or_else(|| panic!("{needle}: {:?}", names(&found)))
    };
    assert!(line("enable_tv_sorting").name.contains("tv_sort_string"));
    assert!(line("schedlines").name.contains("quota_size"));
    assert!(line("email_server").name.contains("email_server"));
    assert!(line("sfv_check").name.contains("unwanted_extensions"));
    assert!(line("something_new").name.contains("something_new"));
    for unused in ["unused", "empty", "list"] {
        assert!(
            others
                .iter()
                .all(|item| !item.name.split(", ").any(|key| key == unused)),
            "{unused}"
        );
    }
    assert!(others.iter().any(|item| item.name == "rss feed feed"));
    assert!(others.iter().all(|item| item.name != "rss feed off"));
    assert!(
        others
            .iter()
            .any(|item| item.name == "notifications through pushover")
    );
    assert!(
        others
            .iter()
            .all(|item| item.name != "notifications through prowl")
    );
    for item in &others {
        assert!(matches!(&item.what, What::Skip(reason) if !reason.is_empty()));
    }
}

#[test]
fn no_value_of_a_secret_reaches_a_name_or_a_note() {
    let found = read_ini(
        "[misc]\napi_key = AAAAAAAA\nnzb_key = BBBBBBBB\npassword = CCCCCCCC\nusername = me\n[servers]\n[[s]]\nhost = h\nusername = u\npassword = DDDDDDDD\n",
    );
    for item in &found {
        let text = format!("{} {}", item.name, item.notes.join(" "));
        for secret in ["AAAAAAAA", "BBBBBBBB", "CCCCCCCC", "DDDDDDDD"] {
            assert!(!text.contains(secret), "{text}");
        }
    }
}

#[test]
fn a_file_that_is_not_an_ini_is_refused_by_line() {
    let error = read(b"[misc]\nthis is not a setting\n", Path::new("/")).unwrap_err();
    assert_eq!(
        error.to_string(),
        "line 2 is not a section, a `key = value` or a comment"
    );
    assert_eq!(read(b"", Path::new("/")).unwrap().len(), 0);
}

#[test]
fn the_fixture_is_read_whole() {
    let bytes = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../fixtures/import/sabnzbd/sabnzbd.ini"
    ))
    .unwrap();
    let found = read(&bytes, Path::new("/")).unwrap();
    assert_eq!(
        found
            .iter()
            .filter(|item| item.kind == Kind::Server)
            .count(),
        3
    );
    assert_eq!(
        found
            .iter()
            .filter(|item| item.kind == Kind::Category)
            .count(),
        6
    );
    assert_eq!(
        server(&found, "Old (disabled)").password.unwrap().expose(),
        "caf\u{e9} pw#1"
    );
}

#[test]
fn a_key_that_could_not_be_sent_in_a_url_is_left_behind() {
    for bad in [
        "short",
        "has space in it 123",
        "amp&ersand12345",
        "quote\"quote12345",
        "a".repeat(129).as_str(),
    ] {
        let found = read_ini(&format!("[misc]\napi_key = '{bad}'\n"));
        assert!(
            reason(&found, Kind::Key, "api_key").contains("8 to 128 letters, digits"),
            "{bad}"
        );
    }
    for good in [
        "0123456789abcdef0123456789abcdef",
        "My-Key_12345678",
        "a".repeat(128).as_str(),
    ] {
        let found = read_ini(&format!("[misc]\napi_key = {good}\n"));
        assert!(
            matches!(
                intent(&found, Kind::Key, "api_key"),
                Intent::Key(WebSecret::ApiKey, _)
            ),
            "{good}"
        );
    }
}

#[test]
fn a_file_with_thousands_of_servers_and_categories_is_read_up_to_a_limit_and_says_so() {
    let mut ini = String::from("[servers]\n");
    for n in 0..80 {
        ini.push_str(&format!("[[s{n}]]\nhost = s{n}.example.com\n"));
    }
    ini.push_str("[categories]\n");
    for n in 0..600 {
        ini.push_str(&format!("[[c{n}]]\ndir = c{n}\n"));
    }
    let found = read_ini(&ini);
    assert_eq!(
        found.iter().filter(|i| i.kind == Kind::Server).count(),
        MAX_SERVERS + 1
    );
    assert_eq!(
        found.iter().filter(|i| i.kind == Kind::Category).count(),
        MAX_CATEGORIES + 1
    );
    assert_eq!(
        reason(&found, Kind::Server, "the servers after the first 64"),
        "not read"
    );
    assert_eq!(
        reason(&found, Kind::Category, "the categories after the first 512"),
        "not read"
    );
}
