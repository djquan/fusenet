//! What the Search form asks, read from its query string: the text, the category (which is the
//! type of the search), the season and episode of a TV search, the indexer, the table's order, and
//! the page. Pure, so that every
//! way a person (or a link someone made up) can get it wrong has a test.

use fusenet_config::Settings;
use fusenet_newznab::{Episode, Function, Request, Season};

use super::order::Order;
use crate::http::body::Params;

/// How many releases a page of results lists.
pub const PAGE_SIZE: u32 = 50;

/// The longest text a search may carry. An indexer's own limit is lower; this keeps a link
/// someone made up from becoming a request of kilobytes.
const TEXT_MAX: usize = 200;

/// Broaden the release to its title while retaining the episode or movie year.
/// Only title text goes to indexers, never a failed fetch URL or a local path.
pub(crate) fn similar(title: &str) -> String {
    use fusenet_tv::{
        Scheme, movie,
        release::{self, Numbering},
    };
    let words = |name: &str| {
        name.split(|c: char| matches!(c, '.' | '_') || c.is_whitespace() || c.is_control())
            .filter(|word| !word.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    };
    let file = fusenet::nzb::split_filename_password(title.trim());
    let title = file.stem.trim();
    // A title may be a manually entered password or a URL-encoded link. Do
    // not send either to the indexers, even when a parser would accept it.
    let unsafe_terms = |s: &str| s.contains(['/', '\\', '?', '=']) || s.contains("{{");
    if unsafe_terms(title) {
        return String::new();
    }
    if title.contains('%') {
        // An escape remaining after one pass is ambiguous. Skip the
        // suggestion instead of repeatedly decoding untrusted input.
        let decoded = crate::redact::percent_decode(title);
        if unsafe_terms(&decoded) || crate::redact::has_escape(&decoded) {
            return String::new();
        }
    }
    let mut fields = Vec::new();
    let query = if let Some(tv) =
        release::parse(title).or_else(|| release::parse_as(title, Scheme::Daily))
    {
        fields.push(("cat", "5000".to_owned()));
        let show = words(&tv.show);
        match tv.numbering {
            Numbering::Episodes { season, episodes } => {
                fields.push(("season", season.to_string()));
                if let [episode] = episodes.as_slice() {
                    fields.push(("ep", episode.to_string()));
                }
            }
            Numbering::Season { season } => fields.push(("season", season.to_string())),
            Numbering::Daily(day) => {
                fields.push(("season", day.year().to_string()));
                fields.push(("ep", format!("{:02}/{:02}", day.month(), day.day())));
            }
            _ => {}
        }
        show
    } else if let Some(film) = movie::parse(title) {
        fields.push(("cat", "2000".to_owned()));
        let name = words(&film.title);
        match film.year {
            Some(year) => format!("{name} {year}"),
            None => name,
        }
    } else {
        words(title)
    };
    if query.trim().is_empty() {
        return String::new();
    }
    fields.insert(0, ("q", query.chars().take(TEXT_MAX).collect()));
    serde_urlencoded::to_string(fields).unwrap_or_default()
}

/// What kind of release is wanted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Anything: `t=search`.
    Any,
    /// A TV episode or season: `t=tvsearch`.
    Tv,
    /// A film: `t=movie`.
    Movie,
    /// Music: `t=music`.
    Music,
}

impl Kind {
    pub const ALL: [Self; 4] = [Self::Any, Self::Tv, Self::Movie, Self::Music];

    /// The value of the form's `type`.
    pub const fn value(self) -> &'static str {
        match self {
            Self::Any => "search",
            Self::Tv => "tv",
            Self::Movie => "movie",
            Self::Music => "music",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.value() == text)
    }

    /// The standard Newznab category of the kind, which a search of the kind is limited to when
    /// no category was picked: an indexer that has no search of its own for the kind (a movie
    /// search with no id, a music search with no artist) is asked for a plain search, and this
    /// keeps what comes back to the kind.
    const fn standard(self) -> Option<u32> {
        match self {
            Self::Any => None,
            Self::Tv => Some(5000),
            Self::Movie => Some(2000),
            Self::Music => Some(3000),
        }
    }

    const fn function(self) -> Function {
        match self {
            Self::Any => Function::Search,
            Self::Tv => Function::TvSearch,
            Self::Movie => Function::Movie,
            Self::Music => Function::Music,
        }
    }
}

/// A search the form asked for, checked. Its fields are what the form shows again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asked {
    pub compare: Option<super::Whose>,
    /// What the category says the search is: TV, a film, music, or anything.
    pub kind: Kind,
    /// The words as they were typed.
    pub text: String,
    /// The words the indexers are asked: the text with a `S01E03` taken out, when one was read.
    pub words: String,
    pub season: String,
    pub episode: String,
    /// The `cat` of the form: a Newznab number (`5000`, `5040`), or empty for anything, or the
    /// name of one of the settings' categories, as an old link has it.
    pub category: String,
    /// The indexer to ask, or none for every one.
    pub indexer: Option<u16>,
    /// How the table is ordered. It is the page's: the indexers are asked the same either way.
    pub order: Order,
    /// Words every title listed has, in any case (`find=`), or empty. Like a sort, it is the
    /// page's: it filters what the indexers gave, and asks them nothing more.
    pub find: String,
    /// How many releases come before the page.
    pub offset: u32,
    /// What was read from the text, in a sentence: `Read S01E02 from the text: ...`.
    pub read: Option<String>,
}

/// The Newznab number a `cat` holds, when it is one.
pub fn number(category: &str) -> Option<u32> {
    (!category.is_empty() && category.bytes().all(|b| b.is_ascii_digit()))
        .then(|| category.parse().ok())
        .flatten()
}

/// What kind of search a category is: the thousand it is in.
fn kind_of(number: u32) -> Kind {
    match number / 1000 {
        5 => Kind::Tv,
        2 => Kind::Movie,
        3 => Kind::Music,
        _ => Kind::Any,
    }
}

impl Asked {
    /// The Newznab request every indexer is sent a form of.
    pub fn request(&self, settings: &Settings) -> Request {
        let mut request = Request::new(self.kind.function());
        request.query = Some(self.words.clone()).filter(|text| !text.is_empty());
        if self.kind == Kind::Tv {
            request.season = Season::parse(&self.season);
            request.episode = Episode::parse(&self.episode);
        }
        match number(&self.category) {
            Some(number) => request.categories.push(number),
            None => match settings
                .categories
                .iter()
                .find(|category| category.name == self.category)
            {
                Some(category) => request.categories.clone_from(&category.newznab),
                None => request.categories.extend(self.kind.standard()),
            },
        }
        request.limit = Some(PAGE_SIZE);
        request.offset = Some(self.offset).filter(|offset| *offset > 0);
        request
    }

    /// The query string of the same search at another `offset`, in the same order.
    pub fn query(&self, offset: u32) -> String {
        self.query_in(self.order, offset)
    }

    /// The query string of the same search in another `order`, from its first page.
    pub fn query_ordered(&self, order: Order) -> String {
        self.query_in(order, 0)
    }

    fn query_in(&self, order: Order, offset: u32) -> String {
        let mut pairs = self.pairs(order, true);
        if offset > 0 {
            pairs.push(("offset", offset.to_string()));
        }
        serde_urlencoded::to_string(pairs).unwrap_or_default()
    }

    /// What the Find box sends besides the words it finds: the same search, in the same order,
    /// from its first page.
    pub fn kept_by_find(&self) -> Vec<(&'static str, String)> {
        self.pairs(self.order, false)
    }

    /// The pairs of the address of this search in `order`, with `find=` when `with_find`.
    fn pairs(&self, order: Order, with_find: bool) -> Vec<(&'static str, String)> {
        let mut pairs = vec![("q", self.text.clone())];
        if let Some(whose) = self.compare {
            pairs.push(("compare", whose.to_string()));
        }
        if self.kind == Kind::Tv {
            pairs.push(("season", self.season.clone()));
            pairs.push(("ep", self.episode.clone()));
        }
        pairs.push(("cat", self.category.clone()));
        if let Some(indexer) = self.indexer {
            pairs.push(("indexer", indexer.to_string()));
        }
        if with_find && !self.find.is_empty() {
            pairs.push(("find", self.find.clone()));
        }
        if !order.is_default() {
            pairs.push(("sort", order.column.value().to_owned()));
            pairs.push(("order", order.dir.value().to_owned()));
        }
        pairs
    }
}

/// What a visit to the page asked: nothing, or a search that is wrong, or a search.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Visit {
    /// No search yet: the form, empty.
    Blank,
    /// A search that cannot be made, and why, in a sentence. The form shows what was typed.
    Wrong(Typed, String),
    /// A search to make.
    Search(Asked),
}

/// What the form holds when it is shown again, whether or not it was a good search.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Typed {
    pub kind: Option<Kind>,
    pub text: String,
    pub season: String,
    pub episode: String,
    pub category: String,
    pub indexer: String,
    /// The order the address names, or the default when it names none or a wrong one.
    pub order: Order,
    pub read: Option<String>,
}

/// A season, and an episode of it, read from words: `Show S01E03` or `Show S01`.
struct Read {
    season: String,
    episode: String,
    /// The words with the mark taken out.
    words: String,
    /// The mark as it was written, in capitals: `S01E03`.
    mark: String,
}

/// Finds the first `S01E03` or `S01` that stands alone in `text`: nothing of a word touches it.
fn episode_in(text: &str) -> Option<Read> {
    let bytes = text.as_bytes();
    let alone = |at: usize| at == 0 || !bytes[at - 1].is_ascii_alphanumeric();
    for start in 0..bytes.len() {
        if !matches!(bytes[start], b'S' | b's') || !alone(start) {
            continue;
        }
        let digits = |from: usize| {
            let len = bytes[from..]
                .iter()
                .take_while(|b| b.is_ascii_digit())
                .count();
            (1..=4).contains(&len).then_some(from + len)
        };
        let Some(season_end) = digits(start + 1) else {
            continue;
        };
        let (end, episode) = match bytes.get(season_end) {
            Some(b'E' | b'e') => match digits(season_end + 1) {
                Some(end) => (end, Some(&text[season_end + 1..end])),
                None => continue,
            },
            _ => (season_end, None),
        };
        if bytes.get(end).is_some_and(u8::is_ascii_alphanumeric) {
            continue;
        }
        let whole = |digits: &str| digits.parse::<u32>().map(|n| n.to_string()).ok();
        let season = whole(&text[start + 1..season_end])?;
        let episode = match episode {
            Some(digits) => whole(digits)?,
            None => String::new(),
        };
        let words = format!("{} {}", &text[..start], &text[end..]);
        return Some(Read {
            season,
            episode,
            words: words.split_whitespace().collect::<Vec<_>>().join(" "),
            mark: text[start..end].to_uppercase(),
        });
    }
    None
}

/// Reads the query string of `GET /search`. A visit with neither a `q` nor a `type` is no search.
pub fn read(params: &Params, settings: &Settings) -> Visit {
    if !params.has("q") && !params.has("type") {
        return Visit::Blank;
    }
    let get = |name: &str| params.get(name).map_or("", str::trim);
    let order = Order::read(get("sort"), get("order"));
    let mut typed = Typed {
        kind: None,
        text: get("q").to_owned(),
        season: get("season").to_owned(),
        episode: get("ep").to_owned(),
        category: get("cat").to_owned(),
        indexer: get("indexer").to_owned(),
        order: order.clone().unwrap_or_default(),
        read: None,
    };
    let mut words = typed.text.clone();
    let asked = get("type");
    let named = if asked.is_empty() {
        None
    } else {
        match Kind::parse(asked) {
            Some(kind) => Some(kind),
            None => {
                return Visit::Wrong(
                    typed,
                    "The type must be anything, TV, movie or music.".to_owned(),
                );
            }
        }
    };
    // What the category says the search is. An old link says it with a type.
    let mut kind = named
        .or_else(|| number(&typed.category).map(kind_of))
        .unwrap_or(Kind::Any);
    let unrestricted = kind == Kind::Any && number(&typed.category).is_none();
    if kind != Kind::Tv && !unrestricted {
        typed.season.clear();
        typed.episode.clear();
    } else if typed.season.is_empty()
        && typed.episode.is_empty()
        && let Some(found) = episode_in(&typed.text)
    {
        typed.read = Some(if found.episode.is_empty() {
            format!(
                "Read {} from the text: searching TV, season {}.",
                found.mark, found.season
            )
        } else {
            format!(
                "Read {} from the text: searching TV, season {}, episode {}.",
                found.mark, found.season, found.episode
            )
        });
        (typed.season, typed.episode, words) = (found.season, found.episode, found.words);
    }
    if !typed.season.is_empty() || !typed.episode.is_empty() {
        kind = Kind::Tv;
    }
    if typed.category.is_empty()
        && let Some(standard) = kind.standard()
    {
        typed.category = standard.to_string();
    }
    typed.kind = Some(kind);
    let find = get("find");
    match order.and_then(|order| check(&typed, &words, find, get("offset"), order, settings)) {
        Ok(mut asked) => {
            asked.compare = super::Whose::read(get("compare"));
            Visit::Search(asked)
        }
        Err(problem) => Visit::Wrong(typed, problem),
    }
}

fn check(
    typed: &Typed,
    words: &str,
    find: &str,
    offset: &str,
    order: Order,
    settings: &Settings,
) -> Result<Asked, String> {
    let kind = typed.kind.unwrap_or(Kind::Any);
    if typed.text.chars().count() > TEXT_MAX || typed.text.chars().any(char::is_control) {
        return Err(format!(
            "The search text is at most {TEXT_MAX} characters, with no control characters."
        ));
    }
    if find.chars().count() > TEXT_MAX || find.chars().any(char::is_control) {
        return Err(format!(
            "Find is at most {TEXT_MAX} characters, with no control characters."
        ));
    }
    if !typed.season.is_empty() && Season::parse(&typed.season).is_none() {
        return Err("Season is a number, like 1, or a year for a daily show.".to_owned());
    }
    if !typed.episode.is_empty() {
        if typed.season.is_empty() {
            return Err("Episode needs a season: fill in the season too.".to_owned());
        }
        if Episode::parse(&typed.episode).is_none() {
            return Err("Episode is a number, like 3, or a date as month/day.".to_owned());
        }
    }
    match number(&typed.category) {
        Some(number) if number >= 100_000 => {
            return Err("That category is not one of the list.".to_owned());
        }
        Some(_) => {}
        None if typed.category.is_empty() => {}
        None => {
            if !settings
                .categories
                .iter()
                .any(|category| category.name == typed.category && !category.newznab.is_empty())
            {
                return Err("That category has no Newznab categories to filter by.".to_owned());
            }
        }
    }
    let indexer = if typed.indexer.is_empty() {
        None
    } else {
        let id = typed.indexer.parse::<u16>().ok().filter(|id| {
            settings
                .indexers
                .iter()
                .any(|indexer| indexer.id.get() == *id)
        });
        Some(id.ok_or("That indexer is not one of yours.")?)
    };
    let offset = if offset.is_empty() {
        0
    } else {
        offset
            .parse::<u32>()
            .map_err(|_| "Offset is a whole number of 0 or more.".to_owned())?
    };
    Ok(Asked {
        compare: None,
        kind,
        text: typed.text.clone(),
        words: words.to_owned(),
        season: typed.season.clone(),
        episode: typed.episode.clone(),
        category: typed.category.clone(),
        indexer,
        order,
        find: find.to_owned(),
        offset,
        read: typed.read.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings() -> Settings {
        Settings::parse(
            "[[category]]\nname = \"tv\"\nnewznab = [5000]\n\n[[category]]\nname = \"misc\"\n\n\
             [[indexer]]\nid = 3\nname = \"Three\"\nurl = \"http://three.example\"\napi_key = \"k\"\n",
        )
        .unwrap()
    }

    fn params(query: &str) -> Params {
        Params::from_query(Some(query))
    }

    fn asked(query: &str) -> Asked {
        match read(&params(query), &settings()) {
            Visit::Search(asked) => asked,
            other => panic!("{query}: {other:?}"),
        }
    }

    #[test]
    fn similar_searches_keep_the_episode_or_year_and_drop_release_details() {
        let single = asked(&similar("Night.Harbor.S02E03.1080p.WEB-GROUP"));
        assert_eq!(single.kind, Kind::Tv);
        assert_eq!(single.words, "Night Harbor");
        assert_eq!(single.season, "2");
        assert_eq!(single.episode, "3");
        for title in ["Night.Harbor.S02.720p", "Night.Harbor.S02E03E04.1080p"] {
            let pack = asked(&similar(title));
            assert_eq!(pack.words, "Night Harbor");
            assert_eq!(pack.season, "2");
            assert!(pack.episode.is_empty());
        }
        let daily = asked(&similar("Late.Show.2025.04.21.720p.WEB"));
        assert_eq!(daily.words, "Late Show");
        assert_eq!(daily.season, "2025");
        assert_eq!(daily.episode, "04/21");
        let movie = asked(&similar("The.Glass.Orchard.2023.1080p.BluRay"));
        assert_eq!(movie.kind, Kind::Movie);
        assert_eq!(movie.words, "The Glass Orchard 2023");
    }

    #[test]
    fn similar_never_uses_a_file_password_path_or_link_as_search_terms() {
        for unsafe_name in [
            "https://example.org/secret",
            "file?token=private",
            "Series password=private",
            "Show%7B%7Bprivate%7D%7D.nzb",
            "https%3A%2F%2Fexample.org%2Fprivate",
            "file%3ftoken%3dprivate",
            "Show%257B%257Bprivate%257D%257D.nzb",
            "https%253A%252F%252Fexample.org%252Fprivate",
            "film%25253Ftoken%25253Dprivate",
            "show%25%37%42%25%37%42private%257D%257D",
            "/private/library.nzb",
            r"C:\Users\private.nzb",
            "relative/private.nzb",
        ] {
            assert!(similar(unsafe_name).is_empty());
        }
        assert_eq!(asked(&similar("100%.Real")).words, "100% Real");
        assert_eq!(asked(&similar("Rock%20Roll")).words, "Rock%20Roll");
        let plain = asked(&similar("Rock_&_Roll{{private}}.NZB"));
        assert_eq!(plain.words, "Rock & Roll");
        assert_eq!(plain.kind, Kind::Any);
        assert_eq!(
            asked(&similar(&"é".repeat(500))).words.chars().count(),
            TEXT_MAX
        );
    }

    fn wrong(query: &str) -> String {
        match read(&params(query), &settings()) {
            Visit::Wrong(_, problem) => problem,
            other => panic!("{query}: {other:?}"),
        }
    }

    #[test]
    fn a_visit_with_no_q_and_no_type_is_no_search_and_an_empty_q_is_the_newest_releases() {
        assert_eq!(read(&params(""), &settings()), Visit::Blank);
        assert_eq!(read(&params("cat=tv"), &settings()), Visit::Blank);
        let latest = asked("q=");
        assert_eq!(latest.kind, Kind::Any);
        assert_eq!(latest.request(&settings()).query, None);
    }

    #[test]
    fn each_type_is_the_function_it_names_and_a_tv_search_carries_its_season_and_episode() {
        let settings = settings();
        for (kind, function) in [
            ("search", Function::Search),
            ("tv", Function::TvSearch),
            ("movie", Function::Movie),
            ("music", Function::Music),
        ] {
            let request = asked(&format!("type={kind}&q=x")).request(&settings);
            assert_eq!(request.function, function);
            assert_eq!(request.query.as_deref(), Some("x"));
        }
        let tv = asked("type=tv&q=x&season=02&ep=7").request(&settings);
        assert_eq!(tv.season, Some(Season(2)));
        assert_eq!(tv.episode, Some(Episode::Number(7)));
        let daily = asked("type=tv&q=x&season=2024&ep=12/25").request(&settings);
        assert_eq!(daily.episode, Some(Episode::Daily { month: 12, day: 25 }));
        let any = asked("type=search&q=x&season=2&ep=3");
        assert_eq!(
            any.kind,
            Kind::Tv,
            "a season makes a search of anything a TV search"
        );
        let request = any.request(&settings);
        assert_eq!(request.function, Function::TvSearch);
        assert_eq!(request.season, Some(Season(2)));
        assert_eq!(request.episode, Some(Episode::Number(3)));
        let movie = asked("type=movie&q=x&season=2&ep=3").request(&settings);
        assert_eq!(
            (movie.season, movie.episode),
            (None, None),
            "only TV has them"
        );
    }

    #[test]
    fn a_type_with_no_category_picked_is_limited_to_the_standard_category_of_its_kind() {
        let settings = settings();
        for (query, numbers) in [
            ("q=x", vec![]),
            ("type=tv&q=x", vec![5000]),
            ("type=movie&q=x", vec![2000]),
            ("type=music&q=x", vec![3000]),
            ("type=movie&q=x&cat=tv", vec![5000]),
        ] {
            assert_eq!(
                asked(query).request(&settings).categories,
                numbers,
                "{query}"
            );
        }
    }

    #[test]
    fn a_category_number_is_the_kind_of_search_its_thousand_is() {
        for (number, kind) in [
            (5000, Kind::Tv),
            (5040, Kind::Tv),
            (2045, Kind::Movie),
            (3010, Kind::Music),
            (7020, Kind::Any),
            (6000, Kind::Any),
            (1000, Kind::Any),
        ] {
            assert_eq!(kind_of(number), kind, "{number}");
            assert_eq!(asked(&format!("q=x&cat={number}")).kind, kind, "{number}");
        }
        assert_eq!(number("5040"), Some(5040));
        for text in ["", "tv", "5x", "-5", "5000 "] {
            assert_eq!(number(text), None, "{text:?}");
        }
        assert!(wrong("q=x&cat=100000").contains("not one of the list"));
    }

    #[test]
    fn an_old_type_is_the_category_it_stands_for() {
        for (query, category, kind) in [
            ("type=tv&q=x", "5000", Kind::Tv),
            ("type=movie&q=x", "2000", Kind::Movie),
            ("type=music&q=x", "3000", Kind::Music),
            ("type=search&q=x", "", Kind::Any),
            ("type=tv&q=x&cat=5040", "5040", Kind::Tv),
            ("type=search&q=x&cat=tv", "tv", Kind::Any),
        ] {
            let search = asked(query);
            assert_eq!(
                (search.category.as_str(), search.kind),
                (category, kind),
                "{query}"
            );
        }
    }

    #[test]
    fn s01e03_in_the_text_is_a_season_and_an_episode_when_the_fields_are_empty() {
        let found = |text: &str| episode_in(text).map(|r| (r.season, r.episode, r.words, r.mark));
        assert_eq!(
            found("Show S01E03"),
            Some(("1".into(), "3".into(), "Show".into(), "S01E03".into()))
        );
        assert_eq!(
            found("show s2 1080p"),
            Some(("2".into(), String::new(), "show 1080p".into(), "S2".into()))
        );
        assert_eq!(
            found("S10E100 Show"),
            Some(("10".into(), "100".into(), "Show".into(), "S10E100".into()))
        );
        for text in [
            "Shows",
            "Show S",
            "Show S01E",
            "Show S01E03E04",
            "Show XS01",
            "Show S01x",
            "S12345",
        ] {
            assert!(found(text).is_none(), "{text}");
        }
        let search = asked("q=Show+S01E03");
        assert_eq!(
            (search.kind, search.season.as_str(), search.episode.as_str()),
            (Kind::Tv, "1", "3")
        );
        assert_eq!(
            (search.words.as_str(), search.text.as_str()),
            ("Show", "Show S01E03")
        );
        assert_eq!(search.category, "5000");
        assert!(
            search
                .read
                .as_deref()
                .unwrap()
                .starts_with("Read S01E03 from the text")
        );
        let typed = asked("q=Show+S01E03&season=2&ep=4");
        assert_eq!(
            (typed.season.as_str(), typed.words.as_str(), typed.read),
            ("2", "Show S01E03", None)
        );
        let movie = asked("q=Show+S01E03&cat=2000");
        assert_eq!(
            (movie.season.as_str(), movie.words.as_str()),
            ("", "Show S01E03")
        );
    }

    #[test]
    fn a_season_follows_the_category_it_is_sent_with() {
        assert_eq!(asked("q=x&season=1").kind, Kind::Tv, "anything becomes TV");
        assert_eq!(asked("q=x&season=1&cat=5040").kind, Kind::Tv);
        let film = asked("q=x&season=1&ep=2&cat=2000");
        assert_eq!(
            (film.kind, film.season.as_str(), film.episode.as_str()),
            (Kind::Movie, "", "")
        );
        assert_eq!(film.request(&settings()).season, None);
    }

    #[test]
    fn a_category_is_the_newznab_numbers_it_covers_and_the_page_is_fifty() {
        let request = asked("q=x&cat=tv").request(&settings());
        assert_eq!(request.categories, vec![5000]);
        assert_eq!((request.limit, request.offset), (Some(50), None));
        let request = asked("q=x&offset=100").request(&settings());
        assert_eq!(request.offset, Some(100));
        assert!(request.categories.is_empty());
    }

    #[test]
    fn what_cannot_be_asked_is_said_and_nothing_is_searched() {
        for (query, word) in [
            ("type=book&q=x", "type"),
            ("type=TV&q=x", "type"),
            ("type=tv&q=x&season=one", "Season"),
            ("type=tv&q=x&season=-1", "Season"),
            ("type=tv&q=x&ep=3", "season"),
            ("type=tv&q=x&season=1&ep=x", "Episode"),
            ("type=tv&q=x&season=1&ep=13/40", "Episode"),
            ("q=x&cat=misc", "category"),
            ("q=x&cat=nonesuch", "category"),
            ("q=x&cat=*", "category"),
            ("q=x&indexer=4", "indexer"),
            ("q=x&indexer=abc", "indexer"),
            ("q=x&indexer=-3", "indexer"),
            ("q=x&offset=-1", "Offset"),
            ("q=x&offset=1.5", "Offset"),
            ("q=x&offset=99999999999", "Offset"),
        ] {
            assert!(wrong(query).contains(word), "{query}: {}", wrong(query));
        }
        let long = format!("q={}", "x".repeat(201));
        assert!(wrong(&long).contains("200"));
        assert!(wrong("q=a%07b").contains("control"));
        assert_eq!(asked(&format!("q={}", "x".repeat(200))).text.len(), 200);
    }

    #[test]
    fn a_season_is_checked_whatever_the_type_and_a_wrong_one_is_shown_again() {
        assert!(wrong("type=search&q=x&season=one").contains("Season"));
        assert!(wrong("type=search&q=x&ep=3").contains("season"));
        assert!(wrong("q=x&cat=5000&season=one").contains("Season"));
        assert_eq!(
            asked("type=movie&q=x&season=one").season,
            "",
            "a film has none"
        );
        assert_eq!(asked("type=music&q=x").kind, Kind::Music);
        match read(&params("type=tv&q=Show&season=one&cat=tv"), &settings()) {
            Visit::Wrong(typed, _) => {
                assert_eq!(typed.text, "Show");
                assert_eq!(typed.season, "one");
                assert_eq!(typed.category, "tv");
                assert_eq!(typed.kind, Some(Kind::Tv));
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn find_is_kept_by_the_links_and_is_text_of_a_bounded_length() {
        let search = asked("q=x&find=Album+FLAC&sort=size");
        assert_eq!(search.find, "Album FLAC");
        assert_eq!(asked(&search.query(50)).find, "Album FLAC");
        assert_eq!(
            asked(&search.query_ordered(search.order)).find,
            "Album FLAC"
        );
        assert_eq!(asked("q=x&find=").find, "");
        assert!(!asked("q=x").query(0).contains("find"));
        assert!(wrong(&format!("q=x&find={}", "a".repeat(201))).starts_with("Find is at most"));
        assert!(wrong("q=x&find=a%07b").starts_with("Find is at most"));
    }

    #[test]
    fn the_link_to_another_page_is_the_same_search_at_another_offset() {
        let search = asked("type=tv&q=a+b%26c&season=1&ep=2&cat=tv&indexer=3&find=b");
        let query = search.query(50);
        assert_eq!(asked(&query).offset, 50);
        assert_eq!(
            Asked {
                offset: 0,
                ..asked(&query)
            },
            search
        );
        assert!(!search.query(0).contains("offset"));
        assert!(query.contains("a+b%26c"), "{query}");
    }

    #[test]
    fn the_order_is_the_newest_first_unless_the_address_names_another() {
        use super::super::order::{Column, Dir};
        assert!(asked("q=x").order.is_default());
        assert!(asked("q=x&sort=age&order=asc").order.is_default());
        let by_size = asked("q=x&sort=size");
        assert_eq!(
            (by_size.order.column, by_size.order.dir),
            (Column::Size, Dir::Desc)
        );
        let oldest = asked("q=x&order=desc");
        assert_eq!(
            (oldest.order.column, oldest.order.dir),
            (Column::Age, Dir::Desc)
        );
    }

    #[test]
    fn a_wrong_order_is_a_sentence_and_the_form_does_not_keep_it() {
        assert!(wrong("q=x&sort=date").starts_with("Sort by"));
        assert!(wrong("q=x&sort=size&order=up").starts_with("Order"));
        match read(&params("q=x&sort=bogus&order=desc"), &settings()) {
            Visit::Wrong(typed, _) => {
                assert_eq!(typed.text, "x");
                assert!(typed.order.is_default(), "a bad sort is not carried on");
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn the_links_keep_the_order_and_a_header_link_starts_at_the_first_page() {
        use super::super::order::Column;
        let search = asked("q=a&sort=grabs&order=asc&offset=100");
        let page = search.query(150);
        assert!(page.contains("sort=grabs&order=asc"), "{page}");
        assert_eq!(asked(&page).order, search.order);
        assert_eq!(asked(&page).offset, 150);
        let header = search.query_ordered(search.order.after_click(Column::Grabs));
        assert!(
            header.contains("sort=grabs&order=desc") && !header.contains("offset"),
            "{header}"
        );
        let newest = search.query_ordered(search.order.after_click(Column::Age));
        assert!(
            !newest.contains("sort") && !newest.contains("order"),
            "the default has nothing in the address: {newest}"
        );
        assert!(!asked("q=a").query(50).contains("sort"));
    }
}
