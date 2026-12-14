mod compiler_cli;
#[cfg(unix)]
mod core_cli;
mod evidence_cli;
#[cfg(unix)]
mod import_cli;
#[cfg(unix)]
mod retrieval_cli;
#[cfg(unix)]
mod smoke_cli;
use kouhai_bridge::{encode_json, encode_markdown, parse, preflight, read_input, Error, Result};
use std::{ffi::OsString, io::Write, path::Path};
const HELP: &str = "kouhai-bridge (MB-001/002/003/004/005 synthetic archive, review and local context)\n  preflight INPUT [--baseline INPUT]\n  encode --format json|markdown INPUT\n  archive-init STORE\n  archive-import STORE INPUT\n  archive-status STORE\n  archive-recover STORE\n  archive-forget STORE DATASET_SHA256\n  candidate-propose STORE REQUEST.json\n  candidate-list STORE\n  candidate-review STORE CANDIDATE_ID\n  candidate-confirm STORE CONFIRMATION.json\n  candidate-revoke STORE CANDIDATE_ID REVISION\n  candidate-recall STORE REQUEST.json\n  context-review STORE REQUEST.json\n  context-authorize STORE CONFIRMATION.json\n  context-export STORE GRANT_ID --format json|markdown\n  context-check STORE PACKAGE\n  context-revoke STORE GRANT_ID\n  checkpoint-preview STORE REQUEST.json\n  checkpoint-update STORE REQUEST.json PREVIEW_SHA\n  checkpoint-export STORE KEY --format json|markdown\n  checkpoint-check STORE PACKAGE\n\nCandidate confirmation is synthetic-operator input, never inferred from chat text.\nReview emits selected private content; list/ack omit it. Context export requires its separate exact manifest grant; no model load or external send.\n\nArchive commands mutate a private synthetic-only store; never Core memory.\npreflight/encode retain their read-only behavior. Canonical export adapter is available through bridge import (see below).\nOutput goes to stdout; encode emits full content. Treat reports as private.\n";
#[cfg(unix)]
fn archive_command(args: &[OsString]) -> Result<String> {
    use kouhai_bridge::{archive::Archive, SourceKind};
    fn output<T: serde::Serialize>(v: &T) -> Result<String> {
        serde_json::to_string_pretty(v)
            .map(|s| s + "\n")
            .map_err(|_| Error("serialization_failed"))
    }
    if args.len() == 2 && args[0] == "archive-init" {
        return output(&Archive::init(Path::new(&args[1]))?.status()?);
    }
    if args.len() == 3 && args[0] == "archive-import" {
        let bytes = read_input(Path::new(&args[2]))?;
        if parse(&bytes)?.envelope.source_kind != SourceKind::Synthetic {
            return Err(Error("archive_synthetic_only"));
        }
        return output(&Archive::open(Path::new(&args[1]))?.ingest(&bytes)?);
    }
    if args.len() == 2 && args[0] == "archive-status" {
        return output(&Archive::open(Path::new(&args[1]))?.status()?);
    }
    if args.len() == 2 && args[0] == "archive-recover" {
        return output(&Archive::open(Path::new(&args[1]))?.opening_recovery);
    }
    if args.len() == 3 && args[0] == "archive-forget" {
        let digest = args[2].to_str().ok_or(Error("invalid_dataset_digest"))?;
        return output(&Archive::open(Path::new(&args[1]))?.forget_dataset(digest)?);
    }
    Err(Error("invalid_arguments_use_help"))
}
#[cfg(not(unix))]
fn archive_command(_args: &[OsString]) -> Result<String> {
    Err(Error("platform_not_supported"))
}
#[cfg(unix)]
fn candidate_command(args: &[OsString]) -> Result<String> {
    use kouhai_bridge::archive::{Archive, CandidateProposal, Confirmation, RecallRequest};
    fn output<T: serde::Serialize>(v: &T) -> Result<String> {
        serde_json::to_string_pretty(v)
            .map(|s| s + "\n")
            .map_err(|_| Error("serialization_failed"))
    }
    fn request<T: serde::de::DeserializeOwned>(p: &std::ffi::OsStr) -> Result<T> {
        serde_json::from_slice(&read_input(Path::new(p))?)
            .map_err(|_| Error("invalid_review_request"))
    }
    if args.len() == 3 && args[0] == "candidate-propose" {
        let p: CandidateProposal = request(&args[2])?;
        if !p.example_only {
            return Err(Error("candidate_synthetic_only"));
        }
        return output(&Archive::open(Path::new(&args[1]))?.propose_candidate(p)?);
    }
    if args.len() == 2 && args[0] == "candidate-list" {
        return output(&Archive::open(Path::new(&args[1]))?.list_candidates()?);
    }
    if args.len() == 3 && args[0] == "candidate-review" {
        return output(
            &Archive::open(Path::new(&args[1]))?
                .review_candidate(args[2].to_str().ok_or(Error("invalid_candidate_id"))?)?,
        );
    }
    if args.len() == 3 && args[0] == "candidate-confirm" {
        let p: Confirmation = request(&args[2])?;
        if !p.example_only {
            return Err(Error("candidate_synthetic_only"));
        }
        return output(&Archive::open(Path::new(&args[1]))?.confirm_candidate(p)?);
    }
    if args.len() == 4 && args[0] == "candidate-revoke" {
        let revision = args[3]
            .to_str()
            .and_then(|s| s.parse::<i64>().ok())
            .ok_or(Error("invalid_candidate_revision"))?;
        return output(&Archive::open(Path::new(&args[1]))?.revoke_candidate(
            args[2].to_str().ok_or(Error("invalid_candidate_id"))?,
            revision,
        )?);
    }
    if args.len() == 3 && args[0] == "candidate-recall" {
        let p: RecallRequest = request(&args[2])?;
        if !p.example_only {
            return Err(Error("candidate_synthetic_only"));
        }
        return output(&Archive::open(Path::new(&args[1]))?.recall_candidates(p)?);
    }
    Err(Error("invalid_arguments_use_help"))
}
#[cfg(not(unix))]
fn candidate_command(_args: &[OsString]) -> Result<String> {
    Err(Error("platform_not_supported"))
}
#[cfg(unix)]
fn context_command(args: &[OsString]) -> Result<String> {
    use kouhai_bridge::archive::{Archive, ContextConfirmation, ContextRequest};
    fn output<T: serde::Serialize>(v: &T) -> Result<String> {
        serde_json::to_string_pretty(v)
            .map(|s| s + "\n")
            .map_err(|_| Error("serialization_failed"))
    }
    if args.len() == 3 && args[0] == "context-review" {
        let r: ContextRequest = serde_json::from_slice(&read_input(Path::new(&args[2]))?)
            .map_err(|_| Error("invalid_context_request"))?;
        if !r.example_only {
            return Err(Error("context_synthetic_only"));
        }
        return output(&Archive::open(Path::new(&args[1]))?.review_context(r)?);
    }
    if args.len() == 3 && args[0] == "context-authorize" {
        let r: ContextConfirmation = serde_json::from_slice(&read_input(Path::new(&args[2]))?)
            .map_err(|_| Error("invalid_context_request"))?;
        if !r.example_only {
            return Err(Error("context_synthetic_only"));
        }
        return output(&Archive::open(Path::new(&args[1]))?.authorize_context(r)?);
    }
    if args.len() == 5 && args[0] == "context-export" && args[3] == "--format" {
        return Archive::open(Path::new(&args[1]))?.export_context(
            args[2].to_str().ok_or(Error("invalid_context_grant_id"))?,
            args[4]
                .to_str()
                .ok_or(Error("unsupported_context_format"))?,
        );
    }
    if args.len() == 3 && args[0] == "context-check" {
        let bytes = read_input(Path::new(&args[2]))?;
        return output(&Archive::open(Path::new(&args[1]))?.check_context(&bytes)?);
    }
    if args.len() == 3 && args[0] == "context-revoke" {
        return output(
            &Archive::open(Path::new(&args[1]))?
                .revoke_context(args[2].to_str().ok_or(Error("invalid_context_grant_id"))?)?,
        );
    }
    Err(Error("invalid_arguments_use_help"))
}
#[cfg(not(unix))]
fn context_command(_args: &[OsString]) -> Result<String> {
    Err(Error("platform_not_supported"))
}
#[cfg(unix)]
fn checkpoint_command(args: &[OsString]) -> Result<String> {
    use kouhai_bridge::archive::{checkpoint::CheckpointRequest, Archive};
    fn output<T: serde::Serialize>(v: &T) -> Result<String> {
        serde_json::to_string_pretty(v)
            .map(|s| s + "\n")
            .map_err(|_| Error("serialization_failed"))
    }
    if (args.len() == 3 && args[0] == "checkpoint-preview")
        || (args.len() == 4 && args[0] == "checkpoint-update")
    {
        let request: CheckpointRequest = serde_json::from_slice(&read_input(Path::new(&args[2]))?)
            .map_err(|_| Error("invalid_checkpoint_request"))?;
        if !request.example_only {
            return Err(Error("checkpoint_synthetic_only"));
        }
        let mut archive = Archive::open(Path::new(&args[1]))?;
        return if args[0] == "checkpoint-preview" {
            output(&archive.preview_checkpoint(request)?)
        } else {
            output(&archive.update_checkpoint(
                request,
                args[3].to_str().ok_or(Error("invalid_checkpoint_sha"))?,
            )?)
        };
    }
    if args.len() == 5 && args[0] == "checkpoint-export" && args[3] == "--format" {
        return Archive::open(Path::new(&args[1]))?.export_checkpoint(
            args[2].to_str().ok_or(Error("invalid_checkpoint_key"))?,
            args[4]
                .to_str()
                .ok_or(Error("unsupported_checkpoint_format"))?,
        );
    }
    if args.len() == 3 && args[0] == "checkpoint-check" {
        return output(
            &Archive::open(Path::new(&args[1]))?
                .check_checkpoint(&read_input(Path::new(&args[2]))?)?,
        );
    }
    Err(Error("invalid_arguments_use_help"))
}
#[cfg(not(unix))]
fn checkpoint_command(_args: &[OsString]) -> Result<String> {
    Err(Error("platform_not_supported"))
}
fn run(args: &[OsString]) -> Result<String> {
    if args
        .first()
        .and_then(|s| s.to_str())
        .is_some_and(|s| s.starts_with("checkpoint-"))
    {
        return checkpoint_command(args);
    }
    if args
        .first()
        .and_then(|s| s.to_str())
        .is_some_and(|s| s.starts_with("context-"))
    {
        return context_command(args);
    }
    if args
        .first()
        .and_then(|s| s.to_str())
        .is_some_and(|s| s.starts_with("candidate-"))
    {
        return candidate_command(args);
    }
    if args
        .first()
        .and_then(|s| s.to_str())
        .is_some_and(|s| s.starts_with("archive-"))
    {
        return archive_command(args);
    }
    if args.len() == 1 && (args[0] == "--help" || args[0] == "-h") {
        #[cfg(unix)]
        return Ok(format!("{HELP}\n{}\n{}", import_cli::HELP, core_cli::HELP));
        #[cfg(not(unix))]
        return Ok(HELP.into());
    }
    if args.first().is_some_and(|a| a == "preflight")
        && (args.len() == 2 || (args.len() == 4 && args[2] == "--baseline"))
    {
        let p = parse(&read_input(Path::new(&args[1]))?)?;
        let baseline = if args.len() == 4 {
            Some(parse(&read_input(Path::new(&args[3]))?)?)
        } else {
            None
        };
        let report = preflight(&p, baseline.as_ref())?;
        return serde_json::to_string_pretty(&report)
            .map(|s| s + "\n")
            .map_err(|_| Error("serialization_failed"));
    }
    if args.len() == 4 && args[0] == "encode" && args[1] == "--format" {
        let p = parse(&read_input(Path::new(&args[3]))?)?;
        return match args[2].to_str() {
            Some("json") => encode_json(&p.envelope),
            Some("markdown") => encode_markdown(&p.envelope),
            _ => Err(Error("unsupported_output_format")),
        };
    }
    Err(Error("invalid_arguments_use_help"))
}
fn main() {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    #[cfg(unix)]
    if args.first().is_some_and(|a| a == "memory") {
        let status = match retrieval_cli::run(&args[1..]) {
            Ok(output) => {
                if std::io::stdout()
                    .lock()
                    .write_all(output.as_bytes())
                    .is_ok()
                {
                    0
                } else {
                    3
                }
            }
            Err(e) => {
                let _ = writeln!(
                    std::io::stderr().lock(),
                    "{}",
                    serde_json::json!({"schema_version":if args.get(1).is_some_and(|a|a=="smoke") {kouhai_bridge::smoke::SCHEMA}else{kouhai_bridge::retrieval::FORMAT},"error":{"code":e.0},"diagnostics":[]})
                );
                retrieval_cli::exit_code(&e)
            }
        };
        std::process::exit(status);
    }
    #[cfg(unix)]
    if args.first().is_some_and(|a| a == "core") {
        let status = match core_cli::run(&args[1..]) {
            Ok(output) => {
                if std::io::stdout()
                    .lock()
                    .write_all(output.as_bytes())
                    .is_err()
                {
                    3
                } else {
                    0
                }
            }
            Err(e) => {
                let _ = writeln!(std::io::stderr().lock(), "{{\"error\":\"{}\"}}", e.0);
                core_cli::exit_code(&e)
            }
        };
        std::process::exit(status);
    }
    #[cfg(unix)]
    if args.first().is_some_and(|a| a == "bridge") {
        let status = match import_cli::run(&args[1..]) {
            Ok((output, code)) => {
                if std::io::stdout()
                    .lock()
                    .write_all(output.as_bytes())
                    .is_err()
                {
                    2
                } else {
                    code
                }
            }
            Err(e) => {
                let _ = writeln!(std::io::stderr().lock(), "{{\"error\":\"{}\"}}", e.0);
                2
            }
        };
        std::process::exit(status);
    }
    let result = run(&args).and_then(|s| {
        std::io::stdout()
            .lock()
            .write_all(s.as_bytes())
            .map_err(|_| Error("output_write_failed"))
    });
    if let Err(e) = result {
        let _ = writeln!(std::io::stderr().lock(), "{{\"error\":\"{}\"}}", e.0);
        std::process::exit(2);
    }
}
