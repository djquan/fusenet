//! A Newznab RSS feed: what an indexer's search returns, and what fusenet answers a client with.

use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};

use crate::caps::{attr, error_from};
use crate::date::{format_rfc822, parse_rfc822};
use crate::error::{Problem, ProblemKind, ReadError};
use crate::ids::{Ids, parse_imdb, parse_number};
use crate::xml::{
    self, attributes, clip, escape_attribute, escape_text, push_clean, push_reference,
};
use crate::{MAX_FEED_BYTES, check_size};

/// `<newznab:response offset total>`: where a page starts and how many releases the search found.
/// Only the aggregate feed writes it; an indexer's own value is often wrong (DOGnzb says 100
/// whatever it found), so page on a short page and not on this.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Response {
    /// Releases before this page.
    pub offset: u32,
    /// Releases in all, as far as the sender knows.
    pub total: u32,
}

/// `<newznab:apilimits>`, which nZEDb and NNTmux indexers send: how much of the account's
/// allowance is used. Every part is optional because indexers leave parts out.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ApiLimits {
    /// `apicurrent`: API requests used in the window.
    pub api_current: Option<u32>,
    /// `apimax`: API requests allowed in the window.
    pub api_max: Option<u32>,
    /// `grabcurrent`: NZBs fetched in the window.
    pub grab_current: Option<u32>,
    /// `grabmax`: NZBs allowed in the window.
    pub grab_max: Option<u32>,
    /// `apioldesttime`: when the oldest counted request was made. The window ends 24 hours
    /// after it.
    pub api_oldest: Option<i64>,
    /// `graboldesttime`: when the oldest counted fetch was made.
    pub grab_oldest: Option<i64>,
}

/// One release.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Item {
    /// `<title>`, which is never empty in an item that was read.
    pub title: String,
    /// `<guid>`, unique within an indexer. An item with none gets its download URL, which
    /// usually carries the indexer's key, so scrub a guid like any other field.
    pub guid: String,
    /// Where the NZB is: the enclosure's URL, or `<link>` when there is no usable enclosure.
    /// It usually carries the indexer's key.
    pub download_url: String,
    /// `<comments>`, the release's page.
    pub comments: Option<String>,
    /// `<description>`.
    pub description: Option<String>,
    /// When the release was posted: the `usenetdate` attribute, else `<pubDate>`. Seconds since
    /// 1970. A date that cannot be read is `None` and noted as a [`Problem`].
    pub posted: Option<i64>,
    /// Bytes: the `size` attribute, else the enclosure's `length`. `None` when neither says,
    /// says something that is not a number, or says 0.
    pub size: Option<u64>,
    /// The category numbers, from `<category>` and the `category` attributes, once each and at
    /// most [`MAX_ITEM_CATEGORIES`]. A number past the cap that came from an attribute stays in
    /// `attrs`.
    pub categories: Vec<u32>,
    /// `files`: how many files the release has.
    pub files: Option<u32>,
    /// `grabs`: how often it was downloaded.
    pub grabs: Option<u32>,
    /// `poster`.
    pub poster: Option<String>,
    /// `group`.
    pub group: Option<String>,
    /// `password`: 0 for none, 1 for a passworded archive, 2 for an archive that holds one.
    pub password: Option<u8>,
    /// The ids the indexer matched: `tvdbid`, `rageid`, `tvmazeid`, `imdb`, `tmdbid`, `traktid`
    /// and `doubanid`. An id of 0, which an indexer writes for no match, is none, and stays in
    /// `attrs`.
    pub ids: Ids,
    /// Every other `newznab:attr`, name and value in document order, and any of the above that
    /// repeated or could not be read.
    pub attrs: Vec<(String, String)>,
}

/// A page of releases.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Feed {
    /// The channel's `<title>`.
    pub title: String,
    /// `<newznab:response>`.
    pub response: Option<Response>,
    /// `<newznab:apilimits>`.
    pub api_limits: Option<ApiLimits>,
    /// The releases, in document order.
    pub items: Vec<Item>,
    /// What the reader could not make sense of. Empty for a feed that was built, not read.
    /// `item` in a problem counts every `<item>` of the document, those that were kept and those
    /// that were not, so `items.len()` plus the problems that drop an item is the page's size.
    pub problems: Vec<Problem>,
}

impl Feed {
    /// How many `<item>` elements the document had, counting the ones the reader dropped.
    pub fn items_in_document(&self) -> usize {
        let dropped = self
            .problems
            .iter()
            .filter(|problem| problem.drops_item())
            .count();
        self.items.len() + dropped
    }
}

/// Reads an indexer's answer to a search.
///
/// A document of more than [`MAX_FEED_BYTES`] is refused. An `<error>` root is returned as
/// [`ReadError::Api`]; a root that is neither `<rss>` nor `<error>` is
/// [`ReadError::WrongRoot`], as is the HTML of a firewall; text with no element is
/// [`ReadError::NotXml`]. Once the `<rss>` has started, nothing is fatal. An item with no
/// title or no download URL is left out, and so is one that has a syntax error in it (the
/// reader skips to the end of that `<item>` and goes on), and each is noted as a [`Problem`].
/// An item whose size or date cannot be read is kept without it. A document that ends inside
/// an element keeps what was complete before the cut.
///
/// Text may hold the five XML entities, numeric references and the HTML 4 named entities such
/// as `&nbsp;`. A `DOCTYPE` is skipped and an entity it declares is never expanded, so the
/// reader cannot be made to expand entities (`&lol9;` stays as written). A lone `&` is text.
/// Characters XML cannot hold are dropped. Memory is proportional to the document.
pub fn read_feed(bytes: &[u8]) -> Result<Feed, ReadError> {
    check_size(bytes, MAX_FEED_BYTES)?;
    let text = xml::decode(bytes);
    let mut state = FeedReader::default();
    let mut base = 0;
    while let Some(rest) = text.get(base..) {
        let mut reader = xml::reader(rest);
        if base > 0 {
            reader.config_mut().allow_unmatched_ends = true;
        }
        match state.run(&mut reader, base)? {
            Run::Finished => break,
            Run::Failed { at, message } => match state.recover(&text, base, at, message)? {
                Some(next) => base = next,
                None => break,
            },
        }
    }
    Ok(state.feed)
}

enum Run {
    Finished,
    Failed { at: usize, message: String },
}

/// Which child of `<item>` collects text.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Field {
    Title,
    Guid,
    Link,
    Comments,
    Description,
    PubDate,
    Category,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Ctx {
    Rss,
    Channel,
    ChannelTitle,
    Item,
    Field(Field),
    Other,
}

struct Enclosure {
    url: String,
    length: Option<String>,
    mime: Option<String>,
}

struct ItemBuilder {
    /// Position among the document's `<item>` elements.
    index: usize,
    /// Byte offset of the end of its start tag.
    start: usize,
    title: String,
    guid: String,
    link: String,
    comments: Option<String>,
    description: Option<String>,
    pub_date: Option<String>,
    enclosure: Option<Enclosure>,
    categories: Vec<u32>,
    attrs: Vec<(String, String)>,
}

#[derive(Default)]
struct FeedReader {
    feed: Feed,
    stack: Vec<Ctx>,
    root_seen: bool,
    text: String,
    item: Option<ItemBuilder>,
    items_seen: usize,
}

impl FeedReader {
    fn run(&mut self, reader: &mut Reader<&[u8]>, base: usize) -> Result<Run, ReadError> {
        loop {
            let event = match reader.read_event() {
                Ok(event) => event,
                Err(quick_xml::Error::Syntax(_)) => return self.eof(),
                Err(err) => {
                    return Ok(Run::Failed {
                        at: base + position(reader),
                        message: err.to_string(),
                    });
                }
            };
            let at = base + position(reader);
            let closed_root = match event {
                Event::Start(start) => self.start(&start, at).map(|()| false),
                Event::Empty(start) => self.start(&start, at).and_then(|()| self.end()),
                Event::End(_) => self.end(),
                Event::Text(text) => {
                    self.collect(|buffer| push_clean(buffer, &text));
                    Ok(false)
                }
                Event::CData(data) => {
                    self.collect(|buffer| push_clean(buffer, &data.into_inner()));
                    Ok(false)
                }
                Event::GeneralRef(reference) => {
                    self.collect(|buffer| push_reference(buffer, &reference));
                    Ok(false)
                }
                Event::Eof => return self.eof(),
                _ => Ok(false),
            };
            match closed_root {
                Ok(false) => {}
                Ok(true) => return Ok(Run::Finished),
                Err(Fault::Read(error)) => return Err(error),
                Err(Fault::Xml(message)) => return Ok(Run::Failed { at, message }),
            }
        }
    }

    /// The document ended, or ended inside a tag, a comment or a CDATA section, which quick-xml
    /// reports as a syntax error.
    fn eof(&mut self) -> Result<Run, ReadError> {
        if !self.root_seen {
            return Err(ReadError::NotXml);
        }
        let item = self.item.take().map(|item| item.index);
        self.feed.problems.push(Problem {
            item,
            kind: ProblemKind::Truncated,
        });
        Ok(Run::Finished)
    }

    /// Where to go on after a syntax error, if anywhere. The item that was open is dropped.
    /// A failure before the root has been read is fatal, since nothing was read.
    fn recover(
        &mut self,
        text: &str,
        base: usize,
        at: usize,
        message: String,
    ) -> Result<Option<usize>, ReadError> {
        if !self.root_seen {
            return Err(ReadError::Xml {
                position: at,
                message,
            });
        }
        self.stack = vec![Ctx::Rss, Ctx::Channel];
        self.text.clear();
        let next = match self.item.take() {
            Some(item) => {
                self.feed.problems.push(Problem {
                    item: Some(item.index),
                    kind: ProblemKind::Xml(message),
                });
                text.get(item.start..)
                    .and_then(|rest| rest.find(ITEM_END))
                    .map(|found| item.start + found + ITEM_END.len())
            }
            None => {
                self.feed.problems.push(Problem {
                    item: None,
                    kind: ProblemKind::Xml(message),
                });
                let from = at.max(base + 1);
                text.get(from..)
                    .and_then(|rest| rest.find(ITEM_START))
                    .map(|found| from + found)
            }
        };
        Ok(next)
    }

    fn collect(&mut self, add: impl FnOnce(&mut String)) {
        if matches!(self.stack.last(), Some(Ctx::Field(_) | Ctx::ChannelTitle)) {
            add(&mut self.text);
        }
    }

    fn start(&mut self, start: &BytesStart<'_>, at: usize) -> Result<(), Fault> {
        let qualified = start.name();
        let qualified = qualified.as_ref();
        let local = start.local_name();
        let local = local.as_ref();
        let ctx = match self.stack.last() {
            None => match local {
                "rss" => {
                    self.root_seen = true;
                    Ctx::Rss
                }
                "error" => {
                    let attrs = attributes(start).map_err(Fault::Xml)?;
                    return Err(Fault::Read(ReadError::Api(error_from(&attrs))));
                }
                other => {
                    return Err(Fault::Read(ReadError::WrongRoot {
                        found: clip(other),
                        expected: "rss",
                    }));
                }
            },
            Some(Ctx::Rss) if local == "channel" => Ctx::Channel,
            Some(Ctx::Rss | Ctx::Channel) if local == "response" => {
                let attrs = attributes(start).map_err(Fault::Xml)?;
                self.feed.response = read_response(&attrs);
                Ctx::Other
            }
            Some(Ctx::Rss | Ctx::Channel) if local == "apilimits" => {
                let attrs = attributes(start).map_err(Fault::Xml)?;
                self.feed.api_limits = Some(read_api_limits(&attrs));
                Ctx::Other
            }
            Some(Ctx::Channel) if qualified == "title" => {
                self.text.clear();
                Ctx::ChannelTitle
            }
            Some(Ctx::Channel) if qualified == "item" => {
                self.item = Some(ItemBuilder::new(self.items_seen, at));
                self.items_seen += 1;
                Ctx::Item
            }
            Some(Ctx::Item) => self.item_child(start, qualified, local)?,
            Some(_) => Ctx::Other,
        };
        self.stack.push(ctx);
        Ok(())
    }

    fn item_child(
        &mut self,
        start: &BytesStart<'_>,
        qualified: &str,
        local: &str,
    ) -> Result<Ctx, Fault> {
        let field = [
            ("title", Field::Title),
            ("guid", Field::Guid),
            ("link", Field::Link),
            ("comments", Field::Comments),
            ("description", Field::Description),
            ("pubdate", Field::PubDate),
            ("category", Field::Category),
        ]
        .into_iter()
        .find(|(name, _)| qualified.eq_ignore_ascii_case(name))
        .map(|(_, field)| field);
        if let Some(field) = field {
            self.text.clear();
            return Ok(Ctx::Field(field));
        }
        let Some(item) = self.item.as_mut() else {
            return Ok(Ctx::Other);
        };
        if qualified.eq_ignore_ascii_case("enclosure") {
            let attrs = attributes(start).map_err(Fault::Xml)?;
            if item.enclosure.is_none() {
                item.enclosure = attr(&attrs, "url").map(|url| Enclosure {
                    url: url.trim().to_owned(),
                    length: attr(&attrs, "length").map(str::to_owned),
                    mime: attr(&attrs, "type").map(str::to_owned),
                });
            }
        } else if local.eq_ignore_ascii_case("attr") {
            let attrs = attributes(start).map_err(Fault::Xml)?;
            if let (Some(name), Some(value)) = (attr(&attrs, "name"), attr(&attrs, "value")) {
                item.attrs.push((name.trim().to_owned(), value.to_owned()));
            }
        }
        Ok(Ctx::Other)
    }

    /// Closes an element and says whether it was the root.
    fn end(&mut self) -> Result<bool, Fault> {
        let Some(ctx) = self.stack.pop() else {
            return Err(Fault::Xml("unmatched end tag".to_owned()));
        };
        match ctx {
            Ctx::Rss => return Ok(true),
            Ctx::ChannelTitle => self.feed.title = self.text.trim().to_owned(),
            Ctx::Field(field) => {
                if let Some(item) = self.item.as_mut() {
                    item.set(field, self.text.trim());
                }
            }
            Ctx::Item => {
                if let Some(item) = self
                    .item
                    .take()
                    .and_then(|b| b.build(&mut self.feed.problems))
                {
                    self.feed.items.push(item);
                }
            }
            Ctx::Channel | Ctx::Other => {}
        }
        Ok(false)
    }
}

/// The most categories one item keeps. Real releases have two or three; the cap keeps the
/// search for a repeat from growing with a hostile document.
pub const MAX_ITEM_CATEGORIES: usize = 64;

/// The longest title of an item that is read, in bytes. A release name is under 256.
pub const MAX_NAME_BYTES: usize = 1024;

/// The longest guid and the longest address of an item that are read, in bytes.
pub const MAX_URL_BYTES: usize = 8 * 1024;

const ITEM_START: &str = "<item";
const ITEM_END: &str = "</item>";

enum Fault {
    Read(ReadError),
    Xml(String),
}

fn position(reader: &Reader<&[u8]>) -> usize {
    usize::try_from(reader.buffer_position()).unwrap_or(usize::MAX)
}

fn read_response(attrs: &[(String, String)]) -> Option<Response> {
    Some(Response {
        offset: parse_number(attr(attrs, "offset")?)?,
        total: parse_number(attr(attrs, "total")?)?,
    })
}

fn read_api_limits(attrs: &[(String, String)]) -> ApiLimits {
    let number = |name: &str| attr(attrs, name).and_then(parse_number);
    let date = |name: &str| attr(attrs, name).and_then(parse_rfc822);
    ApiLimits {
        api_current: number("apicurrent"),
        api_max: number("apimax"),
        grab_current: number("grabcurrent"),
        grab_max: number("grabmax"),
        api_oldest: date("apioldesttime"),
        grab_oldest: date("graboldesttime"),
    }
}

impl ItemBuilder {
    fn new(index: usize, start: usize) -> Self {
        Self {
            index,
            start,
            title: String::new(),
            guid: String::new(),
            link: String::new(),
            comments: None,
            description: None,
            pub_date: None,
            enclosure: None,
            categories: Vec::new(),
            attrs: Vec::new(),
        }
    }

    fn set(&mut self, field: Field, text: &str) {
        let slot = |target: &mut String| {
            if target.is_empty() {
                text.clone_into(target);
            }
        };
        let optional = |target: &mut Option<String>| {
            if target.is_none() && !text.is_empty() {
                *target = Some(text.to_owned());
            }
        };
        match field {
            Field::Title => slot(&mut self.title),
            Field::Guid => slot(&mut self.guid),
            Field::Link => slot(&mut self.link),
            Field::Comments => optional(&mut self.comments),
            Field::Description => optional(&mut self.description),
            Field::PubDate => optional(&mut self.pub_date),
            Field::Category => {
                if let Some(id) = parse_number(text) {
                    add_category(&mut self.categories, id);
                }
            }
        }
    }

    /// The item, or `None` when it has no title or nothing to download.
    fn build(self, problems: &mut Vec<Problem>) -> Option<Item> {
        let index = self.index;
        let mut note = |kind: ProblemKind| {
            problems.push(Problem {
                item: Some(index),
                kind,
            });
        };
        let enclosure = self.enclosure.filter(|enclosure| {
            !enclosure.url.is_empty()
                && enclosure
                    .mime
                    .as_deref()
                    .is_none_or(|mime| mime.is_empty() || mime.to_ascii_lowercase().contains("nzb"))
        });
        let download_url = match &enclosure {
            Some(enclosure) => enclosure.url.clone(),
            None => self.link.clone(),
        };
        if self.title.is_empty() {
            note(ProblemKind::MissingTitle);
            return None;
        }
        if download_url.is_empty() {
            note(ProblemKind::MissingDownloadUrl);
            return None;
        }
        let too_long = self.title.len() > MAX_NAME_BYTES
            || self.guid.len() > MAX_URL_BYTES
            || download_url.len() > MAX_URL_BYTES;
        if too_long {
            note(ProblemKind::TooLong);
            return None;
        }
        let mut item = Item {
            title: self.title,
            guid: if self.guid.is_empty() {
                download_url.clone()
            } else {
                self.guid
            },
            download_url,
            comments: self.comments.filter(|url| url.len() <= MAX_URL_BYTES),
            description: self.description,
            categories: self.categories,
            ..Item::default()
        };
        let Lifted {
            mut size,
            usenetdate,
            mut bad_size,
            mut bad_date,
        } = lift_attrs(&mut item, self.attrs);
        if size.is_none()
            && !bad_size
            && let Some(length) = enclosure.as_ref().and_then(|e| e.length.as_deref())
        {
            match parse_u64(length.trim()) {
                Some(bytes) => size = Some(bytes),
                None => bad_size = true,
            }
        }
        item.size = size.filter(|&bytes| bytes > 0);
        item.posted = usenetdate;
        if item.posted.is_none()
            && !bad_date
            && let Some(text) = &self.pub_date
        {
            match parse_rfc822(text) {
                Some(date) => item.posted = Some(date),
                None => bad_date = true,
            }
        }
        if bad_size {
            note(ProblemKind::BadSize);
        }
        if bad_date {
            note(ProblemKind::BadDate);
        }
        Some(item)
    }
}

/// What `lift_attrs` found that the item does not keep as it is.
struct Lifted {
    size: Option<u64>,
    usenetdate: Option<i64>,
    bad_size: bool,
    bad_date: bool,
}

/// Moves the attributes an [`Item`] has a field for into it. What does not fit, because the name
/// is not one of them, the value cannot be read or the field is taken, stays in `attrs`. The
/// size and the `usenetdate` are returned instead, since the enclosure and `pubDate` are the
/// fallbacks for them. A size of 0, which an indexer writes for one it does not know, is dropped.
fn lift_attrs(item: &mut Item, attrs: Vec<(String, String)>) -> Lifted {
    let mut lifted = Lifted {
        size: None,
        usenetdate: None,
        bad_size: false,
        bad_date: false,
    };
    for (name, value) in attrs {
        let value = value.trim().to_owned();
        let taken = match name.to_ascii_lowercase().as_str() {
            "category" => {
                parse_number(&value).is_some_and(|id| add_category(&mut item.categories, id))
            }
            "size" if lifted.size.is_none() => {
                let size = parse_u64(&value);
                lifted.bad_size = size.is_none();
                lifted.size = size.filter(|&bytes| bytes > 0);
                true
            }
            "usenetdate" if lifted.usenetdate.is_none() => {
                lifted.usenetdate = parse_rfc822(&value);
                lifted.bad_date = lifted.usenetdate.is_none();
                true
            }
            "files" => lift(&mut item.files, parse_number(&value)),
            "grabs" => lift(&mut item.grabs, parse_number(&value)),
            "poster" => lift(&mut item.poster, non_empty(&value)),
            "group" => lift(&mut item.group, non_empty(&value)),
            "password" => lift(
                &mut item.password,
                parse_number(&value).and_then(|n| u8::try_from(n).ok()),
            ),
            "tvdbid" => lift(&mut item.ids.tvdb, site_id(parse_number(&value))),
            "rageid" => lift(&mut item.ids.tvrage, site_id(parse_number(&value))),
            "tvmazeid" => lift(&mut item.ids.tvmaze, site_id(parse_number(&value))),
            "imdb" => lift(&mut item.ids.imdb, site_id(parse_imdb(&value))),
            "tmdbid" => lift(&mut item.ids.tmdb, site_id(parse_number(&value))),
            "traktid" => lift(&mut item.ids.trakt, site_id(parse_number(&value))),
            "doubanid" => lift(&mut item.ids.douban, site_id(parse_number(&value))),
            _ => false,
        };
        if !taken {
            item.attrs.push((name, value));
        }
    }
    lifted
}

/// An id of an item that names something: indexers write `0` for a release they matched to
/// nothing, and a client reads it as no id.
fn site_id(id: Option<u32>) -> Option<u32> {
    id.filter(|&id| id > 0)
}

/// Adds a category number unless it is there or the list is full. Says whether the number is in
/// the list afterwards, which is when an attribute that named it needs no other home.
fn add_category(categories: &mut Vec<u32>, id: u32) -> bool {
    if categories.contains(&id) {
        return true;
    }
    if categories.len() >= MAX_ITEM_CATEGORIES {
        return false;
    }
    categories.push(id);
    true
}

fn non_empty(text: &str) -> Option<String> {
    (!text.is_empty()).then(|| text.to_owned())
}

fn parse_u64(text: &str) -> Option<u64> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// Sets a field from an attribute if the attribute read and the field is still empty. Says
/// whether it did; an attribute that did not fit stays in `attrs` as it was.
fn lift<T>(slot: &mut Option<T>, value: Option<T>) -> bool {
    match (slot.is_none(), value) {
        (true, Some(value)) => {
            *slot = Some(value);
            true
        }
        _ => false,
    }
}

/// Writes a feed as the XML a client reads: Prowlarr's shape. The `newznab` namespace is
/// declared, every item has a `guid`, a `link` and an `enclosure`, `pubDate` is RFC 822 in UTC
/// with the zone written as `+0000`, text and attribute values are escaped, and characters XML
/// cannot hold are left out.
pub fn write_feed(feed: &Feed) -> String {
    let mut out = String::from(concat!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n",
        "<rss version=\"2.0\" xmlns:newznab=\"http://www.newznab.com/DTD/2010/feeds/attributes/\">\n",
        "<channel>\n",
    ));
    text_element(&mut out, "title", &feed.title);
    if let Some(response) = feed.response {
        out.push_str(&format!(
            "<newznab:response offset=\"{}\" total=\"{}\"/>\n",
            response.offset, response.total
        ));
    }
    if let Some(limits) = &feed.api_limits {
        write_api_limits(&mut out, limits);
    }
    for item in &feed.items {
        write_item(&mut out, item);
    }
    out.push_str("</channel>\n</rss>\n");
    out
}

fn write_api_limits(out: &mut String, limits: &ApiLimits) {
    out.push_str("<newznab:apilimits");
    for (name, value) in [
        ("apicurrent", limits.api_current.map(|n| n.to_string())),
        ("apimax", limits.api_max.map(|n| n.to_string())),
        ("grabcurrent", limits.grab_current.map(|n| n.to_string())),
        ("grabmax", limits.grab_max.map(|n| n.to_string())),
        ("apioldesttime", limits.api_oldest.map(format_rfc822)),
        ("graboldesttime", limits.grab_oldest.map(format_rfc822)),
    ] {
        if let Some(value) = value {
            out.push_str(&format!(" {name}=\"{value}\""));
        }
    }
    out.push_str("/>\n");
}

fn write_item(out: &mut String, item: &Item) {
    out.push_str("<item>\n");
    text_element(out, "title", &item.title);
    out.push_str("<guid isPermaLink=\"false\">");
    escape_text(out, &item.guid);
    out.push_str("</guid>\n");
    text_element(out, "link", &item.download_url);
    if let Some(comments) = &item.comments {
        text_element(out, "comments", comments);
    }
    if let Some(posted) = item.posted {
        text_element(out, "pubDate", &format_rfc822(posted));
    }
    for category in &item.categories {
        text_element(out, "category", &category.to_string());
    }
    if let Some(description) = &item.description {
        text_element(out, "description", description);
    }
    if let Some(size) = item.size {
        text_element(out, "size", &size.to_string());
    }
    out.push_str("<enclosure url=\"");
    escape_attribute(out, &item.download_url);
    out.push_str(&format!(
        "\" length=\"{}\" type=\"application/x-nzb\"/>\n",
        item.size.unwrap_or(0)
    ));
    for category in &item.categories {
        attr_element(out, "category", &category.to_string());
    }
    if let Some(size) = item.size {
        attr_element(out, "size", &size.to_string());
    }
    if let Some(posted) = item.posted {
        attr_element(out, "usenetdate", &format_rfc822(posted));
    }
    let ids = &item.ids;
    let known = [
        ("files", item.files.map(|n| n.to_string())),
        ("grabs", item.grabs.map(|n| n.to_string())),
        ("poster", item.poster.clone()),
        ("group", item.group.clone()),
        ("password", item.password.map(|n| n.to_string())),
        ("tvdbid", ids.tvdb.map(|n| n.to_string())),
        ("rageid", ids.tvrage.map(|n| n.to_string())),
        ("tvmazeid", ids.tvmaze.map(|n| n.to_string())),
        ("imdb", ids.imdb.map(|n| format!("{n:07}"))),
        ("tmdbid", ids.tmdb.map(|n| n.to_string())),
        ("traktid", ids.trakt.map(|n| n.to_string())),
        ("doubanid", ids.douban.map(|n| n.to_string())),
    ];
    for (name, value) in known {
        if let Some(value) = value {
            attr_element(out, name, &value);
        }
    }
    for (name, value) in &item.attrs {
        attr_element(out, name, value);
    }
    out.push_str("</item>\n");
}

fn text_element(out: &mut String, name: &str, text: &str) {
    out.push_str(&format!("<{name}>"));
    escape_text(out, text);
    out.push_str(&format!("</{name}>\n"));
}

fn attr_element(out: &mut String, name: &str, value: &str) {
    out.push_str("<newznab:attr name=\"");
    escape_attribute(out, name);
    out.push_str("\" value=\"");
    escape_attribute(out, value);
    out.push_str("\"/>\n");
}

/// Writes an `<error>` document, the answer to a request that failed.
pub fn write_error(error: &crate::ApiError) -> String {
    let mut out = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<error code=\"{}\" description=\"",
        error.code
    );
    escape_attribute(&mut out, &error.description);
    out.push_str("\"/>\n");
    out
}
