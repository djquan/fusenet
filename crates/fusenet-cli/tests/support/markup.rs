//! Reading the pages of the UI as text: the `data-f` fields of a piece of markup, the rows of the
//! Search page and the rows of the Indexers page. The pages are server-rendered and their text is
//! escaped, so a test compares what it reads with what the page should have escaped.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

/// The text of the element with `data-f="key"` in `html`, as the page escaped it, or `""`.
pub fn field(html: &str, key: &str) -> String {
    let marker = format!("data-f=\"{key}\">");
    html.split(&marker)
        .nth(1)
        .map(|rest| rest.split('<').next().unwrap().to_owned())
        .unwrap_or_default()
}

/// The text of the element with `data-f="key"`, a name printed with a `<wbr>` after each dot,
/// underscore and dash read whole.
pub fn name_field(html: &str, key: &str) -> String {
    let marker = format!("data-f=\"{key}\">");
    html.split(&marker)
        .nth(1)
        .map(|rest| rest.split("</").next().unwrap().replace("<wbr>", ""))
        .unwrap_or_default()
}

/// Whether `html` has an element with `data-f="key"`.
pub fn has_field(html: &str, key: &str) -> bool {
    html.contains(&format!("data-f=\"{key}\">"))
}

/// The value of attribute `name` of the first tag in `html` that has it.
pub fn attr(html: &str, name: &str) -> Option<String> {
    let marker = format!(" {name}=\"");
    let rest = html.split(&marker).nth(1)?;
    Some(rest.split('"').next().unwrap().to_owned())
}

/// Every value of attribute `name` in `html`, in order.
pub fn attrs(html: &str, name: &str) -> Vec<String> {
    let marker = format!(" {name}=\"");
    html.split(&marker)
        .skip(1)
        .map(|rest| rest.split('"').next().unwrap().to_owned())
        .collect()
}

/// `text` as the browser would show it: the entities askama writes, undone.
pub fn unescape(text: &str) -> String {
    text.replace("&#60;", "<")
        .replace("&#62;", ">")
        .replace("&#34;", "\"")
        .replace("&#39;", "'")
        .replace("&#38;", "&")
        .replace("&amp;", "&")
}

/// One copy of a release, in the disclosure of its row on the Search page.
#[derive(Debug, Clone)]
pub struct Copy {
    /// The copy's `release` row.
    pub id: i64,
    pub indexer: String,
    pub age: String,
    pub size: String,
    pub grabs: String,
    /// The address its Grab button posts to, as the page wrote it, when it has one.
    pub grab: Option<String>,
    pub html: String,
}

/// One release on the Search page.
#[derive(Debug, Clone)]
pub struct Result {
    /// The `release` row of the copy the row shows, which is the best copy.
    pub id: i64,
    pub title: String,
    pub indexer: String,
    pub size: String,
    pub age: String,
    /// How often it was downloaded, summed over its sources.
    pub grabs: String,
    pub category: String,
    /// The category a grab would put the job in.
    pub lands: String,
    /// Whether the row offers the Grab button.
    pub button: bool,
    /// What the row says of a job that has this release, if one has.
    pub mark: Option<String>,
    /// The source a job was grabbed from, which a release with several sources names.
    pub via: Option<String>,
    /// Whether the row's state polls the server.
    pub polls: bool,
    /// The badge of a release that has several sources (`3 sources`), or empty.
    pub sources: String,
    /// The indexers that have it, in the order a grab tries them, or empty.
    pub names: String,
    /// Whether the disclosure of the copies is open.
    pub open: bool,
    /// The address the row's Grab posts to, when it has one.
    pub grab: Option<String>,
    /// Every copy of the disclosure, the best first. Empty for a release with one source.
    pub copies: Vec<Copy>,
    pub html: String,
}

/// The rows of the results table, in the page's order. A row is its `<tr class="release">` to the
/// next one (the last, to what follows the table), so the copies' own rows are inside it.
pub fn results(page: &str) -> Vec<Result> {
    page.split("<tr class=\"release\"")
        .skip(1)
        .map(|chunk| {
            let html = chunk
                .split("<p class=\"result-note\" data-f=\"grabs-note\"")
                .next()
                .unwrap()
                .split("<nav class=\"pages\"")
                .next()
                .unwrap()
                .to_owned();
            let id = html
                .split("id=\"release-")
                .nth(1)
                .unwrap()
                .split('"')
                .next()
                .unwrap()
                .parse()
                .unwrap();
            let (before, sources) = html
                .split_once("<details class=\"result-sources\"")
                .unwrap_or((&html, ""));
            let after = sources
                .split_once("</details>")
                .map_or("", |(_, after)| after);
            let main = format!("{before}{after}");
            Result {
                id,
                title: name_field(&html, "title"),
                indexer: field(&html, "indexer"),
                size: field(&html, "size"),
                age: field(&html, "age"),
                grabs: field(&html, "grabs"),
                category: field(&html, "category"),
                lands: field(&html, "lands"),
                button: html.contains("data-grab"),
                mark: has_field(&html, "mark").then(|| field(&html, "mark")),
                via: has_field(&html, "via").then(|| field(&html, "via")),
                polls: html.contains("hx-trigger=\"every"),
                sources: field(&html, "sources"),
                names: field(&html, "source-names"),
                open: sources
                    .split('>')
                    .next()
                    .is_some_and(|tag| tag.contains("open")),
                grab: main
                    .split_once("data-grab")
                    .and_then(|(_, rest)| attr(rest, "hx-post"))
                    .map(|url| unescape(&url)),
                copies: copies(sources),
                html,
            }
        })
        .collect()
}

/// The copies of a row's disclosure, in order.
fn copies(disclosure: &str) -> Vec<Copy> {
    disclosure
        .split("<tr class=\"copy\"")
        .skip(1)
        .map(|chunk| {
            let html = chunk.split("</tr>").next().unwrap().to_owned();
            Copy {
                id: attr(&html, "data-copy").unwrap().parse().unwrap(),
                indexer: field(&html, "copy-indexer"),
                age: field(&html, "copy-age"),
                size: field(&html, "copy-size"),
                grabs: field(&html, "copy-grabs"),
                grab: attr(&html, "hx-post").map(|url| unescape(&url)),
                html,
            }
        })
        .collect()
}

/// The notes above the results: the `data-indexer` of each, and its text.
pub fn notes(page: &str) -> Vec<(String, String)> {
    page.split("<li data-indexer=\"")
        .skip(1)
        .map(|chunk| {
            let (id, rest) = chunk.split_once('"').unwrap();
            let text = rest
                .split_once('>')
                .unwrap()
                .1
                .split("<a ")
                .next()
                .unwrap()
                .split("</li>")
                .next()
                .unwrap();
            (id.to_owned(), text.trim().to_owned())
        })
        .collect()
}

/// One indexer on the Indexers page.
#[derive(Debug, Clone)]
pub struct IndexerRow {
    pub id: u16,
    pub name: String,
    pub url: String,
    pub status: String,
    pub error: String,
    /// What it was asked in its limits' window: searches, then grabs.
    pub stats: Vec<Stat>,
    pub html: String,
}

/// One count of an indexer's row: the label with its window, the number (`5` or `5 of 100`), and
/// what is said in the warning colour when its limit is used up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stat {
    pub label: String,
    pub value: String,
    pub warn: String,
}

/// The rows of the indexer list, in the page's order.
pub fn indexers(page: &str) -> Vec<IndexerRow> {
    page.split("<li class=\"indexer")
        .skip(1)
        .map(|chunk| {
            let html = chunk.split("</li>").next().unwrap().to_owned();
            let id = html
                .split("id=\"indexer-")
                .nth(1)
                .unwrap()
                .split('"')
                .next()
                .unwrap()
                .parse()
                .unwrap();
            IndexerRow {
                id,
                name: field(&html, "name"),
                url: field(&html, "url"),
                status: field(&html, "status"),
                error: field(&html, "error"),
                stats: html
                    .split("<div data-stat=\"")
                    .skip(1)
                    .map(|part| Stat {
                        label: field(part, "stat-label"),
                        value: field(part, "stat-value"),
                        warn: field(part, "stat-warn"),
                    })
                    .collect(),
                html,
            }
        })
        .collect()
}
