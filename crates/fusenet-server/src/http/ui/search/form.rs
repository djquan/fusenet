//! What the Search form asks, read from its query string: the type, the text, the season and
//! episode of a TV search, the category filter, the indexer, the table's order, and the page. Pure, so that every
//! way a person (or a link someone made up) can get it wrong has a test.

use fusenet_config::{Category, Settings};
use fusenet_newznab::{Episode, Function, Request, Season};

use super::order::Order;
use crate::http::body::Params;

/// How many releases a page of results lists.
pub const PAGE_SIZE: u32 = 50;

/// The longest text a search may carry. An indexer's own limit is lower; this keeps a link
/// someone made up from becoming a request of kilobytes.
const TEXT_MAX: usize = 200;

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

    /// What the form calls it.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Any => "Anything",
            Self::Tv => "TV",
            Self::Movie => "Movie",
            Self::Music => "Music",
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

    /// Whether a category is one a search of this kind may be limited to: any category for
    /// Anything, else one whose Newznab numbers include one in the kind's thousand (5040 is TV).
    pub fn covers(self, category: &Category) -> bool {
        match self.standard() {
            None => true,
            Some(standard) => category
                .newznab
                .iter()
                .any(|number| number - number % 1000 == standard),
        }
    }

    /// The kinds a category belongs to, as the form's script wants them: `tv movie`.
    pub fn named_for(category: &Category) -> String {
        [Self::Tv, Self::Movie, Self::Music]
            .into_iter()
            .filter(|kind| kind.covers(category))
            .map(Self::value)
            .collect::<Vec<_>>()
            .join(" ")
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
    pub kind: Kind,
    pub text: String,
    pub season: String,
    pub episode: String,
    /// The name of the category whose Newznab numbers filter the search, or empty.
    pub category: String,
    /// The indexer to ask, or none for every one.
    pub indexer: Option<u16>,
    /// How the table is ordered. It is the page's: the indexers are asked the same either way.
    pub order: Order,
    /// How many releases come before the page.
    pub offset: u32,
}

impl Asked {
    /// The Newznab request every indexer is sent a form of.
    pub fn request(&self, settings: &Settings) -> Request {
        let mut request = Request::new(self.kind.function());
        request.query = Some(self.text.clone()).filter(|text| !text.is_empty());
        if self.kind == Kind::Tv {
            request.season = Season::parse(&self.season);
            request.episode = Episode::parse(&self.episode);
        }
        match settings
            .categories
            .iter()
            .find(|category| category.name == self.category)
        {
            Some(category) => request.categories.clone_from(&category.newznab),
            None => request.categories.extend(self.kind.standard()),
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
        let mut pairs = vec![("type", self.kind.value()), ("q", self.text.as_str())];
        let indexer = self.indexer.map(|id| id.to_string());
        if self.kind == Kind::Tv {
            pairs.push(("season", &self.season));
            pairs.push(("ep", &self.episode));
        }
        pairs.push(("cat", &self.category));
        if let Some(indexer) = &indexer {
            pairs.push(("indexer", indexer));
        }
        if !order.is_default() {
            pairs.push(("sort", order.column.value()));
            pairs.push(("order", order.dir.value()));
        }
        let offset = offset.to_string();
        if offset != "0" {
            pairs.push(("offset", &offset));
        }
        serde_urlencoded::to_string(pairs).unwrap_or_default()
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
}

/// Reads the query string of `GET /search`. A visit with neither a `q` nor a `type` is no search.
pub fn read(params: &Params, settings: &Settings) -> Visit {
    if !params.has("q") && !params.has("type") {
        return Visit::Blank;
    }
    let get = |name: &str| params.get(name).map_or("", str::trim);
    let order = Order::read(get("sort"), get("order"));
    let tv = !get("season").is_empty() || !get("ep").is_empty();
    let typed = Typed {
        kind: Kind::parse(get("type")).map(|kind| if tv { Kind::Tv } else { kind }),
        text: get("q").to_owned(),
        season: get("season").to_owned(),
        episode: get("ep").to_owned(),
        category: get("cat").to_owned(),
        indexer: get("indexer").to_owned(),
        order: order.clone().unwrap_or_default(),
    };
    match order.and_then(|order| check(&typed, get("type"), get("offset"), order, settings)) {
        Ok(asked) => Visit::Search(asked),
        Err(problem) => Visit::Wrong(typed, problem),
    }
}

fn check(
    typed: &Typed,
    kind: &str,
    offset: &str,
    order: Order,
    settings: &Settings,
) -> Result<Asked, String> {
    let kind = if kind.is_empty() {
        Kind::Any
    } else {
        Kind::parse(kind).ok_or("The type must be anything, TV, movie or music.")?
    };
    let kind = if typed.season.is_empty() && typed.episode.is_empty() {
        kind
    } else {
        Kind::Tv
    };
    if typed.text.chars().count() > TEXT_MAX || typed.text.chars().any(char::is_control) {
        return Err(format!(
            "The search text is at most {TEXT_MAX} characters, with no control characters."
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
    if !typed.category.is_empty()
        && !settings
            .categories
            .iter()
            .any(|category| category.name == typed.category && !category.newznab.is_empty())
    {
        return Err("That category has no Newznab categories to filter by.".to_owned());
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
        kind,
        text: typed.text.clone(),
        season: typed.season.clone(),
        episode: typed.episode.clone(),
        category: typed.category.clone(),
        indexer,
        order,
        offset,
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
        let movie = asked("type=movie&q=x&season=2&ep=3");
        assert_eq!(movie.kind, Kind::Tv, "a season makes it a TV search");
        let request = movie.request(&settings);
        assert_eq!(request.function, Function::TvSearch);
        assert_eq!(request.season, Some(Season(2)));
        assert_eq!(request.episode, Some(Episode::Number(3)));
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
    fn a_category_belongs_to_the_types_whose_standard_category_holds_one_of_its_numbers() {
        let settings = settings();
        let tv = &settings.categories[0];
        let misc = &settings.categories[1];
        assert!(Kind::Any.covers(tv) && Kind::Any.covers(misc));
        assert!(Kind::Tv.covers(tv));
        assert!(!Kind::Movie.covers(tv) && !Kind::Music.covers(tv));
        assert!(
            !Kind::Tv.covers(misc),
            "a category with no numbers is no type's"
        );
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
        assert!(wrong("type=movie&q=x&season=one").contains("Season"));
        assert!(wrong("type=search&q=x&ep=3").contains("season"));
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
    fn the_link_to_another_page_is_the_same_search_at_another_offset() {
        let search = asked("type=tv&q=a+b%26c&season=1&ep=2&cat=tv&indexer=3");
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
