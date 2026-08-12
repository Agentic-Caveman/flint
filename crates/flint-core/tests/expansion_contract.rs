use flint_core::{expand_word, ErrorCode, ExpansionContext, Span, Word};
use std::collections::BTreeMap;

fn word(raw: &str) -> Word {
    Word {
        raw: raw.into(),
        span: Span {
            start: 0,
            end: raw.len(),
        },
    }
}

#[test]
fn deterministic_expansion_forms() {
    let vars = BTreeMap::from([(String::from("NAME"), String::from("hello world"))]);
    let context = ExpansionContext {
        variables: &vars,
        home: Some("/home/flint"),
    };
    assert_eq!(
        expand_word(&word("$NAME"), &context).unwrap().fields,
        vec!["hello".to_string(), "world".to_string()]
    );
    assert_eq!(
        expand_word(&word("\"$NAME\""), &context).unwrap().fields,
        vec!["hello world".to_string()]
    );
    assert_eq!(
        expand_word(&word("${MISSING:-fallback}"), &context)
            .unwrap()
            .fields,
        vec!["fallback".to_string()]
    );
    assert_eq!(
        expand_word(&word("~/*.rs"), &context).unwrap().fields,
        vec!["/home/flint/*.rs".to_string()]
    );
    assert!(expand_word(&word("*.rs"), &context).unwrap().requests_glob);
    assert_eq!(
        expand_word(&word("$((2 + 3 * 4))"), &context)
            .unwrap()
            .fields,
        vec!["14".to_string()]
    );
}

#[test]
fn backslashes_only_escape_language_metacharacters() {
    let vars = BTreeMap::new();
    let context = ExpansionContext {
        variables: &vars,
        home: None,
    };
    let cases = [
        (r"E:\flint_fixture\README.md", r"E:\flint_fixture\README.md"),
        (r"E:\", r"E:\"),
        (r"path\ with\ spaces", "path with spaces"),
        (r#""C:\src\main.rs""#, r"C:\src\main.rs"),
        (
            r#""quote:\" slash:\\ dollar:\$ tick:\` unknown:\q""#,
            "quote:\" slash:\\ dollar:$ tick:` unknown:\\q",
        ),
    ];

    for (raw, expected) in cases {
        assert_eq!(
            expand_word(&word(raw), &context).unwrap().fields,
            vec![expected.to_string()],
            "input: {raw}"
        );
    }
}

#[test]
fn expansion_errors_are_typed() {
    let vars = BTreeMap::new();
    let context = ExpansionContext {
        variables: &vars,
        home: None,
    };
    assert_eq!(
        expand_word(&word("$((1/0))"), &context).unwrap_err().code,
        ErrorCode::ArithmeticError
    );
    assert_eq!(
        expand_word(&word("$((9223372036854775807+1))"), &context)
            .unwrap_err()
            .code,
        ErrorCode::ArithmeticError
    );
}
