//! C34-C36 owned text algorithms. Plans are produced once, before authorization.
//! Compatibility details are pinned by the literal CD public-runtime probe bank.
use super::*;

pub(super) fn unsupported(construct: String) -> FlintError {
    FlintError::new(ErrorCode::UnsupportedConstruct,
        format!("Flint does not support {construct}; rewrite using the supported batch-shell subset"))
        .construct(construct)
        .with_steer(flint_core::steer::Steer::new("unsupported_construct"))
}
fn bad_flag(name: &str, flag: &str, supported: &str) -> FlintError {
    unsupported(format!("{name} flag {flag} (supported: {supported})"))
}
pub(super) fn real_path(path: &str) -> bool { !matches!(path, "-" | "/dev/stdin" | "/dev/null") }

pub(super) fn parse_head_tail(name: &str, args: &[String]) -> Result<HeadTailPlan, FlintError> {
    let mut count = 10;
    let mut bytes_mode = false;
    let mut paths = Vec::new();
    let mut options = true;
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if options && a == "--" { options = false; }
        else if options && matches!(a, "-n" | "--lines" | "-c" | "--bytes") {
            let v = args.get(i+1).ok_or_else(|| FlintError::new(ErrorCode::ParseError, "missing count"))?;
            let n = v.parse::<usize>().map_err(|_| FlintError::new(ErrorCode::ParseError, "invalid count"))?;
            // CD's observed --lines spelling consumes its operand but leaves the
            // line count at the default; this oddity is explicit, not a fallback.
            if a != "--lines" { count = n; }
            bytes_mode = matches!(a, "-c" | "--bytes");
            i += 1;
        } else if options && a.starts_with('-') && a.len()>1 && a[1..].bytes().all(|b| b.is_ascii_digit()) {
            count = a[1..].parse().map_err(|_| FlintError::new(ErrorCode::ParseError,"invalid count"))?;
        } else if options && a.starts_with('-') && a != "-" {
            return Err(bad_flag(name,a,"-n --lines -c --bytes"));
        } else { paths.push(a.to_string()); }
        i += 1;
    }
    Ok(HeadTailPlan { count, bytes_mode, paths, refusal: None })
}
pub(super) fn parse_wc(args: &[String]) -> Result<WcPlan, FlintError> {
    let (mut line,mut word,mut byte)=(false,false,false);
    let mut paths = Vec::new();
    let mut options=true;
    for a in args {
        if options && a=="--" { options=false; }
        else if options && matches!(a.as_str(),"--lines"|"--words"|"--bytes") {
            line |= a=="--lines"; word |= a=="--words"; byte |= a=="--bytes";
        } else if options && a.starts_with('-') && a!="-" {
            let flags=&a[1..];
            if flags.is_empty() || !flags.chars().all(|c| matches!(c,'l'|'w'|'c')) {
                return Err(bad_flag("wc",a,"-l --lines -w --words -c --bytes"));
            }
            line |= flags.contains('l'); word |= flags.contains('w'); byte |= flags.contains('c');
        } else { paths.push(a.clone()); }
    }
    Ok(WcPlan { line, word, byte, paths })
}
pub(super) fn parse_sort(args: &[String]) -> Result<SortPlan, FlintError> {
    let (mut reverse,mut numeric,mut unique)=(false,false,false);
    let mut paths=Vec::new(); let mut options=true;
    for a in args {
        if options && a=="--" { options=false; }
        else if options && matches!(a.as_str(),"--reverse"|"--unique"|"--numeric-sort") {
            reverse |= a=="--reverse"; unique |= a=="--unique"; numeric |= a=="--numeric-sort";
        } else if options && a.starts_with('-') && a!="-" {
            let flags=&a[1..];
            if flags.is_empty() || !flags.chars().all(|c| matches!(c,'r'|'n'|'u')) {
                return Err(bad_flag("sort",a,"-r --reverse -u --unique -n --numeric-sort"));
            }
            reverse |= flags.contains('r'); numeric |= flags.contains('n'); unique |= flags.contains('u');
        } else { paths.push(a.clone()); }
    }
    Ok(SortPlan { reverse, numeric, unique, paths, refusal: None })
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct UniqPlan { pub count: bool, pub paths: Vec<String>, pub refusal: Option<String> }
pub(super) fn parse_uniq(args: &[String]) -> Result<UniqPlan, FlintError> {
    let mut count=false; let mut paths=Vec::new(); let mut options=true;
    for a in args {
        if options && a=="--" { options=false; }
        else if options && matches!(a.as_str(),"-c"|"--count") { count=true; }
        else if options && a.starts_with('-') && a!="-" {
            return Err(bad_flag("uniq",a,"-c --count"));
        } else { paths.push(a.clone()); }
    }
    Ok(UniqPlan {count,paths,refusal:None})
}
// Outer Err is a refusal (including confinement/authorization). Only an
// explicitly classified operational error can become a command diagnostic.
fn read_input(fs: &FileSystem, cwd: &Path, path: Option<&str>, input: &[u8]) -> Result<Result<Vec<u8>, OperandFailure>, FlintError> {
    match path {
        None | Some("-" | "/dev/stdin") => return Ok(Ok(input.to_vec())),
        Some("/dev/null") => return Ok(Ok(Vec::new())),
        _ => {}
    }
    let path=path.unwrap();
    let meta=match fs.metadata(cwd,Path::new(path)) {
        Ok(m)=>m,
        Err(e) if e.io_failure==Some(IoFailure::NotFound)=>return Ok(Err(OperandFailure::Missing)),
        Err(e) if e.io_failure==Some(IoFailure::PermissionDenied)=>return Ok(Err(OperandFailure::PermissionDenied)),
        Err(e) if e.io_failure==Some(IoFailure::NotADirectory)=>return Ok(Err(OperandFailure::NotADirectory)),
        Err(e)=>return Err(e),
    };
    if meta.is_dir() { return Ok(Err(OperandFailure::IsDirectory)); }
    match read_path(fs,path,cwd) {
        Ok(b)=>Ok(Ok(b)),
        Err(e) if e.io_failure.is_some()=>Ok(Err(OperandFailure::Unreadable(e.message))),
        Err(e)=>Err(e),
    }
}
pub(super) fn head_tail(name: &str, plan: &HeadTailPlan, fs: &FileSystem, cwd: &Path, input: &[u8]) -> Result<BuiltinOutput, FlintError> {
    if let Some(construct) = &plan.refusal { return Err(unsupported(construct.clone())); }
    let operand=plan.paths.first().map(|p| p.as_str()).unwrap_or("-");
    let bytes=match read_input(fs,cwd,Some(operand),input)? {
        Ok(b)=>b, Err(f)=>return Ok(operand_failure(name,operand,f,cwd)),
    };
    let out=if plan.bytes_mode {
        if name=="head" {bytes[..bytes.len().min(plan.count)].to_vec()} else {bytes[bytes.len().saturating_sub(plan.count)..].to_vec()}
    } else {
        let text=String::from_utf8_lossy(&bytes);
        let lines:Vec<_>=text.lines().collect();
        let selected=if name=="head" {&lines[..lines.len().min(plan.count)]} else {&lines[lines.len().saturating_sub(plan.count)..]};
        selected.iter().flat_map(|l| l.as_bytes().iter().copied().chain(std::iter::once(b'\n'))).collect()
    };
    Ok(output(out,0,cwd))
}
pub(super) fn wc(plan: &WcPlan, fs: &FileSystem, cwd: &Path, input: &[u8]) -> Result<BuiltinOutput, FlintError> {
    let defaults=!plan.line && !plan.word && !plan.byte;
    let flags=[plan.line||defaults,plan.word||defaults,plan.byte||defaults];
    let selected=flags.iter().filter(|f| **f).count();
    let paths:Vec<Option<&str>>=if plan.paths.is_empty(){vec![None]}else{plan.paths.iter().map(|p|Some(p.as_str())).collect()};
    let mut rows=Vec::new(); let mut totals=[0u64;3]; let mut stderr=Vec::new(); let mut status=0;
    let mut size=0u64; let mut fallback=false;
    for path in &paths {
        match read_input(fs,cwd,*path,input)? {
            Ok(b)=> {
                let counts=[b.iter().filter(|b| **b==b'\n').count() as u64,String::from_utf8_lossy(&b).split_whitespace().count() as u64,b.len() as u64];
                if path.is_none() || path.is_some_and(|p| !real_path(p)) {fallback=true;} else {size=size.saturating_add(b.len() as u64);}
                for i in 0..3 {totals[i]=totals[i].saturating_add(counts[i]);}
                rows.push((counts,*path));
            }
            Err(f)=> {
                status=1;
                let directory=matches!(f,OperandFailure::IsDirectory);
                let result=operand_failure("wc",path.unwrap_or("-"),f,cwd); stderr.extend(result.stderr);
                if directory {fallback=true; rows.push(([0;3],*path));}
            }
        }
    }
    let width=if fallback {if paths.len()==1 && selected==1 && rows.first().is_some_and(|r|r.1.is_none() || r.1==Some("-")){1}else{7}} else if paths.len()==1 && selected==1 {1} else {size.to_string().len()};
    if paths.len()>1 { rows.push((totals,Some("total"))); }
    let mut out=String::new();
    for (counts,path) in rows {
        let fields:Vec<_>=counts.iter().zip(flags).filter(|(_,f)|*f).map(|(v,_)|format!("{v:>width$}")).collect();
        out.push_str(&fields.join(" ")); if let Some(p)=path {out.push(' ');out.push_str(p);} out.push('\n');
    }
    let mut result=output(out.into_bytes(),status,cwd); result.stderr=stderr; Ok(result)
}
pub(super) fn sort(plan: &SortPlan, fs: &FileSystem, cwd: &Path, input: &[u8]) -> Result<BuiltinOutput, FlintError> {
    if let Some(construct) = &plan.refusal { return Err(unsupported(construct.clone())); }
    let operand=plan.paths.first().map(|p| p.as_str()).unwrap_or("-");
    let b=match read_input(fs,cwd,Some(operand),input)? {Ok(b)=>b,Err(f)=>return Ok(operand_failure("sort",operand,f,cwd))};
    let text=String::from_utf8_lossy(&b); let mut lines:Vec<_>=text.lines().collect();
    if plan.numeric {lines.sort_by(|a,b|a.trim().parse::<f64>().ok().partial_cmp(&b.trim().parse::<f64>().ok()).unwrap_or(std::cmp::Ordering::Equal));} else {lines.sort();}
    if plan.reverse {lines.reverse();} if plan.unique {lines.dedup();}
    Ok(output(lines.iter().flat_map(|l|l.as_bytes().iter().copied().chain(std::iter::once(b'\n'))).collect(),0,cwd))
}
pub(super) fn uniq(plan: &UniqPlan, fs: &FileSystem, cwd: &Path, input: &[u8]) -> Result<BuiltinOutput, FlintError> {
    if let Some(construct) = &plan.refusal { return Err(unsupported(construct.clone())); }
    let operand=plan.paths.first().map(|p| p.as_str()).unwrap_or("-");
    let b=match read_input(fs,cwd,Some(operand),input)? {
        Ok(b)=>b,Err(OperandFailure::IsDirectory)=>return Ok(output_with_stderr(format!("uniq: error reading '{}'\n",operand).into_bytes(),1,cwd)),
        Err(f)=>return Ok(operand_failure("uniq",operand,f,cwd)),
    };
    let text=String::from_utf8_lossy(&b); let lines:Vec<_>=text.lines().collect(); let mut out=String::new(); let mut i=0;
    while i<lines.len() {let mut j=i+1;while j<lines.len() && lines[j]==lines[i]{j+=1;} if plan.count{out.push_str(&format!("{:>7} ",j-i));} out.push_str(lines[i]);out.push('\n');i=j;}
    Ok(output(out.into_bytes(),0,cwd))
}
