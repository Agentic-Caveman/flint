#![allow(
    clippy::result_large_err,
    reason = "FlintError's exact public fields are fixed by the foundation API contract"
)]

pub mod ansi;
pub mod ast;
pub mod compound;
pub mod condition;
pub mod heredoc;
pub use compound::Compound;
pub mod error;
pub mod expand;
pub mod lexer;
pub mod parser;
pub mod pattern;
pub mod steer;
mod substitution;

pub use ast::*;
pub use error::{ErrorCode, FlintError, IoFailure};
pub use expand::{
    assignment_name, command_substitutions, expand_word, expand_word_with, CommandSubstitution,
    ExpandedWord, ExpansionContext, ExpansionStatus, SubstitutionResult,
};
pub use parser::{check, check_profile, parse, validate_foundation, LanguageProfile};
pub use steer::Steer;
