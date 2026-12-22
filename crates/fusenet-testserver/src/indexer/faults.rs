use std::collections::{HashMap, HashSet};
use std::time::Duration;

use fusenet_newznab::ApiLimits;

/// What goes wrong. Everything defaults to "nothing", and [`IndexerServer::set_faults`] swaps
/// the whole set while the server runs; the next request sees the change.
///
/// Releases are named by their guid.
///
/// [`IndexerServer::set_faults`]: crate::IndexerServer::set_faults
#[derive(Debug, Clone, Default)]
pub struct IndexerFaults {
    /// Caps and searches are answered this long after they arrived. A client that gives up
    /// first gets nothing.
    pub api_delay: Option<Duration>,
    /// Downloads are answered this long after they arrived.
    pub download_delay: Option<Duration>,
    /// Caps and searches are recorded as they arrive and then not answered until
    /// [`IndexerServer::set_faults`] gives a set without this. A test holds a client in the
    /// middle of its requests this way, for less than the client's read timeout.
    ///
    /// [`IndexerServer::set_faults`]: crate::IndexerServer::set_faults
    pub hold_api: bool,
    /// Downloads are recorded as they arrive and then not answered until
    /// [`IndexerServer::set_faults`] gives a set without this, as `hold_api` does for the API.
    ///
    /// [`IndexerServer::set_faults`]: crate::IndexerServer::set_faults
    pub hold_download: bool,
    /// Every request is answered `429` with `Retry-After` of this many seconds and the error
    /// document `500 Request limit reached`, the answer to an account that is out of requests.
    pub rate_limit: Option<u32>,
    /// Every request is answered with this error document and status.
    pub error: Option<ErrorReply>,
    /// Releases whose download is answered as taken down. They are still listed.
    pub takedowns: HashMap<String, Takedown>,
    /// Releases whose download is answered `200` with an HTML page instead of an NZB.
    pub non_nzb: HashSet<String>,
    /// Every page, and the caps, are damaged this way.
    pub malformed: Option<Malformed>,
    /// No item says how large it is: the `size` attribute and the `<size>` element are left
    /// out and the enclosure's `length` is `0`.
    pub missing_sizes: bool,
    /// Every page carries `<newznab:apilimits>` with these numbers.
    pub api_limits: Option<ApiLimits>,
    /// A page holds at most this many items whatever `limit` asked for, as an indexer whose
    /// real page size is below the `limits max` it advertises does. The page is short while
    /// older releases remain. (A page that is short because the releases ran out needs no
    /// fault: any catalog whose size is not a multiple of the page size ends in one.)
    pub page_cap: Option<usize>,
    /// A page holds every release the search found from `offset` on, whatever `limit` asked for
    /// and whatever the caps' `limits max` say, as a hostile indexer's does.
    pub ignore_limit: bool,
    /// `<newznab:response total>` says this whatever the search found, as DOGnzb does with 100.
    pub total: Option<u32>,
    /// Where an item's link carries the indexer's key.
    pub link_key: LinkKey,
    /// Links and comment URLs start with this instead of the indexer's own address, for
    /// example `http://127.0.0.1:4242` to point a grab at a local listener. No path.
    pub link_origin: Option<String>,
    /// A download that passes the key check is answered `302` to this URL, for example
    /// `http://169.254.169.254/latest/meta-data/`.
    pub redirect_download_to: Option<String>,
    /// Titles, descriptions and comments hold markup and a `javascript:` URL.
    pub hostile_strings: bool,
    /// `comments` and a `coverurl` attribute carry the key too, not only the link.
    pub key_in_extras: bool,
}

/// An error document and the HTTP status it comes with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErrorReply {
    /// The HTTP status. Indexers send errors with 200; Prowlarr and a down server do not.
    pub status: u16,
    /// The `code` attribute.
    pub code: u16,
    /// The `description` attribute.
    pub description: String,
}

/// How a download answers for a release that has been taken down.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Takedown {
    /// `404` and the error document `300 No such item`.
    NotFound,
    /// `410` and the same document.
    Gone,
    /// `200` and the same document, which is the spec's way and what many indexers do.
    ErrorDocument,
}

/// A way to damage what the indexer sends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Malformed {
    /// Items 1, 3, 5 and 7 of every page are broken: the first has no title, the second no link
    /// or enclosure, the third a size and dates that are not readable, the fourth a mismatched
    /// tag. The page still has as many `<item>` elements as it should.
    Items,
    /// The document stops after 60 percent of its bytes.
    Truncated,
    /// A Cloudflare block page with status `200` where the XML should be.
    Html,
    /// The same page with status `403`, as Cloudflare sends it.
    Blocked,
}

/// Where an item's link carries the indexer's key.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum LinkKey {
    /// `/api?t=get&id=GUID&apikey=KEY`, the Newznab way.
    #[default]
    ApiKey,
    /// `/getnzb/GUID.nzb&i=1&r=KEY`, as nZEDb writes it: `r=` after `&` in the path.
    RParam,
    /// `/fetch/KEY/GUID.nzb`, a key in the path.
    FetchPath,
}
