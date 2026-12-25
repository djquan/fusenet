//! The built-in release preferences. A profile has a target resolution and breaks ties within it.

use crate::choose::Offer;
use crate::{Resolution, Source};

/// The named choices alongside exact resolutions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Profile {
    /// Smaller 720p encodes, preferably HEVC.
    Efficient,
    /// 1080p WEB-DL.
    Balanced,
    /// 1080p Blu-ray.
    High,
    /// 2160p HDR, preferably WEB-DL.
    Uhd,
    /// 2160p with the best available source, including remux.
    Maximum,
}

impl Profile {
    /// Every profile in display order.
    pub const ALL: [Self; 5] = [
        Self::Efficient,
        Self::Balanced,
        Self::High,
        Self::Uhd,
        Self::Maximum,
    ];

    /// The value in the database and forms.
    pub const fn key(self) -> &'static str {
        match self {
            Self::Efficient => "efficient",
            Self::Balanced => "balanced",
            Self::High => "high-quality",
            Self::Uhd => "uhd",
            Self::Maximum => "maximum",
        }
    }

    /// The profile name.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Efficient => "Efficient",
            Self::Balanced => "Balanced",
            Self::High => "High quality",
            Self::Uhd => "4K",
            Self::Maximum => "Maximum",
        }
    }

    /// The resolution at which upgrades stop.
    pub const fn cutoff(self) -> Resolution {
        match self {
            Self::Efficient => Resolution::R720,
            Self::Balanced | Self::High => Resolution::R1080,
            Self::Uhd | Self::Maximum => Resolution::R2160,
        }
    }

    pub(crate) fn prefers(self, source: Source) -> bool {
        match self {
            Self::Efficient | Self::Balanced | Self::Uhd => source == Source::WebDl,
            Self::High => source == Source::Bluray,
            Self::Maximum => source == Source::Remux,
        }
    }

    pub(crate) fn format(self, offer: &Offer) -> (bool, u64) {
        let has = |names: &[&str]| {
            let words = crate::formats::phrase(&offer.title);
            names.iter().any(|name| words.contains(name))
        };
        match self {
            Self::Efficient => (
                !has(&[" hevc ", " h265 ", " x265 ", " h 265 "]),
                if offer.size == 0 {
                    u64::MAX
                } else {
                    offer.size
                },
            ),
            Self::Uhd => (
                !has(&[
                    " hdr ",
                    " hdr10 ",
                    " hdr10plus ",
                    " dv ",
                    " dovi ",
                    " dolby vision ",
                ]),
                0,
            ),
            _ => (false, 0),
        }
    }
}
