use flint_core::ErrorCode;
use flint_runtime::{
    ExecutionLimits, ExecutionOutcome, ExecutionRequest, LocalHost, LocalHostOptions,
};
use std::collections::BTreeMap;
use std::path::Path;

fn request(script: &str, cwd: &Path, state: &Path) -> ExecutionRequest {
    ExecutionRequest {
        script: script.into(),
        cwd: cwd.into(),
        state_root: state.into(),
        environment: BTreeMap::new(),
        limits: ExecutionLimits::default(),
        correlation: BTreeMap::new(),
    }
}

async fn open(workspace: &Path, state: &Path) -> LocalHost {
    LocalHost::open(LocalHostOptions {
        workspace_root: workspace.into(),
        state_root: state.into(),
        noninteractive: true,
    })
    .await
    .unwrap()
}

async fn run(host: &LocalHost, script: &str, workspace: &Path, state: &Path) -> Vec<u8> {
    let result = host
        .runtime()
        .execute(request(script, workspace, state))
        .await
        .unwrap();
    assert_eq!(result.outcome, ExecutionOutcome::Completed, "{script}");
    assert_eq!(result.shell_exit_code, Some(0), "{script}");
    result.stdout.retained
}

#[tokio::test]
async fn builtin_options_and_pipeline_semantics_are_executable() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join("a.txt"), "3\n1\n1\n2\n").unwrap();
    std::fs::write(
        workspace.path().join("words.txt"),
        "Flint runtime\nflint agent\n",
    )
    .unwrap();
    std::fs::write(workspace.path().join(".hidden"), "hidden").unwrap();
    std::fs::create_dir(workspace.path().join("dir")).unwrap();
    std::fs::write(workspace.path().join("dir/nested.txt"), "Flint nested\n").unwrap();
    let host = open(workspace.path(), state.path()).await;

    assert_eq!(
        run(
            &host,
            "printf '%s %d %c %%\\n' Flint 7 rock",
            workspace.path(),
            state.path()
        )
        .await,
        b"Flint 7 r %\n"
    );
    assert_eq!(
        run(&host, "echo -n Flint", workspace.path(), state.path()).await,
        b"Flint"
    );
    assert_eq!(
        run(
            &host,
            "cat a.txt | head -n 2 | tail -c 2",
            workspace.path(),
            state.path()
        )
        .await,
        b"1\n"
    );
    assert_eq!(
        run(
            &host,
            "cat a.txt | sort -n -r -u",
            workspace.path(),
            state.path()
        )
        .await,
        b"3\n2\n1\n"
    );
    assert_eq!(
        run(&host, "cat a.txt | uniq -c", workspace.path(), state.path()).await,
        b"      1 3\n      2 1\n      1 2\n"
    );
    assert_eq!(
        run(
            &host,
            "cat words.txt | grep -n -i -F Flint",
            workspace.path(),
            state.path()
        )
        .await,
        b"1:Flint runtime\n2:flint agent\n"
    );
    // C54: CD's observed recursive set (T01/T02, batch-2 receipt) shows
    // per-file `operand/relative` prefixes in sorted walk order, replacing
    // the flattened prefix-less stream this case used to pin.
    assert_eq!(
        run(
            &host,
            "grep -r -E 'Flint|agent' dir",
            workspace.path(),
            state.path()
        )
        .await,
        b"dir/nested.txt:Flint nested\n"
    );
    assert_eq!(
        run(
            &host,
            "grep -v runtime words.txt",
            workspace.path(),
            state.path()
        )
        .await,
        b"flint agent\n"
    );
    assert_eq!(
        run(
            &host,
            "printf 'b\\0a\\0' | xargs -0 -n 1 echo",
            workspace.path(),
            state.path()
        )
        .await,
        b"b\na\n"
    );
    assert_eq!(
        run(
            &host,
            "find . -name '*.txt' -type f -maxdepth 1",
            workspace.path(),
            state.path()
        )
        .await,
        b"./a.txt\n./words.txt\n"
    );
    assert_eq!(
        run(
            &host,
            "test 7 -ge 7 && test Flint != flint && true",
            workspace.path(),
            state.path()
        )
        .await,
        b""
    );
    assert!(
        String::from_utf8(run(&host, "sha256sum a.txt", workspace.path(), state.path()).await)
            .unwrap()
            .ends_with("  a.txt\n")
    );
    // C35: Code Dweller pads each field to the byte count's digit width.
    // words.txt is 26 bytes, so the width is 2. CD pins this directly with
    // " 2  3 14 w1.txt" (14 bytes) and "  1   1 wbig.txt" (3 digits).
    assert_eq!(
        run(
            &host,
            "wc -l -w -c words.txt",
            workspace.path(),
            state.path()
        )
        .await,
        b" 2  4 26 words.txt\n"
    );
}

// C31: `cp -r` executes recursively (only cp accepts -r) and the typed
// refusals below cover `test`/`cp` option shapes; the C31 ST -> CD lane
// verified these forms and effects converge with no standalone change.
#[tokio::test]
async fn filesystem_options_cwd_isolation_redirection_and_null_are_executable() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let host = open(workspace.path(), state.path()).await;

    run(
        &host,
        "mkdir -p one/two; touch one/two/file; cp -r one copy; mv copy moved",
        workspace.path(),
        state.path(),
    )
    .await;
    assert!(workspace.path().join("moved/two/file").is_file());
    run(&host, "echo Flint > value.txt; echo runtime >> value.txt; cat /dev/null; rm -rf moved; rm -f absent", workspace.path(), state.path()).await;
    assert_eq!(
        std::fs::read(workspace.path().join("value.txt")).unwrap(),
        b"Flint\nruntime\n"
    );
    assert!(!workspace.path().join("moved").exists());

    let output = run(
        &host,
        "mkdir child; cd child | pwd; pwd",
        workspace.path(),
        state.path(),
    )
    .await;
    let root = format!(
        "{}\n{}\n",
        workspace.path().display(),
        workspace.path().display()
    );
    assert_eq!(output, root.as_bytes());

    let listing = run(&host, "ls -a1", workspace.path(), state.path()).await;
    let listing = String::from_utf8(listing).unwrap();
    assert!(listing.contains("value.txt\n"));
}

#[tokio::test]
async fn every_unlisted_option_is_typed_before_command_execution() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let host = open(workspace.path(), state.path()).await;
    // C34-C36: Code Dweller types an unknown option on the owned text
    // utilities as `unsupported_construct`, not `unsupported_option`, and pins
    // the construct string ("head flag --frobnicate (supported: ...)",
    // c34_head_unknown_flag). Tail shares the same count parser. The
    // C36 sort and uniq flag cases pin their respective refusal messages.
    // These are still rejected before execution with no side effects; only the
    // error class differs from the sweep below. C38: `ls` joins them on
    // executed evidence -- CD observed ref-c38-06 (ls -R) as
    // unsupported_construct with the supported-list message, so an unlisted
    // ls flag is a construct refusal, not generic option typing.
    let construct_cases = [
        "head --bad",
        "tail --bad",
        "wc --bad",
        "sort --bad",
        "uniq --bad",
        "ls --bad",
        "test --bad",
    ];
    let cases = [
        "printf %q value",
        "cat --bad",
        "mkdir --bad",
        "rm --bad",
        "cp --bad",
        "mv --bad",
        "touch --bad",
        "xargs --bad echo",
        "sha256sum --bad",
        "fetch --bad",
        "tar --bad archive",
        "zip --bad path",
        "unzip --bad",
    ];

    // C27 / D-13, D-14: `pwd` and `cd` are the reference's exceptions to the
    // option sweep -- its pwd arm never inspects its arguments and its cd
    // takes the first argument as the operand, so an unlisted option is read
    // as data, not typed as a refusal. Verified against the reference: pwd
    // prints the directory; cd tries to enter `--bad` and reports the operand
    // as written. (The sweep above still holds for every other builtin.)
    let pwd = host
        .runtime()
        .execute(request("pwd --bad", workspace.path(), state.path()))
        .await
        .unwrap();
    assert_eq!(pwd.outcome, ExecutionOutcome::Completed, "pwd --bad");
    assert_eq!(pwd.shell_exit_code, Some(0), "pwd --bad");
    assert!(
        String::from_utf8_lossy(&pwd.stdout.retained).ends_with('\n'),
        "pwd --bad must still print the directory"
    );
    assert!(pwd.runtime_error.is_none(), "pwd --bad");

    let cd = host
        .runtime()
        .execute(request("cd --bad", workspace.path(), state.path()))
        .await
        .unwrap();
    assert_eq!(cd.outcome, ExecutionOutcome::Completed, "cd --bad");
    assert_eq!(
        cd.shell_exit_code,
        Some(1),
        "an operand failure is a result, not an abort"
    );
    assert_eq!(
        String::from_utf8_lossy(&cd.stderr.retained),
        "cd: --bad: No such file or directory\n"
    );
    assert!(cd.runtime_error.is_none(), "cd --bad");

    for script in construct_cases {
        let result = host
            .runtime()
            .execute(request(script, workspace.path(), state.path()))
            .await
            .unwrap();
        assert_eq!(result.outcome, ExecutionOutcome::Failed, "{script}");
        assert_eq!(
            result.runtime_error.unwrap().code,
            ErrorCode::UnsupportedConstruct,
            "{script}"
        );
    }

    for script in cases {
        let result = host
            .runtime()
            .execute(request(script, workspace.path(), state.path()))
            .await
            .unwrap();
        assert_eq!(result.outcome, ExecutionOutcome::Failed, "{script}");
        assert_eq!(
            result.runtime_error.unwrap().code,
            ErrorCode::UnsupportedOption,
            "{script}"
        );
    }

    // D-21: `find` is the exception to the unlisted-option sweep. The
    // reference refuses its unknown predicates with `unsupported_construct`
    // and the owned-surface diagnostic, not the generic option typing.
    let result = host
        .runtime()
        .execute(request("find --bad", workspace.path(), state.path()))
        .await
        .unwrap();
    assert_eq!(result.outcome, ExecutionOutcome::Failed, "find --bad");
    let error = result.runtime_error.unwrap();
    assert_eq!(error.code, ErrorCode::UnsupportedConstruct, "find --bad");
    assert!(
        error.message.contains("find does not support --bad"),
        "{error:?}"
    );

    // C55: grep is the second exception to the unlisted-option sweep. The
    // executed reference refuses unknown flags with the owned-surface
    // construct listing the supported set — the same refusal the g4/g5 rows
    // pin for `--exclude`, which is dead code behind the flag guard.
    let result = host
        .runtime()
        .execute(request(
            "grep --bad pattern",
            workspace.path(),
            state.path(),
        ))
        .await
        .unwrap();
    assert_eq!(result.outcome, ExecutionOutcome::Failed, "grep --bad");
    let error = result.runtime_error.unwrap();
    assert_eq!(error.code, ErrorCode::UnsupportedConstruct, "grep --bad");
    assert_eq!(
        error.message,
        "Flint does not support grep flag --bad (supported: -i --ignore-case -v --invert-match -n --line-number -c --count -l --files-with-matches -h --no-filename -r -R --recursive --exclude-dir --include -E --extended-regexp -F --fixed-strings -G --basic-regexp -A --after-context -B --before-context -C --context -o --only-matching -a --text); rewrite using the supported batch-shell subset",
        "grep --bad"
    );
}
