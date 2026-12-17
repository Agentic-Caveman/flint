//! Native compound grammar. Words retain raw spelling and source coordinates.
//! Hosts adapt their token streams, list parsers and diagnostics, not the grammar.
use crate::ast::{Script, SimpleCommand, Word};
use crate::error::FlintError;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Compound {
    If {
        arms: Vec<(Script, Script)>,
        otherwise: Option<Script>,
    },
    For {
        name: String,
        words: Option<Vec<Word>>,
        body: Script,
    },
    While {
        until: bool,
        condition: Script,
        body: Script,
    },
    Case {
        word: Word,
        arms: Vec<(Vec<Word>, Script)>,
    },
    Group {
        subshell: bool,
        body: Script,
    },
    Function {
        name: String,
        body: Box<SimpleCommand>,
    },
    Test {
        words: Vec<Word>,
    },
}

pub fn shell_identifier(s: &str) -> bool {
    let mut bytes = s.bytes();
    bytes
        .next()
        .is_some_and(|b| b == b'_' || b.is_ascii_alphabetic())
        && bytes.all(|b| b == b'_' || b.is_ascii_alphanumeric())
}

pub(crate) trait CompoundParser {
    fn peek_shell(&self, n: usize) -> Option<&str>;
    fn advance_shell(&mut self);
    fn pop_word(&mut self) -> Result<Word, FlintError>;
    fn pop_test_word(&mut self) -> Result<Word, FlintError> {
        self.pop_word()
    }
    fn shell_body(&mut self, stops: &[&str], allow_empty: bool) -> Result<Script, FlintError>;
    fn shell_command(&mut self) -> Result<SimpleCommand, FlintError>;
    fn shell_error(&self, msg: &str) -> FlintError;

    fn eat_shell(&mut self, expected: &str) -> bool {
        if self.peek_shell(0) != Some(expected) {
            return false;
        }
        self.advance_shell();
        true
    }

    fn need_shell(&mut self, expected: &str) -> Result<(), FlintError> {
        if !self.eat_shell(expected) {
            return Err(self.shell_error(&format!("expected {expected}")));
        }
        Ok(())
    }

    fn linebreaks(&mut self) {
        while self.eat_shell("\n") {}
    }

    fn shell_name(&mut self) -> Result<String, FlintError> {
        if !self.peek_shell(0).is_some_and(shell_identifier) {
            return Err(self.shell_error("expected a shell identifier"));
        }
        Ok(self.pop_word()?.raw)
    }

    fn parse_compound(&mut self) -> Result<Option<Box<Compound>>, FlintError> {
        let node = match self.peek_shell(0) {
            Some("{" | "(") => {
                let subshell = self.peek_shell(0) == Some("(");
                self.advance_shell();
                let end = if subshell { ")" } else { "}" };
                let body = self.shell_body(&[end], false)?;
                self.need_shell(end)?;
                Compound::Group { subshell, body }
            }
            Some("if") => {
                self.advance_shell();
                let mut arms = Vec::new();
                loop {
                    let condition = self.shell_body(&["then"], false)?;
                    self.need_shell("then")?;
                    let body = self.shell_body(&["elif", "else", "fi"], false)?;
                    arms.push((condition, body));
                    if !self.eat_shell("elif") {
                        break;
                    }
                }
                let otherwise = if self.eat_shell("else") {
                    Some(self.shell_body(&["fi"], false)?)
                } else {
                    None
                };
                self.need_shell("fi")?;
                Compound::If { arms, otherwise }
            }
            Some("while" | "until") => {
                let until = self.peek_shell(0) == Some("until");
                self.advance_shell();
                let condition = self.shell_body(&["do"], false)?;
                self.need_shell("do")?;
                let body = self.shell_body(&["done"], false)?;
                self.need_shell("done")?;
                Compound::While {
                    until,
                    condition,
                    body,
                }
            }
            Some("for") => {
                self.advance_shell();
                let name = self.shell_name()?;
                let had_newline = self.peek_shell(0) == Some("\n");
                self.linebreaks();
                let words = if self.eat_shell("in") {
                    let mut values = Vec::new();
                    while !matches!(self.peek_shell(0), None | Some(";" | "\n")) {
                        values.push(self.pop_word()?);
                    }
                    Some(values)
                } else {
                    None
                };
                if !(self.eat_shell(";") || self.eat_shell("\n") || had_newline && words.is_none())
                {
                    return Err(self.shell_error("expected a separator before do"));
                }
                self.linebreaks();
                self.need_shell("do")?;
                let body = self.shell_body(&["done"], false)?;
                self.need_shell("done")?;
                Compound::For { name, words, body }
            }
            Some("case") => {
                self.advance_shell();
                let word = self.pop_word()?;
                self.linebreaks();
                self.need_shell("in")?;
                self.linebreaks();
                let mut arms = Vec::new();
                while !self.eat_shell("esac") {
                    if self.peek_shell(0).is_none() {
                        return Err(self.shell_error("expected esac"));
                    }
                    self.eat_shell("(");
                    let mut patterns = vec![self.pop_word()?];
                    while self.eat_shell("|") {
                        patterns.push(self.pop_word()?);
                    }
                    self.need_shell(")")?;
                    let body = self.shell_body(&[";;", "esac"], true)?;
                    arms.push((patterns, body));
                    if !self.eat_shell(";;") {
                        self.need_shell("esac")?;
                        break;
                    }
                    self.linebreaks();
                }
                Compound::Case { word, arms }
            }
            Some("[[") => {
                self.advance_shell();
                let mut words = Vec::new();
                while !self.eat_shell("]]") {
                    if self.peek_shell(0).is_none() {
                        return Err(self.shell_error("expected ]]"));
                    }
                    if self.eat_shell("\n") {
                        continue;
                    }
                    words.push(self.pop_test_word()?);
                }
                if words.is_empty() {
                    return Err(self.shell_error("empty [[ condition"));
                }
                Compound::Test { words }
            }
            Some(s)
                if s == "function"
                    || (shell_identifier(s)
                        && self.peek_shell(1) == Some("(")
                        && self.peek_shell(2) == Some(")")) =>
            {
                let keyword = self.eat_shell("function");
                let name = self.shell_name()?;
                if !keyword || self.peek_shell(0) == Some("(") {
                    self.need_shell("(")?;
                    self.need_shell(")")?;
                }
                self.linebreaks();
                let body = self.shell_command()?;
                if body.compound.is_none() {
                    return Err(self.shell_error("expected a compound function body"));
                }
                Compound::Function {
                    name,
                    body: Box::new(body),
                }
            }
            _ => return Ok(None),
        };
        Ok(Some(Box::new(node)))
    }
}
