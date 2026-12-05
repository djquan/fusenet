//! The archive passwords of a job, through the running binary with a news server behind it and
//! the `dod5-password-*` posts (RAR5 with encrypted data, and with encrypted headers): every form
//! a client can send one in (`password=`, `{{pw}}`, `name / pw`, `name password=pw`, in the name
//! or in the file's name), a link whose file name carries one, and the list a job keeps when it
//! has more than one, tried in the order they were found.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use rusqlite::Connection;
use support::json::Json;
use support::origin::{Origin, Page};
use support::sab::{added, upload, urlencode};
use support::serve::Req;
use support::stack::{Make, Stack};
use support::{expected_outputs, fixture_password, tree_hashes};

const CASES: [&str; 2] = ["dod5-password-data", "dod5-password-headers"];

async fn start(case: &'static str) -> Stack {
    Stack::start(
        &format!("passwords-{case}"),
        Make {
            fixture: Some(case),
            part_size: 10_000,
            downloads: "addurl_allowed_hosts = [\"127.0.0.1\"]\n".to_owned(),
            ..Make::default()
        },
    )
    .await
}

/// Adds the case's post as an upload named `file`, with `nzbname` when there is one, and says its id.
async fn add(stack: &Stack, nzbname: Option<&str>, file: &str, extra: &str) -> String {
    let name = nzbname.map_or_else(String::new, |name| format!("&nzbname={}", urlencode(name)));
    added(
        &upload(
            &stack.serve,
            &format!("mode=addfile&cat=tv{name}{extra}"),
            &stack.key(),
            &[("name", file, stack.nzb.as_bytes())],
        )
        .await,
    )
}

/// The job `id` completed under the history name `name`, and its folder holds what the archive
/// holds, unpacked.
async fn unpacked(stack: &Stack, case: &str, id: &str, name: &str, what: &str) {
    let slot = stack.completed(id).await;
    assert_eq!(slot.get("name").str(), name, "{what}");
    assert_eq!(
        tree_hashes(&stack.folder(name)),
        expected_outputs(case),
        "{what}"
    );
}

/// The passwords the row of `id` holds, as another tool reads them.
fn stored(stack: &Stack, id: &str) -> String {
    let conn = Connection::open(stack.serve.data_dir().join("fusenet.db")).unwrap();
    conn.query_row("SELECT passwords FROM job WHERE nzo_id = ?1", [id], |row| {
        row.get(0)
    })
    .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn every_form_of_a_password_unpacks_the_post() {
    for case in CASES {
        let stack = start(case).await;
        let right = fixture_password(case);
        let forms: Vec<(&str, Option<String>, String, String, &str)> = vec![
            (
                "the password parameter",
                None,
                "Pw.Param.nzb".into(),
                format!("&password={}", urlencode(&right)),
                "Pw.Param",
            ),
            (
                "{{pw}} in nzbname",
                Some(format!("Pw.Braces {{{{{right}}}}}")),
                "clean.nzb".into(),
                String::new(),
                "Pw.Braces",
            ),
            (
                "name / pw in nzbname",
                Some(format!("Pw.Slash / {right}")),
                "clean.nzb".into(),
                String::new(),
                "Pw.Slash",
            ),
            (
                "name/pw in nzbname",
                Some(format!("Pw.Tight/{right}")),
                "clean.nzb".into(),
                String::new(),
                "Pw.Tight",
            ),
            (
                "name password=pw in nzbname",
                Some(format!("Pw.Equals password={right}")),
                "clean.nzb".into(),
                String::new(),
                "Pw.Equals",
            ),
            (
                "{{pw}} in the file's name",
                None,
                format!("Pw.File {{{{{right}}}}}.nzb"),
                String::new(),
                "Pw.File",
            ),
            (
                "name / pw in the file's name",
                None,
                format!("Pw.FileSlash / {right}.nzb"),
                String::new(),
                "Pw.FileSlash",
            ),
        ];
        for (what, nzbname, file, extra, name) in forms {
            let id = add(&stack, nzbname.as_deref(), &file, &extra).await;
            unpacked(&stack, case, &id, name, &format!("{case}: {what}")).await;
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_job_with_two_passwords_tries_both_in_the_order_it_was_given_them() {
    for case in CASES {
        let stack = start(case).await;
        let right = fixture_password(case);
        // The parameter first, then the name's: either may be the one that opens the archive.
        let id = add(
            &stack,
            Some(&format!("Pw.WrongThenRight {{{{{right}}}}}")),
            "clean.nzb",
            "&password=not-the-password",
        )
        .await;
        unpacked(&stack, case, &id, "Pw.WrongThenRight", "wrong, then right").await;
        assert_eq!(
            stored(&stack, &id),
            format!("[\"not-the-password\",\"{right}\"]")
        );

        let id = add(
            &stack,
            Some("Pw.RightThenWrong {{not-the-password}}"),
            "clean.nzb",
            &format!("&password={}", urlencode(&right)),
        )
        .await;
        unpacked(&stack, case, &id, "Pw.RightThenWrong", "right, then wrong").await;
        assert_eq!(
            stored(&stack, &id),
            format!("[\"{right}\",\"not-the-password\"]")
        );

        // The file's name is where the name's password comes from when no `nzbname` is given.
        let id = add(
            &stack,
            None,
            &format!("Pw.ThirdPlace {{{{{right}}}}}.nzb"),
            "&password=not-the-password",
        )
        .await;
        unpacked(
            &stack,
            case,
            &id,
            "Pw.ThirdPlace",
            "wrong, then the file name's",
        )
        .await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_password_is_listed_once_and_an_empty_one_not_at_all() {
    let stack = start("dod5-password-data").await;
    let right = fixture_password("dod5-password-data");
    for (nzbname, extra, expected) in [
        (
            Some(format!("Pw.Same {{{{{right}}}}}")),
            format!("&password={}", urlencode(&right)),
            format!("[\"{right}\"]"),
        ),
        (
            Some("Pw.Empty {{}}".to_owned()),
            "&password=".to_owned(),
            "[]".to_owned(),
        ),
        (Some("Pw.None".to_owned()), String::new(), "[]".to_owned()),
    ] {
        let id = add(
            &stack,
            nzbname.as_deref(),
            "clean.nzb",
            &format!("{extra}&priority=-2"),
        )
        .await;
        assert_eq!(stored(&stack, &id), expected, "{nzbname:?} {extra}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn no_right_password_fails_the_job_and_says_so() {
    for case in CASES {
        let stack = start(case).await;
        let id = add(
            &stack,
            Some("Pw.Wrong {{wrong-in-the-name}}"),
            "clean.nzb",
            "&password=wrong-in-the-parameter",
        )
        .await;
        let slot = stack.failed(&id).await;
        assert!(
            slot.get("fail_message")
                .str()
                .to_lowercase()
                .contains("password"),
            "{case}: {slot:?}"
        );
        assert!(!stack.folder("Pw.Wrong").exists(), "nothing was unpacked");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_queue_shows_the_first_password_in_plain_text_and_history_none() {
    let stack = start("dod5-password-data").await;
    let id = add(
        &stack,
        Some("Pw.Shown {{second}}"),
        "clean.nzb",
        "&password=first&priority=-2",
    )
    .await;
    let queue = stack.call("mode=queue").await;
    let slot = support::sab::slot(&queue, &id);
    assert_eq!(slot.get("password").str(), "first");
    assert_eq!(
        slot.get("filename").str(),
        "Pw.Shown",
        "no password in the name"
    );
    assert_eq!(stored(&stack, &id), "[\"first\",\"second\"]");
}

/// A link to the post, whose answer names its file `file`, added with `extra`.
async fn add_link(stack: &Stack, origin: &Origin, path: &str, extra: &str) -> String {
    let query = format!(
        "mode=addurl&name={}&cat=tv{extra}&apikey={}&output=json",
        urlencode(&origin.url(path)),
        stack.serve.key("nzb_key")
    );
    let response = stack.serve.send(&Req::post(&format!("/api?{query}"))).await;
    added(&response.json())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_link_whose_file_carries_a_password_unpacks_with_it() {
    for case in CASES {
        let stack = start(case).await;
        let right = fixture_password(case);
        let origin = Origin::start().await;
        let bytes = stack.nzb.clone().into_bytes();
        origin.set(
            "/header.nzb",
            Page::ok(bytes.clone()).header(
                "Content-Disposition",
                &format!("attachment; filename=\"Pw.Header {{{{{right}}}}}.nzb\""),
            ),
        );
        origin.set(
            &format!("/Pw.Path%7B%7B{right}%7D%7D.nzb"),
            Page::ok(bytes.clone()),
        );
        origin.set("/plain.nzb", Page::ok(bytes));

        let id = add_link(&stack, &origin, "/header.nzb", "").await;
        unpacked(&stack, case, &id, "Pw.Header", "a file name in the header").await;

        let id = add_link(
            &stack,
            &origin,
            &format!("/Pw.Path%7B%7B{right}%7D%7D.nzb"),
            "",
        )
        .await;
        unpacked(&stack, case, &id, "Pw.Path", "a file name in the link").await;

        // A client's name that carries a password, and a parameter that is wrong, are both on
        // the list, and the link's own file name is not asked, as the client named the job.
        let extra = format!(
            "&nzbname={}&password=not-the-password",
            urlencode(&format!("Pw.Named {{{{{right}}}}}"))
        );
        let id = add_link(&stack, &origin, "/plain.nzb", &extra).await;
        unpacked(
            &stack,
            case,
            &id,
            "Pw.Named",
            "a client's name and a wrong parameter",
        )
        .await;
        let slot: Json = stack.find(&id).await.unwrap().1;
        assert_eq!(slot.get("password"), &Json::Null, "history shows none");
    }
}
