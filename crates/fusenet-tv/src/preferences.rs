//! Optional release-name preferences shared by saved profiles, previews and the picker.
//! One matching field earns five points regardless of how many synonyms are present.

use std::fmt;

use crate::{formats::phrase, movie, release};

/// One choice offered in the editor. Only the stable key is stored.
#[derive(Debug, PartialEq, Eq)]
pub struct Choice {
    pub key: &'static str,
    pub label: &'static str,
    tags: &'static [&'static str],
}

const fn choice(key: &'static str, label: &'static str, tags: &'static [&'static str]) -> Choice {
    Choice { key, label, tags }
}

/// One field, in the order in which preferences are stored.
pub struct Field {
    pub key: &'static str,
    pub label: &'static str,
    pub choices: &'static [Choice],
}

const FIELDS: [Field; 4] = [
    Field {
        key: "codec",
        label: "Video codec",
        choices: &[
            choice(
                "hevc",
                "HEVC / H.265",
                &[" hevc ", " h265 ", " h 265 ", " x265 "],
            ),
            choice(
                "avc",
                "AVC / H.264",
                &[" avc ", " h264 ", " h 264 ", " x264 "],
            ),
            choice("av1", "AV1", &[" av1 ", " av01 "]),
        ],
    },
    Field {
        key: "range",
        label: "Dynamic range",
        choices: &[
            choice("dv", "Dolby Vision", &[" dv ", " dovi ", " dolby vision "]),
            choice("hdr10plus", "HDR10+", &[" hdr10plus ", " hdr10 plus "]),
            choice("hdr10", "HDR10", &[" hdr10 ", " hdr10plus "]),
            choice(
                "hdr",
                "Any HDR",
                &[
                    " hdr ",
                    " hdr10 ",
                    " hdr10plus ",
                    " dv ",
                    " dovi ",
                    " dolby vision ",
                    " hlg ",
                ],
            ),
            choice("sdr", "SDR", &[" sdr "]),
        ],
    },
    Field {
        key: "audio",
        label: "Audio",
        choices: &[
            choice("atmos", "Dolby Atmos", &[" atmos "]),
            choice(
                "truehd",
                "Dolby TrueHD",
                &[" truehd ", " truehd5 ", " truehd7 ", " true hd "],
            ),
            choice(
                "ddp",
                "Dolby Digital Plus",
                &[
                    " ddp ",
                    " ddp2 ",
                    " ddp5 ",
                    " ddp7 ",
                    " eac3 ",
                    " e ac 3 ",
                    " e ac3 ",
                    " dolby digital plus ",
                ],
            ),
            choice(
                "dts",
                "DTS / DTS-HD",
                &[" dts ", " dtshd ", " dts5 ", " dts7 "],
            ),
            choice("aac", "AAC", &[" aac ", " aac2 ", " aac5 ", " aac7 "]),
        ],
    },
    Field {
        key: "language",
        label: "Language",
        choices: &[
            choice(
                "multi",
                "Multiple",
                &[" multi ", " multilingual ", " dual audio ", " dualaudio "],
            ),
            choice("en", "English", &[" english ", " eng "]),
            choice(
                "zh",
                "Chinese",
                &[" chinese ", " mandarin ", " cantonese ", " chi ", " zho "],
            ),
            choice(
                "fr",
                "French",
                &[
                    " french ",
                    " truefrench ",
                    " fra ",
                    " fre ",
                    " vff ",
                    " vfq ",
                ],
            ),
            choice("de", "German", &[" german ", " ger ", " deu "]),
            choice("hi", "Hindi", &[" hindi ", " hin "]),
            choice("it", "Italian", &[" italian ", " ita "]),
            choice("ja", "Japanese", &[" japanese ", " jpn "]),
            choice("ko", "Korean", &[" korean ", " kor "]),
            choice("pt", "Portuguese", &[" portuguese ", " por ", " pt br "]),
            choice(
                "es",
                "Spanish",
                &[" spanish ", " spa ", " castellano ", " latino "],
            ),
        ],
    },
];

fn known(fields: &[Field], suffix: &str) -> bool {
    fields
        .iter()
        .flat_map(|field| field.choices)
        .flat_map(|choice| choice.tags)
        .any(|tag| suffix.eq_ignore_ascii_case(tag.trim()))
}

pub(crate) fn is_language(suffix: &str) -> bool {
    known(&FIELDS[3..], suffix)
}

pub(crate) fn is_format(suffix: &str) -> bool {
    known(&FIELDS[..3], suffix)
}

/// Four independent, validated choices. An empty field has no effect on the ranking.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Preferences {
    selected: [Option<&'static Choice>; 4],
    /// Use the smaller known release size to break a tie on format.
    pub smaller: bool,
}

impl Preferences {
    pub(crate) const EMPTY: Self = Self {
        selected: [None; 4],
        smaller: false,
    };
    /// Read the four named fields and an optional smaller-size tie break.
    pub fn read<'a>(mut field: impl FnMut(&str) -> &'a str, smaller: bool) -> Option<Self> {
        let mut selected = [None; 4];
        for (slot, group) in selected.iter_mut().zip(&FIELDS) {
            let key = field(group.key);
            if !key.is_empty() {
                *slot = Some(group.choices.iter().find(|choice| choice.key == key)?);
            }
        }
        Some(Self { selected, smaller })
    }

    /// Each field and its selected key, for the editor.
    pub fn fields(self) -> impl Iterator<Item = (&'static Field, &'static str)> {
        FIELDS
            .iter()
            .zip(self.selected)
            .map(|(field, pick)| (field, pick.map_or("", |choice| choice.key)))
    }

    pub(crate) fn parse(value: &str) -> Option<Self> {
        let mut values = value.split(',');
        let mut prefs = Self::read(|_| values.next().unwrap_or(""), false)?;
        prefs.smaller = match values.next()? {
            "small" => true,
            "" => false,
            _ => return None,
        };
        values.next().is_none().then_some(prefs)
    }

    pub(crate) fn matches(&self, title: &str) -> impl Iterator<Item = &'static str> {
        let labels = if self.selected.iter().any(Option::is_some) {
            tags(title)
        } else {
            String::new()
        };
        self.selected
            .into_iter()
            .flatten()
            .filter(move |choice| choice.tags.iter().any(|tag| labels.contains(tag)))
            .map(|choice| choice.label)
    }

    pub(crate) fn permits_dub(&self, title: &str) -> bool {
        let Some(language) = self.selected[3] else {
            return false;
        };
        // Only a specific requested dub can relax the default language check.
        if matches!(language.key, "en" | "multi") {
            return false;
        }
        let labels = tags(title);
        language.tags.iter().any(|tag| labels.contains(tag))
    }
}

impl fmt::Display for Preferences {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (_, key) in self.fields() {
            write!(f, "{key},")?;
        }
        if self.smaller {
            f.write_str("small")?;
        }
        Ok(())
    }
}

// Do not infer a language from the name of a film or its release group.
fn tags(name: &str) -> String {
    let labels = release::labels(name)
        .or_else(|| movie::edition_labels(name))
        .unwrap_or_default();
    phrase(&labels.to_ascii_lowercase().replace("hdr10+", "hdr10plus"))
}

/// Technical labels advertised by a release, excluding the title and group.
/// A specific HDR tag also implies the general HDR choice.
pub fn advertised(name: &str) -> impl Iterator<Item = &'static Choice> {
    let labels = tags(name);
    FIELDS
        .iter()
        .flat_map(|field| field.choices)
        .filter(move |choice| choice.tags.iter().any(|tag| labels.contains(tag)))
}
