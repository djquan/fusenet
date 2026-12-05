//! The edits of the queue and of one job that SABnzbd's Tier 2 adds, through the running binary:
//! `queue` `rename`, `sort`, `purge` and `change_complete_action`, and `switch`, `change_cat`,
//! `change_opts` and `change_script`. The answers are the shapes recorded from 4.5.4
//! (`fixtures/sabnzbd-api/`); what each does is read back through `mode=queue` and
//! `mode=history`, the way an app that made the change reads it.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use fusenet_testserver::Faults;
use support::arr::{Arr, Client};
use support::json::Json;
use support::sab::{added, api, nzb, slot, upload};
use support::serve::{Opts, Serve};
use support::stack::{Make, Stack};

const STRANGER: &str = "SABnzbd_nzo_nope1234";

/// A news server with one file of 100 kB for each name, in articles of 20 kB.
fn news(names: &[&'static str]) -> Make {
    Make {
        files: names.iter().map(|name| (*name, 100_000)).collect(),
        part_size: 20_000,
        ..Make::default()
    }
}

/// A news server that is slow enough to act on a job in the middle of its download.
fn slow() -> Make {
    Make {
        files: vec![("big.bin", 300_000)],
        part_size: 20_000,
        faults: Faults {
            slow_bytes_per_sec: Some(40_000),
            ..Faults::default()
        },
        ..Make::default()
    }
}

async fn downloading(stack: &Stack, id: &str) {
    stack
        .until(id, "downloading", |list, slot| {
            list == "queue" && slot.get("status").str() == "Downloading"
        })
        .await;
}

/// A server with no news server, so that its jobs wait, which is the state every edit acts on.
async fn start(name: &str) -> Serve {
    let config = "work_dir = \"~/incomplete\"\n\n[web]\nlisten = \"{listen}\"\n\n\
         [downloads]\ncomplete_dir = \"~/complete\"\n\n\
         [[category]]\nname = \"*\"\npp = 1\npriority = \"low\"\n\n\
         [[category]]\nname = \"tv\"\ndir = \"tv\"\npp = 2\npriority = \"high\"\n\n\
         [[category]]\nname = \"movies\"\ndir = \"films\"\n\n\
         [[category]]\nname = \"docs\"\ndir = \"docs\"\npp = 0\npriority = \"normal\"\n";
    Serve::start(
        name,
        Opts {
            config: Some(config.to_owned()),
            ..Opts::default()
        },
    )
    .await
}

/// Adds a waiting job and gives its id.
async fn add(serve: &Serve, tag: &str, query: &str) -> String {
    added(
        &upload(
            serve,
            &format!("mode=addfile&nzbname={tag}{query}"),
            &serve.key("nzb_key"),
            &[("name", &format!("{tag}.nzb"), &nzb(tag, None))],
        )
        .await,
    )
}

async fn call(serve: &Serve, query: &str) -> Json {
    api(serve, query, &serve.key("api_key")).await
}

async fn queue(serve: &Serve) -> Json {
    call(serve, "mode=queue").await
}

fn raw(answer: &Json) -> String {
    format!("{answer:?}")
}

/// What `answer` says: `{"status":<done>}` and nothing else, as 4.5.4 answers an edit.
fn assert_status(answer: &Json, done: bool) {
    assert_eq!(answer.get("status").bool(), done, "{}", raw(answer));
    assert!(!answer.has("error"), "{}", raw(answer));
}

/// What `answer` says of an edit it refused: `{"status":false,"error":<text>}`.
fn assert_refused(answer: &Json, text: &str) {
    assert!(!answer.get("status").bool(), "{}", raw(answer));
    assert_eq!(answer.get("error").str(), text, "{}", raw(answer));
}

/// The 403 an edit gets for the NZB key, which opens only `addfile`, `addurl` and
/// `addlocalfile`, and the proof that it changed nothing.
async fn assert_nzb_key_is_refused(serve: &Serve, query: &str) {
    let key = serve.key("nzb_key");
    let response = serve
        .get(&format!("/api?{query}&apikey={key}&output=json"))
        .await;
    assert_eq!(response.status, 403, "{query}: {}", response.text());
    assert!(!response.text().contains(&key));
}

#[tokio::test]
async fn change_opts_sets_the_pp_the_queue_shows_for_each_job_it_finds() {
    let serve = start("edit-opts").await;
    let first = add(&serve, "first", "&pp=3").await;
    let second = add(&serve, "second", "&pp=3").await;
    assert_eq!(
        slot(&queue(&serve).await, &first).get("unpackopts").str(),
        "3"
    );

    let answer = call(&serve, &format!("mode=change_opts&value={first}&value2=1")).await;
    assert_status(&answer, true);
    let listed = queue(&serve).await;
    assert_eq!(slot(&listed, &first).get("unpackopts").str(), "1");
    assert_eq!(slot(&listed, &second).get("unpackopts").str(), "3");

    let answer = call(
        &serve,
        &format!("mode=change_opts&value={first},{STRANGER},{second}&value2=0"),
    )
    .await;
    assert_status(&answer, true);
    let listed = queue(&serve).await;
    for id in [&first, &second] {
        assert_eq!(slot(&listed, id).get("unpackopts").str(), "0");
    }

    let answer = call(&serve, &format!("mode=change_opts&value={first}&value2=9")).await;
    assert_status(&answer, true);
    assert_eq!(
        slot(&queue(&serve).await, &first).get("unpackopts").str(),
        "3",
        "a level past 3 is all of post-processing, as in SABnzbd"
    );
}

#[tokio::test]
async fn change_opts_for_no_job_is_false_and_for_no_pp_is_item_does_not_exist() {
    let serve = start("edit-opts-refused").await;
    let id = add(&serve, "only", "&pp=3").await;
    assert_status(
        &call(
            &serve,
            &format!("mode=change_opts&value={STRANGER}&value2=1"),
        )
        .await,
        false,
    );
    assert_status(
        &call(&serve, "mode=change_opts&value=not-an-id&value2=1").await,
        false,
    );
    for query in [
        format!("mode=change_opts&value={id}"),
        format!("mode=change_opts&value={id}&value2=two"),
        format!("mode=change_opts&value={id}&value2=-1"),
        "mode=change_opts&value2=1".to_owned(),
    ] {
        assert_refused(&call(&serve, &query).await, "item does not exist");
    }
    assert_eq!(slot(&queue(&serve).await, &id).get("unpackopts").str(), "3");
    assert_nzb_key_is_refused(&serve, &format!("mode=change_opts&value={id}&value2=0")).await;
    assert_eq!(slot(&queue(&serve).await, &id).get("unpackopts").str(), "3");
}

#[tokio::test]
async fn change_opts_on_a_job_the_engine_is_downloading_answers_true_and_the_job_finishes() {
    let stack = Stack::start("edit-opts-running", slow()).await;
    let id = stack.add("Running.Job").await;
    downloading(&stack, &id).await;
    let answer = stack
        .call(&format!("mode=change_opts&value={id}&value2=0"))
        .await;
    assert_status(&answer, true);
    let (list, found) = stack.find(&id).await.unwrap();
    if list == "queue" {
        assert_eq!(found.get("unpackopts").str(), "0");
    }
    stack.completed(&id).await;
}

#[tokio::test]
async fn change_script_takes_none_and_default_and_says_false_for_a_script_it_does_not_have() {
    let serve = start("edit-script").await;
    let id = add(&serve, "scripted", "").await;
    for script in ["None", "none", "Default", "default"] {
        let answer = call(
            &serve,
            &format!("mode=change_script&value={id}&value2={script}"),
        )
        .await;
        assert_status(&answer, true);
    }
    let answer = call(
        &serve,
        &format!("mode=change_script&value={id}&value2=notify.sh"),
    )
    .await;
    assert_status(&answer, false);
    assert_status(
        &call(
            &serve,
            &format!("mode=change_script&value={STRANGER}&value2=None"),
        )
        .await,
        false,
    );
    assert_eq!(
        slot(&queue(&serve).await, &id).get("script").str(),
        "None",
        "no script is set, because none can be run before M11"
    );
    for query in [
        format!("mode=change_script&value={id}"),
        "mode=change_script&value2=None".to_owned(),
    ] {
        assert_refused(&call(&serve, &query).await, "expects one parameter");
    }
    assert_nzb_key_is_refused(
        &serve,
        &format!("mode=change_script&value={id}&value2=None"),
    )
    .await;
}

#[tokio::test]
async fn a_complete_action_that_sets_nothing_is_true_and_one_that_shuts_down_is_not_implemented() {
    let serve = start("edit-complete-action").await;
    for value in ["none", "", "whatever"] {
        let answer = call(
            &serve,
            &format!("mode=queue&name=change_complete_action&value={value}"),
        )
        .await;
        assert_status(&answer, true);
    }
    for action in [
        "shutdown_pc",
        "hibernate_pc",
        "standby_pc",
        "shutdown_program",
    ] {
        let answer = call(
            &serve,
            &format!("mode=queue&name=change_complete_action&value={action}"),
        )
        .await;
        assert_refused(&answer, "not implemented");
    }
    assert_eq!(
        queue(&serve).await.get("queue").get("finishaction"),
        &Json::Null,
        "no client is told an action is set"
    );
    assert_nzb_key_is_refused(&serve, "mode=queue&name=change_complete_action&value=none").await;
}

#[tokio::test]
async fn rename_changes_the_name_and_the_password_the_queue_shows() {
    let serve = start("edit-rename").await;
    let id = add(&serve, "old.name", "&password=first").await;
    let bystander = add(&serve, "bystander", "").await;
    let rename = |value2: &str, value3: &str| {
        format!("mode=queue&name=rename&value={id}&value2={value2}{value3}")
    };

    let answer = call(&serve, &rename("Renamed.Job", "&value3=pw123")).await;
    assert_status(&answer, true);
    let listed = queue(&serve).await;
    assert_eq!(slot(&listed, &id).get("filename").str(), "Renamed.Job");
    assert_eq!(slot(&listed, &id).get("password").str(), "pw123");
    assert_eq!(slot(&listed, &bystander).get("filename").str(), "bystander");

    assert_status(&call(&serve, &rename("Again", "")).await, true);
    let listed = queue(&serve).await;
    assert_eq!(slot(&listed, &id).get("filename").str(), "Again");
    assert_eq!(
        slot(&listed, &id).get("password").str(),
        "pw123",
        "no value3 leaves the password"
    );

    assert_status(&call(&serve, &rename("Again", "&value3=")).await, true);
    assert_eq!(
        slot(&queue(&serve).await, &id).get("password").str(),
        "",
        "an empty value3 is a password that is there: it clears the job's"
    );

    assert_status(
        &call(&serve, &rename("Name%7B%7Bsecret%7D%7D", "")).await,
        true,
    );
    let listed = queue(&serve).await;
    assert_eq!(slot(&listed, &id).get("filename").str(), "Name");
    assert_eq!(slot(&listed, &id).get("password").str(), "secret");
}

#[tokio::test]
async fn rename_says_false_for_a_job_that_is_not_there_and_refuses_what_it_cannot_read() {
    let serve = start("edit-rename-refused").await;
    let id = add(&serve, "kept", "").await;
    for stranger in [STRANGER, "not-an-id"] {
        let query = format!("mode=queue&name=rename&value={stranger}&value2=New");
        assert_status(&call(&serve, &query).await, false);
    }
    assert_status(
        &call(
            &serve,
            &format!("mode=queue&name=rename&value={id}&value2=%20%09"),
        )
        .await,
        false,
    );
    for query in [
        "mode=queue&name=rename".to_owned(),
        format!("mode=queue&name=rename&value={id}"),
        "mode=queue&name=rename&value2=New".to_owned(),
    ] {
        assert_refused(&call(&serve, &query).await, "expects two parameters");
    }
    assert_eq!(
        slot(&queue(&serve).await, &id).get("filename").str(),
        "kept"
    );
    assert_nzb_key_is_refused(
        &serve,
        &format!("mode=queue&name=rename&value={id}&value2=New"),
    )
    .await;
    assert_eq!(
        slot(&queue(&serve).await, &id).get("filename").str(),
        "kept"
    );
}

#[tokio::test]
async fn a_job_that_finished_is_not_renamed() {
    let stack = Stack::start("edit-rename-finished", news(&["a.bin"])).await;
    let id = stack.add("Finished.Job").await;
    stack.completed(&id).await;
    let answer = stack
        .call(&format!(
            "mode=queue&name=rename&value={id}&value2=Too.Late"
        ))
        .await;
    assert_status(&answer, false);
    let (list, slot) = stack.find(&id).await.unwrap();
    assert_eq!((list, slot.get("name").str()), ("history", "Finished.Job"));
}

#[tokio::test]
async fn a_rename_before_the_engine_begins_moves_the_folder_with_the_name() {
    let stack = Stack::start("edit-rename-folder", news(&["a.bin", "b.bin"])).await;
    stack.call("mode=pause").await;
    let first = stack.add_nzb("Before.Name", &stack.nzb_of(0), "").await;
    let second = stack.add_nzb("Other.Job", &stack.nzb_of(1), "").await;

    let answer = stack
        .call(&format!(
            "mode=queue&name=rename&value={first}&value2=After.Name"
        ))
        .await;
    assert_status(&answer, true);
    let answer = stack
        .call(&format!(
            "mode=queue&name=rename&value={second}&value2=After.Name"
        ))
        .await;
    assert_status(&answer, true);
    stack.call("mode=resume").await;

    stack.completed(&first).await;
    stack.completed(&second).await;
    assert!(stack.folder("After.Name").join("a.bin").exists());
    assert!(
        stack.folder("After.Name.1").join("b.bin").exists(),
        "two jobs renamed to one name get name and name.1"
    );
    assert!(!stack.folder("Before.Name").exists());
    let (_, history) = Client::new(&stack.serve, Arr::Sonarr)
        .items()
        .await
        .unwrap();
    for (id, name) in [(&first, "After.Name"), (&second, "After.Name.1")] {
        let item = history.iter().find(|item| item.id == *id).unwrap();
        assert_eq!(item.title, name, "the arr matches the folder to the name");
        assert_eq!(item.output.as_ref().unwrap().file_name().unwrap(), name);
    }
}

#[tokio::test]
async fn a_rename_after_the_engine_begins_changes_the_name_shown_and_not_the_folder() {
    let stack = Stack::start("edit-rename-begun", slow()).await;
    let id = stack.add("Before.Name").await;
    downloading(&stack, &id).await;

    let answer = stack
        .call(&format!(
            "mode=queue&name=rename&value={id}&value2=After.Name"
        ))
        .await;
    assert_status(&answer, true);
    let (list, slot) = stack.find(&id).await.unwrap();
    if list == "queue" {
        assert_eq!(slot.get("filename").str(), "After.Name");
    }
    let done = stack.completed(&id).await;
    assert_eq!(
        done.get("name").str(),
        "Before.Name",
        "history's name is the folder, which the engine had begun"
    );
    assert!(stack.folder("Before.Name").join("big.bin").exists());
    assert!(!stack.folder("After.Name").exists());
}

/// The slot of `id` as `(cat, unpackopts, priority)`.
fn category_of(listed: &Json, id: &str) -> [String; 3] {
    let slot = slot(listed, id);
    ["cat", "unpackopts", "priority"].map(|key| slot.get(key).str().to_owned())
}

#[tokio::test]
async fn change_cat_gives_a_job_the_pp_the_priority_and_the_name_of_the_category() {
    let serve = start("edit-cat").await;
    let id = add(&serve, "moved", "&cat=docs").await;
    let bystander = add(&serve, "bystander", "&cat=docs").await;
    assert_eq!(
        category_of(&queue(&serve).await, &id),
        ["docs", "0", "Normal"]
    );
    for (category, want) in [
        ("tv", ["tv", "2", "High"]),
        ("movies", ["movies", "1", "Low"]),
        ("TV", ["tv", "2", "High"]),
        ("%2A", ["*", "1", "Low"]),
        ("docs", ["docs", "0", "Normal"]),
        ("no.such.category", ["*", "1", "Low"]),
        ("None", ["*", "1", "Low"]),
    ] {
        let answer = call(
            &serve,
            &format!("mode=change_cat&value={id}&value2={category}"),
        )
        .await;
        assert_status(&answer, true);
        assert_eq!(category_of(&queue(&serve).await, &id), want, "{category}");
    }
    assert_eq!(
        category_of(&queue(&serve).await, &bystander),
        ["docs", "0", "Normal"],
        "a job that was not named keeps its category"
    );
}

#[tokio::test]
async fn a_job_whose_category_makes_it_high_goes_before_the_normal_jobs() {
    let serve = start("edit-cat-order").await;
    let first = add(&serve, "first", "&cat=docs").await;
    let second = add(&serve, "second", "&cat=docs").await;
    let third = add(&serve, "third", "&cat=docs").await;
    let order = || async {
        queue(&serve)
            .await
            .get("queue")
            .get("slots")
            .arr()
            .iter()
            .map(|slot| slot.get("nzo_id").str().to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        order().await,
        [first.clone(), second.clone(), third.clone()]
    );
    call(&serve, &format!("mode=change_cat&value={third}&value2=tv")).await;
    assert_eq!(
        order().await,
        [third.clone(), first.clone(), second.clone()]
    );
    call(
        &serve,
        &format!("mode=change_cat&value={first}&value2=movies"),
    )
    .await;
    assert_eq!(
        order().await,
        [third.clone(), second.clone(), first.clone()],
        "a low job goes last"
    );
}

#[tokio::test]
async fn change_cat_takes_a_comma_list_and_says_false_when_no_id_names_a_job() {
    let serve = start("edit-cat-list").await;
    let first = add(&serve, "first", "&cat=docs").await;
    let second = add(&serve, "second", "&cat=docs").await;
    let answer = call(
        &serve,
        &format!("mode=change_cat&value={first},{STRANGER},{second}&value2=tv"),
    )
    .await;
    assert_status(&answer, true);
    let listed = queue(&serve).await;
    for id in [&first, &second] {
        assert_eq!(category_of(&listed, id)[0], "tv");
    }
    let answer = call(
        &serve,
        &format!("mode=change_cat&value={STRANGER}&value2=movies"),
    )
    .await;
    assert_status(&answer, false);
    for query in [
        "mode=change_cat".to_owned(),
        format!("mode=change_cat&value={first}"),
        "mode=change_cat&value2=tv".to_owned(),
    ] {
        assert_refused(&call(&serve, &query).await, "expects one parameter");
    }
    assert_nzb_key_is_refused(
        &serve,
        &format!("mode=change_cat&value={first}&value2=docs"),
    )
    .await;
    assert_eq!(category_of(&queue(&serve).await, &first)[0], "tv");
}

#[tokio::test]
async fn an_arr_finds_a_job_in_the_category_it_was_moved_to_and_no_longer_in_the_one_it_left() {
    let stack = Stack::start("edit-cat-arr", news(&["a.bin"])).await;
    stack.call("mode=pause").await;
    let sonarr = Client::new(&stack.serve, Arr::Sonarr);
    let radarr = Client::new(&stack.serve, Arr::Radarr);
    let id = sonarr.add("Some.Release", &stack.nzb_of(0)).await.unwrap();
    let ids = |items: &support::arr::Queue| -> Vec<String> {
        items.items.iter().map(|item| item.id.clone()).collect()
    };
    assert_eq!(
        ids(&sonarr.items().await.unwrap().0),
        std::slice::from_ref(&id)
    );
    assert!(ids(&radarr.items().await.unwrap().0).is_empty());

    let answer = stack
        .call(&format!("mode=change_cat&value={id}&value2=movies"))
        .await;
    assert_status(&answer, true);
    assert!(ids(&sonarr.items().await.unwrap().0).is_empty());
    let (queue, _) = radarr.items().await.unwrap();
    assert_eq!(ids(&queue), std::slice::from_ref(&id));
    assert_eq!(queue.items[0].title, "Some.Release");

    stack.call("mode=resume").await;
    stack.completed(&id).await;
    let (_, history) = radarr.items().await.unwrap();
    let item = history.iter().find(|item| item.id == id).unwrap();
    assert!(
        item.output
            .as_ref()
            .unwrap()
            .starts_with(stack.complete.join("movies")),
        "{item:?}: the folder was not begun, so it follows the category"
    );
    assert!(stack.complete.join("movies/Some.Release/a.bin").exists());
    assert!(sonarr.items().await.unwrap().1.is_empty());
}

#[tokio::test]
async fn a_category_change_after_the_engine_begins_changes_the_category_and_not_the_folder() {
    let stack = Stack::start("edit-cat-begun", slow()).await;
    let id = stack.add("Begun.Job").await;
    downloading(&stack, &id).await;
    let answer = stack
        .call(&format!("mode=change_cat&value={id}&value2=music"))
        .await;
    assert_status(&answer, true);
    let done = stack.completed(&id).await;
    assert_eq!(done.get("category").str(), "music");
    assert!(
        stack.folder("Begun.Job").join("big.bin").exists(),
        "the folder the engine began stays in the directory of the old category"
    );
}

/// An NZB of one file with one article of `bytes` bytes, so that the jobs of a queue differ in size.
fn sized_nzb(tag: &str, bytes: u32) -> Vec<u8> {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <nzb xmlns=\"http://www.newzbin.com/DTD/2003/nzb\">\
         <file poster=\"a@b.test\" date=\"1\" subject=\"{tag} - &quot;{tag}.bin&quot; yEnc (1/1)\">\
         <groups><group>alt.binaries.test</group></groups>\
         <segments><segment bytes=\"{bytes}\" number=\"1\">{tag}.1@x.test</segment></segments>\
         </file></nzb>\n"
    )
    .into_bytes()
}

/// Adds a waiting job of `bytes` bytes named `name`, and says its id.
async fn add_sized(serve: &Serve, name: &str, bytes: u32, query: &str) -> String {
    added(
        &upload(
            serve,
            &format!("mode=addfile&nzbname={name}{query}"),
            &serve.key("nzb_key"),
            &[("name", &format!("{name}.nzb"), &sized_nzb(name, bytes))],
        )
        .await,
    )
}

/// The ids of the queue, in its order.
async fn order(serve: &Serve) -> Vec<String> {
    queue(serve)
        .await
        .get("queue")
        .get("slots")
        .arr()
        .iter()
        .map(|slot| slot.get("nzo_id").str().to_owned())
        .collect()
}

#[tokio::test]
async fn sort_orders_the_queue_by_name_and_size_and_a_job_of_a_higher_priority_stays_ahead() {
    let serve = start("edit-sort").await;
    let banana = add_sized(&serve, "banana", 3_000, "&priority=0").await;
    let apple = add_sized(&serve, "Apple", 1_000, "&priority=0").await;
    let cherry = add_sized(&serve, "cherry", 2_000, "&priority=0").await;
    let zulu = add_sized(&serve, "zulu", 500, "&priority=1").await;
    let sorted = |ids: [&String; 4]| ids.map(String::clone).to_vec();
    assert_eq!(
        order(&serve).await,
        sorted([&zulu, &banana, &apple, &cherry])
    );

    let answer = call(&serve, "mode=queue&name=sort&sort=name&dir=asc").await;
    assert_status(&answer, true);
    assert_eq!(
        order(&serve).await,
        sorted([&zulu, &apple, &banana, &cherry])
    );
    let answer = call(&serve, "mode=queue&name=sort&sort=name&dir=desc").await;
    assert_status(&answer, true);
    assert_eq!(
        order(&serve).await,
        sorted([&zulu, &cherry, &banana, &apple])
    );

    assert_status(&call(&serve, "mode=queue&name=sort&sort=size").await, true);
    assert_eq!(
        order(&serve).await,
        sorted([&zulu, &apple, &cherry, &banana])
    );
    assert_status(
        &call(&serve, "mode=queue&name=sort&sort=size&dir=DESC").await,
        true,
    );
    assert_eq!(
        order(&serve).await,
        sorted([&zulu, &banana, &cherry, &apple])
    );

    for query in [
        "mode=queue&name=sort&sort=avg_age&dir=desc",
        "mode=queue&name=sort&sort=remaining",
        "mode=queue&name=sort&sort=no-such-key",
    ] {
        let before = order(&serve).await;
        assert_status(&call(&serve, query).await, true);
        assert_eq!(
            order(&serve).await,
            before,
            "{query}: the age of the posts is not kept, and a key SABnzbd does not know sorts nothing"
        );
    }
}

#[tokio::test]
async fn sort_with_no_key_expects_two_parameters_and_the_nzb_key_is_refused() {
    let serve = start("edit-sort-refused").await;
    let first = add_sized(&serve, "b", 100, "").await;
    let second = add_sized(&serve, "a", 100, "").await;
    for query in [
        "mode=queue&name=sort",
        "mode=queue&name=sort&sort=&dir=desc",
    ] {
        assert_refused(&call(&serve, query).await, "expects two parameters");
    }
    assert_nzb_key_is_refused(&serve, "mode=queue&name=sort&sort=name").await;
    assert_eq!(order(&serve).await, [first, second]);
}

#[tokio::test]
async fn sort_does_not_stop_the_job_the_engine_is_downloading() {
    let stack = Stack::start("edit-sort-running", news(&["a.bin", "b.bin"])).await;
    stack.call("mode=pause").await;
    let first = stack.add_nzb("Zeta", &stack.nzb_of(0), "").await;
    let second = stack.add_nzb("Alpha", &stack.nzb_of(1), "").await;
    let answer = stack.call("mode=queue&name=sort&sort=name&dir=asc").await;
    assert_status(&answer, true);
    let listed = stack.call("mode=queue").await;
    let ids: Vec<&str> = listed
        .get("queue")
        .get("slots")
        .arr()
        .iter()
        .map(|slot| slot.get("nzo_id").str())
        .collect();
    assert_eq!(ids, [second.as_str(), first.as_str()]);
    stack.call("mode=resume").await;
    stack.completed(&first).await;
    stack.completed(&second).await;
}

#[tokio::test]
async fn switch_puts_a_job_in_the_place_of_another_and_says_where_and_with_what_priority() {
    let serve = start("edit-switch").await;
    let force = add_sized(&serve, "force", 100, "&priority=2").await;
    let first = add_sized(&serve, "first", 100, "&priority=0").await;
    let second = add_sized(&serve, "second", 100, "&priority=0").await;
    let third = add_sized(&serve, "third", 100, "&priority=0").await;
    let low = add_sized(&serve, "low", 100, "&priority=-1").await;
    let ids = |names: [&String; 5]| names.map(String::clone).to_vec();
    assert_eq!(
        order(&serve).await,
        ids([&force, &first, &second, &third, &low])
    );

    let answer = call(&serve, &format!("mode=switch&value={third}&value2={first}")).await;
    assert_eq!(
        answer.get("result").get("position").uint(),
        1,
        "{}",
        raw(&answer)
    );
    assert_eq!(answer.get("result").get("priority").num(), 0.0);
    assert!(
        !answer.has("status") && !answer.has("error"),
        "{}",
        raw(&answer)
    );
    assert_eq!(
        order(&serve).await,
        ids([&force, &third, &first, &second, &low])
    );

    let answer = call(&serve, &format!("mode=switch&value={second}&value2=0")).await;
    assert_eq!(
        answer.get("result").get("position").uint(),
        0,
        "{}",
        raw(&answer)
    );
    assert_eq!(
        answer.get("result").get("priority").num(),
        2.0,
        "it takes the priority of the place, Force, as the recording does"
    );
    assert_eq!(
        order(&serve).await,
        ids([&second, &force, &third, &first, &low])
    );
    assert_eq!(
        slot(&queue(&serve).await, &second).get("priority").str(),
        "Force"
    );

    let answer = call(&serve, &format!("mode=switch&value={second}&value2={low}")).await;
    assert_eq!(
        answer.get("result").get("position").uint(),
        4,
        "{}",
        raw(&answer)
    );
    assert_eq!(answer.get("result").get("priority").num(), -1.0);
    assert_eq!(
        order(&serve).await,
        ids([&force, &third, &first, &low, &second])
    );
    assert_eq!(
        slot(&queue(&serve).await, &second).get("priority").str(),
        "Low"
    );
}

#[tokio::test]
async fn a_switch_in_front_of_the_job_the_engine_downloads_does_not_stop_it() {
    let stack = Stack::start(
        "edit-switch-running",
        Make {
            files: vec![("a.bin", 300_000), ("b.bin", 40_000)],
            part_size: 20_000,
            faults: Faults {
                slow_bytes_per_sec: Some(40_000),
                ..Faults::default()
            },
            ..Make::default()
        },
    )
    .await;
    let running = stack.add_nzb("Running.Job", &stack.nzb_of(0), "").await;
    downloading(&stack, &running).await;
    let waiting = stack.add_nzb("Waiting.Job", &stack.nzb_of(1), "").await;
    let answer = stack
        .call(&format!("mode=switch&value={waiting}&value2={running}"))
        .await;
    assert_eq!(
        answer.get("result").get("position").uint(),
        0,
        "{}",
        raw(&answer)
    );
    let (list, slot) = stack.find(&running).await.unwrap();
    assert_eq!((list, slot.get("status").str()), ("queue", "Downloading"));
    stack.completed(&running).await;
    stack.completed(&waiting).await;
}

#[tokio::test]
async fn a_switch_that_names_no_job_or_no_place_answers_minus_one_and_zero_and_changes_nothing() {
    let serve = start("edit-switch-none").await;
    let first = add_sized(&serve, "first", 100, "").await;
    let second = add_sized(&serve, "second", 100, "").await;
    let before = order(&serve).await;
    for (value, value2) in [
        (STRANGER, first.as_str()),
        (first.as_str(), STRANGER),
        (first.as_str(), first.as_str()),
        (first.as_str(), "0"),
        (first.as_str(), "2"),
        (first.as_str(), "-1"),
        (first.as_str(), "99999999999999999999"),
        ("not-an-id", second.as_str()),
    ] {
        let answer = call(
            &serve,
            &format!("mode=switch&value={value}&value2={value2}"),
        )
        .await;
        assert_eq!(
            (
                answer.get("result").get("position").num(),
                answer.get("result").get("priority").num()
            ),
            (-1.0, 0.0),
            "{value} {value2}: {}",
            raw(&answer)
        );
        assert_eq!(order(&serve).await, before, "{value} {value2}");
    }
    for query in ["mode=switch", "mode=switch&value=a", "mode=switch&value2=b"] {
        assert_refused(&call(&serve, query).await, "expects two parameters");
    }
    assert_nzb_key_is_refused(&serve, &format!("mode=switch&value={second}&value2=0")).await;
    assert_eq!(order(&serve).await, before);
}

fn ids_of(answer: &Json) -> Vec<String> {
    answer
        .get("nzo_ids")
        .arr()
        .iter()
        .map(|id| id.str().to_owned())
        .collect()
}

#[tokio::test]
async fn purge_removes_every_job_of_the_queue_and_says_which_and_an_empty_queue_says_false() {
    let serve = start("edit-purge").await;
    let first = add(&serve, "first", "").await;
    let second = add(&serve, "second", "&priority=1").await;
    let third = add(&serve, "third", "").await;
    let queued = order(&serve).await;
    assert_eq!(queued, [second.clone(), first.clone(), third.clone()]);

    assert_nzb_key_is_refused(&serve, "mode=queue&name=purge").await;
    assert_eq!(
        order(&serve).await,
        queued,
        "the refused key purged nothing"
    );

    let answer = call(&serve, "mode=queue&name=purge").await;
    assert!(answer.get("status").bool(), "{}", raw(&answer));
    assert_eq!(ids_of(&answer), queued);
    assert!(!answer.has("error"), "{}", raw(&answer));
    assert!(order(&serve).await.is_empty());

    let answer = call(&serve, "mode=queue&name=purge").await;
    assert!(!answer.get("status").bool(), "{}", raw(&answer));
    assert!(
        ids_of(&answer).is_empty(),
        "the recorded answer of an empty queue"
    );
    assert!(!answer.has("error"), "{}", raw(&answer));
}

#[tokio::test]
async fn purge_with_a_search_removes_the_jobs_whose_name_has_it_in_any_case() {
    let serve = start("edit-purge-search").await;
    let upper = add(&serve, "Show.S01E01", "").await;
    let lower = add(&serve, "other.show.s01e02", "").await;
    let kept = add(&serve, "Movie.2020", "").await;
    let answer = call(&serve, "mode=queue&name=purge&search=SHOW").await;
    assert_eq!(ids_of(&answer), [upper, lower]);
    assert_eq!(order(&serve).await, [kept]);
    let answer = call(&serve, "mode=queue&name=purge&search=nothing.is.named.so").await;
    assert!(!answer.get("status").bool(), "{}", raw(&answer));
    assert!(ids_of(&answer).is_empty());
    assert_eq!(order(&serve).await.len(), 1);
}

#[tokio::test]
async fn purge_takes_a_job_the_engine_downloads_and_leaves_what_is_in_history() {
    let stack = Stack::start(
        "edit-purge-running",
        Make {
            files: vec![
                ("small.bin", 40_000),
                ("big.bin", 600_000),
                ("other.bin", 40_000),
            ],
            part_size: 20_000,
            ..Make::default()
        },
    )
    .await;
    let done = stack.add_nzb("Done.Job", &stack.nzb_of(0), "").await;
    stack.completed(&done).await;
    stack.news.set_faults(Faults {
        slow_bytes_per_sec: Some(30_000),
        ..Faults::default()
    });
    let running = stack.add_nzb("Running.Job", &stack.nzb_of(1), "").await;
    let waiting = stack
        .add_nzb("Waiting.Job", &stack.nzb_of(2), "&priority=-1")
        .await;
    downloading(&stack, &running).await;

    let answer = stack.call("mode=queue&name=purge").await;
    assert!(answer.get("status").bool(), "{}", raw(&answer));
    assert_eq!(ids_of(&answer), [running.clone(), waiting.clone()]);
    for id in [&running, &waiting] {
        assert!(stack.find(id).await.is_none(), "{id} is gone");
    }
    let (list, kept) = stack.find(&done).await.unwrap();
    assert_eq!((list, kept.get("status").str()), ("history", "Completed"));
    assert!(stack.folder("Done.Job").join("small.bin").exists());
}

/// Waits until the job has fetched part of its download, which is when the engine has a work
/// directory for it, and pauses it, which suspends it with its work kept.
async fn begun_and_paused(stack: &Stack, id: &str) {
    stack
        .until(id, "begun", |list, slot| {
            list == "queue"
                && slot.get("status").str() == "Downloading"
                && slot.get("mbleft").str().parse::<f64>().unwrap()
                    < 0.9 * slot.get("mb").str().parse::<f64>().unwrap()
        })
        .await;
    stack
        .call(&format!("mode=queue&name=pause&value={id}"))
        .await;
    stack
        .until(id, "paused", |list, slot| {
            list == "queue" && slot.get("status").str() == "Paused"
        })
        .await;
}

#[tokio::test]
async fn purge_keeps_the_work_directory_of_a_job_unless_it_is_told_to_take_the_files() {
    let stack = Stack::start(
        "edit-purge-files",
        Make {
            files: vec![("a.bin", 300_000), ("b.bin", 300_000)],
            part_size: 20_000,
            faults: Faults {
                slow_bytes_per_sec: Some(40_000),
                ..Faults::default()
            },
            ..Make::default()
        },
    )
    .await;
    let work_dirs = || std::fs::read_dir(&stack.work).map_or(0, Iterator::count);

    let kept = stack.add_nzb("Kept.Files", &stack.nzb_of(0), "").await;
    begun_and_paused(&stack, &kept).await;
    assert_eq!(
        work_dirs(),
        1,
        "the job has begun, so it has a work directory"
    );
    let answer = stack.call("mode=queue&name=purge").await;
    assert_eq!(ids_of(&answer), [kept]);
    assert_eq!(work_dirs(), 1, "files are kept unless del_files is set");

    let taken = stack.add_nzb("Taken.Files", &stack.nzb_of(1), "").await;
    begun_and_paused(&stack, &taken).await;
    assert_eq!(work_dirs(), 2);
    let answer = stack.call("mode=queue&name=purge&del_files=1").await;
    assert_eq!(ids_of(&answer), [taken]);
    assert_eq!(
        work_dirs(),
        1,
        "the work directory of the purged job is gone"
    );
}
