use flint_core::{check, parse, ErrorCode, RedirectionKind};

#[test]
fn foundation_language_contract() {
    let empty = parse("").unwrap();
    assert!(empty.lists.is_empty());
    let script =
        parse("echo 'hello world' | cat && printf ok; echo E:\\src\\main.rs\n# comment\ntrue")
            .unwrap();
    assert_eq!(script.lists.len(), 3);
    assert_eq!(script.id, 1);
    assert!(
        script.lists[0].first.commands[0].span.start < script.lists[0].first.commands[1].span.end
    );
    assert_eq!(
        script.lists[0].first.commands[0].words[1].raw,
        "'hello world'"
    );
    assert_eq!(script.lists[0].first.commands[0].id, 4);
    let redirs = parse("cat 2>&1 >out >>log <input").unwrap().lists[0]
        .first
        .commands[0]
        .redirections
        .clone();
    assert_eq!(redirs.len(), 4);
    assert_eq!(redirs[0].kind, RedirectionKind::DuplicateOutput);
    assert_eq!(redirs[0].fd, Some(2));
    assert_eq!(redirs[1].kind, RedirectionKind::Write);
    assert_eq!(redirs[2].kind, RedirectionKind::Append);
    assert_eq!(redirs[3].kind, RedirectionKind::Read);
}

#[test]
fn unquoted_windows_path_may_end_in_a_backslash() {
    let script = parse(r"cat E:\").expect("a trailing native separator is literal");
    assert_eq!(
        script.lists[0].first.commands[0].words[1].raw,
        r"E:\"
    );
}

#[test]
fn foundation_rejects_unsupported_constructs() {
    for script in [
        "if true; then echo x; fi",
        "echo x &",
        "! echo x",
        // Backticks have no execution path here; the `$(...)` spelling is the
        // supported form of command substitution.
        "echo `pwd`",
        // An unclosed substitution must refuse, never truncate.
        "echo $(printf x",
    ] {
        let error = check(script).unwrap_err();
        assert!(matches!(
            error.code,
            ErrorCode::UnsupportedConstruct | ErrorCode::ParseError
        ));
    }
    // Command substitution IS foundation language now, suppressed or escaped
    // or live.
    assert!(check("echo '$(pwd)' \"\\$(pwd)\"").is_ok());
    assert!(check("echo $(pwd)").is_ok());
    assert!(check("echo $(printf 'a b' | sort)").is_ok());
    assert!(check("echo $(true && printf ok)").is_ok());
    assert!(check("echo \"pre$(printf mid)post\"").is_ok());
}
