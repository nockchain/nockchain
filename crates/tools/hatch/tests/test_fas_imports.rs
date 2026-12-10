use std::sync::Arc;

use chumsky::Parser;
use hatch::ast::hoon::{Hoon, NounExpr};
use hatch::native_parser;
use hatch::utils::{string_to_atom, LineMap};

#[test]
fn parses_plus_import_prefix() {
    let src = "/+  dbug\n42\n";
    let linemap = Arc::new(LineMap::new(src));
    let parsed = native_parser(vec!["test".to_string()], true, linemap)
        .parse(src)
        .into_result();

    assert!(
        parsed.is_ok(),
        "expected /+ import form to parse, got: {parsed:?}"
    );
}

#[test]
fn parses_multiline_and_repeated_imports() {
    let src = "/+  dbug,\n  helper\n/+  util\n42\n";
    let linemap = Arc::new(LineMap::new(src));
    let parsed = native_parser(vec!["test".to_string()], true, linemap)
        .parse(src)
        .into_result();

    assert!(
        parsed.is_ok(),
        "expected multiline /+ imports to parse, got: {parsed:?}"
    );
}

#[test]
fn bare_raw_rune_interpolates_source_path() {
    for src in ["/=\n", "/+  dbug\n/=\n"] {
        let linemap = Arc::new(LineMap::new(src));
        let parsed = native_parser(
            vec!["app".to_string(), "entry.hoon".to_string()],
            false,
            linemap,
        )
        .parse(src)
        .into_result()
        .expect("standalone source path");

        let app = NounExpr::ParsedAtom(string_to_atom("app".to_string()));
        let path = Hoon::ColSig(vec![Hoon::Sand("ta".to_string(), app)]);
        assert_eq!(parsed, Hoon::TisSig(vec![path]), "{src:?}");
    }
}
