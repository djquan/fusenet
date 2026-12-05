//! Reading the parameters of a Tier 2 read: a page number, a flag, a date, a list of numbers. A
//! parameter that is there and cannot be read is an error with the words a client is told.

use crate::http::body::Params;
use crate::http::date;

/// A whole number, or `None` when the parameter is absent or blank.
pub fn number(params: &Params, name: &str) -> Result<Option<u64>, String> {
    match params
        .get(name)
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        None => Ok(None),
        Some(value) => value
            .parse()
            .map(Some)
            .map_err(|_| format!("{name} is a whole number, not {value}")),
    }
}

/// `true` or `false` in any case, or `None` when the parameter is absent or blank.
pub fn flag(params: &Params, name: &str) -> Result<Option<bool>, String> {
    match params
        .get(name)
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        None => Ok(None),
        Some(value) if value.eq_ignore_ascii_case("true") => Ok(Some(true)),
        Some(value) if value.eq_ignore_ascii_case("false") => Ok(Some(false)),
        Some(value) => Err(format!("{name} is true or false, not {value}")),
    }
}

/// A date, in epoch seconds, or `None` when the parameter is absent or blank.
pub fn when(params: &Params, name: &str) -> Result<Option<i64>, String> {
    match params
        .get(name)
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        None => Ok(None),
        Some(value) => date::parse(value)
            .map(Some)
            .ok_or_else(|| format!("{name} is a date such as 2023-11-14T22:13:20Z, not {value}")),
    }
}

/// The numbers of a parameter that may repeat or hold a comma list. Any of them may be out of the
/// range of an indexer's number: it then names none.
pub fn numbers(params: &Params, name: &str) -> Result<Vec<i64>, String> {
    params
        .list(name)
        .map(|part| {
            part.parse()
                .map_err(|_| format!("{name} are whole numbers, not {part}"))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params(query: &str) -> Params {
        Params::from_query(Some(query))
    }

    #[test]
    fn a_number_is_whole_and_a_blank_one_is_none() {
        assert_eq!(number(&params("page=3"), "page"), Ok(Some(3)));
        assert_eq!(number(&params("page=%203%20"), "page"), Ok(Some(3)));
        assert_eq!(number(&params("page="), "page"), Ok(None));
        assert_eq!(number(&params(""), "page"), Ok(None));
        for bad in ["page=-1", "page=1.5", "page=x", "page=1e3"] {
            assert!(number(&params(bad), "page").is_err(), "{bad}");
        }
    }

    #[test]
    fn a_flag_is_true_or_false_in_any_case() {
        assert_eq!(flag(&params("ok=TRUE"), "ok"), Ok(Some(true)));
        assert_eq!(flag(&params("ok=False"), "ok"), Ok(Some(false)));
        assert_eq!(flag(&params("ok="), "ok"), Ok(None));
        assert!(flag(&params("ok=1"), "ok").is_err());
        assert!(flag(&params("ok=yes"), "ok").is_err());
    }

    #[test]
    fn a_date_is_read_by_the_date_module_and_named_in_its_refusal() {
        assert_eq!(
            when(&params("d=2023-11-14T22:13:20Z"), "d"),
            Ok(Some(1_700_000_000))
        );
        assert_eq!(when(&params("d="), "d"), Ok(None));
        let refused = when(&params("d=yesterday"), "d").unwrap_err();
        assert!(refused.contains("d is a date") && refused.contains("yesterday"));
    }

    #[test]
    fn numbers_repeat_split_on_commas_and_skip_blanks() {
        assert_eq!(numbers(&params("i=1&i=2,3,,4"), "i"), Ok(vec![1, 2, 3, 4]));
        assert_eq!(numbers(&params("i=-1,99999"), "i"), Ok(vec![-1, 99_999]));
        assert_eq!(numbers(&params("i="), "i"), Ok(vec![]));
        assert!(numbers(&params("i=1,x"), "i").is_err());
    }
}
