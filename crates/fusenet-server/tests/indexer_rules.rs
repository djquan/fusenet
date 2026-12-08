//! The rules of the indexer client that need no socket: the link token, what is kept of a key,
//! what an answer means, the backoff, the limits, the cache and the ids. Each is a function of
//! its inputs, so each is tested through the function a client of it calls.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeSet;

use fusenet_config::{IndexerId, LimitsUnit};
use fusenet_newznab::{ApiError, Item, ReadError, code};
use fusenet_server::domain::Timestamp;
use fusenet_server::indexers::cache::Cache;
use fusenet_server::indexers::classify::{
    DEFAULT_LIMIT_WAIT, Failure, Limited, Verdict, Why, classify, from_status, retry_after,
};
use fusenet_server::indexers::health::{BACKOFF_MINUTES, Health, Hold};
use fusenet_server::indexers::limits::{Counter, Full};
use fusenet_server::indexers::scrub::{
    PLACEHOLDER, contains, content_disposition, file_hint, hide, prepare, reveal,
};
use fusenet_server::indexers::token::{
    LinkSecret, MAX_AGE_SECS, Token, TokenError, decode, encode, sign, verify,
};
use fusenet_server::indexers::{ids, presets};

const KEY: &str = "0f1e2d3c4b5a69788796a5b4c3d2e1f0";

fn secret(byte: u8) -> LinkSecret {
    LinkSecret::from_bytes(&[byte; 32]).unwrap()
}

mod token {
    use super::*;

    #[test]
    fn a_token_is_38_characters_and_verifies_for_its_indexer() {
        let secret = secret(7);
        let text = sign(&secret, 3, 123_456, 1_700_000_000);
        assert_eq!(text.len(), 38, "{text}");
        assert!(
            text.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        );
        assert_eq!(
            verify(&secret, 3, &text),
            Ok(Token {
                release: 123_456,
                issued: 1_700_000_000
            })
        );
    }

    #[test]
    fn a_token_for_indexer_3_is_refused_under_indexer_4() {
        let secret = secret(7);
        let text = sign(&secret, 3, 9, 1_700_000_000);
        assert_eq!(verify(&secret, 4, &text), Err(TokenError::BadMac));
        assert_eq!(verify(&secret, 999, &text), Err(TokenError::BadMac));
    }

    #[test]
    fn another_secret_does_not_verify_it() {
        let text = sign(&secret(1), 3, 9, 1_700_000_000);
        assert_eq!(verify(&secret(2), 3, &text), Err(TokenError::BadMac));
    }

    #[test]
    fn every_flipped_bit_of_the_bytes_is_refused() {
        let secret = secret(7);
        let text = sign(&secret, 12, 77, 1_700_000_000);
        let bytes = decode(&text).unwrap();
        assert_eq!(bytes.len(), 28);
        for bit in 0..bytes.len() * 8 {
            let mut flipped = bytes.clone();
            flipped[bit / 8] ^= 1 << (bit % 8);
            assert_eq!(
                verify(&secret, 12, &encode(&flipped)),
                Err(TokenError::BadMac),
                "bit {bit}"
            );
        }
    }

    #[test]
    fn every_changed_character_of_the_text_is_refused() {
        let secret = secret(7);
        let text = sign(&secret, 12, 77, 1_700_000_000);
        let alphabet = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
        for at in 0..text.len() {
            for replacement in alphabet.chars() {
                if text.chars().nth(at) == Some(replacement) {
                    continue;
                }
                let mut changed: Vec<char> = text.chars().collect();
                changed[at] = replacement;
                let changed: String = changed.into_iter().collect();
                assert!(
                    verify(&secret, 12, &changed).is_err(),
                    "{changed} verified as {text}"
                );
            }
        }
    }

    #[test]
    fn a_text_that_is_not_a_token_is_malformed() {
        let secret = secret(7);
        let good = sign(&secret, 3, 1, 2);
        for bad in [
            "",
            "abc",
            &good[..37],
            &format!("{good}A"),
            &format!("{good}="),
            &good.replace(&good[..1], "+"),
            "????????????????????????????????????????",
        ] {
            assert_eq!(verify(&secret, 3, bad), Err(TokenError::Malformed), "{bad}");
        }
    }

    #[test]
    fn base64url_is_canonical_and_round_trips_every_length() {
        for len in 0..40usize {
            let bytes: Vec<u8> = (0..len).map(|i| (i * 37 + 11) as u8).collect();
            let text = encode(&bytes);
            assert_eq!(decode(&text), Some(bytes), "length {len}");
        }
        assert_eq!(encode(&[0xfb, 0xff]), "-_8");
        assert_eq!(decode("-_8"), Some(vec![0xfb, 0xff]));
        assert_eq!(decode("-_9"), None, "set bits past the last byte");
        assert_eq!(decode("A"), None, "one character is no byte");
        assert_eq!(decode("AA=="), None, "padding");
    }

    #[test]
    fn a_token_expires_after_30_days() {
        let issued = 1_700_000_000u32;
        let token = Token { release: 1, issued };
        let at = |after: i64| Timestamp::from_secs(i64::from(issued) + after);
        assert!(!token.expired(at(0)));
        assert!(!token.expired(at(MAX_AGE_SECS)));
        assert!(token.expired(at(MAX_AGE_SECS + 1)));
        assert!(
            !token.expired(at(-5)),
            "a clock that moved back is not expiry"
        );
    }

    #[test]
    fn a_secret_does_not_print() {
        assert!(!format!("{:?}", secret(9)).contains('9'));
        assert!(LinkSecret::from_bytes(&[0; 31]).is_none());
        assert_ne!(
            LinkSecret::generate().unwrap(),
            LinkSecret::generate().unwrap()
        );
    }
}

mod scrubbing {
    use super::*;

    #[test]
    fn the_key_is_found_wherever_it_is_and_replaced_by_the_placeholder() {
        for url in [
            format!("https://idx.example/getnzb/abc.nzb&i=1&r={KEY}"),
            format!("https://idx.example/fetch/{KEY}/abc.nzb"),
            format!("https://idx.example/api?t=get&id=abc&apikey={KEY}"),
        ] {
            let hidden = hide(&url, KEY);
            assert!(!hidden.contains(KEY), "{hidden}");
            assert!(hidden.contains(PLACEHOLDER), "{hidden}");
            assert_eq!(reveal(&hidden, KEY), url);
        }
    }

    #[test]
    fn a_percent_encoded_key_is_found_too() {
        let key = "a b+c/d=e&f";
        let url = "https://idx.example/api?apikey=a%20b%2Bc%2Fd%3De%26f&t=get";
        let hidden = hide(url, key);
        assert!(!hidden.contains("%2B"), "{hidden}");
        assert_eq!(
            reveal(&hidden, key),
            "https://idx.example/api?apikey=a%20b%2Bc%2Fd%3De%26f&t=get"
        );
        assert!(contains(url, key));
        assert!(contains("raw a b+c/d=e&f here", key));
    }

    #[test]
    fn a_key_too_short_to_tell_from_text_is_left_alone() {
        assert_eq!(hide("the cat sat", "cat"), "the cat sat");
        assert!(!contains("the cat sat", "cat"));
        assert_eq!(hide("anything", ""), "anything");
    }

    #[test]
    fn text_without_the_key_is_returned_as_it_was() {
        assert!(matches!(
            hide("nothing here", KEY),
            std::borrow::Cow::Borrowed(_)
        ));
    }

    fn item(guid: &str) -> Item {
        Item {
            title: "Show.S01E01.1080p".into(),
            guid: guid.into(),
            download_url: format!("https://idx.example/getnzb/{guid}.nzb&r={KEY}"),
            comments: Some(format!("https://idx.example/details/{guid}")),
            description: Some("a show".into()),
            posted: Some(1_700_000_000),
            size: Some(1234),
            categories: vec![5040],
            attrs: vec![
                (
                    "coverurl".into(),
                    format!("https://idx.example/c.jpg?apikey={KEY}"),
                ),
                ("grabs".into(), "3".into()),
                (format!("k{KEY}"), "x".into()),
            ],
            ..Item::default()
        }
    }

    #[test]
    fn prepare_keeps_the_key_out_of_every_field_and_the_url_in_a_placeholder() {
        let mut leaky = item("g1");
        leaky.comments = Some(format!("https://idx.example/details/g1?apikey={KEY}"));
        leaky.description = Some(format!("see /fetch/{KEY}/x"));
        let [one] = prepare(vec![leaky], KEY).try_into().unwrap();
        assert_eq!(
            one.upstream_url,
            format!("https://idx.example/getnzb/g1.nzb&i=1&r={PLACEHOLDER}").replace("&i=1", "")
        );
        assert_eq!(one.item.download_url, "");
        assert_eq!(
            one.item.comments, None,
            "a page link that carries the key is dropped"
        );
        assert_eq!(one.info_url, None);
        assert_eq!(one.item.attrs, [("grabs".to_owned(), "3".to_owned())]);
        let shown = format!("{:?}", one.item);
        assert!(!shown.contains(KEY), "{shown}");
        assert!(
            one.item
                .description
                .as_deref()
                .unwrap()
                .contains(PLACEHOLDER)
        );
    }

    #[test]
    fn a_guid_that_is_the_download_url_is_scrubbed() {
        let url = format!("https://idx.example/getnzb/g.nzb&r={KEY}");
        let [one] = prepare(vec![item(&url)], KEY).try_into().unwrap();
        assert!(!one.item.guid.contains(KEY));
        assert_eq!(one.item.guid, hide(&url, KEY));
    }

    #[test]
    fn a_page_link_is_kept_only_when_it_is_a_web_address() {
        for (comments, kept) in [
            ("https://idx.example/d/1", true),
            ("HTTP://idx.example/d/1", true),
            ("javascript:alert(1)", false),
            ("data:text/html,<b>", false),
            ("//idx.example/d", false),
            ("ftp://idx.example/d", false),
        ] {
            let mut one = item("g");
            one.comments = Some(comments.into());
            let [one] = prepare(vec![one], KEY).try_into().unwrap();
            assert_eq!(one.info_url.is_some(), kept, "{comments}");
        }
    }

    #[test]
    fn only_the_first_item_of_a_guid_is_kept_and_the_order_is_the_upstreams() {
        let prepared = prepare(vec![item("a"), item("b"), item("a"), item("c")], KEY);
        let guids: Vec<&str> = prepared.iter().map(|p| p.item.guid.as_str()).collect();
        assert_eq!(guids, ["a", "b", "c"]);
    }

    #[test]
    fn the_file_name_comes_from_the_stored_title_and_is_safe() {
        let header = content_disposition("Show.S01E01.1080p.WEB-DL-GRP");
        assert_eq!(
            header,
            "attachment; filename=\"Show.S01E01.1080p.WEB-DL-GRP.nzb\"; filename*=UTF-8''Show.S01E01.1080p.WEB-DL-GRP.nzb"
        );
        let hostile = content_disposition("../../etc/pass\"wd\r\nX-Evil: 1;é");
        assert!(
            !hostile.contains('\r') && !hostile.contains('\n'),
            "{hostile}"
        );
        assert!(!hostile.contains("../"), "{hostile}");
        assert_eq!(hostile.matches('"').count(), 2, "{hostile}");
        assert!(hostile.contains("filename*=UTF-8''"), "{hostile}");
        assert!(hostile.contains("%C3%A9"), "{hostile}");
        assert!(content_disposition("").contains("download.nzb"));
        assert!(content_disposition("...").contains("download.nzb"));
        assert!(content_disposition(&"x".repeat(1000)).len() < 500);
    }

    #[test]
    fn the_file_hint_has_no_separators_or_control_characters() {
        assert_eq!(file_hint("a/b\\c\nd"), "a b c d");
        assert_eq!(file_hint(&"y".repeat(500)).len(), 100);
    }
}

mod answers {
    use super::*;

    fn api(code: u16, text: &str) -> ReadError {
        ReadError::Api(ApiError::new(code, text))
    }

    #[test]
    fn a_status_alone_is_read_as_the_plan_says() {
        for (status, verdict) in [
            (200, Verdict::Ok),
            (204, Verdict::Ok),
            (401, Verdict::Auth),
            (403, Verdict::Auth),
            (404, Verdict::Gone),
            (410, Verdict::Gone),
            (
                429,
                Verdict::Limit {
                    retry_after: Some(7),
                },
            ),
            (408, Verdict::Unavailable),
            (500, Verdict::Unavailable),
            (502, Verdict::Unavailable),
            (503, Verdict::Unavailable),
            (400, Verdict::Malformed),
            (302, Verdict::Malformed),
        ] {
            assert_eq!(from_status(status, Some(7)), verdict, "{status}");
        }
    }

    #[test]
    fn an_error_document_says_more_than_the_status() {
        let now = 0;
        let cases = [
            (
                200,
                api(code::INCORRECT_CREDENTIALS, "Incorrect user credentials"),
                Verdict::Auth,
            ),
            (200, api(101, "Account suspended"), Verdict::Auth),
            (200, api(code::NO_SUCH_ITEM, "No such item"), Verdict::Gone),
            (
                200,
                api(code::REQUEST_LIMIT, "Request limit reached"),
                Verdict::Limit {
                    retry_after: Some(60),
                },
            ),
            (
                200,
                api(429, "slow down"),
                Verdict::Limit {
                    retry_after: Some(60),
                },
            ),
            (
                200,
                api(code::FUNCTION_NOT_AVAILABLE, "no"),
                Verdict::Rejected,
            ),
            (
                200,
                api(code::INCORRECT_PARAMETER, "cat"),
                Verdict::Rejected,
            ),
            (200, api(code::UNKNOWN, "boom"), Verdict::Unavailable),
            (200, api(code::API_DISABLED, "off"), Verdict::Unavailable),
            (200, ReadError::NotXml, Verdict::Malformed),
            (
                200,
                ReadError::WrongRoot {
                    found: "html".into(),
                    expected: "rss",
                },
                Verdict::Malformed,
            ),
            (404, api(code::NO_SUCH_ITEM, "x"), Verdict::Gone),
            (
                429,
                api(code::REQUEST_LIMIT, "Request limit reached"),
                Verdict::Limit {
                    retry_after: Some(60),
                },
            ),
        ];
        for (status, error, verdict) in cases {
            assert_eq!(
                classify(status, Some("60"), now, Err(&error)),
                verdict,
                "{status} {error:?}"
            );
        }
    }

    #[test]
    fn a_page_that_is_not_xml_at_a_failing_status_is_the_statuss() {
        let broken = ReadError::NotXml;
        assert_eq!(classify(503, None, 0, Err(&broken)), Verdict::Unavailable);
        assert_eq!(classify(404, None, 0, Err(&broken)), Verdict::Gone);
        assert_eq!(classify(200, None, 0, Err(&broken)), Verdict::Malformed);
        assert_eq!(classify(200, None, 0, Ok(())), Verdict::Ok);
    }

    #[test]
    fn retry_after_is_seconds_or_a_date_and_never_more_than_a_day() {
        assert_eq!(retry_after("60", 0), Some(60));
        assert_eq!(retry_after(" 5 ", 0), Some(5));
        assert_eq!(retry_after("0", 0), Some(0));
        assert_eq!(retry_after("99999999999", 0), Some(86_400));
        assert_eq!(retry_after("soon", 0), None);
        assert_eq!(retry_after("", 0), None);
        // Wed, 21 Oct 2015 07:28:00 GMT is 1445412480.
        let date = "Wed, 21 Oct 2015 07:28:00 GMT";
        assert_eq!(retry_after(date, 1_445_412_480 - 90), Some(90));
        assert_eq!(
            retry_after(date, 1_445_412_480 + 90),
            Some(0),
            "a date in the past"
        );
    }

    #[test]
    fn what_the_app_is_told_follows_the_table_of_the_plan() {
        let gone = Failure::of(Verdict::Gone, None, why());
        assert_eq!(
            (gone.status, gone.error.code, gone.retry_after),
            (404, 300, None)
        );
        let limit = Failure::of(
            Verdict::Limit {
                retry_after: Some(45),
            },
            None,
            why(),
        );
        assert_eq!(
            (limit.status, limit.error.code, limit.retry_after),
            (429, 500, Some(45))
        );
        assert!(limit.error.is_limit(), "Sonarr matches the words");
        let unspecific = Failure::of(Verdict::Limit { retry_after: None }, None, why());
        assert_eq!(unspecific.retry_after, Some(DEFAULT_LIMIT_WAIT));
        let down = Failure::of(Verdict::Unavailable, None, why());
        assert_eq!((down.status, down.error.code), (502, 900));
        assert_eq!(Failure::of(Verdict::Malformed, None, why()).status, 502);
        let upstream = ApiError::new(102, "Insufficient privileges");
        let auth = Failure::of(Verdict::Auth, Some(&upstream), why());
        assert_eq!((auth.status, auth.error.code), (403, 102));
        assert_eq!(Failure::of(Verdict::Auth, None, why()).error.code, 100);
        let wrong = ApiError::incorrect_parameter("cat");
        let rejected = Failure::of(Verdict::Rejected, Some(&wrong), why());
        assert_eq!((rejected.status, rejected.error.code), (200, 201));
    }
}

mod words {
    use super::*;

    #[test]
    fn each_cause_is_one_sentence_that_names_the_indexer_and_how_long() {
        let said = |why: Why| why.sentence("altHUB");
        assert_eq!(
            said(Why::Backoff {
                wait: 300,
                failures: 1,
                error: "No answer in 15 s.".into()
            }),
            "altHUB is paused for 5 minutes. No answer in 15 s."
        );
        assert_eq!(
            said(Why::IndexerLimit { wait: 600 }),
            "altHUB says its request limit is reached. Try again in 10 minutes."
        );
        assert_eq!(
            said(Why::Own {
                counted: Limited::Searches,
                used: 16,
                limit: 13,
                unit: LimitsUnit::Hour,
                wait: 53 * 60 - 20,
            }),
            "altHUB: your limit of 13 searches an hour is used up. It resets in 53 minutes."
        );
        assert_eq!(
            said(Why::Own {
                counted: Limited::Grabs,
                used: 1,
                limit: 1,
                unit: LimitsUnit::Day,
                wait: 7200,
            }),
            "altHUB: your limit of 1 grab a day is used up. It resets in 2 hours."
        );
        assert_eq!(
            said(Why::Reported {
                counted: Limited::Searches,
                current: 100,
                max: 100,
                wait: 3600,
            }),
            "altHUB says your account has used 100 of its 100 searches. It resets in 1 hour."
        );
        assert_eq!(
            said(Why::KeyRefused {
                error: "The API key was refused: Account suspended.".into()
            }),
            "altHUB: The API key was refused: Account suspended. Change the key on the Indexers \
             page."
        );
        assert_eq!(said(Why::Off), "altHUB is turned off.");
        assert_eq!(
            said(Why::Failed("The indexer has removed this release.".into())),
            "altHUB: The indexer has removed this release."
        );
    }

    #[test]
    fn the_cause_alone_is_what_a_test_says_after_test_failed() {
        assert_eq!(
            Why::Backoff {
                wait: 300,
                failures: 2,
                error: "Nothing answers at 127.0.0.1:1.".into()
            }
            .cause(),
            "Nothing answers at 127.0.0.1:1."
        );
        assert_eq!(
            Why::KeyRefused {
                error: "The API key was refused.".into()
            }
            .cause(),
            "The API key was refused."
        );
        assert_eq!(
            Why::IndexerLimit { wait: 1 }.cause(),
            "The indexer says its request limit is reached."
        );
    }
}

/// A cause for the web UI, which no API answer reads.
fn why() -> Why {
    Why::Failed("x".to_owned())
}

mod backoff {
    use super::*;

    /// When the hold ends, or none.
    fn until(health: &Health) -> Option<i64> {
        health.hold.and_then(Hold::until)
    }

    #[test]
    fn unavailable_escalates_5_15_30_60_180_and_stays_there() {
        let mut health = Health::default();
        let mut waits = Vec::new();
        for _ in 0..8 {
            assert!(health.failure(Verdict::Unavailable, 1000, "no answer"));
            waits.push(until(&health).unwrap() - 1000);
        }
        let minutes: Vec<i64> = waits.iter().map(|secs| secs / 60).collect();
        assert_eq!(minutes, [5, 15, 30, 60, 180, 180, 180, 180]);
        assert_eq!(BACKOFF_MINUTES, [5, 15, 30, 60, 180]);
        assert_eq!(health.failures, 8);
    }

    #[test]
    fn a_malformed_answer_counts_as_unavailable() {
        let mut health = Health::default();
        health.failure(Verdict::Malformed, 0, "html");
        health.failure(Verdict::Unavailable, 0, "down");
        assert_eq!(health.failures, 2);
        assert_eq!(health.hold, Some(Hold::Backoff { until: 15 * 60 }));
    }

    #[test]
    fn a_success_or_a_manual_test_resets_everything() {
        let mut health = Health::default();
        health.failure(Verdict::Unavailable, 0, "down");
        assert!(health.success());
        assert_eq!(health, Health::default());
        assert!(!health.success(), "nothing to change");
        health.failure(Verdict::Auth, 0, "key");
        assert!(health.reset());
        assert_eq!(health.blocked(1), None);
    }

    #[test]
    fn a_takedown_never_backs_the_indexer_off() {
        let mut health = Health::default();
        for verdict in [Verdict::Gone, Verdict::Rejected, Verdict::Ok] {
            assert!(!health.failure(verdict, 0, "x"), "{verdict:?}");
        }
        assert_eq!(health, Health::default());
    }

    #[test]
    fn a_limit_holds_until_the_retry_after_and_does_not_count_as_a_failure() {
        let mut health = Health::default();
        health.failure(
            Verdict::Limit {
                retry_after: Some(90),
            },
            1000,
            "limit",
        );
        assert_eq!(health.failures, 0);
        assert_eq!(health.blocked(1000), Some(Hold::Limit { until: 1090 }));
        assert_eq!(health.blocked(1089), Some(Hold::Limit { until: 1090 }));
        assert_eq!(health.blocked(1090), None);
        health.failure(Verdict::Limit { retry_after: None }, 1000, "limit");
        assert_eq!(until(&health), Some(1000 + DEFAULT_LIMIT_WAIT as i64));
    }

    #[test]
    fn a_refused_key_holds_the_indexer_until_it_is_edited() {
        let mut health = Health::default();
        health.failure(Verdict::Auth, 1000, "The API key was refused.");
        assert_eq!(health.hold, Some(Hold::Auth));
        assert_eq!(health.blocked(1000), Some(Hold::Auth));
        assert_eq!(health.blocked(i64::MAX - 1), Some(Hold::Auth));
        assert_eq!(
            health.last_error.as_deref(),
            Some("The API key was refused.")
        );
    }

    #[test]
    fn a_limit_after_failures_is_held_as_a_limit_and_keeps_the_count() {
        let mut health = Health::default();
        health.failure(Verdict::Unavailable, 0, "No answer in 15 s.");
        health.failure(
            Verdict::Limit {
                retry_after: Some(60),
            },
            100,
            "The indexer says its request limit is reached.",
        );
        assert_eq!(health.hold, Some(Hold::Limit { until: 160 }));
        assert_eq!(health.failures, 1, "a limit is no failure");
    }

    #[test]
    fn each_hold_is_kept_in_two_columns_and_read_back_the_same() {
        for hold in [
            Hold::Auth,
            Hold::Backoff {
                until: 1_700_000_300,
            },
            Hold::Limit {
                until: 1_700_000_600,
            },
        ] {
            let (until, kind) = hold.columns();
            assert_eq!(Hold::from_columns(Some(until), Some(kind)), Some(hold));
        }
        assert_eq!(Hold::from_columns(None, None), None);
        assert_eq!(Hold::from_columns(None, Some("backoff")), None);
    }

    #[test]
    fn a_hold_kept_with_no_kind_reads_as_a_backoff_or_a_refused_key() {
        assert_eq!(
            Hold::from_columns(Some(1_700_000_300), None),
            Some(Hold::Backoff {
                until: 1_700_000_300
            })
        );
        assert_eq!(
            Hold::from_columns(Some(1_700_000_300), Some("something new")),
            Some(Hold::Backoff {
                until: 1_700_000_300
            })
        );
        assert_eq!(Hold::from_columns(Some(i64::MAX), None), Some(Hold::Auth));
    }

    #[test]
    fn a_test_that_finds_the_indexer_set_up_wrong_keeps_its_words_and_holds_nothing() {
        let mut health = Health::default();
        let words = "The indexer has no API at this path (HTTP 404). Check the API path.";
        assert!(health.note(words));
        assert!(!health.note(words), "the same words change nothing");
        assert_eq!(health.blocked(0), None);
        assert_eq!(health.failures, 0);
        assert_eq!(health.last_error.as_deref(), Some(words));
        assert!(health.success());
        assert_eq!(health, Health::default());
    }

    #[test]
    fn the_last_error_is_cut_to_a_length_a_row_can_hold() {
        let mut health = Health::default();
        health.failure(Verdict::Unavailable, 0, &"e".repeat(10_000));
        assert_eq!(health.last_error.unwrap().len(), 300);
    }
}

mod limits {
    use super::*;

    const DAY: LimitsUnit = LimitsUnit::Day;
    const HOUR: LimitsUnit = LimitsUnit::Hour;

    #[test]
    fn no_limit_never_refuses() {
        let mut counter = Counter::default();
        for at in 0..1000 {
            counter.record(at);
        }
        assert_eq!(counter.check(None, 1000, DAY), Ok(()));
    }

    #[test]
    fn a_limit_of_three_lets_two_requests_through_and_refuses_the_next() {
        let mut counter = Counter::load([5000, 4000]);
        assert_eq!(counter.check(Some(3), 6000, HOUR), Ok(()));
        counter.record(6000);
        assert!(counter.check(Some(3), 6000, HOUR).is_err());
        assert_eq!(counter.check(Some(4), 6000, HOUR), Ok(()));
    }

    #[test]
    fn the_retry_after_is_what_is_left_of_the_oldest_requests_window() {
        let mut counter = Counter::load([1000, 2000, 3000]);
        let own = |wait| {
            Err(Full::Own {
                used: 3,
                limit: 3,
                wait,
            })
        };
        assert_eq!(counter.check(Some(3), 3500, HOUR), own(1100));
        assert_eq!(counter.check(Some(3), 4599, HOUR), own(1));
        assert_eq!(
            counter.check(Some(3), 4600, HOUR),
            Ok(()),
            "the oldest has aged out"
        );
        let mut day = Counter::load([100]);
        assert_eq!(
            day.check(Some(1), 200, DAY).map_err(Full::wait),
            Err(86_400 - 100)
        );
    }

    #[test]
    fn a_request_is_counted_for_exactly_one_window() {
        let mut hourly = Counter::default();
        hourly.record(1000);
        assert_eq!(hourly.count(1000 + 3599, HOUR), 1);
        assert_eq!(hourly.count(1000 + 3600, HOUR), 0);
        let mut daily = Counter::default();
        daily.record(1000);
        daily.record(1000);
        assert_eq!(daily.count(1000 + 3600, DAY), 2);
        assert_eq!(daily.count(1000 + 86_399, DAY), 2);
        assert_eq!(daily.count(1000 + 86_400, DAY), 0);
    }

    #[test]
    fn what_the_indexer_reports_closes_the_door_until_its_oldest_request_ages_out() {
        let mut counter = Counter::default();
        counter.report(100, 100, Some(1000), 5000);
        assert_eq!(
            counter.check(None, 5000, DAY),
            Err(Full::Reported {
                current: 100,
                max: 100,
                wait: 1000 + 86_400 - 5000
            })
        );
        counter.report(99, 100, Some(1000), 5000);
        assert_eq!(counter.check(None, 5000, DAY), Ok(()));
        counter.report(5, 5, None, 5000);
        assert_eq!(
            counter.check(None, 5000, DAY).map_err(Full::wait),
            Err(3600)
        );
        assert_eq!(
            counter.check(None, 5000 + 3600, DAY),
            Ok(()),
            "the report is stale"
        );
        counter.report(0, 0, None, 5000);
        assert_eq!(
            counter.check(None, 5000, DAY),
            Ok(()),
            "a max of 0 is no limit"
        );
    }
}

mod cache {
    use super::*;

    #[test]
    fn an_entry_lives_for_its_lifetime_and_no_longer() {
        let mut cache = Cache::new(1000, 300);
        cache.put("a".into(), 1u32, 10, 1000);
        assert_eq!(cache.get("a", 1000).as_deref(), Some(&1));
        assert_eq!(cache.get("a", 1299).as_deref(), Some(&1));
        assert!(cache.get("a", 1300).is_none());
        assert_eq!(cache.bytes(), 0, "an expired entry gives its bytes back");
        assert!(cache.is_empty());
    }

    /// What the cache counts for an entry beside its value: a key of one letter and its slot.
    fn beside<V>(value: V) -> usize {
        let mut cache = Cache::new(usize::MAX, 1);
        cache.put("k".into(), value, 0, 0);
        cache.bytes()
    }

    #[test]
    fn the_bytes_never_pass_the_limit_and_the_least_recently_used_goes_first() {
        let entry = 25 + beside(String::new());
        let mut cache = Cache::new(4 * entry, 1000);
        for key in ["a", "b", "c", "d"] {
            cache.put(key.into(), key.to_owned(), 25, 0);
        }
        assert_eq!((cache.len(), cache.bytes()), (4, 4 * entry));
        assert!(cache.get("a", 1).is_some(), "a is now the newest");
        cache.put("e".into(), "e".into(), 25, 2);
        assert_eq!(cache.bytes(), 4 * entry);
        assert!(cache.get("b", 3).is_none(), "b was used longest ago");
        for key in ["a", "c", "d", "e"] {
            assert!(cache.get(key, 3).is_some(), "{key}");
        }
    }

    #[test]
    fn a_big_entry_pushes_out_several_and_an_entry_over_the_whole_cache_is_not_kept() {
        let beside = beside(0u8);
        let limit = 4 * (25 + beside);
        let mut cache = Cache::new(limit, 1000);
        for key in ["a", "b", "c", "d"] {
            cache.put(key.into(), 0u8, 25, 0);
        }
        cache.put("g".into(), 1, limit - beside, 1);
        assert_eq!(cache.len(), 1);
        assert_eq!(cache.bytes(), limit);
        let kept = cache.put("h".into(), 2, limit - beside + 1, 2);
        assert_eq!(*kept, 2, "the caller still gets its value");
        assert!(cache.get("h", 2).is_none());
        assert!(cache.bytes() <= limit);
    }

    #[test]
    fn putting_a_key_again_replaces_it_and_its_bytes() {
        let beside = beside(0);
        let mut cache = Cache::new(100 + beside, 1000);
        cache.put("a".into(), 1, 60, 0);
        cache.put("a".into(), 2, 30, 1);
        assert_eq!((cache.len(), cache.bytes()), (1, 30 + beside));
        assert_eq!(cache.get("a", 2).as_deref(), Some(&2));
    }
}

mod used_ids {
    use super::*;

    fn id(n: u16) -> IndexerId {
        IndexerId::new(n).unwrap()
    }

    #[test]
    fn a_used_id_is_never_given_out_again() {
        let mut used = BTreeSet::new();
        assert_eq!(ids::next_free(&used), Some(id(1)));
        assert!(ids::remember(&mut used, [id(1), id(2), id(5)]));
        assert_eq!(ids::next_free(&used), Some(id(3)));
        assert!(!ids::remember(&mut used, [id(2)]), "nothing new");
        // The indexer with id 3 is added and deleted: the set still holds it.
        ids::remember(&mut used, [id(3)]);
        assert_eq!(ids::next_free(&used), Some(id(4)));
    }

    #[test]
    fn all_999_ids_used_leaves_none() {
        let mut used = BTreeSet::new();
        ids::remember(&mut used, (1..=999).filter_map(IndexerId::new));
        assert_eq!(used.len(), 999);
        assert_eq!(ids::next_free(&used), None);
    }

    #[test]
    fn the_set_survives_being_stored_and_a_bad_value_is_empty() {
        let used: BTreeSet<u16> = [1, 2, 999].into();
        assert_eq!(ids::parse(&ids::encode(&used)), used);
        assert_eq!(ids::encode(&used), b"[1,2,999]");
        assert!(ids::parse(b"not json").is_empty());
        assert!(ids::parse(b"").is_empty());
        assert_eq!(ids::parse(b"[0,1,1000,2]"), [1, 2].into());
    }
}

mod preset_list {
    use super::*;

    #[test]
    fn every_preset_is_a_usable_address_and_names_are_unique() {
        let mut names = BTreeSet::new();
        for preset in presets::PRESETS {
            assert!(
                names.insert(preset.name.to_ascii_lowercase()),
                "{}",
                preset.name
            );
            assert!(preset.url.starts_with("https://"), "{}", preset.name);
            assert!(!preset.url.ends_with('/'), "{}", preset.name);
            assert!(preset.api_path.starts_with('/'), "{}", preset.name);
            assert!(!preset.categories.is_empty());
        }
    }

    #[test]
    fn tabula_rasa_is_the_one_with_its_own_path() {
        let odd: Vec<_> = presets::PRESETS
            .iter()
            .filter(|preset| preset.api_path != "/api")
            .map(|preset| (preset.name, preset.api_path))
            .collect();
        assert_eq!(odd, [("Tabula Rasa", "/api/v1/api")]);
        assert_eq!(
            presets::find("nzbgeek").unwrap().url,
            "https://api.nzbgeek.info"
        );
        assert!(presets::find("nothing").is_none());
    }
}
