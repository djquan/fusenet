use std::path::PathBuf;

use serde_json::{Value as Json, json};

use super::*;

fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/import/configobj")
}

fn to_json(section: &Section) -> Json {
    let mut object = serde_json::Map::new();
    for (name, entry) in &section.entries {
        let value = match entry {
            Entry::Value(Value::Str(text)) => json!(text),
            Entry::Value(Value::List(items)) => json!(items),
            Entry::Section(sub) => to_json(sub),
        };
        object.insert(name.clone(), value);
    }
    Json::Object(object)
}

fn read(bytes: &[u8]) -> Json {
    match parse(bytes) {
        Ok(section) => to_json(&section),
        Err(_) => json!({"__error__": true}),
    }
}

fn section(text: &str) -> Section {
    parse(text.as_bytes()).unwrap()
}

#[test]
fn every_hand_written_file_means_what_configobj_says_it_means() {
    let dir = fixtures().join("cases");
    let mut checked = 0;
    for entry in std::fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().and_then(|e| e.to_str()) != Some("ini") {
            continue;
        }
        let expected: Json =
            serde_json::from_slice(&std::fs::read(path.with_extension("json")).unwrap()).unwrap();
        let got = read(&std::fs::read(&path).unwrap());
        assert_eq!(got, expected, "{}", path.display());
        checked += 1;
    }
    assert!(checked >= 25, "only {checked} cases");
}

#[test]
fn three_thousand_made_up_lines_mean_what_configobj_says_they_mean() {
    let text = std::fs::read_to_string(fixtures().join("random.jsonl")).unwrap();
    let mut accepted = 0;
    let mut refused = 0;
    let mut wrong = Vec::new();
    for line in text.lines() {
        let case: Json = serde_json::from_str(line).unwrap();
        let ini = case["ini"].as_str().unwrap();
        let got = read(ini.as_bytes());
        if got != case["expected"] {
            wrong.push(format!(
                "{ini:?}: configobj {}, here {got}",
                case["expected"]
            ));
        }
        if got.get("__error__").is_some() {
            refused += 1;
        } else {
            accepted += 1;
        }
    }
    assert!(
        wrong.is_empty(),
        "{} differ:\n{}",
        wrong.len(),
        wrong[..wrong.len().min(20)].join("\n")
    );
    assert!(
        accepted > 1000 && refused > 1000,
        "{accepted} accepted, {refused} refused"
    );
}

#[test]
fn nested_sections_hold_their_own_keys_and_a_key_after_a_subsection_belongs_to_it() {
    let root =
        section("a = 1\n[s]\nb = 2\n[[t]]\nc = 3\n[[[u]]]\nd = 4\n[[v]]\ne = 5\n[w]\nf = 6\n");
    assert_eq!(root.text("a"), Some("1"));
    let s = root.section("s").unwrap();
    assert_eq!(s.text("b"), Some("2"));
    assert_eq!(s.text("e"), None);
    assert_eq!(s.section("t").unwrap().text("c"), Some("3"));
    assert_eq!(
        s.section("t").unwrap().section("u").unwrap().text("d"),
        Some("4")
    );
    assert_eq!(s.section("v").unwrap().text("e"), Some("5"));
    assert_eq!(root.section("w").unwrap().text("f"), Some("6"));
}

#[test]
fn a_password_with_both_kinds_of_quote_is_read_back_whole() {
    let root = section("[s]\npassword = '''p@ss\"w;ord,#x\\!'q'''\n");
    assert_eq!(
        root.section("s").unwrap().text("password"),
        Some("p@ss\"w;ord,#x\\!'q")
    );
}

#[test]
fn a_value_with_a_hash_is_cut_there_unless_it_is_quoted() {
    let root = section("a = ab#c\nb = \"ab#c\"\nc = 'ab # c'\n");
    assert_eq!(root.text("a"), Some("ab"));
    assert_eq!(root.text("b"), Some("ab#c"));
    assert_eq!(root.text("c"), Some("ab # c"));
}

#[test]
fn lists_are_lists_whether_or_not_they_end_with_a_comma() {
    let root = section("a = x,\nb = x, y\nc = ,\nd = \"x, y\", z\ne = x\n");
    let list = |key: &str| match root.value(key) {
        Some(Value::List(items)) => items.clone(),
        other => panic!("{key}: {other:?}"),
    };
    assert_eq!(list("a"), ["x"]);
    assert_eq!(list("b"), ["x", "y"]);
    assert!(list("c").is_empty());
    assert_eq!(list("d"), ["x, y", "z"]);
    assert_eq!(root.value("e"), Some(&Value::Str("x".into())));
    assert_eq!(root.text("b"), Some("x"));
}

#[test]
fn a_triple_quoted_value_runs_over_lines_and_keeps_what_looks_like_a_comment() {
    let root = section("a = '''one\ntwo # not a comment\nthree''' # a comment\nb = after\n");
    assert_eq!(root.text("a"), Some("one\ntwo # not a comment\nthree"));
    assert_eq!(root.text("b"), Some("after"));
}

#[test]
fn a_file_with_a_bom_and_windows_line_ends_is_read_like_any_other() {
    let root = parse(b"\xef\xbb\xbf[a]\r\nk = v\r\n").unwrap();
    assert_eq!(root.section("a").unwrap().text("k"), Some("v"));
}

#[test]
fn every_refusal_names_the_line_it_is_on() {
    let cases: &[(&str, &str)] = &[
        ("[a]\nk = 1\nk = 2\n", "line 3: `k` is there already"),
        ("[a]\n[a]\n", "line 2: `a` is there already"),
        ("[[a]]\n", "line 1: the section's brackets do not nest"),
        (
            "[a]\n[[[b]]]\n",
            "line 2: the section's brackets do not nest",
        ),
        ("[a]\n[[b]\n", "line 2: the section's brackets do not nest"),
        (
            "[a]\nplain\n",
            "line 2 is not a section, a `key = value` or a comment",
        ),
        ("[a]\nk = \"x\n", "line 2: the value is quoted wrongly"),
        (
            "[a]\nk = '''x\n",
            "line 2: a triple-quoted value that is not closed",
        ),
    ];
    for (text, message) in cases {
        assert_eq!(
            parse(text.as_bytes()).unwrap_err().to_string(),
            *message,
            "{text:?}"
        );
    }
}

#[test]
fn a_line_that_is_not_utf8_is_refused_by_number() {
    let error = parse(b"[a]\nk = \xff\n").unwrap_err();
    assert_eq!(error, ParseError::NotUtf8(2));
}

#[test]
fn a_file_over_the_limit_is_refused_before_it_is_read() {
    let big = vec![b'#'; MAX_BYTES + 1];
    assert_eq!(parse(&big).unwrap_err(), ParseError::TooLarge);
    let exact = vec![b'#'; MAX_BYTES];
    assert!(
        parse(&exact).is_err(),
        "one line of 8 MiB is longer than a line may be"
    );
}

#[test]
fn a_line_over_the_limit_is_refused() {
    let line = format!("k = {}\n", "a".repeat(MAX_LINE));
    assert_eq!(
        parse(line.as_bytes()).unwrap_err(),
        ParseError::LineTooLong(1)
    );
}

#[test]
fn sections_nested_deeper_than_the_reader_takes_are_refused() {
    let mut text = String::new();
    for depth in 1..=MAX_DEPTH + 1 {
        text.push_str(&format!(
            "{}s{depth}{}\n",
            "[".repeat(depth),
            "]".repeat(depth)
        ));
    }
    assert!(
        matches!(parse(text.as_bytes()), Err(ParseError::Nesting(line)) if line == MAX_DEPTH + 1)
    );
}

#[test]
fn too_many_keys_are_refused() {
    let mut text = String::new();
    for index in 0..=MAX_ENTRIES {
        text.push_str(&format!("k{index}=\n"));
    }
    assert!(text.len() < MAX_BYTES);
    assert_eq!(
        parse(text.as_bytes()).unwrap_err(),
        ParseError::TooManyEntries
    );
}

#[test]
fn a_line_built_to_make_the_matching_blow_up_ends_quickly() {
    // Thousands of members that all might be the last: the expression tries every split.
    let line = format!("k = {}'\n", "a,".repeat(4000));
    let started = std::time::Instant::now();
    let result = parse(line.as_bytes());
    assert!(result.is_err());
    // timing: a complexity guard; both lines parse in under a millisecond, and a backtracking
    // match takes far longer than 20 s, so a slow machine is not what fails it.
    assert!(
        started.elapsed() < std::time::Duration::from_secs(20),
        "{:?}",
        started.elapsed()
    );
    let line = format!("k = {}\n", "\"a\",".repeat(3000) + "\"");
    let started = std::time::Instant::now();
    assert!(parse(line.as_bytes()).is_err());
    // timing: as above.
    assert!(
        started.elapsed() < std::time::Duration::from_secs(20),
        "{:?}",
        started.elapsed()
    );
}

#[test]
fn a_list_of_a_few_hundred_members_is_read_and_a_longer_one_is_refused() {
    let members: Vec<String> = (0..250).map(|n| format!("m{n}")).collect();
    let root = section(&format!("k = {}\n", members.join(", ")));
    match root.value("k") {
        Some(Value::List(items)) => assert_eq!(items, &members),
        other => panic!("{other:?}"),
    }
    let too_many = format!("k = {}\n", "m, ".repeat(MAX_MEMBERS as usize + 5) + "m");
    assert_eq!(
        parse(too_many.as_bytes()).unwrap_err(),
        ParseError::TooComplex(1)
    );
}

#[test]
fn a_line_of_thousands_of_brackets_is_read_on_the_stack_of_a_blocking_thread() {
    // Tokio's blocking threads, where the server reads an upload, have 2 MiB of stack.
    let run = |line: String| {
        std::thread::Builder::new()
            .stack_size(2 << 20)
            .spawn(move || parse(line.as_bytes()))
            .unwrap()
            .join()
            .unwrap()
    };
    let opens = format!("{}a]\n", "[".repeat(MAX_LINE - 3));
    assert_eq!(run(opens), Err(ParseError::Nesting(1)));
    let closes = format!("[a{}\n", "]".repeat(MAX_LINE - 3));
    assert_eq!(run(closes), Err(ParseError::Nesting(1)));
}

/// Each end of a key that has spaces in it looks past the spaces after it, so a file of such keys
/// costs the square of the line's length for each line when every end counts them again.
#[test]
fn keys_with_long_runs_of_spaces_in_them_are_read_in_linear_time() {
    let gap = " ".repeat(MAX_LINE - 100);
    let mut file = String::new();
    for index in 0..MAX_BYTES / MAX_LINE {
        file.push_str(&format!("k{index}{gap}x = 1\n"));
    }
    // timing: read in linear time it is 8 million steps, well under a second, and the ceiling is
    // far beyond that on any machine; counting the spaces at each end is 68 billion.
    let start = std::time::Instant::now();
    let read = parse(file.as_bytes()).unwrap();
    assert_eq!(read.entries.len(), MAX_BYTES / MAX_LINE);
    assert!(start.elapsed() < std::time::Duration::from_secs(30));
}
