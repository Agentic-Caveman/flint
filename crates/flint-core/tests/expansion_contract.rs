use flint_core::{expand_word, ErrorCode, ExpansionContext, ExpansionStatus, Span, SubstitutionResult, Word};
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
        expand_word(&word("$NAME"), &context, &[], &mut ExpansionStatus { current: 0, last_substitution: None }).unwrap().fields,
        vec!["hello".to_string(), "world".to_string()]
    );
    assert_eq!(
        expand_word(&word("\"$NAME\""), &context, &[], &mut ExpansionStatus { current: 0, last_substitution: None }).unwrap().fields,
        vec!["hello world".to_string()]
    );
    assert_eq!(
        expand_word(&word("${MISSING:-fallback}"), &context, &[], &mut ExpansionStatus { current: 0, last_substitution: None })
            .unwrap()
            .fields,
        vec!["fallback".to_string()]
    );
    assert_eq!(
        expand_word(&word("~/*.rs"), &context, &[], &mut ExpansionStatus { current: 0, last_substitution: None }).unwrap().fields,
        vec!["/home/flint/*.rs".to_string()]
    );
    assert!(expand_word(&word("*.rs"), &context, &[], &mut ExpansionStatus { current: 0, last_substitution: None }).unwrap().requests_glob);
    assert_eq!(
        expand_word(&word("$((2 + 3 * 4))"), &context, &[], &mut ExpansionStatus { current: 0, last_substitution: None })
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
            expand_word(&word(raw), &context, &[], &mut ExpansionStatus { current: 0, last_substitution: None }).unwrap().fields,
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
        expand_word(&word("$((1/0))"), &context, &[], &mut ExpansionStatus { current: 0, last_substitution: None }).unwrap_err().code,
        ErrorCode::ArithmeticError
    );
    assert_eq!(
        expand_word(&word("$((9223372036854775807+1))"), &context, &[], &mut ExpansionStatus { current: 0, last_substitution: None })
            .unwrap_err()
            .code,
        ErrorCode::ArithmeticError
    );
}

fn spliced(substitutions: &[&str]) -> Vec<SubstitutionResult> {
    substitutions
        .iter()
        .map(|stdout| SubstitutionResult {
            stdout: stdout.to_string(),
            status: 0,
        })
        .collect()
}

#[test]
fn command_substitution_output_is_spliced_with_bash_quoting_semantics() {
    let vars = BTreeMap::new();
    let context = ExpansionContext {
        variables: &vars,
        home: None,
    };
    // Unquoted output is field-split and glob-marked.
    let expanded = expand_word(&word("$(printf 'a b')"), &context, &spliced(&["a b\n"]), &mut ExpansionStatus { current: 0, last_substitution: None }).unwrap();
    assert_eq!(expanded.fields, vec!["a", "b"]);
    assert!(expanded.requests_glob);
    // Quoted output stays one field, newlines intact after trailing trim.
    let expanded = expand_word(
        &word("\"$(printf 'a b')\""),
        &context,
        &spliced(&["a b\n"]),
        &mut ExpansionStatus { current: 0, last_substitution: None },
    )
    .unwrap();
    assert_eq!(expanded.fields, vec!["a b"]);
    assert!(!expanded.requests_glob);
    // Joined into an ordinary word.
    let expanded = expand_word(
        &word("pre$(printf mid)post"),
        &context,
        &spliced(&["mid\n"]),
        &mut ExpansionStatus { current: 0, last_substitution: None },
    )
    .unwrap();
    assert_eq!(expanded.fields, vec!["premidpost"]);
    // ALL trailing newlines are stripped, matching bash.
    let expanded = expand_word(
        &word("[$(printf 'x\n\n\n')]"),
        &context,
        &spliced(&["x\n\n\n"]),
        &mut ExpansionStatus { current: 0, last_substitution: None },
    )
    .unwrap();
    assert_eq!(expanded.fields, vec!["[x]"]);
    // Empty output: quoted yields one empty field, unquoted yields one empty
    // field too (the word survives, as `echo $(printf '')` needs).
    let expanded = expand_word(&word("\"$(printf '')\""), &context, &spliced(&[""]), &mut ExpansionStatus { current: 0, last_substitution: None }).unwrap();
    assert_eq!(expanded.fields, vec![""]);
    let expanded = expand_word(&word("$(printf '')"), &context, &spliced(&[""]), &mut ExpansionStatus { current: 0, last_substitution: None }).unwrap();
    assert_eq!(expanded.fields, vec![""]);
    // Two substitutions splice in scan order.
    let expanded = expand_word(
        &word("$(printf a)$(printf b)"),
        &context,
        &spliced(&["a\n", "b\n"]),
        &mut ExpansionStatus { current: 0, last_substitution: None },
    )
    .unwrap();
    assert_eq!(expanded.fields, vec!["ab"]);
}

#[test]
fn single_quotes_suppress_every_expansion_including_substitution() {
    let vars = BTreeMap::from([(String::from("NAME"), String::from("val"))]);
    let context = ExpansionContext {
        variables: &vars,
        home: None,
    };
    assert_eq!(
        expand_word(&word("'$NAME'"), &context, &[], &mut ExpansionStatus { current: 0, last_substitution: None }).unwrap().fields,
        vec!["$NAME"]
    );
    assert_eq!(
        expand_word(&word("'$(printf x)'"), &context, &[], &mut ExpansionStatus { current: 0, last_substitution: None })
            .unwrap()
            .fields,
        vec!["$(printf x)"]
    );
    // Escaped dollars stay literal, quoted or not.
    assert_eq!(
        expand_word(&word(r"\$(printf x)"), &context, &[], &mut ExpansionStatus { current: 0, last_substitution: None })
            .unwrap()
            .fields,
        vec!["$(printf x)"]
    );
    assert_eq!(
        expand_word(&word(r#""\$(printf x)""#), &context, &[], &mut ExpansionStatus { current: 0, last_substitution: None })
            .unwrap()
            .fields,
        vec!["$(printf x)"]
    );
}

#[test]
fn command_substitution_scanner_extracts_balanced_bodies_in_order() {
    use flint_core::command_substitutions;
    assert_eq!(
        command_substitutions("$(printf x)").unwrap(),
        vec!["printf x"]
    );
    assert_eq!(
        command_substitutions("pre$(echo a)b$(echo c)").unwrap(),
        vec!["echo a", "echo c"]
    );
    // Nested substitution stays INSIDE one body.
    assert_eq!(
        command_substitutions("$(echo $(printf deep))").unwrap(),
        vec!["echo $(printf deep)"]
    );
    // Inner quotes, pipes, and separators stay inside one body.
    assert_eq!(
        command_substitutions("$(printf 'a b' | tr a z && echo done)").unwrap(),
        vec!["printf 'a b' | tr a z && echo done"]
    );
    // Arithmetic is not a substitution.
    assert_eq!(command_substitutions("$((1+2))").unwrap(), Vec::<String>::new());
    // Single quotes suppress; double quotes carry; escapes defeat.
    assert_eq!(command_substitutions("'$(x)'").unwrap(), Vec::<String>::new());
    assert_eq!(command_substitutions(r"\$(x)").unwrap(), Vec::<String>::new());
    assert_eq!(command_substitutions("\"$(x)\"").unwrap(), vec!["x"]);
    // Unclosed substitution refuses honestly.
    let error = command_substitutions("$(printf x").unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidExpansion);
}

#[test]
fn unclosed_substitution_refuses_rather_than_truncating() {
    let vars = BTreeMap::new();
    let context = ExpansionContext {
        variables: &vars,
        home: None,
    };
    let error = expand_word(&word("$(printf x"), &context, &[], &mut ExpansionStatus { current: 0, last_substitution: None }).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidExpansion);
    // A substitution found in the word with no executed output is refused —
    // never silently expanded to empty text.
    let error = expand_word(&word("$(printf x)"), &context, &[], &mut ExpansionStatus { current: 0, last_substitution: None }).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidExpansion);
}

#[test]
fn status_flows_through_expansion_like_bash() {
    let vars = BTreeMap::new();
    let context = ExpansionContext {
        variables: &vars,
        home: None,
    };
    // `$?` reads the status the command was seeded with.
    let mut status = ExpansionStatus { current: 7, last_substitution: None };
    assert_eq!(
        expand_word(&word("$?"), &context, &[], &mut status)
            .unwrap()
            .fields,
        vec!["7"]
    );
    // A substitution updates the status AT SPLICE TIME: `$?` later in the
    // same word sees the substitution's exit status, `$?` in the prefix
    // would have seen the old one.
    let mut status = ExpansionStatus { current: 1, last_substitution: None };
    let expanded = expand_word(
        &word("$(printf a)$?"),
        &context,
        &[SubstitutionResult {
            stdout: "a\n".into(),
            status: 0,
        }],
        &mut status,
    )
    .unwrap();
    assert_eq!(expanded.fields, vec!["a0"]);
}

#[test]
fn braced_special_parameters_route_like_bare_ones() {
    let vars = BTreeMap::new();
    let context = ExpansionContext {
        variables: &vars,
        home: None,
    };
    let mut status = ExpansionStatus { current: 3, last_substitution: None };
    assert_eq!(
        expand_word(&word("${?}"), &context, &[], &mut status)
            .unwrap()
            .fields,
        vec!["3"]
    );
    assert_eq!(
        expand_word(&word("${1}"), &context, &[], &mut status)
            .unwrap()
            .fields,
        vec![""]
    );
    // Braced unmodelled forms refuse with the same honesty as bare ones.
    let error = expand_word(&word("${0}"), &context, &[], &mut status).unwrap_err();
    assert_eq!(error.code, ErrorCode::UnsupportedConstruct);
}
