//! `browse` against the running binary: the listing of a real tree on the wire in JSON and in
//! XML, the compact form, `~` as the home folder of the process, the cut at 5,000, who may ask,
//! and that any folder of the machine may be listed whatever `local_roots` says, because `browse`
//! tells names and kinds and reads nothing.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;
use std::process::Command;

use support::Scratch;
use support::json::Json;
use support::serve::{Opts, Req, Resp, Serve, config_text, is_root};

fn urlencode(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => {
                char::from(b).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

async fn browse(serve: &Serve, name: &str, extra: &str) -> Resp {
    let request = Req::get(&format!("/api?mode=browse&name={}{extra}", urlencode(name)))
        .header("X-Api-Key", &serve.key("api_key"));
    serve.send(&request).await
}

async fn paths(serve: &Serve, name: &str, extra: &str) -> Json {
    let response = browse(serve, name, extra).await;
    assert_eq!(response.status, 200, "{name}: {}", response.text());
    assert_eq!(
        response.header("content-type"),
        Some("application/json;charset=UTF-8")
    );
    response.json().get("paths").clone()
}

fn names(list: &Json) -> Vec<String> {
    list.arr()
        .iter()
        .filter(|item| item.has("name"))
        .map(|item| item.get("name").str().to_owned())
        .collect()
}

async fn serve_for(name: &str, config: &str) -> Serve {
    Serve::start(
        name,
        Opts {
            config: Some(config_text(config)),
            ..Opts::default()
        },
    )
    .await
}

fn tree(root: &Path) {
    for dir in ["Zeta", "alpha", ".hidden", "cache", "mid/inner"] {
        fs::create_dir_all(root.join(dir)).unwrap();
    }
    for file in ["b.txt", "A.txt", ".dot"] {
        fs::write(root.join(file), "x").unwrap();
    }
}

#[tokio::test]
async fn a_real_tree_is_listed_as_4_5_4_lists_it_in_json_and_in_xml() {
    let mut serve = serve_for("browse-tree", "").await;
    let root = serve.scratch.root.join("tree");
    tree(&root);
    let at = root.to_str().unwrap();

    let list = paths(&serve, at, "").await;
    let items = list.arr();
    assert_eq!(items[0].get("current_path").str(), at);
    assert_eq!(
        items[1].get("name").str(),
        "..",
        "the folder above comes first"
    );
    assert_eq!(
        items[1].get("path").str(),
        serve.scratch.root.to_str().unwrap()
    );
    assert!(items[1].get("dir").bool());
    assert_eq!(names(&list), ["..", "alpha", "mid", "Zeta"]);
    assert_eq!(items[2].get("path").str(), format!("{at}/alpha"));

    let all = paths(&serve, at, "&show_files=1&show_hidden_folders=1").await;
    assert_eq!(
        names(&all),
        [
            "..", ".hidden", "alpha", "mid", "Zeta", ".dot", "A.txt", "b.txt"
        ],
        "hidden ones and files only when asked for, folders first, `cache` never"
    );
    let a_file = all
        .arr()
        .iter()
        .find(|item| item.has("name") && item.get("name").str() == "A.txt")
        .unwrap();
    assert!(!a_file.get("dir").bool());

    let compact = paths(&serve, &format!("{at}/al"), "&compact=1").await;
    let compact: Vec<&str> = compact.arr().iter().map(Json::str).collect();
    assert_eq!(
        compact,
        [
            serve.scratch.root.to_str().unwrap(),
            &format!("{at}/alpha"),
            &format!("{at}/mid"),
            &format!("{at}/Zeta")
        ],
        "a typeahead gets the folders of the part before the last slash, and the one above"
    );

    let xml = browse(&serve, at, "&output=xml").await;
    assert_eq!(xml.header("content-type"), Some("text/xml;charset=utf-8"));
    assert!(
        xml.text().starts_with(&format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" ?>\n<paths><slot><current_path>{at}</current_path>\n</slot>\n<slot><name>..</name>\n"
        )),
        "{}",
        xml.text()
    );
    assert!(xml.text().contains("<slot><name>alpha</name>\n"));
    assert!(xml.text().ends_with("</slot>\n</paths>\n\n"));
    let compact_xml = browse(&serve, &format!("{at}/al"), "&compact=1&output=xml").await;
    assert!(
        compact_xml.text().contains(&format!(
            "<paths><item>{}</item>\n",
            serve.scratch.root.display()
        )),
        "{}",
        compact_xml.text()
    );
    assert!(serve.stop().await.success());
}

#[tokio::test]
async fn a_path_that_is_no_folder_a_home_folder_a_relative_name_and_a_link_are_read_as_4_5_4_reads_them()
 {
    let mut serve = serve_for("browse-names", "").await;
    let home = serve.scratch.root.clone();
    let root = home.join("tree");
    tree(&root);
    fs::create_dir_all(home.join("elsewhere/deep")).unwrap();
    symlink(home.join("elsewhere"), root.join("link")).unwrap();
    let at = root.to_str().unwrap();

    let current = |list: &Json| list.arr()[0].get("current_path").str().to_owned();
    assert_eq!(
        current(&paths(&serve, &format!("{at}/b.txt"), "").await),
        at,
        "a file is its folder"
    );
    assert_eq!(
        current(&paths(&serve, &format!("{at}/none/at/all"), "").await),
        at
    );
    assert_eq!(
        current(&paths(&serve, "~/tree/mid", "").await),
        format!("{at}/mid"),
        "`~/` is the home folder of the process, which is HOME"
    );
    assert_eq!(
        current(&paths(&serve, "tree/alpha", "").await),
        format!("{at}/alpha"),
        "a relative name starts at the home folder"
    );
    assert_eq!(
        current(&paths(&serve, &format!("{at}/mid/../Zeta/./"), "").await),
        format!("{at}/Zeta")
    );
    let linked = paths(&serve, &format!("{at}/link"), "").await;
    assert_eq!(current(&linked), format!("{at}/link"));
    assert_eq!(names(&linked), ["..", "deep"]);
    let beside = paths(&serve, at, "").await;
    assert!(
        names(&beside).contains(&"link".to_owned()),
        "a link to a folder is a folder"
    );
    let root_list = paths(&serve, "", "").await;
    assert_eq!(current(&root_list), "/");
    assert!(
        !names(&root_list).contains(&"..".to_owned()),
        "the root has nothing above it"
    );
    assert!(serve.stop().await.success());
}

#[tokio::test]
async fn a_folder_of_6000_is_cut_at_5000_and_the_answer_stays_small() {
    let mut serve = serve_for("browse-cut", "").await;
    let root = serve.scratch.root.join("big");
    fs::create_dir_all(&root).unwrap();
    for n in (0..6_000).rev() {
        fs::write(root.join(format!("f{n:04}")), "").unwrap();
    }
    let at = root.to_str().unwrap();

    let list = paths(&serve, at, "&show_files=1").await;
    let found = names(&list);
    assert_eq!(found.len(), 5_001, "the folder above and 5,000 of them");
    assert_eq!(found[1], "f0000");
    assert_eq!(found[5_000], "f4999");
    assert_eq!(
        paths(&serve, at, "").await.arr().len(),
        2,
        "no files, no entries: where it is and the folder above"
    );
    let compact = paths(&serve, &format!("{at}/x"), "&compact=1&show_files=1").await;
    assert_eq!(compact.arr().len(), 5_001);
    assert!(serve.stop().await.success());
}

#[tokio::test]
async fn names_that_are_not_utf_8_a_pipe_and_a_file_nobody_may_read_are_listed_without_a_word_of_the_system()
 {
    let mut serve = serve_for("browse-odd", "").await;
    let root = serve.scratch.root.join("odd");
    fs::create_dir_all(root.join("shut/inner")).unwrap();
    fs::write(root.join(OsStr::from_bytes(b"bad\xff.txt")), "x").unwrap();
    fs::write(root.join("secret"), "x").unwrap();
    fs::set_permissions(root.join("secret"), fs::Permissions::from_mode(0o000)).unwrap();
    assert!(
        Command::new("mkfifo")
            .arg(root.join("pipe"))
            .status()
            .unwrap()
            .success()
    );
    let at = root.to_str().unwrap();

    // A listing that opened the pipe would wait for a writer that never comes.
    let list = tokio::time::timeout(support::PATIENCE, paths(&serve, at, "&show_files=1"))
        .await
        .expect("the listing waited on the pipe");
    assert_eq!(
        names(&list),
        ["..", "shut", "bad\u{fffd}.txt", "pipe", "secret"]
    );
    let bad = list
        .arr()
        .iter()
        .find(|item| item.has("name") && item.get("name").str() == "bad\u{fffd}.txt")
        .unwrap();
    assert_eq!(bad.get("path").str(), format!("{at}/bad\u{fffd}.txt"));

    if !is_root() {
        fs::set_permissions(root.join("shut"), fs::Permissions::from_mode(0o000)).unwrap();
        let response = browse(&serve, &format!("{at}/shut/inner"), "").await;
        assert_eq!(response.status, 200);
        let text = response.text();
        let list = response.json().get("paths").clone();
        assert_eq!(
            list.arr()[0].get("current_path").str(),
            at,
            "a folder that cannot be read is answered as the one above it"
        );
        for word in ["denied", "ermission", "errno", "os error", "EACCES"] {
            assert!(!text.contains(word), "{word} is in {text}");
        }
        fs::set_permissions(root.join("shut"), fs::Permissions::from_mode(0o755)).unwrap();
    }
    fs::set_permissions(root.join("secret"), fs::Permissions::from_mode(0o600)).unwrap();
    assert!(serve.stop().await.success());
}

#[tokio::test]
async fn any_folder_of_the_machine_may_be_listed_whatever_the_local_roots_say() {
    let folders = Scratch::new("browse-roots-folders");
    let allowed = folders.root.join("allowed");
    let outside = folders.root.join("outside/secret-place");
    fs::create_dir_all(&allowed).unwrap();
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("note.txt"), "never read").unwrap();
    let config = format!(
        "[web]\nlisten = \"{{listen}}\"\n\n[downloads]\nlocal_roots = [{:?}]\n",
        allowed.display().to_string()
    );
    let mut serve = Serve::start(
        "browse-roots",
        Opts {
            config: Some(config),
            ..Opts::default()
        },
    )
    .await;

    let list = paths(&serve, outside.parent().unwrap().to_str().unwrap(), "").await;
    assert_eq!(names(&list), ["..", "secret-place"]);
    let inside = paths(&serve, outside.to_str().unwrap(), "&show_files=1").await;
    assert_eq!(names(&inside), ["..", "note.txt"]);
    let slash = paths(&serve, "/", "").await;
    assert!(names(&slash).len() > 1);

    // What the roots do govern, which `browse` is not: a file outside them is not added.
    let key = serve.key("api_key");
    let added = serve
        .get(&format!(
            "/api?mode=addlocalfile&name={}&apikey={key}",
            urlencode(outside.join("note.txt").to_str().unwrap())
        ))
        .await;
    assert_eq!(
        added.text(),
        r#"{"status":false,"error":"file does not exist"}"#
    );
    assert!(serve.stop().await.success());
}

#[tokio::test]
async fn the_nzb_key_the_feed_key_a_wrong_key_and_none_are_told_nothing_of_the_machine() {
    let mut serve = serve_for("browse-refused", "").await;
    let nzb = serve.key("nzb_key");
    let feed = serve.key("feed_key");
    for (what, key, text) in [
        ("no key", String::new(), "API Key Required"),
        ("a wrong key", "wrong".to_owned(), "API Key Incorrect"),
        ("the NZB key", nzb, "API Key Incorrect"),
        ("the feed key", feed, "API Key Incorrect"),
    ] {
        for extra in ["&name=/", "&name=/&output=xml", "&name=/&compact=1"] {
            let response = serve
                .get(&format!("/api?mode=browse{extra}&apikey={key}"))
                .await;
            assert_eq!(response.status, 403, "{extra} with {what}");
            assert_eq!(response.text(), text, "{extra} with {what}");
        }
    }
    assert!(serve.stop().await.success());
}
