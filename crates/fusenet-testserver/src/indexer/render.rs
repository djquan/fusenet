//! What the fake indexer writes, made with `fusenet-newznab`'s writer and then damaged on
//! request.

use fusenet_newznab::{Item, format_rfc822};

use super::catalog::Release;
use super::faults::{IndexerFaults, LinkKey};

/// A Cloudflare block page, as an indexer behind one sends it to a client it does not like.
pub(super) const BLOCK_PAGE: &str = "<!DOCTYPE html>\n<html lang=\"en-US\">\n<head><title>Attention Required! | Cloudflare</title></head>\n<body><h1>Sorry, you have been blocked</h1><p>You are unable to access this site.</p></body>\n</html>\n";

/// A page that is not an NZB, served where one should be.
pub(super) const NOT_AN_NZB: &str = "<html><head><title>Error</title></head><body>Your download limit has been reached. <a href=\"/upgrade\">Upgrade</a></body></html>\n";

/// Where a release's NZB is, and how its key travels, for one request.
pub(super) struct Links<'a> {
    /// The address the client reached the indexer at, `http://127.0.0.1:PORT`.
    pub origin: &'a str,
    pub api_path: &'a str,
    pub key: &'a str,
    pub faults: &'a IndexerFaults,
}

impl Links<'_> {
    fn base(&self) -> &str {
        self.faults.link_origin.as_deref().unwrap_or(self.origin)
    }

    pub fn download(&self, guid: &str) -> String {
        let (base, key) = (self.base(), self.key);
        match self.faults.link_key {
            LinkKey::ApiKey => format!("{base}{}?t=get&id={guid}&apikey={key}", self.api_path),
            LinkKey::RParam => format!("{base}/getnzb/{guid}.nzb&i=1&r={key}"),
            LinkKey::FetchPath => format!("{base}/fetch/{key}/{guid}.nzb"),
        }
    }

    /// The item as this request's feed lists it.
    pub fn item(&self, release: &Release) -> Item {
        let mut item = release.item.clone();
        let base = self.base();
        item.download_url = self.download(&item.guid);
        item.comments = Some(format!("{base}/details/{}", item.guid));
        if self.faults.missing_sizes {
            item.size = None;
        }
        if self.faults.key_in_extras {
            item.comments = Some(format!("{base}/details/{}?apikey={}", item.guid, self.key));
            item.attrs.push((
                "coverurl".to_owned(),
                format!("{base}/covers/{}.jpg?apikey={}", item.guid, self.key),
            ));
        }
        if self.faults.hostile_strings {
            item.title = format!(
                "{} <script>alert(1)</script> <img src=x onerror=alert(1)> \"quoted\" & 'single'",
                item.title
            );
            item.comments = Some("javascript:alert(document.cookie)".to_owned());
            item.description = Some(
                "<b onmouseover=alert(1)>bold</b> <a href=\"javascript:alert(2)\">x</a>".to_owned(),
            );
        }
        item
    }
}

/// `item` as an indexer lists it for a request without `extended=1`: of the attributes, only
/// `category` and `size`, the two the Newznab spec says are always there. Its elements stay.
pub(super) fn base_attributes(item: Item) -> Item {
    Item {
        files: None,
        grabs: None,
        poster: None,
        group: None,
        password: None,
        ids: Default::default(),
        attrs: Vec::new(),
        ..item
    }
}

/// `xml` without its `usenetdate` attributes, which the writer adds to every item that has a
/// date. `<pubDate>` keeps the date.
pub(super) fn without_usenetdate(xml: &str) -> String {
    xml.split_inclusive('\n')
        .filter(|line| !line.starts_with("<newznab:attr name=\"usenetdate\""))
        .collect()
}

/// Breaks items 1, 3, 5 and 7 of a page for `Malformed::Items`. The first two are broken in
/// the model (no title, no download URL); the others are broken in the text of the document,
/// since the model cannot hold a size that is not a number or a tag that does not match.
pub(super) fn break_model(items: &mut [Item]) {
    if let Some(item) = items.get_mut(1) {
        item.title.clear();
    }
    if let Some(item) = items.get_mut(3) {
        item.download_url.clear();
    }
}

/// The text half of `break_model`. `items` are the page's items as they were written.
pub(super) fn break_text(xml: &str, items: &[Item]) -> String {
    let (Some(start), Some(last)) = (xml.find("<item>\n"), xml.rfind("</item>\n")) else {
        return xml.to_owned();
    };
    let end = last + "</item>\n".len();
    let mut blocks: Vec<String> = xml[start..end]
        .split_inclusive("</item>\n")
        .map(str::to_owned)
        .collect();
    if let (Some(block), Some(item)) = (blocks.get_mut(5), items.get(5)) {
        *block = unreadable_numbers(block, item);
    }
    if let Some(block) = blocks.get_mut(7) {
        *block = block.replacen("</title>", "</titel>", 1);
    }
    format!("{}{}{}", &xml[..start], blocks.concat(), &xml[end..])
}

fn unreadable_numbers(block: &str, item: &Item) -> String {
    let mut block = block.to_owned();
    if let Some(posted) = item.posted {
        let date = format_rfc822(posted);
        block = block
            .replace(
                &format!("<pubDate>{date}</pubDate>"),
                "<pubDate>yesterday</pubDate>",
            )
            .replace(
                &format!("name=\"usenetdate\" value=\"{date}\""),
                "name=\"usenetdate\" value=\"soon\"",
            );
    }
    if let Some(size) = item.size {
        block = block
            .replace(
                &format!("name=\"size\" value=\"{size}\""),
                "name=\"size\" value=\"lots\"",
            )
            .replace(&format!("length=\"{size}\""), "length=\"many\"");
    }
    block
}

/// The first 60 percent of a document, cut at a character boundary.
pub(super) fn truncated(xml: &str) -> String {
    let mut cut = xml.len() * 6 / 10;
    while !xml.is_char_boundary(cut) {
        cut -= 1;
    }
    xml[..cut].to_owned()
}
