//! What an indexer can do (`t=caps`): the reader for an indexer's answer and the writer for
//! fusenet's own.

use quick_xml::events::{BytesStart, Event};

use crate::category::{STANDARD_CATEGORIES, StandardCategory};
use crate::error::{ApiError, Problem, ProblemKind, ReadError, code};
use crate::ids::parse_number;
use crate::request::Function;
use crate::xml::{self, attributes, clip, escape_attribute};
use crate::{MAX_CAPS_BYTES, check_size};

/// A parameter a search function can take, as `supportedParams` lists it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum SearchParam {
    /// `q`.
    Q,
    /// `season`.
    Season,
    /// `ep`.
    Ep,
    /// `imdbid`.
    ImdbId,
    /// `tmdbid`.
    TmdbId,
    /// `tvdbid`.
    TvdbId,
    /// `rid`, the TVRage id.
    TvRageId,
    /// `tvmazeid`.
    TvmazeId,
    /// `traktid`.
    TraktId,
    /// `doubanid`.
    DoubanId,
    /// `year`.
    Year,
    /// `genre`.
    Genre,
    /// `artist`.
    Artist,
    /// `album`.
    Album,
    /// `label`.
    Label,
    /// `track`.
    Track,
    /// `author`.
    Author,
    /// `title`.
    Title,
    /// `publisher`.
    Publisher,
    /// A name this crate has no variant for, kept as the indexer wrote it so that it can be
    /// written back.
    Other(String),
}

impl SearchParam {
    /// The name in `supportedParams` and in a request.
    pub fn name(&self) -> &str {
        match self {
            Self::Q => "q",
            Self::Season => "season",
            Self::Ep => "ep",
            Self::ImdbId => "imdbid",
            Self::TmdbId => "tmdbid",
            Self::TvdbId => "tvdbid",
            Self::TvRageId => "rid",
            Self::TvmazeId => "tvmazeid",
            Self::TraktId => "traktid",
            Self::DoubanId => "doubanid",
            Self::Year => "year",
            Self::Genre => "genre",
            Self::Artist => "artist",
            Self::Album => "album",
            Self::Label => "label",
            Self::Track => "track",
            Self::Author => "author",
            Self::Title => "title",
            Self::Publisher => "publisher",
            Self::Other(name) => name,
        }
    }

    /// The parameter a name stands for, in any case.
    pub fn parse(name: &str) -> Self {
        const KNOWN: [SearchParam; 19] = [
            SearchParam::Q,
            SearchParam::Season,
            SearchParam::Ep,
            SearchParam::ImdbId,
            SearchParam::TmdbId,
            SearchParam::TvdbId,
            SearchParam::TvRageId,
            SearchParam::TvmazeId,
            SearchParam::TraktId,
            SearchParam::DoubanId,
            SearchParam::Year,
            SearchParam::Genre,
            SearchParam::Artist,
            SearchParam::Album,
            SearchParam::Label,
            SearchParam::Track,
            SearchParam::Author,
            SearchParam::Title,
            SearchParam::Publisher,
        ];
        KNOWN
            .into_iter()
            .find(|known| known.name().eq_ignore_ascii_case(name))
            .unwrap_or_else(|| Self::Other(name.to_owned()))
    }
}

/// How an indexer matches a title, `searchEngine`. Sonarr builds its title queries from it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SearchEngine {
    /// `raw`: the title goes to the index as written.
    Raw,
    /// `sphinx`: the index is a Sphinx full text index.
    Sphinx,
    /// Any other word.
    Other(String),
}

impl SearchEngine {
    fn name(&self) -> &str {
        match self {
            Self::Raw => "raw",
            Self::Sphinx => "sphinx",
            Self::Other(name) => name,
        }
    }

    fn parse(name: &str) -> Self {
        if name.eq_ignore_ascii_case("raw") {
            Self::Raw
        } else if name.eq_ignore_ascii_case("sphinx") {
            Self::Sphinx
        } else {
            Self::Other(name.to_owned())
        }
    }
}

/// One entry of `<searching>`: whether a function is offered and with what.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SearchCap {
    /// `available="yes"`.
    pub available: bool,
    /// `supportedParams`, in the order listed.
    pub params: Vec<SearchParam>,
    /// `searchEngine`.
    pub engine: Option<SearchEngine>,
}

impl SearchCap {
    /// Whether the function is offered and takes this parameter.
    pub fn supports(&self, param: &SearchParam) -> bool {
        self.available && self.params.contains(param)
    }
}

/// The search functions of `<searching>`. One that the document does not list is not available.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Searching {
    /// `<search>`, for `t=search`.
    pub search: SearchCap,
    /// `<tv-search>`, for `t=tvsearch`.
    pub tv: SearchCap,
    /// `<movie-search>`, for `t=movie`.
    pub movie: SearchCap,
    /// `<music-search>` (or the older `<audio-search>`), for `t=music`.
    pub music: SearchCap,
    /// `<book-search>`, for `t=book`.
    pub book: SearchCap,
}

impl Searching {
    /// The entry for a function. `Function::Caps` has none.
    pub fn get(&self, function: Function) -> Option<&SearchCap> {
        match function {
            Function::Caps => None,
            Function::Search => Some(&self.search),
            Function::TvSearch => Some(&self.tv),
            Function::Movie => Some(&self.movie),
            Function::Music => Some(&self.music),
            Function::Book => Some(&self.book),
        }
    }

    /// The entry for a function, to change it.
    pub fn get_mut(&mut self, function: Function) -> Option<&mut SearchCap> {
        match function {
            Function::Caps => None,
            Function::Search => Some(&mut self.search),
            Function::TvSearch => Some(&mut self.tv),
            Function::Movie => Some(&mut self.movie),
            Function::Music => Some(&mut self.music),
            Function::Book => Some(&mut self.book),
        }
    }
}

/// `<limits max="" default="">`: the largest page an indexer serves and the one it serves when
/// `limit` is left out. Clients size their pages from it. An indexer that says nothing gets
/// [`Limits::default`], 100 and 100, which is what Sonarr assumes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// The most releases in one page.
    pub max: u32,
    /// The page size when the request has no `limit`.
    pub default: u32,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max: 100,
            default: 100,
        }
    }
}

/// A category of the indexer. Site categories are numbered from 100000.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapsCategory {
    /// The number.
    pub id: u32,
    /// The name.
    pub name: String,
    /// What sits under it.
    pub subcategories: Vec<CapsSubcategory>,
}

/// A `<subcat>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapsSubcategory {
    /// The number.
    pub id: u32,
    /// The name.
    pub name: String,
}

impl CapsCategory {
    /// A standard category with all its sub-categories.
    pub fn from_standard(category: &StandardCategory) -> Self {
        Self {
            id: category.id,
            name: category.name.to_owned(),
            subcategories: category
                .subcategories
                .iter()
                .map(|sub| CapsSubcategory {
                    id: sub.id,
                    name: sub.name.to_owned(),
                })
                .collect(),
        }
    }

    /// The whole standard tree.
    pub fn standard_tree() -> Vec<Self> {
        STANDARD_CATEGORIES
            .iter()
            .map(Self::from_standard)
            .collect()
    }
}

/// An indexer's capabilities.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Caps {
    /// `<server title>`.
    pub server_title: Option<String>,
    /// `<limits>`.
    pub limits: Limits,
    /// `<searching>`.
    pub searching: Searching,
    /// `<categories>`.
    pub categories: Vec<CapsCategory>,
    /// What the reader could not make sense of. Empty for a model that was built, not read.
    pub problems: Vec<Problem>,
}

impl Caps {
    /// Whether a function is offered and takes a parameter. `Function::Caps` takes none.
    pub fn supports(&self, function: Function, param: &SearchParam) -> bool {
        self.searching
            .get(function)
            .is_some_and(|cap| cap.supports(param))
    }
}

/// Reads an indexer's answer to `t=caps`.
///
/// A document of more than [`MAX_CAPS_BYTES`] is refused. An `<error>` root is returned as
/// [`ReadError::Api`]. Anything else that is not `<caps>` is [`ReadError::WrongRoot`].
/// The XML has to be well formed. Inside it nothing is required: a missing section is the
/// default, `audio-search` stands in for a missing `music-search`, a category with no usable
/// number is dropped and noted as a [`Problem`], and a `DOCTYPE` is ignored, so a document
/// cannot declare an entity.
pub fn read_caps(bytes: &[u8]) -> Result<Caps, ReadError> {
    check_size(bytes, MAX_CAPS_BYTES)?;
    let text = xml::decode(bytes);
    let mut reader = xml::reader(&text);
    let mut reading = CapsReader::default();
    let position = |reader: &quick_xml::Reader<&[u8]>| {
        usize::try_from(reader.buffer_position()).unwrap_or(usize::MAX)
    };
    loop {
        let event = reader.read_event().map_err(|err| ReadError::Xml {
            position: position(&reader),
            message: err.to_string(),
        })?;
        let step = match event {
            Event::Start(start) => reading.start(&start).map(|()| false),
            Event::Empty(start) => reading.start(&start).map(|()| reading.end()),
            Event::End(_) => Ok(reading.end()),
            Event::Eof if reading.root_seen => {
                return Err(ReadError::Xml {
                    position: text.len(),
                    message: "unexpected end of document".to_owned(),
                });
            }
            Event::Eof => return Err(ReadError::NotXml),
            _ => Ok(false),
        };
        let done = step.map_err(|fault| match fault {
            Fault::Api(error) => ReadError::Api(error),
            Fault::WrongRoot(found) => ReadError::WrongRoot {
                found,
                expected: "caps",
            },
            Fault::Xml(message) => ReadError::Xml {
                position: position(&reader),
                message,
            },
        })?;
        if done {
            break;
        }
    }
    let mut caps = reading.caps;
    if let (false, Some(audio)) = (reading.music_seen, reading.audio) {
        caps.searching.music = audio;
    }
    Ok(caps)
}

enum Fault {
    Api(ApiError),
    WrongRoot(String),
    Xml(String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Ctx {
    Caps,
    Searching,
    Categories,
    /// A `<category>` that was kept; its sub-categories belong to the last one in the list.
    Category,
    /// Something to skip, with whatever it holds.
    Other,
}

#[derive(Default)]
struct CapsReader {
    caps: Caps,
    /// `audio-search`, held until the document ends, since `music-search` may come after it.
    audio: Option<SearchCap>,
    music_seen: bool,
    stack: Vec<Ctx>,
    root_seen: bool,
}

impl CapsReader {
    fn start(&mut self, start: &BytesStart<'_>) -> Result<(), Fault> {
        let name = start.local_name();
        let name = name.as_ref();
        let ctx = match (self.stack.last(), name) {
            (None, "caps") => Ctx::Caps,
            (None, "error") => {
                let attrs = attributes(start).map_err(Fault::Xml)?;
                return Err(Fault::Api(error_from(&attrs)));
            }
            (None, other) => return Err(Fault::WrongRoot(clip(other))),
            (Some(Ctx::Caps), "server") => {
                let attrs = attributes(start).map_err(Fault::Xml)?;
                self.caps.server_title = attr(&attrs, "title").map(str::to_owned);
                Ctx::Other
            }
            (Some(Ctx::Caps), "limits") => {
                let attrs = attributes(start).map_err(Fault::Xml)?;
                let default = Limits::default();
                self.caps.limits = Limits {
                    max: attr(&attrs, "max")
                        .and_then(parse_number)
                        .unwrap_or(default.max),
                    default: attr(&attrs, "default")
                        .and_then(parse_number)
                        .unwrap_or(default.default),
                };
                Ctx::Other
            }
            (Some(Ctx::Caps), "searching") => Ctx::Searching,
            (Some(Ctx::Caps), "categories") => Ctx::Categories,
            (Some(Ctx::Searching), function) => {
                let attrs = attributes(start).map_err(Fault::Xml)?;
                self.search_function(function, &attrs);
                Ctx::Other
            }
            (Some(Ctx::Categories), "category") => {
                let attrs = attributes(start).map_err(Fault::Xml)?;
                match attr(&attrs, "id").and_then(parse_number) {
                    Some(id) => {
                        self.caps.categories.push(CapsCategory {
                            id,
                            name: attr(&attrs, "name").unwrap_or_default().to_owned(),
                            subcategories: Vec::new(),
                        });
                        Ctx::Category
                    }
                    None => {
                        self.caps.problems.push(Problem {
                            item: None,
                            kind: ProblemKind::BadCategory,
                        });
                        Ctx::Other
                    }
                }
            }
            (Some(Ctx::Category), "subcat") => {
                let attrs = attributes(start).map_err(Fault::Xml)?;
                let parent = self.caps.categories.last_mut();
                match (attr(&attrs, "id").and_then(parse_number), parent) {
                    (Some(id), Some(parent)) => parent.subcategories.push(CapsSubcategory {
                        id,
                        name: attr(&attrs, "name").unwrap_or_default().to_owned(),
                    }),
                    _ => self.caps.problems.push(Problem {
                        item: None,
                        kind: ProblemKind::BadCategory,
                    }),
                }
                Ctx::Other
            }
            _ => Ctx::Other,
        };
        self.root_seen = true;
        self.stack.push(ctx);
        Ok(())
    }

    /// Closes an element and says whether it was the root.
    fn end(&mut self) -> bool {
        self.stack.pop();
        self.stack.is_empty()
    }

    fn search_function(&mut self, function: &str, attrs: &[(String, String)]) {
        let cap = SearchCap {
            available: attr(attrs, "available").is_some_and(|value| {
                matches!(value.to_ascii_lowercase().as_str(), "yes" | "true" | "1")
            }),
            params: attr(attrs, "supportedParams")
                .into_iter()
                .flat_map(|list| list.split(','))
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .map(SearchParam::parse)
                .collect(),
            engine: attr(attrs, "searchEngine")
                .filter(|name| !name.is_empty())
                .map(SearchEngine::parse),
        };
        let searching = &mut self.caps.searching;
        match function {
            "search" => searching.search = cap,
            "tv-search" => searching.tv = cap,
            "movie-search" => searching.movie = cap,
            "music-search" => {
                self.music_seen = true;
                searching.music = cap;
            }
            "audio-search" if !self.music_seen => self.audio = Some(cap),
            "book-search" => searching.book = cap,
            _ => {}
        }
    }
}

/// The value of an attribute, matched on its name as written; the first one if it repeats.
pub(crate) fn attr<'a>(attrs: &'a [(String, String)], name: &str) -> Option<&'a str> {
    attrs
        .iter()
        .find(|(known, _)| known == name)
        .map(|(_, value)| value.as_str())
}

/// The `<error>` of an error document. A description is kept to its first 1024 characters.
pub(crate) fn error_from(attrs: &[(String, String)]) -> ApiError {
    ApiError::new(
        attr(attrs, "code")
            .and_then(parse_number)
            .and_then(|number| u16::try_from(number).ok())
            .unwrap_or(code::UNKNOWN),
        clip(attr(attrs, "description").unwrap_or_default()),
    )
}

/// Writes capabilities as the XML a client reads. `<audio-search>` is written beside
/// `<music-search>` with the same content, for the older clients that look for it.
pub fn write_caps(caps: &Caps) -> String {
    let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<caps>\n");
    if let Some(title) = &caps.server_title {
        out.push_str("<server title=\"");
        escape_attribute(&mut out, title);
        out.push_str("\"/>\n");
    }
    out.push_str(&format!(
        "<limits max=\"{}\" default=\"{}\"/>\n<searching>\n",
        caps.limits.max, caps.limits.default
    ));
    let searching = &caps.searching;
    for (name, cap) in [
        ("search", &searching.search),
        ("tv-search", &searching.tv),
        ("movie-search", &searching.movie),
        ("music-search", &searching.music),
        ("audio-search", &searching.music),
        ("book-search", &searching.book),
    ] {
        write_search_cap(&mut out, name, cap);
    }
    out.push_str("</searching>\n<categories>\n");
    for category in &caps.categories {
        out.push_str(&format!("<category id=\"{}\" name=\"", category.id));
        escape_attribute(&mut out, &category.name);
        if category.subcategories.is_empty() {
            out.push_str("\"/>\n");
            continue;
        }
        out.push_str("\">\n");
        for sub in &category.subcategories {
            out.push_str(&format!("<subcat id=\"{}\" name=\"", sub.id));
            escape_attribute(&mut out, &sub.name);
            out.push_str("\"/>\n");
        }
        out.push_str("</category>\n");
    }
    out.push_str("</categories>\n</caps>\n");
    out
}

fn write_search_cap(out: &mut String, name: &str, cap: &SearchCap) {
    out.push_str(&format!(
        "<{name} available=\"{}\"",
        if cap.available { "yes" } else { "no" }
    ));
    if !cap.params.is_empty() {
        let names: Vec<&str> = cap.params.iter().map(SearchParam::name).collect();
        out.push_str(" supportedParams=\"");
        escape_attribute(out, &names.join(","));
        out.push('"');
    }
    if let Some(engine) = &cap.engine {
        out.push_str(" searchEngine=\"");
        escape_attribute(out, engine.name());
        out.push('"');
    }
    out.push_str("/>\n");
}
