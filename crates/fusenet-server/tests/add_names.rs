//! The names around an add (plan HP4, HP21 and the M3 deliverable on the job name): the job's
//! name and the password it carries, as SABnzbd's `scan_password` reads them, the folder the
//! name becomes, and the copy of a link that is safe to show.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use fusenet::{JobId, MAX_FOLDER_BYTES, folder_name};
use fusenet_server::add::name::{
    Named, blank_url_keys, disposition_filename, folder_of, grab_placeholder, name_in_url,
    name_job, scan_password, without_nzb_extension, without_password,
};

fn scanned(name: &str) -> (String, Option<String>) {
    scan_password(name)
}

fn found(name: &str, password: &str) -> (String, Option<String>) {
    (name.to_owned(), Some(password.to_owned()))
}

fn none(name: &str) -> (String, Option<String>) {
    (name.to_owned(), None)
}

mod scan_password {
    use super::*;

    /// The three recorded names of `queue_password_jobs`, and the three notations of SABnzbd.
    #[test]
    fn the_recorded_names_and_the_three_notations_are_split() {
        for (name, expected) in [
            ("Pw.Release {{s3cret}}", found("Pw.Release", "s3cret")),
            ("Name.Pw {{abc123}}", found("Name.Pw", "abc123")),
            ("Slash.Pw password=xyz", found("Slash.Pw", "xyz")),
            ("Name / pw", found("Name", "pw")),
            ("Name /pw", found("Name", "pw")),
            ("Name/pw", found("Name", "pw")),
            (
                "Some.Show.S01E01/hunter2",
                found("Some.Show.S01E01", "hunter2"),
            ),
            ("a{{b}}", found("a", "b")),
        ] {
            assert_eq!(scanned(name), expected, "{name}");
        }
    }

    #[test]
    fn a_slash_before_the_braces_is_the_separator_and_one_after_them_is_not() {
        assert_eq!(scanned("name/pw{{x}}"), found("name", "pw{{x}}"));
        assert_eq!(scanned("name{{pw}}/x"), found("name", "pw"));
        assert_eq!(scanned("name password=x{{y}}"), found("name", "x{{y}}"));
        assert_eq!(scanned("a/b password=c"), found("a/b", "c"));
    }

    #[test]
    fn a_name_with_no_password_is_left_as_it_is() {
        for name in [
            "Plain.Name",
            "  spaced  ",
            "",
            "{{secret}}name",
            "/leading",
            "{{}}",
            "https://host/path/name.nzb",
            "http://host/a/b{{c}}",
            "a http://x/y",
        ] {
            let (stem, password) = scanned(name);
            assert_eq!(password, None, "{name}");
            assert_eq!(stem, name, "{name}");
        }
    }

    #[test]
    fn an_empty_password_is_none_and_the_dots_and_spaces_at_the_ends_of_the_name_go() {
        assert_eq!(scanned("name{{}}"), none("name"));
        assert_eq!(scanned("trailing/"), none("trailing"));
        assert_eq!(scanned("..Name.. {{pw}}"), found("Name", "pw"));
        assert_eq!(scanned(" . Name . / pw"), found("Name", "pw"));
    }

    #[test]
    fn a_name_in_another_script_is_split_at_its_separators() {
        assert_eq!(scanned("Название {{пароль}}"), found("Название", "пароль"));
        assert_eq!(scanned("名前/パス"), found("名前", "パス"));
        assert_eq!(scanned("é{{é}}"), found("é", "é"));
    }
}

mod extension {
    use super::*;

    #[test]
    fn nzb_and_nzb_gz_go_in_any_case() {
        for (name, stem) in [
            ("Show.nzb", "Show"),
            ("Show.NZB", "Show"),
            ("Show.nzb.gz", "Show"),
            ("Show.NzB.Gz", "Show"),
            ("Show.nzb.nzb", "Show.nzb"),
            ("Show.nzb.gz.nzb", "Show.nzb.gz"),
            ("Show", "Show"),
            ("Show.gz", "Show.gz"),
            ("Show.zip", "Show.zip"),
            ("nzb", "nzb"),
            (".nzb", ""),
            ("é.nzb", "é"),
        ] {
            assert_eq!(without_nzb_extension(name), stem, "{name}");
        }
    }

    #[test]
    fn a_file_name_loses_the_password_its_name_carries_and_keeps_its_extension() {
        for (name, shown) in [
            ("Show{{pw}}.nzb", "Show.nzb"),
            ("Show.S01E01 {{pw}}.NZB.gz", "Show.S01E01.NZB.gz"),
            ("Show password=pw.nzb", "Show.nzb"),
            ("Show.nzb", "Show.nzb"),
            ("{{pw}}.nzb", "{{pw}}.nzb"),
            ("Show{{pw}}", "Show"),
        ] {
            assert_eq!(without_password(name), shown, "{name}");
        }
    }
}

mod job_name {
    use super::*;

    fn named(name: &str, password: Option<&str>) -> Option<Named> {
        Some(Named {
            name: name.to_owned(),
            password: password.map(str::to_owned),
        })
    }

    #[test]
    fn the_first_candidate_with_a_name_in_it_wins() {
        assert_eq!(name_job(["Given", "Stem", "Title"]), named("Given", None));
        assert_eq!(name_job(["", "Stem", "Title"]), named("Stem", None));
        assert_eq!(name_job(["  ", "", "Title"]), named("Title", None));
        assert_eq!(name_job(["", "  "]), None);
        assert_eq!(name_job(Vec::<&str>::new()), None);
    }

    #[test]
    fn a_name_of_dots_and_a_slash_is_the_name_whole_and_not_a_reason_to_go_on() {
        assert_eq!(name_job([". /pw", "Stem"]), named(". /pw", None));
    }

    #[test]
    fn the_password_a_name_carries_comes_out_of_it() {
        assert_eq!(
            name_job(["Release {{s3cret}}", "Other"]),
            named("Release", Some("s3cret"))
        );
        assert_eq!(
            name_job(["Release / hunter2"]),
            named("Release", Some("hunter2"))
        );
    }

    #[test]
    fn a_control_character_is_a_space_and_the_name_is_cut_at_1024_bytes_on_a_character() {
        assert_eq!(
            name_job(["Two\nlines\tand\u{7}bell"]),
            named("Two lines and bell", None)
        );
        let long = "é".repeat(1000);
        let name = name_job([long.as_str()]).unwrap().name;
        assert!(name.len() <= 1024, "{}", name.len());
        assert!(name.len() >= 1022, "{}", name.len());
        assert!(long.starts_with(&name));
        let ascii = "a".repeat(5000);
        assert_eq!(name_job([ascii.as_str()]).unwrap().name.len(), 1024);
    }
}

mod folder {
    use super::*;

    fn content() -> JobId {
        JobId::from_nzb_bytes(b"<nzb/>")
    }

    #[test]
    fn the_job_name_is_the_folder_through_the_engines_own_rule() {
        assert_eq!(
            folder_of("Show.S01E01.720p", None, None, content()),
            "Show.S01E01.720p"
        );
        assert_eq!(
            folder_of("AC/DC: Live", None, None, content()),
            "AC_DC: Live"
        );
        assert_eq!(folder_of("../../x", None, None, content()), ".._.._x");
        assert_eq!(folder_of("  padded  ", None, None, content()), "padded");
    }

    #[test]
    fn a_name_the_engine_cannot_use_falls_back_to_the_title_then_the_file_then_the_id() {
        let id = content();
        assert_eq!(folder_of("___", Some("Title"), Some("stem"), id), "Title");
        assert_eq!(folder_of("..", None, Some("stem"), id), "stem");
        assert_eq!(folder_of("", Some("___"), Some("stem"), id), "stem");
        let hex = id.to_string();
        assert_eq!(
            folder_of("___", Some("."), Some("_"), id),
            format!("job-{}", &hex[..12])
        );
        assert_eq!(folder_of("", None, None, id), format!("job-{}", &hex[..12]));
    }

    #[test]
    fn a_password_never_reaches_a_folder() {
        let id = content();
        assert_eq!(
            folder_of("___", Some("Title {{s3cret}}"), None, id),
            "Title"
        );
        assert_eq!(folder_of("___", None, Some("Stem / s3cret"), id), "Stem");
        let named = name_job(["Release {{s3cret}}"]).unwrap();
        let folder = folder_of(&named.name, None, None, id);
        assert_eq!(folder, "Release");
        assert!(!folder.contains("s3cret"));
    }

    #[test]
    fn a_name_of_300_bytes_is_cut_to_what_the_engine_returns_for_it() {
        let long = "x".repeat(300);
        let folder = folder_of(&long, None, None, content());
        assert_eq!(folder.len(), MAX_FOLDER_BYTES);
        assert_eq!(Some(folder), folder_name(&long));
    }
}

mod links {
    use super::*;

    #[test]
    fn the_value_of_each_key_bearing_parameter_is_blanked_and_nothing_else() {
        for (url, shown) in [
            (
                "http://host/get?id=7&apikey=S3CRET&x=1",
                "http://host/get?id=7&apikey=&x=1",
            ),
            (
                "http://host/get?api=K&r=K&token=K",
                "http://host/get?api=&r=&token=",
            ),
            (
                "http://host/get?nzbkey=K&key=K&password=K&id=3",
                "http://host/get?nzbkey=&key=&password=&id=3",
            ),
            (
                "http://host/get?APIKEY=K&ApiKey=K",
                "http://host/get?APIKEY=&ApiKey=",
            ),
            (
                "http://host/get?apikey=K#frag",
                "http://host/get?apikey=#frag",
            ),
            (
                "http://host/get?id=7&apikeys=K&keyx=K",
                "http://host/get?id=7&apikeys=K&keyx=K",
            ),
            ("http://host/get?flag&apikey", "http://host/get?flag&apikey"),
            (
                "http://host/get?apikey=a=b&id=1",
                "http://host/get?apikey=&id=1",
            ),
            ("http://host/get?id=7", "http://host/get?id=7"),
            ("http://host/get", "http://host/get"),
        ] {
            assert_eq!(blank_url_keys(url), shown, "{url}");
        }
    }

    #[test]
    fn a_key_after_an_ampersand_with_no_question_mark_is_blanked_too() {
        for (url, shown) in [
            (
                "https://indexer.example/getnzb/abc.nzb&i=42&r=SECRETKEY",
                "https://indexer.example/getnzb/abc.nzb&i=42&r=",
            ),
            (
                "https://h/getnzb/abc.nzb&APIKEY=K&id=3",
                "https://h/getnzb/abc.nzb&APIKEY=&id=3",
            ),
            (
                "https://h/getnzb/abc.nzb&Token=K&nzbkey=K&key=K&password=K&api=K",
                "https://h/getnzb/abc.nzb&Token=&nzbkey=&key=&password=&api=",
            ),
            ("https://h/x&r=K?apikey=K", "https://h/x&r=?apikey="),
            ("https://h/a&b=c", "https://h/a&b=c"),
        ] {
            assert_eq!(blank_url_keys(url), shown, "{url}");
        }
    }

    #[test]
    fn a_key_whose_name_is_percent_encoded_or_plussed_is_blanked_too() {
        assert_eq!(
            blank_url_keys("http://h/g?api%6Bey=K&%61pi=K&to%6Ben=K"),
            "http://h/g?api%6Bey=&%61pi=&to%6Ben="
        );
        assert_eq!(blank_url_keys("http://h/g?id%3D=K"), "http://h/g?id%3D=K");
    }

    #[test]
    fn signed_links_and_archive_names_do_not_publish_their_secrets() {
        for (url, shown) in [
            (
                "https://h/get?id=1&api_key=hidden#token=hidden",
                "https://h/get?id=1&api_key=#token=",
            ),
            (
                "https://h/path#go?access_token=hidden&item=2",
                "https://h/path#go?access_token=&item=2",
            ),
            (
                "https://h/path?X-Amz-Signature=hidden&sig=hidden&auth_token=hidden",
                "https://h/path?X-Amz-Signature=&sig=&auth_token=",
            ),
            (
                "https://h/post%7B%7Bhidden%7D%7D.nzb.gz?pass%6Bey=hidden",
                "https://h/post.nzb.gz?pass%6Bey=",
            ),
            (
                "https://h/post{{hidden}}.nzb&r=hidden",
                "https://h/post.nzb&r=",
            ),
            (
                "https://h/Rock&Roll%7B%7Bhidden%7D%7D.nzb?r=hidden",
                "https://h/Rock%26Roll.nzb?r=",
            ),
            (
                "https://h/path&more/post{{one&two}}.nzb.gz&i=4&r=hidden",
                "https://h/path&more/post.nzb.gz&i=4&r=",
            ),
            (
                "https://h/post%20password%3Done&two%2Enzb&id=4&r=hidden",
                "https://h/post.nzb&id=4&r=",
            ),
            (
                "https://h/show{{hidden}}.nzb&r=hidden/suffix",
                "https://h/show.nzb&r=",
            ),
            ("https://h/Rock&Roll.nzb", "https://h/Rock&Roll.nzb"),
            (
                "https://h/show&r=hidden{{secret}}.nzb",
                "https://h/show%26r%3D.nzb",
            ),
            (
                "https://h/post%20password%3Dhidden.nzb?id=1",
                "https://h/post.nzb?id=1",
            ),
            (
                "https://h/get?link=https%3A%2F%2Fother%2F%3Ftoken%3Dhidden",
                "https://h/get?link=",
            ),
        ] {
            let safe = blank_url_keys(url);
            assert_eq!(safe, shown);
            assert_eq!(
                blank_url_keys(&safe),
                safe,
                "display filtering is idempotent"
            );
        }
    }

    #[test]
    fn the_password_of_a_user_name_is_taken_out() {
        assert_eq!(
            blank_url_keys("http://user:pw@host:9696/x?apikey=K"),
            "http://user@host:9696/x?apikey="
        );
        assert_eq!(blank_url_keys("http://user@host/x"), "http://user@host/x");
        assert_eq!(blank_url_keys("https://u:p:q@h/a?b=c"), "https://u@h/a?b=c");
        assert_eq!(blank_url_keys("http://h/a@b?c=d"), "http://h/a@b?c=d");
    }

    #[test]
    fn text_that_is_no_url_gets_the_same_two_rules_and_holds_no_more_than_it_had() {
        assert_eq!(blank_url_keys("not a url"), "not a url");
        assert_eq!(blank_url_keys("x?apikey=K"), "x?apikey=");
        assert_eq!(blank_url_keys(""), "");
        assert_eq!(blank_url_keys("://?#"), "://?#");
    }

    #[test]
    fn the_name_a_link_ends_in_is_the_file_it_names_when_it_names_one() {
        for (url, name) in [
            ("http://h/Show.S01E01.720p.nzb", Some("Show.S01E01.720p")),
            ("http://h/a/b/Show.NZB?apikey=K", Some("Show")),
            ("http://h/Show.nzb.gz#x", Some("Show")),
            ("http://h/Some%20Show.nzb", Some("Some Show")),
            ("http://h/download?id=9", None),
            ("http://h/download/9", None),
            ("http://h/.nzb", None),
            ("http://h/", None),
            ("http://h", None),
            ("not a url", None),
        ] {
            assert_eq!(name_in_url(url).as_deref(), name, "{url}");
        }
    }

    #[test]
    fn a_grabbing_job_is_called_by_its_file_or_by_its_link() {
        assert_eq!(grab_placeholder("http://h/Show.nzb"), "Show");
        assert_eq!(
            grab_placeholder("http://h/get?id=9&apikey="),
            "http://h/get?id=9&apikey="
        );
        let long = format!("http://h/{}", "a".repeat(3000));
        assert_eq!(grab_placeholder(&long).len(), 1024);
    }

    #[test]
    fn a_content_disposition_names_a_file_in_either_of_its_spellings() {
        for (header, name) in [
            (
                "attachment; filename=\"Show.S01E01.nzb\"",
                Some("Show.S01E01.nzb"),
            ),
            ("attachment; filename=Show.nzb", Some("Show.nzb")),
            (
                "attachment; filename = \"A B.nzb\" ; size=3",
                Some("A B.nzb"),
            ),
            (
                "attachment; filename=\"fallback.nzb\"; filename*=UTF-8''Sh%C3%B6w%20One.nzb",
                Some("Shöw One.nzb"),
            ),
            ("attachment; filename*=UTF-8''a+b.nzb", Some("a+b.nzb")),
            ("attachment; FILENAME=\"Up.nzb\"", Some("Up.nzb")),
            ("attachment", None),
            ("inline; filename=\"\"", None),
            ("attachment; size=3", None),
        ] {
            assert_eq!(disposition_filename(header).as_deref(), name, "{header}");
        }
    }
}

#[test]
fn the_passwords_of_a_job_are_the_parameter_then_the_names_once_each_and_never_empty() {
    use fusenet_server::add::name::password_list;
    let list = |parameter: Option<&str>, name: Option<&str>| {
        password_list(parameter, name.map(str::to_owned))
    };
    assert_eq!(list(None, None), Vec::<String>::new());
    assert_eq!(list(Some("a"), None), ["a"]);
    assert_eq!(list(None, Some("b")), ["b"]);
    assert_eq!(list(Some("a"), Some("b")), ["a", "b"]);
    assert_eq!(list(Some("a"), Some("a")), ["a"]);
    assert_eq!(list(Some(""), Some("b")), ["b"]);
    assert_eq!(list(Some("a"), Some("")), ["a"]);
    assert_eq!(list(Some(""), Some("")), Vec::<String>::new());
    assert_eq!(
        list(Some(" a "), Some("a")),
        [" a ", "a"],
        "spaces are part of a password"
    );
}
