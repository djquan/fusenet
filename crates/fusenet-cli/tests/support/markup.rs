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
}

/// One release on the Search page.
#[derive(Debug, Clone)]
pub struct Result {
    /// The `release` row.
    pub id: i64,
    pub title: String,
    pub indexer: String,
    pub size: String,
    pub age: String,
    pub category: String,
    /// The category a grab would put the job in.
    pub lands: String,
    /// Whether the row offers the Grab button.
    pub button: bool,
    /// What the row says of a job that has this release, if one has.
    pub mark: Option<String>,
    /// Whether the row's state polls the server.
    pub polls: bool,
    pub html: String,
}

/// The rows of the results list, in the page's order.
pub fn results(page: &str) -> Vec<Result> {
    page.split("<li class=\"result\"")
        .skip(1)
        .map(|chunk| {
            let html = chunk.split("</li>").next().unwrap().to_owned();
            let id = html
                .split("id=\"release-")
                .nth(1)
                .unwrap()
                .split('"')
                .next()
                .unwrap()
                .parse()
                .unwrap();
            Result {
                id,
                title: field(&html, "title"),
                indexer: field(&html, "indexer"),
                size: field(&html, "size"),
                age: field(&html, "age"),
                category: field(&html, "category"),
                lands: field(&html, "lands"),
                button: html.contains("data-grab"),
                mark: has_field(&html, "mark").then(|| field(&html, "mark")),
                polls: html.contains("hx-trigger=\"every"),
                html,
            }
        })
        .collect()
}

/// The notes above the results: the `data-indexer` of each, and its text.
pub fn notes(page: &str) -> Vec<(String, String)> {
    page.split("<p class=\"alert\" data-indexer=\"")
        .skip(1)
        .map(|chunk| {
            let (id, rest) = chunk.split_once('"').unwrap();
            let text = rest
                .split_once('>')
                .unwrap()
                .1
                .split("</p>")
                .next()
                .unwrap();
            (id.to_owned(), text.to_owned())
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
    pub limits: String,
    pub html: String,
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
                limits: field(&html, "limits"),
                html,
            }
        })
        .collect()
}
