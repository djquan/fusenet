//! Post-processing scripts through the running binary and the SABnzbd API: `get_scripts` lists the
//! real `scripts_dir`, `change_script` and an add's `script` take only a name that listing has, a
//! category's script runs on its jobs once their folder is in place, and what the script got and
//! left is what an app reads in history. The scripts are real files the tests write; the contract
//! is `docs/web-server/research/scripts.md`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

use support::PASSWORD;
use support::job_edit::{STRANGER, add, assert_nzb_key_is_refused, assert_refused, assert_status};
use support::json::Json;
use support::sab::{added, api, slot, upload};
use support::serve::{Opts, Serve};
use support::stack::{Make, Stack};

fn write_script(path: &Path, body: &str, mode: u32) {
    support::write_executable(path, body, mode);
}

/// A server with no news server and a scripts folder beside its config file, holding one of each
/// kind of entry; `tv` runs `tv.sh`, and `*` runs `any.sh`.
async fn start(name: &str) -> (Serve, PathBuf) {
    let config = "work_dir = \"~/incomplete\"\n\n[web]\nlisten = \"{listen}\"\n\n\
         [downloads]\ncomplete_dir = \"~/complete\"\nscripts_dir = \"scripts\"\n\n\
         [[category]]\nname = \"*\"\nscript = \"any.sh\"\n\n\
         [[category]]\nname = \"tv\"\ndir = \"tv\"\nscript = \"tv.sh\"\n\n\
         [[category]]\nname = \"movies\"\ndir = \"films\"\nscript = \"None\"\n\n\
         [[category]]\nname = \"docs\"\ndir = \"docs\"\n";
    let serve = Serve::start(
        name,
        Opts {
            config: Some(config.to_owned()),
            ..Opts::default()
        },
    )
    .await;
    let dir = serve.config.parent().unwrap().join("scripts");
    fs::create_dir_all(&dir).unwrap();
    let ok = "#!/bin/sh\nexit 0\n";
    for script in ["tv.sh", "any.sh", "Notify.py", "b.sh"] {
        write_script(&dir.join(script), ok, 0o755);
    }
    write_script(&dir.join(".hidden.sh"), ok, 0o755);
    write_script(&dir.join("readme.txt"), ok, 0o644);
    fs::create_dir(dir.join("sub")).unwrap();
    let elsewhere = serve.config.parent().unwrap().join("elsewhere");
    fs::create_dir_all(&elsewhere).unwrap();
    write_script(&elsewhere.join("evil.sh"), ok, 0o755);
    symlink(elsewhere.join("evil.sh"), dir.join("outside.sh")).unwrap();
    symlink("/bin/sh", dir.join("sh")).unwrap();
    (serve, dir)
}

async fn call(serve: &Serve, query: &str) -> Json {
    api(serve, query, &serve.key("api_key")).await
}

async fn listed(serve: &Serve) -> Vec<String> {
    let answer = call(serve, "mode=get_scripts").await;
    assert!(answer.has("scripts"), "{answer:?}");
    answer
        .get("scripts")
        .arr()
        .iter()
        .map(|name| name.str().to_owned())
        .collect()
}

async fn script_of(serve: &Serve, id: &str) -> String {
    slot(&call(serve, "mode=queue").await, id)
        .get("script")
        .str()
        .to_owned()
}

#[tokio::test]
async fn get_scripts_lists_none_then_the_runnable_files_of_scripts_dir() {
    let (serve, dir) = start("scripts-list").await;
    assert_eq!(
        listed(&serve).await,
        ["None", "any.sh", "b.sh", "Notify.py", "tv.sh"]
    );
    write_script(&dir.join("added.sh"), "#!/bin/sh\n", 0o755);
    fs::remove_file(dir.join("b.sh")).unwrap();
    assert_eq!(
        listed(&serve).await,
        ["None", "added.sh", "any.sh", "Notify.py", "tv.sh"],
        "every call lists the folder afresh"
    );
    assert_nzb_key_is_refused(&serve, "mode=get_scripts").await;
}

#[tokio::test]
async fn with_no_scripts_dir_get_scripts_is_the_empty_list_4_5_4_gives() {
    let serve = support::job_edit::start("scripts-none").await;
    assert_eq!(listed(&serve).await, Vec::<String>::new());
}

#[tokio::test]
async fn change_script_takes_a_listed_name_or_none_and_nothing_else() {
    let (serve, _dir) = start("scripts-change").await;
    let id = add(&serve, "job", "&cat=docs").await;
    assert_eq!(script_of(&serve, &id).await, "any.sh", "docs inherits *'s");

    assert_status(
        &call(
            &serve,
            &format!("mode=change_script&value={id}&value2=b.sh"),
        )
        .await,
        true,
    );
    assert_eq!(script_of(&serve, &id).await, "b.sh");

    for refused in [
        "../../bin/sh",
        "/bin/sh",
        "..%2F..%2Fbin%2Fsh",
        "%2Fbin%2Fsh",
        "sub%2Fx.sh",
        "sub",
        "outside.sh",
        "sh",
        ".hidden.sh",
        "readme.txt",
        "missing.sh",
        "B.SH",
        "Default",
    ] {
        assert_status(
            &call(
                &serve,
                &format!("mode=change_script&value={id}&value2={refused}"),
            )
            .await,
            false,
        );
        assert_eq!(script_of(&serve, &id).await, "b.sh", "{refused}");
    }

    assert_status(
        &call(
            &serve,
            &format!("mode=change_script&value={id}&value2=none"),
        )
        .await,
        true,
    );
    assert_eq!(script_of(&serve, &id).await, "None");
    assert_status(
        &call(
            &serve,
            &format!("mode=change_script&value={STRANGER}&value2=tv.sh"),
        )
        .await,
        false,
    );
    for query in [
        format!("mode=change_script&value={id}"),
        "mode=change_script&value2=None".to_owned(),
    ] {
        assert_refused(&call(&serve, &query).await, "expects one parameter");
    }
    assert_nzb_key_is_refused(
        &serve,
        &format!("mode=change_script&value={id}&value2=tv.sh"),
    )
    .await;
}

#[tokio::test]
async fn an_add_takes_its_categorys_script_or_the_one_it_names() {
    let (serve, _dir) = start("scripts-add").await;
    for (query, expected) in [
        ("&cat=tv", "tv.sh"),
        ("&cat=movies", "None"),
        ("&cat=docs", "any.sh"),
        ("", "any.sh"),
        ("&cat=tv&script=Default", "tv.sh"),
        ("&cat=tv&script=None", "None"),
        ("&cat=movies&script=Notify.py", "Notify.py"),
    ] {
        let id = add(&serve, "job", query).await;
        assert_eq!(script_of(&serve, &id).await, expected, "{query}");
    }
    let id = add(&serve, "job", "&cat=docs").await;
    assert_status(
        &call(&serve, &format!("mode=change_cat&value={id}&value2=tv")).await,
        true,
    );
    assert_eq!(
        script_of(&serve, &id).await,
        "tv.sh",
        "a new category brings its script, as cat_to_opts does"
    );
}

/// A news server with one post, a category `tv` whose script is `probe.sh`, and the scripts
/// folder. The server runs with a variable of its own the script must not see.
async fn stack(name: &str, timeout: &str) -> (Stack, PathBuf) {
    let stack = Stack::start(
        name,
        Make {
            files: vec![("episode.mkv", 150_000)],
            part_size: 50_000,
            env: vec![(
                "FUSENET_TEST_CANARY".to_owned(),
                "canary-value-from-the-server".to_owned(),
            )],
            downloads: format!(
                "scripts_dir = \"scripts\"\nscript_timeout = \"{timeout}\"\n\n\
                 [[category]]\nname = \"tv\"\ndir = \"tv\"\nscript = \"probe.sh\"\n"
            ),
            ..Make::default()
        },
    )
    .await;
    let dir = stack.serve.config.parent().unwrap().join("scripts");
    fs::create_dir_all(&dir).unwrap();
    (stack, dir)
}

fn env_of(text: &str) -> BTreeMap<String, String> {
    text.split('\0')
        .filter(|entry| !entry.is_empty())
        .map(|entry| {
            let (key, value) = entry.split_once('=').unwrap();
            (key.to_owned(), value.to_owned())
        })
        .collect()
}

#[tokio::test]
async fn a_categorys_script_runs_on_the_finished_job_and_sees_no_secret() {
    let (stack, dir) = stack("scripts-run", "1m").await;
    let out = dir.parent().unwrap().join("probe-out");
    fs::create_dir_all(&out).unwrap();
    write_script(
        &dir.join("probe.sh"),
        &format!(
            "#!/bin/sh\nout='{out}'\n\
             for arg in \"$0\" \"$@\"; do printf '%s\\n' \"$arg\"; done > \"$out/args\"\n\
             ls \"$1\" > \"$out/folder\"\n\
             unset PWD out arg\n/usr/bin/env -0 > '{out}/env'\n\
             echo 'told the app'\n",
            out = out.display()
        ),
        0o755,
    );
    let id = stack.add("Show.S01E01").await;
    let slot = stack.completed(&id).await;
    assert_eq!(slot.get("script").str(), "probe.sh");
    assert_eq!(slot.get("script_line").str(), "told the app");
    let stages: Vec<(String, Vec<String>)> = slot
        .get("stage_log")
        .arr()
        .iter()
        .map(|stage| {
            (
                stage.get("name").str().to_owned(),
                stage
                    .get("actions")
                    .arr()
                    .iter()
                    .map(|action| action.str().to_owned())
                    .collect(),
            )
        })
        .collect();
    assert_eq!(
        stages.last().unwrap(),
        &("Script".to_owned(), vec!["told the app".to_owned()])
    );
    assert!(
        !slot.has("script_log"),
        "the log stays out of the API, as in 4.5.4"
    );

    let folder = stack.folder("Show.S01E01");
    let args = fs::read_to_string(out.join("args")).unwrap();
    let args: Vec<&str> = args.lines().collect();
    assert_eq!(
        args[1..],
        [
            folder.to_str().unwrap(),
            "Show.S01E01.nzb",
            "Show.S01E01",
            "",
            "tv",
            "",
            "0",
            "",
        ]
    );
    assert_eq!(
        fs::read_to_string(out.join("folder")).unwrap(),
        "episode.mkv\n"
    );

    let env = env_of(&fs::read_to_string(out.join("env")).unwrap());
    assert_eq!(env["SAB_NZO_ID"], id);
    assert_eq!(env["SAB_COMPLETE_DIR"], folder.to_str().unwrap());
    assert_eq!(env["SAB_CAT"], "tv");
    assert!(!env.contains_key("FUSENET_TEST_CANARY"), "{env:?}");
    let allowed = ["PATH", "HOME", "LANG", "LC_ALL", "TZ"];
    for name in env.keys() {
        assert!(
            name.starts_with("SAB_") || allowed.contains(&name.as_str()),
            "{name} came from the server's environment"
        );
    }
    let secrets = [
        stack.serve.key("api_key"),
        stack.serve.key("nzb_key"),
        PASSWORD.to_owned(),
        "canary-value-from-the-server".to_owned(),
    ];
    let everything = format!("{env:?}{args:?}");
    for secret in &secrets {
        assert!(
            !everything.contains(secret.as_str()),
            "a secret reached the script"
        );
    }
}

#[tokio::test]
async fn an_archive_password_in_an_uploads_file_name_reaches_neither_the_script_nor_history() {
    let (stack, dir) = stack("scripts-file-password", "1m").await;
    let out = dir.parent().unwrap().join("probe-out");
    fs::create_dir_all(&out).unwrap();
    write_script(
        &dir.join("probe.sh"),
        &format!(
            "#!/bin/sh\n\
             for arg in \"$0\" \"$@\"; do printf '%s\\n' \"$arg\"; done > '{out}/args'\n\
             /usr/bin/env -0 > '{out}/env'\n",
            out = out.display()
        ),
        0o755,
    );
    let id = added(
        &upload(
            &stack.serve,
            "mode=addfile&cat=tv",
            &stack.key(),
            &[(
                "name",
                "Show.S01E01{{archive-secret}}.nzb",
                stack.nzb.as_bytes(),
            )],
        )
        .await,
    );
    let slot = stack.completed(&id).await;
    assert_eq!(slot.get("nzb_name").str(), "Show.S01E01.nzb");
    let args = fs::read_to_string(out.join("args")).unwrap();
    assert_eq!(args.lines().nth(2), Some("Show.S01E01.nzb"), "{args}");
    let env = env_of(&fs::read_to_string(out.join("env")).unwrap());
    assert_eq!(env["SAB_FILENAME"], "Show.S01E01.nzb");
    assert!(
        !format!("{args}{env:?}").contains("archive-secret"),
        "the archive password reached the script"
    );
}

#[tokio::test]
async fn a_script_that_exits_with_an_error_fails_the_job_for_the_app_to_see() {
    let (stack, dir) = stack("scripts-fail", "1m").await;
    write_script(
        &dir.join("probe.sh"),
        "#!/bin/sh\necho 'calling the app'\necho 'the app said no' >&2\nexit 2\n",
        0o755,
    );
    let id = stack.add("Show.S01E02").await;
    let slot = stack.failed(&id).await;
    assert_eq!(slot.get("fail_message").str(), "Exit(2): the app said no");
    assert_eq!(slot.get("script_line").str(), "Exit(2): the app said no");
    assert_eq!(
        slot.get("storage").str(),
        stack.folder("Show.S01E02").to_str().unwrap()
    );
    assert!(stack.folder("Show.S01E02").join("episode.mkv").is_file());
}

#[tokio::test]
async fn a_script_that_hangs_is_killed_at_script_timeout() {
    let (stack, dir) = stack("scripts-timeout", "1s").await;
    write_script(
        &dir.join("probe.sh"),
        "#!/bin/sh\necho 'waiting on the app'\nexec sleep 300\n",
        0o755,
    );
    let id = stack.add("Show.S01E03").await;
    let slot = stack.failed(&id).await;
    assert_eq!(
        slot.get("fail_message").str(),
        "Timed out after 1 s: waiting on the app"
    );
}

/// The history slot of the NZB `name` once it has an outcome, whatever id and folder it has by
/// then: a retry that made a new job is found as well as one that kept the job.
async fn ended_named(stack: &Stack, name: &str) -> Json {
    let nzb_name = format!("{name}.nzb");
    let started = std::time::Instant::now();
    loop {
        let history = stack.call("mode=history&limit=0").await;
        if let Some(slot) = history
            .get("history")
            .get("slots")
            .arr()
            .iter()
            .find(|slot| {
                slot.get("nzb_name").str() == nzb_name
                    && matches!(slot.get("status").str(), "Completed" | "Failed")
            })
        {
            return slot.clone();
        }
        assert!(
            started.elapsed() < support::PATIENCE,
            "{name} never ended: {history:?}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

/// The folders of category `tv`, by name.
fn tv_folders(stack: &Stack) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(stack.complete.join("tv"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// A script that writes the folder it was given to `out/ran`, and `line`, then exits `code`.
fn recording_script(out: &Path, line: &str, code: u8) -> String {
    format!(
        "#!/bin/sh\nprintf '%s\\n' \"$1\" >> '{out}/ran'\necho '{line}'\nexit {code}\n",
        out = out.display()
    )
}

#[tokio::test]
async fn retrying_a_failed_script_from_history_runs_it_again_on_the_folder_and_downloads_nothing() {
    let (stack, dir) = stack("scripts-again-ui", "1m").await;
    support::ui::set_password(&stack);
    let out = dir.parent().unwrap().join("probe-out");
    fs::create_dir_all(&out).unwrap();
    let script = dir.join("probe.sh");
    write_script(
        &script,
        &recording_script(&out, "the token was refused", 2),
        0o755,
    );
    let id = stack.add("Show.S01E05").await;
    let first = stack.failed(&id).await;
    let folder = stack.folder("Show.S01E05");
    let bodies = stack.news.stats().bodies_read;
    assert!(bodies > 0);

    let visit = support::ui::Visit::of(&stack).await;
    let page = stack.serve.send(&visit.get("/history")).await.text();
    let row = page
        .split("<li class=\"entry")
        .find(|row| row.contains(&id))
        .unwrap()
        .split("<details")
        .next()
        .unwrap()
        .to_owned();

    // Still broken: the script runs again on the same folder, and the job fails again.
    write_script(&script, &recording_script(&out, "still down", 3), 0o755);
    let answer = stack
        .serve
        .send(&visit.htmx(&stack, &format!("/history/{id}/retry")))
        .await;
    assert_eq!(answer.status, 200, "{}", answer.text());
    let slot = ended_named(&stack, "Show.S01E05").await;
    assert_eq!(
        stack.news.stats().bodies_read,
        bodies,
        "the news server sent nothing more"
    );
    assert_eq!(tv_folders(&stack), ["Show.S01E05"], "no second copy");
    assert_eq!(slot.get("nzo_id").str(), id, "the same job, not a new one");
    assert_eq!(slot.get("status").str(), "Failed");
    assert_eq!(slot.get("fail_message").str(), "Exit(3): still down");
    assert!(
        row.contains(&format!("data-post=\"/history/{id}/retry\""))
            && row.contains("><span>Run script<span class=\"wide\"> again</span></span></button>")
            && !row.contains(">Retry</button>"),
        "a failed script is run again, not downloaded again: {row}"
    );
    assert!(
        answer
            .header("hx-trigger")
            .is_some_and(|trigger| trigger.contains("Running the script again for Show.S01E05.")),
        "{:?}",
        answer.header("hx-trigger")
    );

    // Fixed: the script passes and the job completes in the folder it had.
    write_script(&script, &recording_script(&out, "told the app", 0), 0o755);
    let answer = stack
        .serve
        .send(&visit.htmx(&stack, &format!("/history/{id}/retry")))
        .await;
    assert_eq!(answer.status, 200, "{}", answer.text());
    let slot = ended_named(&stack, "Show.S01E05").await;
    assert_eq!(slot.get("nzo_id").str(), id);
    assert_eq!(slot.get("status").str(), "Completed", "{slot:?}");
    assert_eq!(slot.get("script_line").str(), "told the app");
    assert_eq!(slot.get("storage").str(), folder.to_str().unwrap());
    assert_kept_what_it_downloaded(&first, &slot);
    let stages = slot.get("stage_log").arr().to_vec();
    let moving = stages
        .iter()
        .find(|stage| stage.get("name").str() == "Moving")
        .unwrap()
        .get("actions")
        .arr()
        .last()
        .unwrap()
        .str()
        .to_owned();
    assert!(
        moving.starts_with("Finished in ") && !moving.contains("restart"),
        "a rerun is no restart: {moving}"
    );

    assert_eq!(
        stack.news.stats().bodies_read,
        bodies,
        "the news server sent nothing more"
    );
    assert_eq!(tv_folders(&stack), ["Show.S01E05"], "no second copy");
    assert!(folder.join("episode.mkv").is_file());
    let ran = fs::read_to_string(out.join("ran")).unwrap();
    let folder_line = folder.to_str().unwrap();
    assert_eq!(
        ran.lines().collect::<Vec<_>>(),
        [folder_line, folder_line, folder_line],
        "each run was given the published folder"
    );
}

/// The names of a history slot's stages.
fn stage_names(slot: &Json) -> Vec<String> {
    slot.get("stage_log")
        .arr()
        .iter()
        .map(|stage| stage.get("name").str().to_owned())
        .collect()
}

/// A job whose script ran again keeps what history said of its download: the time, the bytes and
/// the stages before Moving, with the rerun's Moving and Script after them.
fn assert_kept_what_it_downloaded(failed: &Json, rerun: &Json) {
    assert!(failed.get("downloaded").uint() > 0, "{failed:?}");
    for key in ["download_time", "downloaded"] {
        assert_eq!(
            rerun.get(key).uint(),
            failed.get(key).uint(),
            "{key}: {rerun:?}"
        );
    }
    let mut kept: Vec<String> = stage_names(failed)
        .into_iter()
        .filter(|name| !matches!(name.as_str(), "Moving" | "Script"))
        .collect();
    assert!(
        kept.iter().any(|name| name == "Source") && kept.iter().any(|name| name == "Download"),
        "{kept:?}"
    );
    kept.extend(["Moving".to_owned(), "Script".to_owned()]);
    assert_eq!(stage_names(rerun), kept, "{rerun:?}");
}

#[tokio::test]
async fn mode_retry_of_a_failed_script_runs_it_again_and_answers_the_jobs_own_id() {
    let (stack, dir) = stack("scripts-again-api", "1m").await;
    let out = dir.parent().unwrap().join("probe-out");
    fs::create_dir_all(&out).unwrap();
    let script = dir.join("probe.sh");
    write_script(
        &script,
        &recording_script(&out, "the token was refused", 2),
        0o755,
    );
    let id = stack.add("Show.S01E06").await;
    let first = stack.failed(&id).await;
    let bodies = stack.news.stats().bodies_read;

    write_script(&script, &recording_script(&out, "told the app", 0), 0o755);
    let answer = stack.call(&format!("mode=retry&value={id}")).await;
    assert!(answer.get("status").bool(), "{answer:?}");
    let slot = ended_named(&stack, "Show.S01E06").await;
    assert_eq!(
        stack.news.stats().bodies_read,
        bodies,
        "the news server sent nothing more"
    );
    assert_eq!(tv_folders(&stack), ["Show.S01E06"], "no second copy");
    assert_eq!(slot.get("status").str(), "Completed", "{slot:?}");
    assert_kept_what_it_downloaded(&first, &slot);
    assert_eq!(
        answer.get("nzo_id").str(),
        id,
        "the job is the same one, so a client that reads the id finds it: {answer:?}"
    );
    assert_eq!(slot.get("nzo_id").str(), id);
}
