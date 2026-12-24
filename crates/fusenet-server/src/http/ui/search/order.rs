//! The order of the Search page's table: which column, which way, and the sort itself.
//!
//! The aggregate serves releases newest first and no other way, so a sort of the page is the
//! page's own. The newest first is the default and is read as it always was, a page at a time.
//! Any other order sorts the newest [`WINDOW`] releases of the search, which is as many as the
//! indexers are asked for on the page's behalf: a sort by grabs cannot be exact over releases
//! that were never read, and the page says what it covered.
//!
//! Pure, so that every column, both ways, a missing value and a tie have a test.

use std::cmp::Ordering;

use fusenet_config::Settings;

use super::{category_text, grabs_of, indexer_name};
use crate::indexers::aggregate::Post;

/// How many releases a sort covers: the newest 300 of the search. A search that lists fewer is
/// sorted whole.
pub const WINDOW: usize = 300;

/// A column the table can be sorted by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Column {
    Title,
    Indexer,
    Age,
    Size,
    Grabs,
    Category,
}

impl Column {
    /// The columns in the table's order.
    pub const ALL: [Self; 6] = [
        Self::Title,
        Self::Indexer,
        Self::Age,
        Self::Size,
        Self::Grabs,
        Self::Category,
    ];

    /// The value of `sort` in the address.
    pub const fn value(self) -> &'static str {
        match self {
            Self::Title => "title",
            Self::Indexer => "indexer",
            Self::Age => "age",
            Self::Size => "size",
            Self::Grabs => "grabs",
            Self::Category => "category",
        }
    }

    /// The header's text.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Title => "Title",
            Self::Indexer => "Indexer",
            Self::Age => "Age",
            Self::Size => "Size",
            Self::Grabs => "Grabs",
            Self::Category => "Category",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|column| column.value() == text)
    }

    /// The way a first click on the column sorts: words from the first letter, the youngest, and
    /// the biggest and most grabbed first.
    const fn first(self) -> Dir {
        match self {
            Self::Title | Self::Indexer | Self::Age | Self::Category => Dir::Asc,
            Self::Size | Self::Grabs => Dir::Desc,
        }
    }
}

/// Which way a column is sorted. For Age it is the age that ascends: the youngest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dir {
    Asc,
    Desc,
}

impl Dir {
    pub const fn value(self) -> &'static str {
        match self {
            Self::Asc => "asc",
            Self::Desc => "desc",
        }
    }

    /// The `aria-sort` of a header sorted this way.
    pub const fn aria(self) -> &'static str {
        match self {
            Self::Asc => "ascending",
            Self::Desc => "descending",
        }
    }

    const fn reverse(self) -> Self {
        match self {
            Self::Asc => Self::Desc,
            Self::Desc => Self::Asc,
        }
    }
}

/// A column and a way: how the page's table is ordered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Order {
    pub column: Column,
    pub dir: Dir,
}

impl Default for Order {
    /// The youngest first, which is the order the aggregate serves.
    fn default() -> Self {
        Self {
            column: Column::Age,
            dir: Dir::Asc,
        }
    }
}

impl Order {
    /// Whether it is the order the aggregate serves, which needs no sort.
    pub fn is_default(self) -> bool {
        self == Self::default()
    }

    /// The order an address names: `sort` is a column and `order` is `asc` or `desc`, each empty
    /// for what is not said (the age, and the way the column starts), else a sentence.
    pub fn read(sort: &str, order: &str) -> Result<Self, String> {
        let column = if sort.is_empty() {
            Column::Age
        } else {
            Column::parse(sort).ok_or("Sort by title, indexer, age, size, grabs or category.")?
        };
        let dir = match order {
            "" => column.first(),
            "asc" => Dir::Asc,
            "desc" => Dir::Desc,
            _ => return Err("Order is asc or desc.".to_owned()),
        };
        Ok(Self { column, dir })
    }

    /// The order a click on the header of `column` asks for: the other way when it is the column
    /// in use, else the way the column starts.
    pub fn after_click(self, column: Column) -> Self {
        if self.column == column {
            Self {
                column,
                dir: self.dir.reverse(),
            }
        } else {
            Self {
                column,
                dir: column.first(),
            }
        }
    }

    /// Sorts `posts` by the column and the way. A post that has no value for the column comes
    /// last either way, and posts that tie come newest first, then as they were.
    pub fn sort(self, posts: &mut Vec<&Post>, settings: &Settings) {
        let mut keyed: Vec<(Option<Key>, &Post)> = std::mem::take(posts)
            .into_iter()
            .map(|post| (self.column.key(post, settings), post))
            .collect();
        keyed.sort_by(|(a, post_a), (b, post_b)| {
            let by_value = match (a, b) {
                (Some(a), Some(b)) => match self.dir {
                    Dir::Asc => a.cmp(b),
                    Dir::Desc => b.cmp(a),
                },
                (Some(_), None) => Ordering::Less,
                (None, Some(_)) => Ordering::Greater,
                (None, None) => Ordering::Equal,
            };
            by_value.then_with(|| post_b.best().item.posted.cmp(&post_a.best().item.posted))
        });
        posts.extend(keyed.into_iter().map(|(_, post)| post));
    }
}

/// What a post is compared by in a column: every post has the same kind in one column.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Key {
    Text(String),
    Number(i128),
    /// A title, with each run of digits read as a number: `Album2` comes before `Album10`.
    Natural(Vec<Part>),
}

/// A piece of a title as it is compared: a number before any letters, as digits sort before
/// letters, and numbers by their value whatever their length.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Part {
    /// The digits with no leading zero, after how many there are: a longer number is a bigger one,
    /// so no run of digits overflows.
    Number(usize, String),
    Text(String),
}

fn natural(text: &str) -> Vec<Part> {
    let mut parts = Vec::new();
    let mut rest = text;
    while let Some(first) = rest.chars().next() {
        let digit = first.is_ascii_digit();
        let end = rest
            .find(|c: char| c.is_ascii_digit() != digit)
            .unwrap_or(rest.len());
        let (run, after) = rest.split_at(end);
        parts.push(if digit {
            let value = run.trim_start_matches('0');
            Part::Number(value.len(), value.to_owned())
        } else {
            Part::Text(run.to_owned())
        });
        rest = after;
    }
    parts
}

impl Column {
    fn key(self, post: &Post, settings: &Settings) -> Option<Key> {
        let best = post.best();
        match self {
            Self::Title => Some(Key::Natural(natural(post.title()))),
            Self::Indexer => Some(Key::Text(
                indexer_name(settings, best.indexer).to_lowercase(),
            )),
            Self::Age => best
                .item
                .posted
                .map(|posted| Key::Number(-i128::from(posted))),
            Self::Size => best.item.size.map(|size| Key::Number(i128::from(size))),
            Self::Grabs => grabs_of(post).map(|grabs| Key::Number(i128::from(grabs))),
            Self::Category => best
                .item
                .categories
                .first()
                .map(|number| Key::Text(category_text(*number).to_lowercase())),
        }
    }
}

#[cfg(test)]
mod tests {
    use fusenet_newznab::Item;

    use super::*;
    use crate::indexers::aggregate::{Entry, group};

    fn settings() -> Settings {
        Settings::parse(
            "[[indexer]]\nid = 1\nname = \"Zed\"\nurl = \"http://one.example\"\napi_key = \"k\"\n\n\
             [[indexer]]\nid = 2\nname = \"alpha\"\nurl = \"http://two.example\"\napi_key = \"k\"\n",
        )
        .unwrap()
    }

    /// A post of one copy: its title, indexer, date, size, grabs and category.
    fn post(
        title: &str,
        indexer: u16,
        posted: Option<i64>,
        size: Option<u64>,
        grabs: Option<u32>,
        category: Option<u32>,
    ) -> Post {
        let item = Item {
            title: title.to_owned(),
            guid: title.to_owned(),
            posted,
            size,
            grabs,
            categories: category.into_iter().collect(),
            ..Item::default()
        };
        group(
            &mut [],
            vec![Entry::new(indexer, 25, i64::from(indexer), item)],
        )
        .remove(0)
    }

    fn sorted(order: Order, posts: &[Post]) -> Vec<String> {
        let mut refs: Vec<&Post> = posts.iter().collect();
        order.sort(&mut refs, &settings());
        refs.iter()
            .map(|post| post.best().item.title.clone())
            .collect()
    }

    fn by(column: Column, dir: Dir) -> Order {
        Order { column, dir }
    }

    fn posts() -> Vec<Post> {
        vec![
            post("b", 1, Some(300), Some(20), Some(5), Some(5040)),
            post("a", 2, Some(200), Some(30), Some(9), Some(5030)),
            post("c", 1, Some(100), Some(10), Some(5), Some(5040)),
            post("d", 2, Some(400), None, None, None),
            post("e", 1, None, Some(40), Some(0), Some(2000)),
        ]
    }

    #[test]
    fn the_default_is_the_youngest_first_and_nothing_else_is() {
        assert!(Order::default().is_default());
        assert!(!by(Column::Age, Dir::Desc).is_default());
        assert!(!by(Column::Size, Dir::Asc).is_default());
    }

    #[test]
    fn an_age_ascends_from_the_youngest_and_a_release_with_no_date_is_last_either_way() {
        let posts = posts();
        assert_eq!(
            sorted(by(Column::Age, Dir::Asc), &posts),
            ["d", "b", "a", "c", "e"]
        );
        assert_eq!(
            sorted(by(Column::Age, Dir::Desc), &posts),
            ["c", "a", "b", "d", "e"]
        );
    }

    #[test]
    fn a_size_sorts_by_its_number_and_a_release_with_no_size_is_last_either_way() {
        let posts = posts();
        assert_eq!(
            sorted(by(Column::Size, Dir::Desc), &posts),
            ["e", "a", "b", "c", "d"]
        );
        assert_eq!(
            sorted(by(Column::Size, Dir::Asc), &posts),
            ["c", "b", "a", "e", "d"]
        );
    }

    #[test]
    fn grabs_tie_by_the_newer_and_zero_is_more_than_none() {
        let posts = posts();
        assert_eq!(
            sorted(by(Column::Grabs, Dir::Desc), &posts),
            ["a", "b", "c", "e", "d"],
            "b (300) and c (100) have 5: the newer first"
        );
        assert_eq!(
            sorted(by(Column::Grabs, Dir::Asc), &posts),
            ["e", "b", "c", "a", "d"],
            "ascending, the tie is still the newer first, and none is still last"
        );
    }

    #[test]
    fn a_title_is_its_letters_and_digits_in_lower_case_with_a_run_of_digits_read_as_a_number() {
        let posts = vec![
            post("Show.S01E10", 1, Some(3), None, None, None),
            post("show s01e02", 1, Some(2), None, None, None),
            post("SHOW-S01E1", 1, Some(1), None, None, None),
        ];
        assert_eq!(
            sorted(by(Column::Title, Dir::Asc), &posts),
            ["SHOW-S01E1", "show s01e02", "Show.S01E10"]
        );
        assert_eq!(
            sorted(by(Column::Title, Dir::Desc), &posts),
            ["Show.S01E10", "show s01e02", "SHOW-S01E1"]
        );
    }

    #[test]
    fn albums_and_episodes_with_no_leading_zero_sort_as_a_person_counts() {
        let posts = vec![
            post("Artist-Album10-WEB", 1, Some(1), None, None, None),
            post("Artist-Album1-WEB", 1, Some(2), None, None, None),
            post("Artist-Album11-WEB", 1, Some(3), None, None, None),
            post("Artist-Album2-WEB", 1, Some(4), None, None, None),
            post("Artist-Album02-WEB", 1, Some(5), None, None, None),
            post(
                "Artist-Album99999999999999999999999999999999999999999-WEB",
                1,
                Some(6),
                None,
                None,
                None,
            ),
        ];
        assert_eq!(
            sorted(by(Column::Title, Dir::Asc), &posts),
            [
                "Artist-Album1-WEB",
                "Artist-Album02-WEB",
                "Artist-Album2-WEB",
                "Artist-Album10-WEB",
                "Artist-Album11-WEB",
                "Artist-Album99999999999999999999999999999999999999999-WEB",
            ],
            "02 and 2 are the same number: the newer first"
        );
    }

    #[test]
    fn an_indexer_is_its_name_in_lower_case_not_its_number() {
        let posts = posts();
        assert_eq!(
            sorted(by(Column::Indexer, Dir::Asc), &posts),
            ["d", "a", "b", "c", "e"],
            "alpha (2) before Zed (1), each newest first"
        );
        assert_eq!(
            sorted(by(Column::Indexer, Dir::Desc), &posts),
            ["b", "c", "e", "d", "a"]
        );
    }

    #[test]
    fn a_category_is_its_name_and_a_release_with_none_is_last() {
        let posts = posts();
        assert_eq!(
            sorted(by(Column::Category, Dir::Asc), &posts),
            ["e", "b", "c", "a", "d"],
            "Movies, TV/HD, TV/SD by name, not by number"
        );
        assert!(category_text(5040).to_lowercase() < category_text(5030).to_lowercase());
    }

    #[test]
    fn the_sum_of_a_releases_grabs_is_what_it_sorts_by_not_its_best_copys() {
        let mut served = vec![post("x", 1, Some(100), Some(1), Some(0), None)];
        let other = Entry::new(
            2,
            30,
            9,
            Item {
                title: "x".to_owned(),
                guid: "x2".to_owned(),
                posted: Some(100),
                size: Some(1),
                grabs: Some(40),
                ..Item::default()
            },
        );
        assert!(
            group(&mut served, vec![other]).is_empty(),
            "the second listing joins the first post"
        );
        let mut posts = vec![post("y", 1, Some(50), Some(1), Some(10), None)];
        posts.extend(served);
        assert_eq!(
            sorted(by(Column::Grabs, Dir::Desc), &posts),
            ["x", "y"],
            "x has 0 + 40 against y's 10"
        );
    }

    #[test]
    fn what_ties_keeps_the_order_it_came_in() {
        let posts = vec![
            post("p", 1, Some(10), Some(5), None, None),
            post("q", 2, Some(10), Some(5), None, None),
            post("r", 1, Some(10), Some(5), None, None),
        ];
        assert_eq!(sorted(by(Column::Size, Dir::Desc), &posts), ["p", "q", "r"]);
        assert_eq!(sorted(by(Column::Size, Dir::Asc), &posts), ["p", "q", "r"]);
    }

    #[test]
    fn nothing_to_sort_is_nothing() {
        assert!(sorted(by(Column::Grabs, Dir::Desc), &[]).is_empty());
    }

    #[test]
    fn an_address_names_a_column_and_a_way_or_is_a_sentence() {
        let read = |sort, order| Order::read(sort, order);
        assert_eq!(read("", ""), Ok(Order::default()));
        assert_eq!(read("age", "asc"), Ok(Order::default()));
        assert_eq!(read("", "asc"), Ok(Order::default()));
        assert_eq!(read("", "desc"), Ok(by(Column::Age, Dir::Desc)));
        for (column, dir) in [
            (Column::Title, Dir::Asc),
            (Column::Indexer, Dir::Asc),
            (Column::Age, Dir::Asc),
            (Column::Size, Dir::Desc),
            (Column::Grabs, Dir::Desc),
            (Column::Category, Dir::Asc),
        ] {
            assert_eq!(read(column.value(), ""), Ok(by(column, dir)), "{column:?}");
            for given in [Dir::Asc, Dir::Desc] {
                assert_eq!(read(column.value(), given.value()), Ok(by(column, given)));
            }
        }
        for sort in [
            "date", "SIZE", " size", "size ", "sizes", "size'", "%", "<b>",
        ] {
            assert!(read(sort, "").unwrap_err().starts_with("Sort by"), "{sort}");
            assert!(read(sort, "desc").is_err(), "{sort}");
        }
        for order in ["up", "ASC", "Desc", " asc", "1", "ascending"] {
            assert!(
                read("size", order).unwrap_err().starts_with("Order"),
                "{order}"
            );
            assert!(read("", order).is_err(), "{order}");
        }
    }

    #[test]
    fn a_click_reverses_the_column_in_use_and_starts_another_the_way_it_starts() {
        let newest = Order::default();
        assert_eq!(newest.after_click(Column::Age), by(Column::Age, Dir::Desc));
        assert_eq!(
            by(Column::Age, Dir::Desc).after_click(Column::Age),
            newest,
            "a second click is back to the default"
        );
        assert_eq!(
            newest.after_click(Column::Grabs),
            by(Column::Grabs, Dir::Desc)
        );
        assert_eq!(
            by(Column::Grabs, Dir::Desc).after_click(Column::Grabs),
            by(Column::Grabs, Dir::Asc)
        );
        assert_eq!(
            by(Column::Grabs, Dir::Asc).after_click(Column::Title),
            by(Column::Title, Dir::Asc)
        );
        for column in Column::ALL {
            let once = newest.after_click(column);
            assert_eq!(once.after_click(column).after_click(column), once);
        }
    }
}
