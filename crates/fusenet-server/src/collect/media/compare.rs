//! Only report contradictions supported by the probe. A missing tag,
//! cover image or secondary track is not evidence about the main picture.
use super::Report;
use fusenet_tv::{Quality, Resolution, preferences::advertised};

fn resolution_differs(expected: Resolution, width: u32, height: u32) -> bool {
    use Resolution::*;
    // Allow cropping on either axis, including scope films and 4:3 TV.
    // 480p and 576p share a common anamorphic width.
    if width == 0 || height == 0 {
        return false;
    }
    match expected {
        Unknown => false,
        R480 => height > 500 || width > 960,
        R576 => height > 600 || width > 1050 || (height < 480 && width < 700),
        R720 => width > 1440 || height > 760 || (width < 1152 && height < 648),
        R1080 => width > 2048 || height > 1120 || (width < 1728 && height < 972),
        R2160 => width > 4096 || height > 2200 || (width < 3456 && height < 1944),
    }
}

fn language(tag: &str) -> Option<&'static str> {
    Some(match tag.split('-').next()?.to_ascii_lowercase().as_str() {
        "eng" | "en" => "en",
        "fra" | "fre" | "fr" => "fr",
        "deu" | "ger" | "de" => "de",
        "jpn" | "ja" => "ja",
        "ita" | "it" => "it",
        "spa" | "es" => "es",
        "kor" | "ko" => "ko",
        "por" | "pt" => "pt",
        "hin" | "hi" => "hi",
        "chi" | "zho" | "zh" | "cmn" | "yue" => "zh",
        _ => return None,
    })
}

impl Report {
    pub(super) fn differences(&self, quality: Quality, release: &str) -> Vec<String> {
        let mut result = Vec::new();
        let mut pictures = self
            .streams
            .iter()
            .filter(|s| s.codec_type == "video" && s.disposition.attached_pic == 0);
        let picture = pictures.next().filter(|_| pictures.next().is_none());
        if let Some(video) = picture
            && let (Some(w), Some(h)) = (video.width, video.height)
            && resolution_differs(quality.resolution, w, h)
        {
            result.push(format!("{} → {w} × {h}", quality.resolution));
        }
        let audio: Vec<_> = self
            .streams
            .iter()
            .filter(|s| s.codec_type == "audio")
            .collect();
        let codec = picture.and_then(|v| v.codec_name.as_deref());
        let transfer = picture.and_then(|v| v.color_transfer.as_deref());
        for tag in advertised(release) {
            let differs = match tag.key {
                "hevc" | "avc" | "av1" => codec.is_some_and(|actual| {
                    matches!(
                        actual,
                        "hevc" | "h264" | "av1" | "vp9" | "mpeg2video" | "mpeg4"
                    ) && actual != if tag.key == "avc" { "h264" } else { tag.key }
                }),
                "sdr" => matches!(transfer, Some("smpte2084" | "arib-std-b67")),
                "hdr" => matches!(transfer, Some("bt709" | "smpte170m" | "bt470bg")),
                "truehd" | "ddp" | "dts" | "aac" => {
                    !audio.is_empty()
                        && audio.iter().all(|s| {
                            s.codec_name.as_deref().is_some_and(|c| {
                                c != "unknown"
                                    && !c.is_empty()
                                    && c != if tag.key == "ddp" { "eac3" } else { tag.key }
                            })
                        })
                }
                "en" | "fr" | "de" | "ja" | "it" | "es" | "ko" | "pt" | "hi" | "zh" => {
                    !audio.is_empty()
                        && audio.iter().all(|s| {
                            s.tags
                                .as_ref()
                                .and_then(|t| language(t.language.as_deref()?))
                                .is_some_and(|code| code != tag.key)
                        })
                }
                // PQ alone cannot distinguish HDR10, HDR10+ and Dolby Vision.
                // A codec name alone does not identify an Atmos extension.
                _ => false,
            };
            if differs {
                result.push(format!("{} · not detected", tag.label));
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cropped_video_cover_art_and_unknown_audio_do_not_create_false_warnings() {
        let report:Report = serde_json::from_str(r#"{"streams":[
            {"codec_type":"video","codec_name":"mjpeg","width":300,"height":300,"disposition":{"attached_pic":1}},
            {"codec_type":"video","codec_name":"hevc","width":1920,"height":800},
            {"codec_type":"audio","codec_name":"aac","tags":{"language":"fra"}},
            {"codec_type":"audio","codec_name":"eac3","tags":{"language":"und"}}
        ]}"#).unwrap();
        let quality = "1080p WEB-DL".parse().unwrap();
        let title = "Movie.Title.2022.1080p.WEB-DL.HDR.HEVC.DDP.English-GROUP";
        assert!(report.differences(quality, title).is_empty());
        assert!(
            !report
                .differences(quality, "Movie.Title.2022.1080p.WEB-DL.AVC-GROUP")
                .is_empty()
        );
        assert!(!resolution_differs(Resolution::R2160, 3840, 1600));
        assert!(!resolution_differs(Resolution::R1080, 1440, 1080));
        assert!(resolution_differs(Resolution::R1080, 1280, 720));
    }
}
