//! The colours of the stylesheet, read from the stylesheet: each pair that a person has to read
//! text in, or find the edge of a control by, is as far apart as WCAG 2.2 asks (1.4.3 and 1.4.11),
//! in the light scheme and in the dark one. A token that is changed to look better and reads
//! worse fails here, with the pair named.

use std::collections::BTreeMap;

const CSS: &str = include_str!("../../../static/app.css");

/// The tokens of one scheme: `--name: #rrggbb;` lines.
fn tokens(block: &str) -> BTreeMap<String, [f64; 3]> {
    block
        .lines()
        .filter_map(|line| {
            let (name, value) = line.trim().strip_prefix("--")?.split_once(':')?;
            let hex = value.trim().strip_suffix(';')?.strip_prefix('#')?;
            if hex.len() != 6 {
                return None;
            }
            let channel = |at: usize| u8::from_str_radix(&hex[at..at + 2], 16).ok().map(f64::from);
            Some((name.to_owned(), [channel(0)?, channel(2)?, channel(4)?]))
        })
        .collect()
}

/// The light tokens, and the dark ones laid over them.
fn schemes() -> [(&'static str, BTreeMap<String, [f64; 3]>); 2] {
    let (light, rest) = CSS
        .split_once("@media (prefers-color-scheme: dark)")
        .unwrap();
    let light = tokens(light.split_once(":root").unwrap().1);
    let dark_block = rest.split_once(":root").unwrap().1;
    let dark_block = dark_block.split_once("\n  }\n").unwrap().0;
    let mut dark = light.clone();
    dark.extend(tokens(dark_block));
    [("light", light), ("dark", dark)]
}

fn luminance([r, g, b]: [f64; 3]) -> f64 {
    let linear = |c: f64| {
        let c = c / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
}

fn ratio(a: [f64; 3], b: [f64; 3]) -> f64 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

#[test]
fn text_and_the_edges_of_controls_are_as_far_from_their_ground_as_wcag_asks() {
    let mut failures = Vec::new();
    for (scheme, set) in schemes() {
        let pick = |name: &str| -> [f64; 3] {
            *set.get(name)
                .unwrap_or_else(|| panic!("{scheme}: the stylesheet has no --{name}"))
        };
        // Text on the page and on a panel: 4.5.
        for text in [
            "ink", "ink-soft", "signal", "red", "amber", "green", "violet",
        ] {
            for ground in ["bg", "panel"] {
                let got = ratio(pick(text), pick(ground));
                if got < 4.5 {
                    failures.push(format!(
                        "{scheme}: --{text} on --{ground} is {got:.2}:1, under 4.5"
                    ));
                }
            }
        }
        // The label of a button on its fill, the teal one and the red one of a confirmation: 4.5.
        for (label, fill) in [("on-signal", "signal"), ("on-red", "red")] {
            let got = ratio(pick(label), pick(fill));
            if got < 4.5 {
                failures.push(format!(
                    "{scheme}: --{label} on --{fill} is {got:.2}:1, under 4.5"
                ));
            }
        }
        // The edge of a control on the page and on a panel: 3.
        for ground in ["bg", "panel"] {
            let got = ratio(pick("edge"), pick(ground));
            if got < 3.0 {
                failures.push(format!(
                    "{scheme}: --edge on --{ground} is {got:.2}:1, under 3"
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn the_edge_of_a_control_is_the_edge_token_and_not_the_hairline_between_rows() {
    for selector in ["\n.btn {", "\ninput[type=\"text\"],"] {
        let rule = CSS
            .split_once(selector)
            .unwrap()
            .1
            .split_once("\n}")
            .unwrap()
            .0;
        assert!(
            rule.contains("border: 1px solid var(--edge)"),
            "{selector} draws its edge with --edge: {rule}"
        );
    }
}
