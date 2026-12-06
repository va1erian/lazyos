//! The dark variant of an icon whose colours follow the colour scheme.
//!
//! Breeze's monochrome icons carry a `current-color-scheme` stylesheet
//! (`.ColorScheme-Text { color:#232629; }`) and paint with `currentColor`.
//! Upstream builds `breeze-dark` by rewriting that stylesheet
//! (`src/tools/generate-symbolic-dark.cpp`): Text becomes `#fcfcfc`,
//! Background `#2a2e32`, every other class keeps its colour. This does the
//! same, so the dark tree matches a KDE install pixel for pixel.

/// The id of the stylesheet that marks a scheme-following icon.
const MARKER: &str = "current-color-scheme";

/// The dark colours of the classes that change.
const DARK: [(&str, &str); 2] = [("Text", "#fcfcfc"), ("Background", "#2a2e32")];

/// `svg` with its scheme stylesheet recoloured for a dark background, or
/// `None` when the icon does not follow the colour scheme (it is the same in
/// both themes and lives only in the light tree).
pub fn recolour(svg: &str) -> Option<String> {
    if !svg.contains(MARKER) {
        return None;
    }
    let mut out = svg.to_owned();
    for (class, colour) in DARK {
        out = set_class_colour(&out, class, colour);
    }
    Some(out)
}

/// Replace the `color:` value of every `.ColorScheme-<class>` rule.
fn set_class_colour(svg: &str, class: &str, colour: &str) -> String {
    let selector = format!(".ColorScheme-{class}");
    let mut out = String::with_capacity(svg.len());
    let mut rest = svg;
    while let Some(at) = rest.find(&selector) {
        let after = at + selector.len();
        // Only the selector itself, not `.ColorScheme-TextSomething`.
        let next = rest[after..].chars().next();
        if next.is_some_and(|c| c.is_ascii_alphanumeric() || c == '-') {
            out.push_str(&rest[..after]);
            rest = &rest[after..];
            continue;
        }
        let Some((value_start, value_end)) = colour_value(&rest[after..]) else {
            out.push_str(&rest[..after]);
            rest = &rest[after..];
            continue;
        };
        out.push_str(&rest[..after + value_start]);
        out.push_str(colour);
        rest = &rest[after + value_end..];
    }
    out.push_str(rest);
    out
}

/// The byte range of the `color:` value in the rule body that `css` starts
/// with (`{ color:#232629; }`), when the rule has one.
fn colour_value(css: &str) -> Option<(usize, usize)> {
    let open = css.find('{')?;
    let close = open + css[open..].find('}')?;
    let body = &css[open..close];
    let key = body.find("color")?;
    let colon = key + body[key..].find(':')? + 1;
    let start = colon + body[colon..].len() - body[colon..].trim_start().len();
    let end = body[start..]
        .find(|c: char| c == ';' || c.is_whitespace())
        .map_or(body.len(), |n| start + n);
    Some((open + start, open + end))
}

#[cfg(test)]
mod tests {
    use super::recolour;

    const LIGHT: &str = r#"<svg><style type="text/css" id="current-color-scheme">
      .ColorScheme-Text {
        color:#232629;
      }
      .ColorScheme-Highlight { color:#3daee9; }
      .ColorScheme-Background{color:#eff0f1;}
      </style><path class="ColorScheme-Text"/></svg>"#;

    #[test]
    fn text_and_background_turn_dark_and_the_rest_stay() {
        let dark = recolour(LIGHT).unwrap();
        assert!(dark.contains("color:#fcfcfc;"), "{dark}");
        assert!(dark.contains("color:#2a2e32;"), "{dark}");
        assert!(dark.contains("color:#3daee9;"), "{dark}");
        assert!(!dark.contains("#232629"));
        assert!(dark.contains(r#"class="ColorScheme-Text""#));
    }

    #[test]
    fn full_colour_icons_have_no_dark_variant() {
        assert_eq!(recolour(r##"<svg><path fill="#ff0000"/></svg>"##), None);
    }
}
