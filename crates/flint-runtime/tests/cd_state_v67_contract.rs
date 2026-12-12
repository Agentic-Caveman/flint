use flint_runtime::{
    ExecutionLimits, ExecutionOutcome, ExecutionRequest, LocalHost, LocalHostOptions,
};
use std::collections::BTreeMap;
use std::path::Path;

#[cfg(windows)]
fn symlink_dir(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::windows::fs::symlink_dir(target, link)
}

#[cfg(unix)]
fn symlink_dir(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

async fn run(script: &str, workspace: &Path) -> flint_runtime::ExecutionResult {
    let state = tempfile::tempdir().unwrap();
    let host = LocalHost::open_contained(LocalHostOptions {
        workspace_root: workspace.into(),
        state_root: state.path().into(),
        noninteractive: true,
    })
    .await
    .unwrap();
    host.runtime()
        .execute(ExecutionRequest {
            script: script.into(),
            cwd: workspace.into(),
            state_root: state.path().into(),
            environment: BTreeMap::new(),
            limits: ExecutionLimits {
                timeout: std::time::Duration::from_secs(10),
                ..ExecutionLimits::default()
            },
            correlation: BTreeMap::new(),
        })
        .await
        .unwrap()
}

fn lines(result: &flint_runtime::ExecutionResult) -> Vec<String> {
    String::from_utf8_lossy(&result.stdout.retained)
        .lines()
        .map(|line| line.replace('/', "\\"))
        .collect()
}

fn stderr(result: &flint_runtime::ExecutionResult) -> String {
    String::from_utf8_lossy(&result.stderr.retained).into_owned()
}

fn normalized_path(value: &str) -> String {
    value
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_ascii_lowercase()
}

// Compare directory identity, not a suffix: Windows may expand 8.3 names
// and macOS may expand /var to /private/var. Logical-link spelling is
// asserted separately in the tests that exercise it.
fn same_directory(actual: &str, expected: &Path) -> bool {
    let actual = if cfg!(windows) {
        actual.to_owned()
    } else {
        actual.replace('\\', "/")
    };
    let actual = Path::new(&actual);
    assert!(
        actual.is_absolute(),
        "not an absolute directory: {actual:?}"
    );
    actual
        .canonicalize()
        .expect("reported directory must exist")
        == expected
            .canonicalize()
            .expect("workspace directory must exist")
}

fn paths_equal(left: &str, right: &str) -> bool {
    normalized_path(left) == normalized_path(right)
}

#[tokio::test]
async fn cd_into_a_link_keeps_logical_pwd_while_pwd_physical_resolves_it() {
    let workspace = tempfile::tempdir().unwrap();
    let physical = workspace.path().join("physical");
    std::fs::create_dir(&physical).unwrap();
    symlink_dir(&physical, &workspace.path().join("alias")).unwrap();

    let result = run(
        "cd .; cd alias; printf 'logical=%s\\n' \"$PWD\"; pwd; pwd -P; test \"$PWD\" = \"$(pwd)\"; test \"$(pwd)\" != \"$(pwd -P)\"; printf 'checks=%s\\n' \"$?\"",
        workspace.path(),
    )
    .await;

    let output = lines(&result);
    assert!(output[0].ends_with("\\alias"), "stdout: {output:?}");
    assert!(output[1].ends_with("\\alias"), "stdout: {output:?}");
    assert!(output[2].ends_with("\\physical"), "stdout: {output:?}");
    assert_eq!(output[3], "checks=0");
    assert_eq!(output.len(), 4);
    assert_eq!(stderr(&result), "");
}

#[tokio::test]
async fn canceled_path_components_are_checked_before_parent_normalization() {
    let workspace = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(workspace.path().join("sub/deep")).unwrap();
    std::fs::create_dir(workspace.path().join("target")).unwrap();
    std::fs::write(workspace.path().join("file"), b"file").unwrap();

    for (path, reason) in [
        ("missing/../target", "No such file or directory"),
        ("file/../target", "Not a directory"),
        ("file/child/../../target", "No such file or directory"),
        ("missing/child/../../target", "No such file or directory"),
    ] {
        let script = format!("cd .; cd {path}; printf '%s\\n' \"$?\"; pwd");
        let result = run(&script, workspace.path()).await;
        let output = lines(&result);
        assert_eq!(output[0], "1", "{path}: {output:?}");
        assert!(same_directory(&output[1], workspace.path()));
        assert_eq!(output.len(), 2, "{path}: {output:?}");
        assert!(
            stderr(&result).contains(&format!("cd: {path}: {reason}")),
            "{path}: {:?}",
            stderr(&result)
        );
    }

    let valid = run(
        "cd .; cd sub/deep/../../sub; pwd; printf 'status=%s\\n' \"$?\"",
        workspace.path(),
    )
    .await;
    let output = lines(&valid);
    assert!(output[0].ends_with("\\sub"), "stdout: {output:?}");
    assert_eq!(output[1], "status=0");
    assert_eq!(stderr(&valid), "");
}

#[tokio::test]
async fn canceled_outside_link_does_not_gain_a_workspace_read_grant() {
    let parent = tempfile::tempdir().unwrap();
    let workspace = parent.path().join("workspace");
    let outside = parent.path().join("outside");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::create_dir(&outside).unwrap();
    symlink_dir(&outside, &workspace.join("outlink")).unwrap();

    let result = run("cd outlink/..", &workspace).await;

    assert_eq!(result.outcome, ExecutionOutcome::Denied);
    assert_eq!(
        result
            .runtime_error
            .as_ref()
            .map(|error| error.code.clone()),
        Some(flint_core::ErrorCode::IoDenied)
    );
}

#[tokio::test]
async fn successful_cd_updates_oldpwd_and_cd_dash_swaps_logical_state() {
    let workspace = tempfile::tempdir().unwrap();
    let physical = workspace.path().join("physical");
    std::fs::create_dir(&physical).unwrap();
    symlink_dir(&physical, &workspace.path().join("alias")).unwrap();

    let result = run(
        "cd .; cd alias; printf '%s\\n' \"$PWD\" \"$OLDPWD\"; cd -; printf '%s\\n' \"$PWD\" \"$OLDPWD\"; pwd",
        workspace.path(),
    )
    .await;

    let output = lines(&result);
    assert!(output[0].ends_with("\\alias"), "stdout: {output:?}");
    assert!(same_directory(&output[1], workspace.path()));
    assert!(
        paths_equal(&output[2], &output[1]),
        "cd - prints the destination"
    );
    assert!(
        paths_equal(&output[3], &output[1]),
        "PWD becomes the destination"
    );
    assert!(
        paths_equal(&output[4], &output[0]),
        "OLDPWD becomes the prior logical cwd"
    );
    assert!(
        paths_equal(&output[5], &output[1]),
        "pwd uses the resulting logical cwd"
    );
    assert_eq!(output.len(), 6);
    assert_eq!(stderr(&result), "");
}

#[tokio::test]
async fn oldpwd_copies_shell_pwd_and_survives_failed_cd() {
    let workspace = tempfile::tempdir().unwrap();
    std::fs::create_dir(workspace.path().join("target")).unwrap();

    let assigned = run(
        "cd .; PWD=wrong; cd target; printf '%s\\n' \"$OLDPWD\"",
        workspace.path(),
    )
    .await;
    assert_eq!(lines(&assigned), ["wrong"]);

    let unset = run(
        "cd .; unset PWD; cd target; printf '<%s>\\n' \"$OLDPWD\"",
        workspace.path(),
    )
    .await;
    assert_eq!(lines(&unset), ["<>"], "unset PWD leaves OLDPWD empty");

    let overlay = run(
        "cd .; PWD=wrong cd target; printf '%s\\n' \"$OLDPWD\"",
        workspace.path(),
    )
    .await;
    assert_eq!(
        lines(&overlay),
        ["wrong"],
        "the cd prefix environment supplies prior PWD"
    );

    let retained = run(
        "cd .; cd target; cd missing; printf '%s\\n' \"$OLDPWD\"; pwd",
        workspace.path(),
    )
    .await;
    let output = lines(&retained);
    assert!(same_directory(&output[0], workspace.path()));
    assert!(output[1].ends_with("\\target"));
    assert_eq!(
        stderr(&retained),
        "cd: missing: No such file or directory\n"
    );
}

#[tokio::test]
async fn cd_dash_preserves_empty_and_relative_oldpwd_output() {
    let workspace = tempfile::tempdir().unwrap();
    std::fs::create_dir(workspace.path().join("sub")).unwrap();

    let empty = run(
        "cd .; export OLDPWD=''; cd -; printf 'status=%s\\n' \"$?\"; pwd",
        workspace.path(),
    )
    .await;
    let empty_output = lines(&empty);
    assert_eq!(empty_output[0], "", "empty OLDPWD prints an empty line");
    assert_eq!(empty_output[1], "status=0");
    assert!(same_directory(&empty_output[2], workspace.path()));

    let relative = run("OLDPWD=sub cd -; pwd", workspace.path()).await;
    let relative_output = lines(&relative);
    assert_eq!(
        relative_output[0], "sub",
        "cd - prints the selected spelling"
    );
    assert!(relative_output[1].ends_with("\\sub"));
    assert_eq!(stderr(&relative), "");
}

#[tokio::test]
async fn cd_dash_redirected_output_matches_the_resulting_pwd() {
    let workspace = tempfile::tempdir().unwrap();
    std::fs::create_dir(workspace.path().join("sub")).unwrap();

    let result = run(
        "cd .; cd sub; cd - > returned; test \"$(cat sub/returned)\" = \"$(pwd)\"; printf 'status=%s\\n' \"$?\"",
        workspace.path(),
    )
    .await;

    assert_eq!(lines(&result), ["status=0"]);
    assert_eq!(stderr(&result), "");
}

#[tokio::test]
async fn cd_state_stays_isolated_in_wrappers_and_pipelines() {
    let workspace = tempfile::tempdir().unwrap();
    std::fs::create_dir(workspace.path().join("target")).unwrap();

    let result = run(
        "cd .; cd target | cat; pwd; env cd target; pwd; timeout 5 cd target; pwd; printf target | xargs cd; pwd",
        workspace.path(),
    )
    .await;

    let output = lines(&result);
    assert_eq!(output.len(), 4, "stdout: {output:?}");
    for directory in output {
        assert!(
            same_directory(&directory, workspace.path()),
            "wrapper or pipeline leaked cd state: {directory:?}"
        );
    }
    assert_eq!(stderr(&result), "");
}
