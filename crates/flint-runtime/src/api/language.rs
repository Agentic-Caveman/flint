//! Native agent-shell interpreter. A block re-enters the exact same
//! governed pipeline executor with the original broker, budget and host.
use super::*;
use crate::filesystem::{EffectKind, FileSystem};
use flint_core::compound::shell_identifier;
use flint_core::condition::{parse_test, TestExpr};
use flint_core::expand::expand_scalar;
use flint_core::{Compound, Script, SimpleCommand, Word};
use futures_util::future::BoxFuture;

pub(super) const ERREXIT_ID: &str = "flint-unconsumed-errexit";

pub(super) fn aborted(error: &FlintError) -> bool {
    error.code == ErrorCode::ExecutionFailed && error.construct.as_deref() == Some(ERREXIT_ID)
}

#[derive(Clone, Default)]
pub(super) struct Input {
    data: Arc<[u8]>,
    cursor: Arc<Mutex<usize>>,
}
impl Input {
    pub(super) fn new(data: Vec<u8>) -> Self {
        Self {
            data: data.into(),
            ..Self::default()
        }
    }
    pub(super) fn remaining(&self) -> Vec<u8> {
        let pos = *self
            .cursor
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.data[pos..].to_vec()
    }
    pub(super) fn drain(&self) {
        *self
            .cursor
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = self.data.len();
    }
    fn read_line(&self, raw: bool, delimiter: u8) -> (String, bool) {
        let mut pos = self
            .cursor
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut result = Vec::new();
        let mut complete = false;
        while *pos < self.data.len() {
            let c = self.data[*pos];
            *pos += 1;
            if c == delimiter {
                complete = true;
                break;
            }
            if c == 0 {
                continue;
            }
            if !raw && c == b'\\' && *pos < self.data.len() {
                let escaped = self.data[*pos];
                *pos += 1;
                if escaped != b'\n' {
                    result.push(escaped);
                }
            } else {
                result.push(c);
            }
        }
        (String::from_utf8_lossy(&result).into_owned(), complete)
    }
}

#[derive(Clone)]
pub(super) struct Scope {
    pub vars: BTreeMap<String, String>,
    pub exports: BTreeSet<String>,
    pub cwd: PathBuf,
    pub logical: PathBuf,
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Transfer {
    Exit(i32),
    Abort(i32),
    Return(i32),
    Break(usize),
    Continue(usize),
}

type Locals = BTreeMap<String, (Option<String>, bool)>;
type PartialOutput = Arc<Mutex<(Vec<u8>, Vec<u8>)>>;

#[derive(Clone, Default)]
pub(super) struct Language {
    pub profile: LanguageProfile,
    pub prepared: Option<Script>,
    pub partial: Option<PartialOutput>,
    pub broker: Option<FileSystem>,
    pub args: Vec<String>,
    pub input: Input,
    pub nounset: bool,
    pub trace: bool,
    pub pipefail: bool,
    pub errexit: bool,
    pub tested: bool,
    pub transfer: Option<Transfer>,
    pub completed: Option<Scope>,
    pub origin: Option<Arc<str>>,
    functions: BTreeMap<String, (Arc<SimpleCommand>, Option<Arc<str>>)>,
    locals: Vec<Locals>,
    in_source: bool,
    loops: usize,
}

impl Language {
    pub fn new(profile: LanguageProfile) -> Self {
        Self {
            profile,
            ..Self::default()
        }
    }
    pub fn agent(&self) -> bool {
        self.profile == LanguageProfile::AgentShell
    }
    pub fn flags(&self) -> Option<String> {
        self.agent().then(|| {
            [(self.errexit, 'e'), (self.nounset, 'u'), (self.trace, 'x')]
                .into_iter()
                .filter_map(|(enabled, c)| enabled.then_some(c))
                .collect()
        })
    }
    pub fn handles(&self, name: &str) -> bool {
        matches!(
            name,
            "return"
                | "break"
                | "continue"
                | "source"
                | "."
                | "set"
                | "shift"
                | "read"
                | "local"
                | "command"
        ) || self.functions.contains_key(name)
    }
}

pub(super) fn command_label(command: &SimpleCommand) -> &'static str {
    match command.compound.as_deref() {
        Some(Compound::For { .. }) => "for",
        Some(Compound::While { until: true, .. }) => "until",
        Some(Compound::While { .. }) => "while",
        Some(Compound::If { .. }) => "if",
        Some(Compound::Case { .. }) => "case",
        Some(Compound::Group { subshell: true, .. }) => "subshell",
        Some(Compound::Group { .. }) => "group",
        Some(Compound::Function { .. }) => "function",
        Some(Compound::Test { .. }) => "[[",
        None => "assignment",
    }
}

pub(super) fn trace(name: &str, args: &[String]) -> String {
    let mut value = String::from("+");
    for s in std::iter::once(name).chain(args.iter().map(String::as_str)) {
        value.push(' ');
        if !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || "_-./:+".contains(c))
        {
            value.push_str(s);
        } else {
            value.push('\'');
            value.push_str(&s.replace('\'', "'\\''"));
            value.push('\'');
        }
    }
    value.push('\n');
    value
}

pub(super) enum Failure {
    Error(FlintError),
    Terminal(ExecutionResult),
}
impl From<FlintError> for Failure {
    fn from(error: FlintError) -> Self {
        Self::Error(error)
    }
}
type Eval<T> = Result<T, Failure>;

pub(super) struct Interpreter<'a> {
    request: &'a ExecutionRequest,
    id: &'a str,
    services: &'a RuntimeServices,
    events: &'a broadcast::Sender<RuntimeEvent>,
    reason: &'a Arc<AtomicU8>,
    cancel: &'a mut oneshot::Receiver<()>,
    evidence: &'a mut Vec<EvidenceEvent>,
    budget: &'a Arc<ExecutionBudget>,
    operation: &'a OperationIdentity,
    filesystem: &'a FileSystem,
    shell: &'a mut Language,
    scope: &'a mut Scope,
    prior: i32,
    occurrence: u64,
    expansion_index: usize,
    inherited_buffered_output: u64,
    output: BuiltinOutput,
}

impl<'a> Interpreter<'a> {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        request: &'a ExecutionRequest,
        id: &'a str,
        services: &'a RuntimeServices,
        events: &'a broadcast::Sender<RuntimeEvent>,
        reason: &'a Arc<AtomicU8>,
        cancel: &'a mut oneshot::Receiver<()>,
        evidence: &'a mut Vec<EvidenceEvent>,
        budget: &'a Arc<ExecutionBudget>,
        operation: &'a OperationIdentity,
        filesystem: &'a FileSystem,
        shell: &'a mut Language,
        scope: &'a mut Scope,
        prior: i32,
        inherited_buffered_output: u64,
    ) -> Self {
        let output = wrapper_output(0, &scope.cwd);
        Self {
            request,
            id,
            services,
            events,
            reason,
            cancel,
            evidence,
            budget,
            operation,
            filesystem,
            shell,
            scope,
            prior,
            occurrence: 0,
            expansion_index: 0,
            inherited_buffered_output,
            output,
        }
    }

    fn check_output(&self) -> Eval<()> {
        let amount = self
            .output
            .stdout
            .len()
            .saturating_add(self.output.stderr.len()) as u64;
        if amount.saturating_add(self.budget.observed_bytes.load(Ordering::Relaxed))
            > self.request.limits.combined_observed_bytes
        {
            return Err(FlintError::new(
                ErrorCode::OutputLimitExceeded,
                "combined output limit exceeded",
            )
            .into());
        }
        Ok(())
    }

    async fn checkpoint(&self) -> Eval<()> {
        tokio::task::yield_now().await;
        if self.reason.load(Ordering::Acquire) != 0 {
            return Err(Failure::Terminal(cancellation_result(
                self.id.to_owned(),
                &self.request.limits,
                self.reason,
                vec![],
                vec![],
                vec![],
            )));
        }
        self.check_output()
    }

    async fn event(&mut self, kind: &str, fields: BTreeMap<String, serde_json::Value>) -> Eval<()> {
        record_evidence(
            self.services,
            self.events,
            self.evidence,
            self.budget,
            self.operation,
            EvidenceEvent {
                execution_id: self.id.into(),
                sequence: 0,
                kind: kind.into(),
                fields,
            },
        )
        .await?;
        Ok(())
    }

    async fn authorize_read(&mut self, head: &str, path: &Path) -> Eval<()> {
        let decision = self
            .services
            .policy
            .evaluate(AuthorizationRequest::FileRead {
                execution_id: self.id.into(),
                path: path.to_owned(),
            })
            .await
            .map_err(host_error)?;
        self.event(
            "authorization_decision",
            BTreeMap::from([
                ("command".into(), head.into()),
                ("effect".into(), "read".into()),
                ("decision".into(), policy_decision_name(&decision).into()),
            ]),
        )
        .await?;
        if let PolicyDecision::Deny {
            code,
            reason,
            steer,
        } = decision
        {
            let mut error = FlintError::new(code, reason).construct(head);
            if let Some(steer) = steer {
                error = error.with_steer(steer);
            }
            return Err(Failure::Terminal(failed_result_with_evidence(
                self.id.to_owned(),
                ExecutionOutcome::Denied,
                error,
                &self.request.limits,
                vec![],
            )));
        }
        self.filesystem.permit_effect(EffectKind::Read, path);
        Ok(())
    }

    // Each dispatched child gets its own poll frame. Recursive calls do not
    // consume an ever deeper native stack. The parent joins even on cancellation.
    async fn block(&mut self, script: &Script, tested: bool, isolated: bool) -> Eval<i32> {
        self.checkpoint().await?;
        self.occurrence += 1;
        let prefix = format!(
            "{}/block:{}:{}",
            self.operation.id, script.id, self.occurrence
        );
        let mut request = self.request.clone();
        request.cwd = self.scope.cwd.clone();
        request.environment = self.scope.vars.clone();
        let limit = usize::try_from(request.limits.combined_observed_bytes).unwrap_or(usize::MAX);
        request.limits.stdout_retained_bytes = limit;
        request.limits.stderr_retained_bytes = limit;
        let (send, receive) = oneshot::channel();
        let mut shell = self.shell.clone();
        let parent_partial = shell.partial.take();
        shell.partial = Some(Arc::new(Mutex::new((Vec::new(), Vec::new()))));
        let old_test = shell.tested;
        shell.tested = tested;
        let mut job = tokio::spawn(run_block(
            request,
            self.id.to_owned(),
            self.services.clone(),
            self.events.clone(),
            self.reason.clone(),
            receive,
            self.budget.clone(),
            prefix,
            self.operation.id.clone(),
            self.inherited_buffered_output
                .saturating_add(self.output.output_bytes()),
            self.prior,
            self.scope.exports.clone(),
            self.scope.logical.clone(),
            shell,
            script.clone(),
        ));
        let joined = tokio::select! {
            value=&mut job => value,
            _=&mut *self.cancel => {
                let _=send.send(());
                job.await
            }
        };
        let (mut child, result) = joined.map_err(|_| {
            FlintError::new(ErrorCode::ExecutionFailed, "native shell frame interrupted")
        })?;
        let mut result = match result {
            Ok(outcome) => outcome.result,
            Err(error) => failed_result(
                self.id.to_owned(),
                error_outcome(&error),
                error,
                &self.request.limits,
            ),
        };
        if result.outcome != ExecutionOutcome::Completed {
            let snapshot = child
                .partial
                .as_ref()
                .unwrap()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let out = if result.stdout.observed_bytes == 0 {
                &snapshot.0
            } else {
                &result.stdout.retained
            };
            let err = if result.stderr.observed_bytes == 0 {
                &snapshot.1
            } else {
                &result.stderr.retained
            };
            self.output.stdout.extend_from_slice(out);
            self.output.stderr.extend_from_slice(err);
            result.stdout =
                OutputDescriptor::from_bytes(&self.output.stdout, self.output.stdout.len());
            result.stderr =
                OutputDescriptor::from_bytes(&self.output.stderr, self.output.stderr.len());
            return Err(Failure::Terminal(result));
        }
        child.partial = parent_partial;
        self.evidence.append(&mut result.evidence);
        self.output.stdout.append(&mut result.stdout.retained);
        self.output.stderr.append(&mut result.stderr.retained);
        self.check_output()?;
        let code = result.shell_exit_code.unwrap_or(1);
        self.prior = code;
        if !isolated {
            *self.scope = child.completed.take().ok_or_else(|| {
                FlintError::new(ErrorCode::ExecutionFailed, "missing completed shell frame")
            })?;
            child.tested = old_test;
            *self.shell = child;
        }
        Ok(code)
    }

    /// The expansion callback is the pipeline callback: substitutions inherit
    /// shell frames and use the same parent operation, policy and cancellation.
    async fn expand(&mut self, word: &Word, scalar: bool) -> Eval<flint_core::ExpandedWord> {
        self.expansion_index += 1;
        let mut consumed = Vec::new();
        let mut forwarded = Vec::new();
        let mut sub = RuntimeSubstitution {
            id: self.id,
            request: self.request,
            services: self.services,
            events: self.events,
            cancel_reason: self.reason,
            evidence: self.evidence,
            budget: self.budget,
            operation: self.operation,
            word_index: self.expansion_index,
            body_index: 0,
            // RuntimeSubstitution adds self.output.stderr when each body starts.
            buffered_output: self
                .inherited_buffered_output
                .saturating_add(self.output.stdout.len() as u64),
            cwd: &self.scope.cwd,
            logical_cwd: &self.scope.logical,
            exports: &self.scope.exports,
            stderr: &mut self.output.stderr,
            operation_ids: &mut consumed,
            stderr_operation_ids: &mut forwarded,
            failure: None,
            shell: self.shell,
            stop_on_failure: self.shell.errexit && !self.shell.tested,
        };
        let mut status = ExpansionStatus {
            current: self.prior,
            last_substitution: None,
        };
        let result = if scalar {
            expand_scalar(&word.raw, &mut self.scope.vars, &mut status, &mut sub)
                .await
                .map(|(value, mask)| flint_core::ExpandedWord {
                    fields: vec![value],
                    glob_masks: vec![mask],
                    backslash_separator_masks: vec![vec![]],
                    requests_glob: false,
                })
        } else {
            let mut context = ExpansionContext {
                variables: &mut self.scope.vars,
                home: None,
            };
            expand_word_with(word, &mut context, false, &mut status, &mut sub).await
        };
        if let Some(outcome) = sub.failure {
            if let Err(error) = result {
                return Err(Failure::Terminal(failed_result_with_evidence(
                    self.id.to_owned(),
                    outcome,
                    error,
                    &self.request.limits,
                    vec![],
                )));
            }
        }
        Ok(result?)
    }

    async fn scalar(&mut self, word: &Word) -> Eval<(String, Vec<bool>)> {
        let mut expanded = self.expand(word, true).await?;
        Ok((expanded.fields.remove(0), expanded.glob_masks.remove(0)))
    }
    async fn iteration_values(&mut self, words: Option<&[Word]>) -> Eval<Vec<String>> {
        let Some(words) = words else {
            return Ok(self.shell.args.clone());
        };
        let mut values = Vec::new();
        for word in words {
            let expanded = self.expand(word, false).await?;
            for ((field, mask), separators) in expanded
                .fields
                .into_iter()
                .zip(expanded.glob_masks)
                .zip(expanded.backslash_separator_masks)
            {
                if !field
                    .chars()
                    .zip(&mask)
                    .any(|(ch, active)| *active && matches!(ch, '*' | '?' | '['))
                {
                    values.push(field);
                    continue;
                }
                let parent =
                    if crate::filesystem::has_literal_windows_backslash(&field, &separators) {
                        Path::new(".")
                    } else {
                        Path::new(&field)
                            .parent()
                            .filter(|path| !path.as_os_str().is_empty())
                            .unwrap_or(Path::new("."))
                    };
                let path = self.filesystem.lexical(&self.scope.cwd, parent);
                self.authorize_read("for", &path).await?;
                values.extend(self.filesystem.glob_with_masks(
                    &self.scope.cwd,
                    &field,
                    &mask,
                    &separators,
                )?);
            }
        }
        Ok(values)
    }

    fn condition<'b>(&'b mut self, expr: &'b TestExpr<'b>) -> BoxFuture<'b, Eval<bool>> {
        Box::pin(async move {
            Ok(match expr {
                TestExpr::And(left, right) => {
                    self.condition(left).await? && self.condition(right).await?
                }
                TestExpr::Or(left, right) => {
                    self.condition(left).await? || self.condition(right).await?
                }
                TestExpr::Not(inner) => !self.condition(inner).await?,
                TestExpr::Atom(words) => {
                    let mut args = Vec::new();
                    let mut mask = Vec::new();
                    for word in *words {
                        let (value, active) = self.scalar(word).await?;
                        args.push(value);
                        mask = active;
                    }
                    match args.as_slice() {
                        [x] => !x.is_empty(),
                        [op, x] if op == "-z" => x.is_empty(),
                        [op, x] if op == "-n" => !x.is_empty(),
                        [a, op, b] if matches!(op.as_str(), "=" | "==" | "!=") => {
                            flint_core::pattern::try_matches(b, &mask, a)? != (op == "!=")
                        }
                        [a, op, b] if op == "<" => a < b,
                        [a, op, b] if op == ">" => a > b,
                        _ => {
                            let context = ChildContext {
                                id: self.id,
                                request: self.request,
                                services: self.services,
                                events: self.events,
                                evidence: self.evidence,
                                budget: self.budget,
                                operation: self.operation,
                            };
                            let result = run_builtin_child(BuiltinChildInvocation {
                                command: "test",
                                invocation: &args,
                                pipeline_cwd: &self.scope.cwd,
                                home: None,
                                filesystem: self.filesystem,
                                input: &[],
                                deadline: None,
                                buffered_output: self
                                    .inherited_buffered_output
                                    .saturating_add(self.output.output_bytes()),
                                context,
                            })
                            .await
                            .map_err(|failure| {
                                Failure::Terminal(failed_result_with_evidence(
                                    self.id.to_owned(),
                                    failure.outcome,
                                    failure.error,
                                    &self.request.limits,
                                    vec![],
                                ))
                            })?;
                            self.output.stderr.extend(result.stderr);
                            result.code == 0
                        }
                    }
                }
            })
        })
    }

    // Consume only the current loop level. A larger count keeps travelling.
    fn leave_loop(&mut self) -> bool {
        match self.shell.transfer {
            None => false,
            Some(Transfer::Continue(1)) => {
                self.shell.transfer = None;
                false
            }
            Some(Transfer::Break(1)) => {
                self.shell.transfer = None;
                true
            }
            Some(Transfer::Break(n)) => {
                self.shell.transfer = Some(Transfer::Break(n - 1));
                true
            }
            Some(Transfer::Continue(n)) => {
                self.shell.transfer = Some(Transfer::Continue(n - 1));
                true
            }
            _ => true,
        }
    }

    async fn compound(&mut self, node: &Compound) -> Eval<i32> {
        match node {
            Compound::Group { body, subshell } => self.block(body, false, *subshell).await,
            Compound::If { arms, otherwise } => {
                for (condition, body) in arms {
                    let status = self.block(condition, true, false).await?;
                    if self.shell.transfer.is_some() {
                        return Ok(status);
                    }
                    if status == 0 {
                        return self.block(body, false, false).await;
                    }
                }
                if let Some(body) = otherwise {
                    self.block(body, false, false).await
                } else {
                    Ok(0)
                }
            }
            Compound::For { name, words, body } => {
                let values = self.iteration_values(words.as_deref()).await?;
                self.shell.loops += 1;
                let mut status = 0;
                for value in values {
                    self.scope.vars.insert(name.clone(), value);
                    status = self.block(body, false, false).await?;
                    if self.leave_loop() {
                        break;
                    }
                }
                self.shell.loops -= 1;
                Ok(status)
            }
            Compound::While {
                until,
                condition,
                body,
            } => {
                self.shell.loops += 1;
                let mut status = 0;
                loop {
                    let test = self.block(condition, true, false).await?;
                    if self.shell.transfer.is_some() {
                        status = test;
                        if self.leave_loop() {
                            break;
                        }
                        continue;
                    }
                    if (test == 0) == *until {
                        break;
                    }
                    status = self.block(body, false, false).await?;
                    if self.leave_loop() {
                        break;
                    }
                }
                self.shell.loops -= 1;
                Ok(status)
            }
            Compound::Case { word, arms } => {
                let subject = self.scalar(word).await?.0;
                for (patterns, body) in arms {
                    for pattern in patterns {
                        let (value, mask) = self.scalar(pattern).await?;
                        if flint_core::pattern::try_matches(&value, &mask, &subject)? {
                            return if body.lists.is_empty() {
                                Ok(0)
                            } else {
                                self.block(body, false, false).await
                            };
                        }
                    }
                }
                Ok(0)
            }
            Compound::Function { name, body } => {
                self.shell.functions.insert(
                    name.clone(),
                    (Arc::new((**body).clone()), self.shell.origin.clone()),
                );
                Ok(0)
            }
            Compound::Test { words } => {
                let expr =
                    parse_test(words).map_err(|msg| FlintError::new(ErrorCode::ParseError, msg))?;
                Ok(i32::from(!self.condition(&expr).await?))
            }
        }
    }

    async fn function(&mut self, body: &SimpleCommand, args: &[String]) -> Eval<i32> {
        let old = std::mem::replace(&mut self.shell.args, args.to_vec());
        self.shell.locals.push(Locals::new());
        // A structural single-command script preserves declaration redirects at call
        // time, without reparsing interpolated data or running a separate engine.
        let script = Script {
            id: body.id,
            span: body.span.clone(),
            lists: vec![flint_core::AndOrList {
                id: body.id,
                span: body.span.clone(),
                rest: vec![],
                first: flint_core::Pipeline {
                    id: body.id,
                    span: body.span.clone(),
                    negated: false,
                    commands: vec![body.clone()],
                },
            }],
        };
        let status = self.block(&script, false, false).await?;
        let locals = self.shell.locals.pop().expect("function scope");
        for (name, (value, exported)) in locals {
            if exported {
                self.scope.exports.insert(name.clone());
            } else {
                self.scope.exports.remove(&name);
            }
            if let Some(value) = value {
                self.scope.vars.insert(name, value);
            } else {
                self.scope.vars.remove(&name);
            }
        }
        self.shell.args = old;
        Ok(self.return_status(status))
    }
    fn return_status(&mut self, code: i32) -> i32 {
        if let Some(Transfer::Return(status)) = self.shell.transfer {
            self.shell.transfer = None;
            status
        } else {
            code
        }
    }

    async fn include(&mut self, head: &str, args: &[String]) -> Eval<i32> {
        let Some(name) = args.first() else {
            return Ok(self.usage(head, "filename argument required", 2));
        };
        let path = self.filesystem.lexical(&self.scope.cwd, Path::new(name));
        self.authorize_read(head, &path).await?;
        self.checkpoint().await?;
        let (path, bytes) = self.filesystem.read_script(&self.scope.cwd, &path)?;
        let text = std::str::from_utf8(&bytes)
            .map_err(|_| FlintError::new(ErrorCode::ParseError, "source is not UTF-8"))?;
        let script = check_profile(text, self.shell.profile)?;
        let encoded = serde_json::to_vec(&script).map_err(|_| {
            FlintError::new(
                ErrorCode::ExecutionFailed,
                "source AST serialization failed",
            )
        })?;
        let digest = format!("{:x}", Sha256::digest(&encoded));
        self.checkpoint().await?;
        self.event(
            "source_loaded",
            BTreeMap::from([
                ("path".into(), path.to_string_lossy().into_owned().into()),
                ("astSha256".into(), digest.clone().into()),
                (
                    "sourceSha256".into(),
                    format!("{:x}", Sha256::digest(&bytes)).into(),
                ),
                ("languageProfile".into(), self.shell.profile.name().into()),
            ]),
        )
        .await?;
        let restore =
            (args.len() > 1).then(|| std::mem::replace(&mut self.shell.args, args[1..].to_vec()));
        let old_origin = self.shell.origin.replace(Arc::from(digest));
        let was_in_source = std::mem::replace(&mut self.shell.in_source, true);
        let status = if script.lists.is_empty() {
            Ok(0)
        } else {
            self.block(&script, false, false).await
        };
        self.shell.origin = old_origin;
        self.shell.in_source = was_in_source;
        if let Some(old) = restore {
            self.shell.args = old;
        }
        let status = status?;
        // Check Stop before the calling pipeline can publish its redirects.
        // Keep completed child output available for its normal visibility rules.
        tokio::task::yield_now().await;
        if self.reason.load(Ordering::Acquire) != 0 {
            return Err(Failure::Terminal(cancellation_result(
                self.id.to_owned(),
                &self.request.limits,
                self.reason,
                std::mem::take(&mut self.output.stdout),
                std::mem::take(&mut self.output.stderr),
                vec![],
            )));
        }
        Ok(self.return_status(status))
    }

    fn usage(&mut self, head: &str, message: &str, status: i32) -> i32 {
        self.output
            .stderr
            .extend_from_slice(format!("flint: {head}: {message}\n").as_bytes());
        status
    }

    fn options(&mut self, args: &[String]) -> Eval<i32> {
        if args.is_empty() {
            // Only the filtered logical shell environment is observable.
            for (key, value) in &self.scope.vars {
                self.output
                    .stdout
                    .extend_from_slice(format!("{key}={value}\n").as_bytes());
            }
            return Ok(0);
        }
        let mut i = 0;
        while i < args.len() {
            let arg = &args[i];
            if arg == "--" {
                self.shell.args = args[i + 1..].to_vec();
                break;
            }
            if !arg.starts_with(['+', '-']) || arg.len() == 1 {
                self.shell.args = args[i..].to_vec();
                break;
            }
            let enable = arg.starts_with('-');
            for ch in arg[1..].chars() {
                match ch {
                    'e' => self.shell.errexit = enable,
                    'u' => self.shell.nounset = enable,
                    'x' => self.shell.trace = enable,
                    'o' => {
                        i += 1;
                        let Some(name) = args.get(i) else {
                            for (name, on) in [
                                ("errexit", self.shell.errexit),
                                ("nounset", self.shell.nounset),
                                ("pipefail", self.shell.pipefail),
                                ("xtrace", self.shell.trace),
                            ] {
                                let line = if enable {
                                    format!("{name}\t{}\n", if on { "on" } else { "off" })
                                } else {
                                    format!("set {}o {name}\n", if on { "-" } else { "+" })
                                };
                                self.output.stdout.extend_from_slice(line.as_bytes());
                            }
                            return Ok(0);
                        };
                        match name.as_str() {
                            "errexit" => self.shell.errexit = enable,
                            "nounset" => self.shell.nounset = enable,
                            "xtrace" => self.shell.trace = enable,
                            "pipefail" => self.shell.pipefail = enable,
                            _ => {
                                return Err(FlintError::new(
                                    ErrorCode::UnsupportedOption,
                                    "set: supported named options: errexit nounset pipefail xtrace",
                                )
                                .construct("set")
                                .with_steer(Steer::new("supported_options"))
                                .into())
                            }
                        }
                    }
                    _ => {
                        return Err(FlintError::new(
                            ErrorCode::UnsupportedOption,
                            "set: supported flags: -e -u -x -o pipefail",
                        )
                        .construct("set")
                        .with_steer(Steer::new("supported_options"))
                        .into())
                    }
                }
            }
            i += 1;
        }
        Ok(0)
    }

    fn read(&mut self, args: &[String]) -> Eval<i32> {
        let mut raw = false;
        let mut delimiter = b'\n';
        let mut names = args;
        while let Some(opt) = names.first().filter(|s| s.starts_with('-') && s.len() > 1) {
            names = &names[1..];
            if opt == "--" {
                break;
            }
            let mut flags = opt[1..].chars();
            while let Some(flag) = flags.next() {
                match flag {
                    'r' => raw = true,
                    'd' => {
                        let value = if !flags.as_str().is_empty() {
                            flags.as_str()
                        } else if let Some(next) = names.first() {
                            names = &names[1..];
                            next.as_str()
                        } else {
                            return Ok(self.usage("read -d", "expected delimiter", 2));
                        };
                        delimiter = value.as_bytes().first().copied().unwrap_or(0);
                        break;
                    }
                    _ => {
                        return Err(FlintError::new(
                            ErrorCode::UnsupportedOption,
                            "read: supported options: -r -d",
                        )
                        .construct("read")
                        .with_steer(Steer::new("supported_options"))
                        .into())
                    }
                }
            }
        }
        if names.iter().any(|n| !shell_identifier(n)) {
            return Ok(self.usage("read", "invalid identifier", 1));
        }
        let (line, complete) = self.shell.input.read_line(raw, delimiter);
        if names.is_empty() {
            self.scope.vars.insert("REPLY".into(), line);
        } else {
            let ifs = self
                .scope
                .vars
                .get("IFS")
                .cloned()
                .unwrap_or_else(|| " \t\n".into());
            let white = |c: char| matches!(c, ' ' | '\t' | '\n') && ifs.contains(c);
            let mut rest = line.trim_matches(white);
            for (n, name) in names.iter().enumerate() {
                let (value, next) = if n + 1 == names.len() {
                    (rest, "")
                } else {
                    rest.split_once(|c: char| ifs.contains(c))
                        .unwrap_or((rest, ""))
                };
                self.scope.vars.insert(name.clone(), value.to_owned());
                rest = next.trim_start_matches(white);
            }
        }
        Ok(i32::from(!complete))
    }

    async fn builtin(&mut self, head: &str, args: &[String]) -> Eval<i32> {
        Ok(match head {
            "set" => self.options(args)?,
            "read" => self.read(args)?,
            "source" | "." => self.include(head, args).await?,
            "shift" => {
                let count = args.first().map_or(Ok(1), |s| s.parse::<usize>());
                match count {
                    Ok(n) if args.len() <= 1 && n <= self.shell.args.len() => {
                        self.shell.args.drain(..n);
                        0
                    }
                    _ => self.usage(head, "invalid positional count", 1),
                }
            }
            "break" | "continue" => {
                let count = args.first().map_or(Ok(1), |s| s.parse::<usize>());
                match count {
                    Ok(n) if args.len() <= 1 && n > 0 && self.shell.loops > 0 => {
                        let depth = n.min(self.shell.loops);
                        self.shell.transfer = Some(if head == "break" {
                            Transfer::Break(depth)
                        } else {
                            Transfer::Continue(depth)
                        });
                        0
                    }
                    _ => self.usage(head, "expected a positive count inside a loop", 1),
                }
            }
            "return" => {
                if self.shell.locals.is_empty() && !self.shell.in_source {
                    self.usage(head, "not inside a function or sourced script", 2)
                } else {
                    let status = args
                        .first()
                        .map_or(Ok(i64::from(self.prior)), |s| s.parse::<i64>());
                    match status {
                        Ok(n) if args.len() <= 1 => {
                            let code = n.rem_euclid(256) as i32;
                            self.shell.transfer = Some(Transfer::Return(code));
                            code
                        }
                        _ => self.usage(head, "numeric status expected", 2),
                    }
                }
            }
            "local" => {
                let Some(scope) = self.shell.locals.last_mut() else {
                    return Ok(self.usage(head, "not inside a function", 1));
                };
                for arg in args {
                    let (key, value) = arg.split_once('=').unwrap_or((arg, ""));
                    if !shell_identifier(key) {
                        return Ok(self.usage(head, "invalid identifier", 1));
                    }
                    scope.entry(key.to_owned()).or_insert_with(|| {
                        (
                            self.scope.vars.get(key).cloned(),
                            self.scope.exports.contains(key),
                        )
                    });
                    self.scope.vars.insert(key.to_owned(), value.to_owned());
                }
                0
            }
            "command" => {
                if args.first().map(String::as_str) != Some("-v") {
                    self.output
                        .stderr
                        .extend_from_slice(b"command: only `command -v NAME...` is supported\n");
                    return Ok(1);
                }
                if args.len() < 2 {
                    self.output
                        .stderr
                        .extend_from_slice(b"command: -v: missing operand\n");
                    return Ok(1);
                }
                let mut status = 0;
                for name in &args[1..] {
                    if self.shell.handles(name) || FOUNDATION_BUILTINS.contains(&name.as_str()) {
                        self.output.stdout.extend_from_slice(name.as_bytes());
                    } else if let Some(path) =
                        self.services.capabilities.approved_executable_path(name)
                    {
                        self.output
                            .stdout
                            .extend_from_slice(path.to_string_lossy().as_bytes());
                    } else {
                        status = 1;
                        continue;
                    }
                    self.output.stdout.push(b'\n');
                }
                status
            }
            _ => {
                return Err(FlintError::new(
                    ErrorCode::ExecutionFailed,
                    "unresolved native shell command",
                )
                .into())
            }
        })
    }

    pub async fn run(
        mut self,
        command: &SimpleCommand,
        head: &str,
        args: &[String],
    ) -> Eval<BuiltinOutput> {
        self.checkpoint().await?;
        let code = if let Some(node) = command.compound.as_deref() {
            self.compound(node).await?
        } else if let Some((body, origin)) = self.shell.functions.get(head).cloned() {
            let old = std::mem::replace(&mut self.shell.origin, origin);
            let result = self.function(&body, args).await;
            self.shell.origin = old;
            result?
        } else {
            self.builtin(head, args).await?
        };
        self.output.code = match self.shell.transfer {
            Some(Transfer::Exit(status) | Transfer::Abort(status)) => status,
            _ => code,
        };
        self.output.cwd = self.scope.cwd.clone();
        self.check_output()?;
        Ok(self.output)
    }
}

/// Explicit future boundary breaks the Send proof cycle and lets Tokio poll
/// recursive evaluations without recursively growing the executor's stack.
#[allow(clippy::too_many_arguments)]
fn run_block(
    request: ExecutionRequest,
    id: String,
    services: RuntimeServices,
    events: broadcast::Sender<RuntimeEvent>,
    reason: Arc<AtomicU8>,
    cancel: oneshot::Receiver<()>,
    budget: Arc<ExecutionBudget>,
    prefix: String,
    parent: String,
    inherited_buffered_output: u64,
    prior: i32,
    exports: BTreeSet<String>,
    logical: PathBuf,
    mut shell: Language,
    script: Script,
) -> BoxFuture<'static, (Language, Result<InternalExecutionOutcome, FlintError>)> {
    Box::pin(async move {
        let result = execute_request(
            request,
            id,
            services,
            cancel,
            reason,
            events,
            &budget,
            prefix,
            Some(parent),
            false,
            inherited_buffered_output,
            prior,
            Some(exports),
            Some(logical),
            &mut shell,
            Some(&script),
        )
        .await;
        (shell, result)
    })
}
