use chumsky::prelude::*;

use crate::ast::hoon::*;
use crate::utils::*;

/// One `/-`, `/+` or `/#` clause item (hoonc's `$taut`): `*name` imports
/// without a face, `face=name` renames, and a bare `name` is its own face.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportTaut {
    pub face: Option<String>,
    pub name: String,
}

/// One `/`-directive of a file's import header, as hoonc's `+pile-rule`
/// reads it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImportDirective {
    /// `/?  138`: a kelvin pin, which hoonc parses and ignores.
    Kelvin,
    /// `/-  *a, b, c=d`
    Sur(Vec<ImportTaut>),
    /// `/+  *a, b, c=d`
    Lib(Vec<ImportTaut>),
    /// `/=  face  /path` or `/=  *  /path`
    Raw {
        face: Option<String>,
        path: Vec<String>,
    },
    /// `/*  face  %mark  /path/ext`
    Bar {
        face: String,
        mark: String,
        path: Vec<String>,
    },
    /// `/#  *a, b, c=d`
    Dat(Vec<ImportTaut>),
}

/// A file's leading import directives and the byte offset where its body
/// starts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportHeader {
    pub directives: Vec<ImportDirective>,
    pub body_start: usize,
}

/// hoonc's `stap`: `/`-separated `urs` segments whose last one is non-empty.
fn import_path<'src>() -> impl Parser<'src, &'src str, Vec<String>, Err<'src>> {
    let segment = any()
        .filter(|c: &char| matches!(c, '0'..='9' | 'a'..='z' | '-' | '.' | '~' | '_'))
        .repeated()
        .collect::<String>();
    just('/')
        .ignore_then(
            segment
                .separated_by(just('/'))
                .at_least(1)
                .collect::<Vec<_>>(),
        )
        .try_map(|path: Vec<String>, span| {
            if path.last().is_some_and(|last| !last.is_empty()) {
                Ok(path)
            } else {
                Err(Rich::custom(span, "import path must not end in '/'"))
            }
        })
}

/// hoonc's `taut-rule` items separated by `;~(plug com gaw)`.
fn import_tauts<'src>() -> impl Parser<'src, &'src str, Vec<ImportTaut>, Err<'src>> {
    let taut = choice((
        just('*')
            .ignore_then(symbol())
            .map(|name| ImportTaut { face: None, name }),
        symbol()
            .then_ignore(just('='))
            .then(symbol())
            .map(|(face, name)| ImportTaut {
                face: Some(face),
                name,
            }),
        symbol().map(|name| ImportTaut {
            face: Some(name.clone()),
            name,
        }),
    ));
    taut.separated_by(just(',').then(gaw()))
        .at_least(1)
        .collect::<Vec<_>>()
}

/// One import directive, including the required `gap` on either side of
/// its arguments. Gaps and the `gaw` after commas can span lines and comments.
fn import_directive<'src>(
    rune: &'static str,
    args: impl Parser<'src, &'src str, ImportDirective, Err<'src>>,
) -> impl Parser<'src, &'src str, ImportDirective, Err<'src>> {
    just(rune)
        .ignore_then(gap())
        .ignore_then(args)
        .then_ignore(gap())
        .labelled("Import Directive")
}

/// +pile-rule allows one initial kelvin pin, then a run of each import kind
/// in order. Each run may be empty, but it cannot resume after a later kind.
fn ordered_imports<'src>() -> impl Parser<'src, &'src str, Vec<ImportDirective>, Err<'src>> {
    // +dem is decimal digits separated by +gon: either nothing or `\`, an
    // optional gap, and `/`. The pin's value is unused.
    let continuation = just('\\')
        .ignore_then(gap().or_not())
        .then_ignore(just('/'));
    let kelvin = import_directive(
        "/?",
        text::digits(10)
            .separated_by(continuation)
            .at_least(1)
            .to(ImportDirective::Kelvin),
    );
    let sur = import_directive("/-", import_tauts().map(ImportDirective::Sur));
    let lib = import_directive("/+", import_tauts().map(ImportDirective::Lib));
    let raw = import_directive(
        "/=",
        just('*')
            .to(None)
            .or(symbol().map(Some))
            .then_ignore(gap())
            .then(import_path())
            .map(|(face, path)| ImportDirective::Raw { face, path }),
    );
    let bar = import_directive(
        "/*",
        symbol()
            .then_ignore(gap())
            .then(just('%').ignore_then(symbol()))
            .then_ignore(gap())
            .then(import_path())
            .map(|((face, mark), path)| ImportDirective::Bar { face, mark, path }),
    );
    let dat = import_directive("/#", import_tauts().map(ImportDirective::Dat));

    let push = |mut directives: Vec<ImportDirective>, directive| {
        directives.push(directive);
        directives
    };
    kelvin
        .or_not()
        .map(|kelvin| kelvin.into_iter().collect())
        .foldl(sur.repeated(), push)
        .foldl(lib.repeated(), push)
        .foldl(raw.repeated(), push)
        .foldl(bar.repeated(), push)
        .foldl(dat.repeated(), push)
}

/// Read the import header that opens `source`: leading whitespace and
/// comments, then the ordered import groups. The body starts after the last
/// directive's `gap`. A malformed or misplaced directive ends the header.
pub fn parse_import_header(source: &str) -> ImportHeader {
    gap()
        .or_not()
        .ignore_then(ordered_imports())
        .map_with(|directives, e| ImportHeader {
            directives,
            body_start: e.span().end,
        })
        .lazy()
        .parse(source)
        .into_output()
        .expect("an import header allows zero directives")
}

/// Match at least one complete import directive at the current position.
/// A bare `/=` is a Hoon path expression, not an import prefix.
pub fn nonempty_import_prefix<'src>() -> impl Parser<'src, &'src str, SimpleSpan, Err<'src>> {
    ordered_imports()
        .to_span()
        .filter(|span| span.start < span.end)
}

/// Byte offset of the body when at least one import directive was consumed.
/// With no import header, leave existing file-leading spot rules alone.
pub(crate) fn import_body_start(source: &str) -> usize {
    gap()
        .or_not()
        .ignore_then(nonempty_import_prefix())
        .lazy()
        .parse(source)
        .into_output()
        .map_or(0, |span| span.end)
}

pub fn fastis<'src>(
    hoon: impl ParserExt<'src, Hoon>,
    hoon_wide: impl ParserExt<'src, Hoon>,
) -> impl Parser<'src, &'src str, Hoon, Err<'src>> {
    gap()
        .ignore_then(hoon.clone())
        .ignore_then(gap())
        .ignore_then(hoon_wide.clone())
        .ignore_then(gap())
        .ignore_then(hoon.clone())
}

pub fn fastar<'src>(
    hoon: impl ParserExt<'src, Hoon>,
    hoon_wide: impl ParserExt<'src, Hoon>,
) -> impl Parser<'src, &'src str, Hoon, Err<'src>> {
    gap()
        .ignore_then(hoon_wide.clone())
        .ignore_then(gap())
        .ignore_then(hoon_wide.clone())
        .ignore_then(gap())
        .ignore_then(hoon_wide.clone())
        .ignore_then(gap())
        .ignore_then(hoon.clone())
}

pub fn fashax<'src>(
    hoon: impl ParserExt<'src, Hoon>,
    hoon_wide: impl ParserExt<'src, Hoon>,
) -> impl Parser<'src, &'src str, Hoon, Err<'src>> {
    gap()
        .ignore_then(hoon_wide.clone())
        .ignore_then(gap())
        .ignore_then(hoon.clone())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use chumsky::Parser;

    use super::*;

    fn lib(face: Option<&str>, name: &str) -> ImportTaut {
        ImportTaut {
            face: face.map(str::to_string),
            name: name.to_string(),
        }
    }

    fn path(segments: &[&str]) -> Vec<String> {
        segments.iter().map(|segment| segment.to_string()).collect()
    }

    #[test]
    fn import_header_reads_pile_rule_directives() {
        let src = concat!(
            "::  leading comment\n", "\n", "/?  138\n", "/-  *types, t=things\n",
            "/+  *alpha,  ::  a comment inside the list\n", "    beta,\n", "gamma\n",
            "::  a comment between directives\n", "/=  *  /common/wrapper\n",
            "  /=  w  /common/wrapper\n", "/*  blob  %jam  /dat/blob/jam\n", "/#  konst\n", "::\n",
            "|%  --\n",
        );
        let header = parse_import_header(src);

        assert_eq!(
            header.directives,
            vec![
                ImportDirective::Kelvin,
                ImportDirective::Sur(vec![lib(None, "types"), lib(Some("t"), "things")]),
                ImportDirective::Lib(vec![
                    lib(None, "alpha"),
                    lib(Some("beta"), "beta"),
                    lib(Some("gamma"), "gamma"),
                ]),
                ImportDirective::Raw {
                    face: None,
                    path: path(&["common", "wrapper"]),
                },
                ImportDirective::Raw {
                    face: Some("w".to_string()),
                    path: path(&["common", "wrapper"]),
                },
                ImportDirective::Bar {
                    face: "blob".to_string(),
                    mark: "jam".to_string(),
                    path: path(&["dat", "blob", "jam"]),
                },
                ImportDirective::Dat(vec![lib(Some("konst"), "konst")]),
            ]
        );
        assert_eq!(&src[header.body_start..], "|%  --\n");
    }

    #[test]
    fn import_header_stops_before_a_malformed_directive() {
        // hoonc's `gap` is two spaces, a newline or a comment, so a single
        // space after the rune is a syntax error, as is a `/=` without a path.
        for (src, rest) in [
            ("/+ alpha\n|%  --\n", "/+ alpha\n|%  --\n"),
            ("/+  alpha[1 2]\n", "/+  alpha[1 2]\n"),
            ("/?  13\\ /8\n7\n", "/?  13\\ /8\n7\n"),
            (
                "/+  alpha\n/=  onlyface\n|%  --\n", "/=  onlyface\n|%  --\n",
            ),
        ] {
            let header = parse_import_header(src);
            assert_eq!(&src[header.body_start..], rest, "{src:?}");
        }
    }

    #[test]
    fn kelvin_pin_allows_decimal_digit_continuations() {
        for src in ["/?  13\\/8\n7\n", "/?  13\\\n    /8\n7\n"] {
            let header = parse_import_header(src);
            assert_eq!(header.directives, [ImportDirective::Kelvin], "{src:?}");
            assert_eq!(&src[header.body_start..], "7\n", "{src:?}");
        }
    }

    #[test]
    fn body_rejects_late_imports_and_gapless_headers() {
        for src in ["/+  alpha  7\n/+  beta\n8\n", "=+  7\n/+  beta\n8\n", "/+  alpha[1 2]\n"] {
            for dbug in [false, true] {
                let parser = crate::native_parser(
                    vec!["entry.hoon".to_string()],
                    dbug,
                    Arc::new(LineMap::new(src)),
                );
                assert!(parser.parse(src).into_result().is_err(), "{src:?}");
            }
        }
    }

    #[test]
    fn rejects_surplus_kelvin_and_out_of_order_imports() {
        for (src, remainder) in [
            ("/?  138\n/?  137\n7\n", "/?  137\n7\n"),
            ("/+  helper\n/?  138\n7\n", "/?  138\n7\n"),
            ("/+  helper\n/-  types\n7\n", "/-  types\n7\n"),
            (
                "/#  konst\n/=  *  /lib/helper\n7\n", "/=  *  /lib/helper\n7\n",
            ),
        ] {
            let header = parse_import_header(src);
            assert_eq!(&src[header.body_start..], remainder, "{src:?}");

            let parser = crate::native_parser(Vec::new(), false, Arc::new(LineMap::new(src)));
            assert!(parser.parse(src).into_result().is_err(), "{src:?}");
        }
    }

    #[test]
    fn import_header_is_empty_without_directives() {
        let src = "::  just a comment\n|%  --\n";
        let header = parse_import_header(src);
        assert!(header.directives.is_empty());
        assert_eq!(&src[header.body_start..], "|%  --\n");
    }

    /// hoonc's `+pile-rule` strips the whole import header before `++vest`
    /// parses the body, so the body carries exactly one `%dbug` and it starts
    /// at the body, whichever import runes open the file.
    #[test]
    fn body_spot_starts_after_every_import_header_form() {
        for header in [
            "/-  *types\n", "/+  *alpha\n", "/+  alpha, b=beta\n", "/=  *  /lib/alpha\n",
            "/*  blob  %jam  /dat/blob/jam\n", "/#  konst\n", "/?  138\n/+  *alpha\n",
            "::  file comment\n::\n/+  *alpha\n", "/+  *alpha\n::  comment\n/+  *beta\n",
            "/+  *alpha\n\n/+  *beta\n", "/+  *alpha,  ::  first\n    *beta\n",
            "/+  *alpha,\n*beta\n", "/-  *types\n  /+  *alpha\n",
            "/+  *alpha,\n*beta  ::    café; still part of the header\n", "/?  13\\/8\n",
        ] {
            let src = format!("{header}alpha-val\n");
            let body_line = header.lines().count() as u64 + 1;
            let linemap = Arc::new(LineMap::new(&src));
            let parsed = crate::native_parser(
                vec!["app".to_string(), "entry.hoon".to_string()],
                true,
                linemap,
            )
            .parse(src.as_str())
            .into_result()
            .unwrap_or_else(|errors| panic!("{header:?} failed to parse: {errors:?}"));

            let Hoon::TisSig(items) = parsed else {
                panic!("{header:?}: expected a top-level TisSig");
            };
            let [Hoon::Dbug(spot, inner)] = items.as_slice() else {
                panic!("{header:?}: expected one spotted body, got {items:?}");
            };
            assert_eq!(spot.q.p, (body_line, 1), "{header:?}: body spot start");
            assert!(
                !matches!(**inner, Hoon::Dbug(..)),
                "{header:?}: the import header added a second %dbug"
            );
        }
    }
}
