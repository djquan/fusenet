//! How the UI writes a size, a speed, a time, a category, a path and a name. Pure functions, so
//! the page, the stream and the tests all say the same thing.

use std::fmt;

use askama::filters::HtmlSafe;

use crate::add::name::without_nzb_extension;

/// `1.2 GB`: 1,024 to a step, one decimal, no decimal for bytes.
pub fn bytes(n: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KB", "MB", "GB", "TB", "PB"];
    if n < 1024 {
        return format!("{n} B");
    }
    let mut value = n as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

/// `940 KB/s`, `1.23 MB/s`, `12.3 MB/s`: three significant figures, so a live speed does not
/// flicker in a place that says nothing. 1,024 to a step, whole bytes under a kilobyte.
pub fn rate(n: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KB", "MB", "GB", "TB", "PB"];
    if n < 1024 {
        return format!("{n} B/s");
    }
    let mut value = n as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    let decimals = if value < 9.995 {
        2
    } else if value < 99.95 {
        1
    } else {
        0
    };
    format!("{value:.decimals$} {}/s", UNITS[unit])
}

/// `0:03:21`, or `2d 05:00:00` from a day on. Whole seconds.
pub fn duration(secs: u64) -> String {
    let (days, rest) = (secs / 86_400, secs % 86_400);
    let (hours, minutes, seconds) = (rest / 3600, rest / 60 % 60, rest % 60);
    if days > 0 {
        format!("{days}d {hours:02}:{minutes:02}:{seconds:02}")
    } else {
        format!("{hours}:{minutes:02}:{seconds:02}")
    }
}

/// `43.2%`, from tenths of a percent.
pub fn percent(permille: u16) -> String {
    format!("{}.{}%", permille / 10, permille % 10)
}

/// How far `done` is of `total`, in tenths of a percent, at most 1,000. A job of no size is
/// at 0.
pub fn permille(done: u64, total: u64) -> u16 {
    if total == 0 {
        return 0;
    }
    let tenths = u128::from(done.min(total)) * 1000 / u128::from(total);
    u16::try_from(tenths).unwrap_or(1000)
}

/// `5 minutes`, `1 minute`, `2 hours`.
pub fn minutes(n: u64) -> String {
    match n {
        1 => "1 minute".to_owned(),
        n if n % 60 == 0 && n > 60 => format!("{} hours", n / 60),
        60 => "1 hour".to_owned(),
        n => format!("{n} minutes"),
    }
}

/// The name of a category as a person reads it: `Default` for the one that holds the jobs with
/// no category of their own (`*` in config.toml, and nothing at all on a job), and any other
/// name as it is. A form that lets the server choose the category says "Automatic" in its own
/// words; that is a different thing.
pub fn category_label(name: &str) -> &str {
    if name.is_empty() || name == "*" {
        "Default"
    } else {
        name
    }
}

/// A path that may break after each `/` and nowhere else, as markup: the text is escaped and
/// each `/` is followed by a `<wbr>`. A template prints it as it is, so a page names a long path
/// without a word of it falling apart.
#[derive(Debug, Clone, Copy)]
pub struct PathBreaks<'a>(&'a str);

pub fn path_breaks(path: &str) -> PathBreaks<'_> {
    PathBreaks(path)
}

impl fmt::Display for PathBreaks<'_> {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_breaking_after(out, self.0, &['/'])
    }
}

/// Escaped here, and nothing else is markup, so a template may print it without escaping again.
impl HtmlSafe for PathBreaks<'_> {}

/// A job's or a release's name that may break after each `.`, `_` and `-` and nowhere else, as
/// markup, the way `path_breaks` breaks a path: `Show.S01E01.1080p-GRP` wraps between its parts
/// on a phone, not between two letters. A `title`, an `aria-label` or a question keeps the plain
/// name.
#[derive(Debug, Clone, Copy)]
pub struct NameBreaks<'a>(&'a str);

pub fn name_breaks(name: &str) -> NameBreaks<'_> {
    NameBreaks(name)
}

impl fmt::Display for NameBreaks<'_> {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_breaking_after(out, self.0, &['.', '_', '-'])
    }
}

/// Escaped here, and nothing else is markup, so a template may print it without escaping again.
impl HtmlSafe for NameBreaks<'_> {}

/// `text` escaped, with a `<wbr>` after each of `breaks`.
fn write_breaking_after(out: &mut fmt::Formatter<'_>, text: &str, breaks: &[char]) -> fmt::Result {
    for c in text.chars() {
        match c {
            '&' => out.write_str("&#38;")?,
            '<' => out.write_str("&#60;")?,
            '>' => out.write_str("&#62;")?,
            '"' => out.write_str("&#34;")?,
            '\'' => out.write_str("&#39;")?,
            c => fmt::Write::write_char(out, c)?,
        }
        if breaks.contains(&c) {
            out.write_str("<wbr>")?;
        }
    }
    Ok(())
}

/// The name of a job that has no NZB yet, from the link it is fetched by (its keys blanked): the
/// file the link names, whole but for `.nzb` or `.nzb.gz` and the `&` pairs a classic link puts
/// after it, or the id it asks for, and where from, in place of the link's text.
pub fn grab_title(link: &str) -> String {
    let Some((_, rest)) = link.split_once("://") else {
        return link.to_owned();
    };
    let (location, tail) = rest
        .split_once(['/', '?'])
        .map_or((rest, ""), |(host, tail)| (host, tail));
    let path = tail.split(['?', '#', '&']).next().unwrap_or_default();
    let query = tail.split_once('?').map_or("", |(_, query)| query);
    let file = path
        .rsplit('/')
        .next()
        .map(without_nzb_extension)
        .filter(|last| !last.is_empty() && !matches!(*last, "api" | "get"))
        .or_else(|| {
            query
                .split('&')
                .find_map(|pair| pair.strip_prefix("id=").filter(|id| !id.is_empty()))
        });
    match file {
        Some(file) => format!("{file} from {location}"),
        None => format!("Link to {location}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_step_by_1024_and_say_one_decimal_from_a_kilobyte_up() {
        assert_eq!(bytes(0), "0 B");
        assert_eq!(bytes(1023), "1023 B");
        assert_eq!(bytes(1024), "1.0 KB");
        assert_eq!(bytes(1536), "1.5 KB");
        assert_eq!(bytes(1_048_576), "1.0 MB");
        assert_eq!(bytes(3 * 1024 * 1024 * 1024), "3.0 GB");
        assert_eq!(bytes(5 * 1024u64.pow(4)), "5.0 TB");
        assert_eq!(
            bytes(u64::MAX),
            "16384.0 PB",
            "past the last unit it keeps counting in it"
        );
    }

    #[test]
    fn a_rate_has_three_significant_figures() {
        assert_eq!(rate(0), "0 B/s");
        assert_eq!(rate(512), "512 B/s");
        assert_eq!(rate(2048), "2.00 KB/s");
        assert_eq!(rate(962_970), "940 KB/s", "not 940.4 KB/s");
        assert_eq!(rate(1_289_748), "1.23 MB/s");
        assert_eq!(rate(12_897_485), "12.3 MB/s");
        assert_eq!(rate(128_974_848), "123 MB/s");
        assert_eq!(rate(10_234), "9.99 KB/s");
        assert_eq!(rate(10_236), "10.0 KB/s", "9.996 rounds up a place");
        assert_eq!(rate(102_348), "99.9 KB/s");
        assert_eq!(rate(102_349), "100 KB/s", "99.95 rounds up a place");
        assert_eq!(
            rate(1_048_575),
            "1024 KB/s",
            "under a megabyte stays in kilobytes"
        );
    }

    #[test]
    fn a_time_is_hours_minutes_and_seconds_and_days_after_a_day() {
        assert_eq!(duration(0), "0:00:00");
        assert_eq!(duration(201), "0:03:21");
        assert_eq!(duration(3 * 3600 + 5), "3:00:05");
        assert_eq!(duration(86_399), "23:59:59");
        assert_eq!(duration(86_400), "1d 00:00:00");
        assert_eq!(duration(2 * 86_400 + 5 * 3600), "2d 05:00:00");
    }

    #[test]
    fn progress_is_in_tenths_of_a_percent_and_never_past_the_whole() {
        assert_eq!(permille(0, 100), 0);
        assert_eq!(permille(432, 1000), 432);
        assert_eq!(permille(1, 3), 333);
        assert_eq!(
            permille(150, 100),
            1000,
            "more done than the size is all done"
        );
        assert_eq!(permille(5, 0), 0, "no size, no progress");
        assert_eq!(permille(u64::MAX, u64::MAX), 1000);
        assert_eq!(percent(432), "43.2%");
        assert_eq!(percent(1000), "100.0%");
        assert_eq!(percent(0), "0.0%");
    }

    #[test]
    fn minutes_are_said_the_way_a_person_says_them() {
        assert_eq!(minutes(1), "1 minute");
        assert_eq!(minutes(15), "15 minutes");
        assert_eq!(minutes(60), "1 hour");
        assert_eq!(minutes(120), "2 hours");
        assert_eq!(minutes(90), "90 minutes");
    }

    #[test]
    fn the_default_category_is_called_default_and_any_other_keeps_its_name() {
        assert_eq!(category_label("*"), "Default");
        assert_eq!(category_label(""), "Default");
        assert_eq!(category_label("tv"), "tv");
        assert_eq!(category_label("Default"), "Default");
        assert_eq!(category_label("*x"), "*x");
    }

    #[test]
    fn a_path_breaks_after_a_slash_and_never_inside_a_word() {
        assert_eq!(
            path_breaks("/data/complete/tv/Show.S01E01").to_string(),
            "/<wbr>data/<wbr>complete/<wbr>tv/<wbr>Show.S01E01"
        );
        assert_eq!(path_breaks("plain").to_string(), "plain");
        assert_eq!(path_breaks("").to_string(), "");
        assert_eq!(path_breaks("a//b/").to_string(), "a/<wbr>/<wbr>b/<wbr>");
    }

    #[test]
    fn what_a_path_holds_is_text_and_the_only_markup_is_the_break() {
        let hostile = "/x/<img src=x onerror=\"1\">&'";
        let shown = path_breaks(hostile).to_string();
        assert_eq!(
            shown,
            "/<wbr>x/<wbr>&#60;img src=x onerror=&#34;1&#34;&#62;&#38;&#39;"
        );
        assert_eq!(shown.matches('<').count(), shown.matches("<wbr>").count());
    }

    #[test]
    fn a_name_breaks_after_a_dot_an_underscore_and_a_dash_and_never_inside_a_word() {
        assert_eq!(
            name_breaks("Show.S01E02.1080p.WEB-DL_GRP").to_string(),
            "Show.<wbr>S01E02.<wbr>1080p.<wbr>WEB-<wbr>DL_<wbr>GRP"
        );
        assert_eq!(name_breaks("plain").to_string(), "plain");
        assert_eq!(name_breaks("").to_string(), "");
        assert_eq!(
            name_breaks("a/b c").to_string(),
            "a/b c",
            "a slash and a space are not where a name breaks"
        );
        assert_eq!(name_breaks("..").to_string(), ".<wbr>.<wbr>");
    }

    #[test]
    fn what_a_name_holds_is_text_and_the_only_markup_is_the_break() {
        let hostile = "Show.<img src=x onerror=\"1\">&'-x";
        let shown = name_breaks(hostile).to_string();
        assert_eq!(
            shown,
            "Show.<wbr>&#60;img src=x onerror=&#34;1&#34;&#62;&#38;&#39;-<wbr>x"
        );
        assert_eq!(shown.matches('<').count(), shown.matches("<wbr>").count());
    }

    #[test]
    fn a_job_with_no_nzb_is_named_by_what_its_link_asks_for_and_where_from() {
        assert_eq!(
            grab_title("http://127.0.0.1:9/get/abc.nzb"),
            "abc from 127.0.0.1:9"
        );
        assert_eq!(
            grab_title("http://127.0.0.1:9/Dead.Link.S01E01.nzb"),
            "Dead.Link.S01E01 from 127.0.0.1:9",
            "the whole name of the file, not its part before the first dot"
        );
        assert_eq!(
            grab_title("http://127.0.0.1:9/nzb/Show.S01E01.NZB.GZ?apikey="),
            "Show.S01E01 from 127.0.0.1:9"
        );
        assert_eq!(
            grab_title("https://indexer.example/getnzb/abc.nzb&i=42&r="),
            "abc from indexer.example",
            "the pairs a classic link carries after its file are not its name"
        );
        assert_eq!(
            grab_title("http://127.0.0.1:9/download/Show.S01E01"),
            "Show.S01E01 from 127.0.0.1:9",
            "a dot in a name is not an extension"
        );
        assert_eq!(
            grab_title("https://indexer.example/api?t=get&id=tvdb81189s1e7&apikey="),
            "tvdb81189s1e7 from indexer.example",
            "an indexer's link asks for an id"
        );
        assert_eq!(
            grab_title("https://indexer.example/getnzb?apikey="),
            "getnzb from indexer.example"
        );
        assert_eq!(
            grab_title("https://indexer.example/api?t=get&apikey="),
            "Link to indexer.example",
            "nothing in it names the release"
        );
        assert_eq!(
            grab_title("https://indexer.example/"),
            "Link to indexer.example"
        );
        assert_eq!(
            grab_title("https://indexer.example"),
            "Link to indexer.example"
        );
        assert_eq!(grab_title("not a link"), "not a link");
    }
}
